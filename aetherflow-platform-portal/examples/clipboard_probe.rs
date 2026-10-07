//! Probe for the Clipboard portal on a compositor without data-control
//! (GNOME/mutter). Opens a portal session with the clipboard requested,
//! prints every selection change with its mime types and a read of the
//! text or file list, and after a few seconds sets its own text selection
//! to check the write path.
//!
//! Usage: clipboard_probe [rd|ic]   (RemoteDesktop session, or InputCapture)

use ashpd::desktop::clipboard::{Clipboard, IsClipboardSession, SetSelectionOptions};
use ashpd::desktop::Session;
use futures::StreamExt;
use std::io::{Read, Write};

async fn read_mime<T: IsClipboardSession>(
    clipboard: &Clipboard,
    session: &Session<T>,
    mime: &str,
) -> anyhow::Result<Vec<u8>> {
    let fd = clipboard.selection_read(session, mime).await?;
    let fd: std::os::fd::OwnedFd = fd.into();
    let mut file = std::fs::File::from(fd);
    Ok(tokio::task::spawn_blocking(move || {
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).map(|_| buf)
    })
    .await??)
}

async fn run<T: IsClipboardSession + 'static>(clipboard: Clipboard, session: Session<T>) -> anyhow::Result<()> {
    let mut changes = clipboard.receive_selection_owner_changed::<T>().await?.boxed_local();
    let mut transfers = clipboard.receive_selection_transfer::<T>().await?.boxed_local();
    let write_at = tokio::time::sleep(std::time::Duration::from_secs(8));
    tokio::pin!(write_at);
    let mut wrote = false;
    let payload = format!("aetherflow portal write {}", std::process::id());
    println!("watching. Copy text or a file now.");
    loop {
        tokio::select! {
            Some((_s, change)) = changes.next() => {
                println!("owner changed: session_is_owner={:?} mimes={:?}", change.session_is_owner(), change.mime_types());
                if change.session_is_owner() == Some(true) { continue; }
                for want in ["text/plain;charset=utf-8", "text/uri-list", "x-special/gnome-copied-files"] {
                    if change.mime_types().iter().any(|m| m == want) {
                        match read_mime(&clipboard, &session, want).await {
                            Ok(data) => println!("  read {want}: {} bytes: {:?}", data.len(), String::from_utf8_lossy(&data[..data.len().min(200)])),
                            Err(e) => println!("  read {want} FAILED: {e:#}"),
                        }
                    }
                }
            }
            Some((_s, mime, serial)) = transfers.next() => {
                println!("transfer requested: mime={mime} serial={serial}");
                let fd = clipboard.selection_write(&session, serial).await?;
                let fd: std::os::fd::OwnedFd = fd.into();
                let mut file = std::fs::File::from(fd);
                let ok = file.write_all(payload.as_bytes()).is_ok();
                drop(file);
                clipboard.selection_write_done(&session, serial, ok).await?;
                println!("  served {} bytes ok={ok}", payload.len());
            }
            _ = &mut write_at, if !wrote => {
                wrote = true;
                let r = clipboard.set_selection(&session, SetSelectionOptions::default().set_mime_types(&["text/plain;charset=utf-8", "text/plain"])).await;
                println!("set_selection -> {r:?} (paste somewhere to trigger a transfer; expect {payload:?})");
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "rd".into());
    let clipboard = Clipboard::new().await?;
    println!("Clipboard portal version {}", clipboard.version());
    match mode.as_str() {
        "rd" => {
            use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
            let rd = RemoteDesktop::new().await?;
            let session = rd.create_session(Default::default()).await?;
            // A saved restore token lets the portal skip its dialog.
            let token_path = std::env::var("AETHERFLOW_PROBE_TOKEN").ok();
            let token = token_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
            println!("restore token on file: {}", token.is_some());
            rd.select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(DeviceType::Keyboard | DeviceType::Pointer)
                    .set_persist_mode(ashpd::desktop::PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token.as_deref().map(str::trim)),
            )
            .await?
            .response()?;
            clipboard.request(&session, Default::default()).await?;
            let started = rd.start(&session, None, Default::default()).await?;
            let started = started.response()?;
            println!("RemoteDesktop started: devices={:?} clipboard_enabled={} new_token={}", started.devices(), started.is_clipboard_enabled(), started.restore_token().is_some());
            if let (Some(path), Some(tok)) = (token_path.as_ref(), started.restore_token()) {
                std::fs::write(path, tok)?;
            }
            run(clipboard, session).await
        }
        "ic" => {
            use ashpd::desktop::input_capture::{Capabilities, CreateSession2Options, InputCapture, StartOptions};
            let ic = InputCapture::new().await?;
            let session = ic.create_session2(CreateSession2Options::default()).await?;
            clipboard.request(&session, Default::default()).await?;
            let started = ic.start(&session, None, StartOptions::default().set_capabilities(Capabilities::Keyboard | Capabilities::Pointer)).await?;
            let started = started.response()?;
            println!("InputCapture started: clipboard_enabled={}", started.is_clipboard_enabled());
            run(clipboard, session).await
        }
        other => anyhow::bail!("unknown mode {other}; use rd or ic"),
    }
}
