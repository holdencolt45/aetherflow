//! Clipboard through the freedesktop `org.freedesktop.portal.Clipboard`
//! portal, for compositors with neither data-control protocol
//! (GNOME/mutter). `aetherflow-platform-wayland`'s clipboard cannot run
//! there at all.
//!
//! The Clipboard portal has no session of its own: it rides on a
//! RemoteDesktop session (or, from InputCapture version 2, an InputCapture
//! one -- GNOME 50 ships version 1). So this opens a RemoteDesktop session
//! only to carry the clipboard, whichever role the machine has. The portal
//! asks the user once; the restore token it hands back is kept in
//! `token_path` so later starts are silent.
//!
//! Live-verified against GNOME Shell 50.5 with a probe before this was
//! written (`examples/clipboard_probe.rs`): the session starts with the
//! clipboard enabled, `SelectionOwnerChanged` reports a text copy and a
//! file-manager copy with their mime types, `SelectionRead` returns the
//! bytes, and `SetSelection` + `SelectionTransfer` serve a paste.

use aetherflow_platform::{Clipboard, ClipboardChange, EventStream};
use anyhow::{anyhow, Context, Result};
use ashpd::desktop::clipboard::{Clipboard as PortalProxy, SetSelectionOptions};
use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::{PersistMode, Session};
use async_trait::async_trait;
use futures::StreamExt;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot, OnceCell};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tracing::{debug, info, warn};

/// The session's wire mime for a file (see `aetherflow-core::session`).
const FILE_WIRE_MIME: &str = "application/x-aetherflow-file";

// The same preference order as the Wayland driver's `pick_preferred_mime`.
const IMAGE_MIMES: &[&str] = &["image/png", "image/jpeg", "image/jpg", "image/bmp", "image/tiff"];
const FILE_LIST_MIMES: &[&str] = &["text/uri-list", "x-special/gnome-copied-files"];
const TEXT_MIMES: &[&str] = &["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"];

fn pick_preferred_mime(mimes: &[String]) -> Option<String> {
    for group in [IMAGE_MIMES, FILE_LIST_MIMES, TEXT_MIMES] {
        for want in group {
            if let Some(m) = mimes.iter().find(|m| m.as_str() == *want) {
                return Some(m.clone());
            }
        }
    }
    mimes.first().cloned()
}

/// What the local clipboard offers for content written with `mime`, as
/// (mime, bytes) pairs. Text is offered under every alias, because a
/// paste target asks for whichever it likes. A file is offered both as
/// the plain URI list and in the form GNOME Files copies in.
fn selection_entries(mime: &str, data: &[u8]) -> Result<Vec<(String, Arc<Vec<u8>>)>> {
    if mime == FILE_WIRE_MIME {
        let uri_list = aetherflow_platform::clip_file::stage_incoming_file(data)?;
        let gnome = format!("copy\n{}", uri_list.trim_end());
        return Ok(vec![
            ("text/uri-list".to_string(), Arc::new(uri_list.into_bytes())),
            ("x-special/gnome-copied-files".to_string(), Arc::new(gnome.into_bytes())),
        ]);
    }
    let bytes = Arc::new(data.to_vec());
    if TEXT_MIMES.contains(&mime) {
        return Ok(TEXT_MIMES.iter().map(|m| (m.to_string(), bytes.clone())).collect());
    }
    Ok(vec![(mime.to_string(), bytes)])
}

/// The portal's pipes come back non-blocking; the reads and writes here
/// run on a blocking thread and want the whole payload.
fn blocking_file(fd: OwnedFd) -> std::io::Result<std::fs::File> {
    let raw = fd.as_raw_fd();
    // SAFETY: `raw` is a valid open descriptor owned by `fd` for both calls.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(raw, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(std::fs::File::from(fd))
}

#[derive(Default)]
struct Shared {
    /// The content this session put on the clipboard, kept to answer
    /// `SelectionTransfer`. Cleared when another client takes the selection.
    own: Mutex<Option<Vec<(String, Arc<Vec<u8>>)>>>,
    watch_tx: Mutex<Option<mpsc::UnboundedSender<ClipboardChange>>>,
}

