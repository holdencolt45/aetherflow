//! Clipboard read/write/watch via native Win32 clipboard APIs
//! (`OpenClipboard`/`GetClipboardData`/`SetClipboardData` with
//! `CF_UNICODETEXT`), plus change detection via
//! `GetClipboardSequenceNumber` -- a monotonically-incrementing counter
//! Windows itself bumps on every clipboard write, system-wide, no polling
//! + hashing needed (unlike the macOS driver, which has to shell out to
//! `pbpaste` and hash the result each tick since `NSPasteboard.changeCount`
//! isn't reachable without an ObjC binding this project deliberately
//! avoids -- see that module's doc comment).

use aetherflow_platform::ClipboardChange;
use anyhow::Result;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

/// Windows' standard "plain Unicode text" clipboard format. This crate only
/// supports plain text for now, same scope the macOS driver has.
const CF_UNICODETEXT: u32 = 13;

/// The mime string this driver reports/expects for plain text, matching the
/// convention the macOS and Wayland drivers already use so
/// `aetherflow-sync` doesn't need per-platform mime special-casing.
pub(super) const TEXT_MIME: &str = "text/plain;charset=utf-8";

pub(super) fn read_text() -> Result<Vec<u8>> {
    unsafe {
        OpenClipboard(None)
            .map_err(|e| anyhow::anyhow!("OpenClipboard failed: {e}"))?;
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT)
                .map_err(|e| anyhow::anyhow!("GetClipboardData(CF_UNICODETEXT) failed: {e} -- clipboard likely doesn't contain plain text"))?;
            let ptr = GlobalLock(HGLOBAL(handle.0)) as *const u16;
            if ptr.is_null() {
                anyhow::bail!("GlobalLock returned null while reading the clipboard");
            }
            // CF_UNICODETEXT is a NUL-terminated UTF-16LE string; find the
            // terminator ourselves rather than trusting GlobalSize (which
            // reports the allocation size, not the string length).
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(HGLOBAL(handle.0));
            Ok(text.into_bytes())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub(super) fn write_text(data: &[u8]) -> Result<()> {
    let text = String::from_utf8(data.to_vec())
        .map_err(|e| anyhow::anyhow!("WindowsClipboard::write expects UTF-8 text: {e}"))?;
    // UTF-16LE, NUL-terminated, as CF_UNICODETEXT requires.
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();

    unsafe {
        OpenClipboard(None).map_err(|e| anyhow::anyhow!("OpenClipboard failed: {e}"))?;
        let result = (|| {
            EmptyClipboard().map_err(|e| anyhow::anyhow!("EmptyClipboard failed: {e}"))?;

            let hglobal = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| anyhow::anyhow!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hglobal) as *mut u16;
            if ptr.is_null() {
                anyhow::bail!("GlobalLock returned null while writing the clipboard");
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            let _ = GlobalUnlock(hglobal);

            // Ownership of the HGLOBAL transfers to the clipboard on
            // success -- we must not free it ourselves after this call.
            SetClipboardData(CF_UNICODETEXT, HANDLE(hglobal.0))
                .map_err(|e| anyhow::anyhow!("SetClipboardData failed: {e}"))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Polls `GetClipboardSequenceNumber` on an interval and emits a
/// `ClipboardChange` whenever it ticks -- cheap (one syscall, no data
/// copied) compared to reading+hashing the actual clipboard contents every
/// time, which is what the macOS driver is forced into.
pub(super) async fn watch_loop(tx: tokio::sync::mpsc::UnboundedSender<ClipboardChange>) {
    let mut last_seq = unsafe { GetClipboardSequenceNumber() };
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq != last_seq {
            last_seq = seq;
            // The hash field only needs to be a stable fingerprint for
            // change-detection purposes upstream; reuse the sequence number
            // itself rather than reading+hashing the full clipboard here
            // (the actual bytes are fetched separately via `read()` by
            // whoever is watching, same as the other platform drivers).
            let change = ClipboardChange {
                mime: TEXT_MIME.to_string(),
                hash: seq.to_le_bytes().to_vec(),
            };
            if tx.send(change).is_err() {
                break;
            }
        }
    }
}
