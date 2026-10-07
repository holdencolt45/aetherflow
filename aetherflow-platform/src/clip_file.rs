//! A file that arrived over the clipboard: where it is saved, and the
//! `file://` URI the local clipboard then offers. Shared by every Linux
//! clipboard driver.

use anyhow::Result;

/// Incoming file payload: u16be name length, UTF-8 basename, then bytes.
/// Stage it under ~/Downloads and hand the compositor a local file URI so
/// paste into a folder copies the file instead of a path string.
pub fn stage_incoming_file(data: &[u8]) -> Result<String> {
    if data.len() < 2 {
        anyhow::bail!("short file clipboard payload");
    }
    let n = u16::from_be_bytes([data[0], data[1]]) as usize;
    if n == 0 || data.len() < 2 + n {
        anyhow::bail!("truncated file clipboard name");
    }
    let name = std::str::from_utf8(&data[2..2 + n])?;
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        anyhow::bail!("unsafe clipboard file name");
    }
    let bytes = &data[2 + n..];
    if bytes.len() > 32 * 1024 * 1024 {
        anyhow::bail!("clipboard file exceeds 32MB");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let dir = std::path::PathBuf::from(home).join("Downloads");
    std::fs::create_dir_all(&dir)?;
    let dest = unique_download(&dir, name);
    std::fs::write(&dest, bytes)?;
    tracing::info!("clipboard file received: {}", dest.display());
    Ok(path_to_file_uri(&dest))
}

fn unique_download(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let path = std::path::Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|s| s.to_str());
    for i in 2..100 {
        let next = match ext {
            Some(ext) => format!("{stem} ({i}).{ext}"),
            None => format!("{stem} ({i})"),
        };
        let candidate = dir.join(&next);
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

pub fn path_to_file_uri(path: &std::path::Path) -> String {
    let mut uri = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(b as char);
            }
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri.push_str("\r\n");
    uri
}