struct Live {
    proxy: PortalProxy,
    session: Session<RemoteDesktop>,
    // Dropping the proxy that created the session is harmless, but keeping
    // it makes the session's lifetime obvious.
    _remote_desktop: RemoteDesktop,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

pub struct PortalClipboard {
    token_path: Option<PathBuf>,
    shared: Arc<Shared>,
    live: OnceCell<Arc<Live>>,
}

impl PortalClipboard {
    /// `token_path` is where the portal's restore token is kept between
    /// runs. Without it the user is asked on every start.
    pub fn new(token_path: Option<PathBuf>) -> Self {
        Self {
            token_path,
            shared: Arc::new(Shared::default()),
            live: OnceCell::new(),
        }
    }

    async fn live(&self) -> Result<&Arc<Live>> {
        self.live.get_or_try_init(|| self.start()).await
    }

    async fn start(&self) -> Result<Arc<Live>> {
        let proxy = PortalProxy::new().await.context("connecting to the Clipboard portal")?;
        let remote_desktop = RemoteDesktop::new().await.context("connecting to the RemoteDesktop portal")?;
        let session = remote_desktop
            .create_session(Default::default())
            .await
            .context("RemoteDesktop.CreateSession failed")?;

        let token = self
            .token_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        if token.is_none() {
            info!("portal clipboard: no saved permission; the desktop will ask to allow remote interaction");
        }
        remote_desktop
            .select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(DeviceType::Keyboard | DeviceType::Pointer)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token.as_deref()),
            )
            .await
            .context("RemoteDesktop.SelectDevices failed")?
            .response()
            .context("RemoteDesktop.SelectDevices was not approved")?;
        // Must come before Start: the portal only enables the clipboard for
        // a session that asked while it was still being set up.
        proxy
            .request(&session, Default::default())
            .await
            .context("Clipboard.RequestClipboard failed")?;
        let started = remote_desktop
            .start(&session, None, Default::default())
            .await
            .context("RemoteDesktop.Start failed")?;
        let started = started.response().context("RemoteDesktop.Start was not approved")?;
        if !started.is_clipboard_enabled() {
            let _ = session.close().await;
            anyhow::bail!("the portal started the session without the clipboard");
        }
        if let (Some(path), Some(new_token)) = (self.token_path.as_ref(), started.restore_token()) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = std::fs::write(path, new_token) {
                warn!("portal clipboard: could not save the restore token to {}: {e}", path.display());
            }
        }
        info!("portal clipboard: session started");

        let live = Arc::new(Live {
            proxy,
            session,
            _remote_desktop: remote_desktop,
            task: Mutex::new(None),
        });
        let (ready_tx, ready_rx) = oneshot::channel();
        let task = tokio::spawn(run_signals(live.clone(), self.shared.clone(), ready_tx));
        *live.task.lock().unwrap() = Some(task);
        ready_rx
            .await
            .map_err(|_| anyhow!("portal clipboard signal task ended during startup"))??;
        Ok(live)
    }
}

/// Listens for the two portal signals for as long as the session lives:
/// another client took the selection (announce it), or a paste wants the
/// content this session offered (serve it).
async fn run_signals(live: Arc<Live>, shared: Arc<Shared>, ready: oneshot::Sender<Result<()>>) {
    let streams = async {
        let changes = live.proxy.receive_selection_owner_changed::<RemoteDesktop>().await?;
        let transfers = live.proxy.receive_selection_transfer::<RemoteDesktop>().await?;
        anyhow::Ok((changes, transfers))
    }
    .await;
    let (changes, transfers) = match streams {
        Ok(s) => {
            let _ = ready.send(Ok(()));
            s
        }
        Err(e) => {
            let _ = ready.send(Err(e.context("subscribing to Clipboard portal signals")));
            return;
        }
    };
    tokio::pin!(changes, transfers);
    // Neither signal is filtered by session: this is the only session in
    // the process that asked for the clipboard, so they are all ours.
    loop {
        tokio::select! {
            change = changes.next() => {
                let Some((_session, change)) = change else { break };
                if change.session_is_owner() == Some(true) {
                    continue;
                }
                *shared.own.lock().unwrap() = None;
                let Some(mime) = pick_preferred_mime(change.mime_types()) else { continue };
                debug!("portal clipboard: selection changed, mime={mime} ({} types)", change.mime_types().len());
                if let Some(tx) = shared.watch_tx.lock().unwrap().as_ref() {
                    let _ = tx.send(ClipboardChange { mime, hash: Vec::new() });
                }
            }
            transfer = transfers.next() => {
                let Some((_session, mime, serial)) = transfer else { break };
                let data = shared.own.lock().unwrap().as_ref().and_then(|entries| {
                    entries.iter().find(|(m, _)| *m == mime).map(|(_, d)| d.clone())
                });
                let ok = match data {
                    Some(data) => match serve_transfer(&live, serial, data).await {
                        Ok(()) => true,
                        Err(e) => {
                            warn!("portal clipboard: serving a paste of {mime} failed: {e:#}");
                            false
                        }
                    },
                    None => {
                        debug!("portal clipboard: paste asked for {mime}, which is not on offer");
                        false
                    }
                };
                if let Err(e) = live.proxy.selection_write_done(&live.session, serial, ok).await {
                    debug!("portal clipboard: SelectionWriteDone failed: {e}");
                }
            }
        }
    }
    debug!("portal clipboard: signal streams ended");
}

async fn serve_transfer(live: &Live, serial: u32, data: Arc<Vec<u8>>) -> Result<()> {
    let fd = live.proxy.selection_write(&live.session, serial).await?;
    let mut file = blocking_file(fd.into())?;
    tokio::task::spawn_blocking(move || file.write_all(&data)).await??;
    Ok(())
}

impl Drop for PortalClipboard {
    fn drop(&mut self) {
        let Some(live) = self.live.take() else { return };
        if let Some(task) = live.task.lock().unwrap().take() {
            task.abort();
        }
        // Close the session rather than leave it (and the desktop's
        // "being controlled" indicator) until the process exits.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = live.session.close().await;
            });
        }
    }
}

#[async_trait]
impl Clipboard for PortalClipboard {
    async fn watch(&self) -> Result<EventStream<ClipboardChange>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.shared.watch_tx.lock().unwrap() = Some(tx);
        self.live().await?;
        Ok(Box::pin(UnboundedReceiverStream::new(rx)))
    }

    async fn read(&self, mime: &str) -> Result<Vec<u8>> {
        let live = self.live().await?;
        let fd = live
            .proxy
            .selection_read(&live.session, mime)
            .await
            .with_context(|| format!("Clipboard.SelectionRead({mime}) failed"))?;
        let mut file = blocking_file(fd.into())?;
        let data = tokio::task::spawn_blocking(move || {
            let mut buf = Vec::new();
            file.read_to_end(&mut buf).map(|_| buf)
        })
        .await??;
        Ok(data)
    }

    async fn write(&self, mime: &str, data: &[u8]) -> Result<()> {
        let live = self.live().await?;
        let entries = selection_entries(mime, data)?;
        let mimes: Vec<String> = entries.iter().map(|(m, _)| m.clone()).collect();
        let mime_refs: Vec<&str> = mimes.iter().map(String::as_str).collect();
        *self.shared.own.lock().unwrap() = Some(entries);
        live.proxy
            .set_selection(&live.session, SetSelectionOptions::default().set_mime_types(&mime_refs))
            .await
            .context("Clipboard.SetSelection failed")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_file_copy_is_announced_as_the_file_list_not_the_path_text() {
        let nautilus = strings(&["text/plain;charset=utf-8", "text/plain", "x-special/gnome-copied-files", "text/uri-list"]);
        assert_eq!(pick_preferred_mime(&nautilus).as_deref(), Some("text/uri-list"));
        let text = strings(&["UTF8_STRING", "STRING", "text/plain;charset=utf-8", "text/html"]);
        assert_eq!(pick_preferred_mime(&text).as_deref(), Some("text/plain;charset=utf-8"));
        let image = strings(&["text/plain", "image/png"]);
        assert_eq!(pick_preferred_mime(&image).as_deref(), Some("image/png"));
        assert_eq!(pick_preferred_mime(&strings(&["application/x-thing"])).as_deref(), Some("application/x-thing"));
        assert_eq!(pick_preferred_mime(&[]), None);
    }

    #[test]
    fn text_is_offered_under_every_alias_and_other_types_as_themselves() {
        let text = selection_entries("text/plain;charset=utf-8", b"hi").unwrap();
        let mimes: Vec<&str> = text.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(mimes, TEXT_MIMES);
        assert!(text.iter().all(|(_, d)| d.as_slice() == b"hi"));

        let png = selection_entries("image/png", b"\x89PNG").unwrap();
        assert_eq!(png.len(), 1);
        assert_eq!(png[0].0, "image/png");
    }
}
