//! Read the keyboard layout on the machine that has the keyboard.
//!
//! The client uses that name. A saved fallback is used only when the host
//! sent nothing. Number lock is not read here.

use aetherflow_platform::keyboard_layout::sanitize_xkb;
#[cfg(target_os = "linux")]
use aetherflow_platform::keyboard_layout::{
    parse_hyprctl_kb_layout, parse_kxkb_layout_list, parse_localectl_layout,
};
#[cfg(target_os = "macos")]
use aetherflow_platform::keyboard_layout::{apple_layout_name_from_defaults, xkb_from_apple_name};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;

/// What this machine puts in its Hello: the host's layout, or empty on a
/// client. Detection shells out, so it runs off the async worker threads.
pub async fn hello_layout(is_host: bool) -> String {
    if !is_host {
        return String::new();
    }
    tokio::task::spawn_blocking(host_keyboard_layout)
        .await
        .unwrap_or_default()
}

/// Layout to put in the host Hello. Empty means the read failed.
fn host_keyboard_layout() -> String {
    match detect_host_layout() {
        Some(layout) => {
            tracing::info!("host keyboard layout: {layout}");
            layout
        }
        None => {
            tracing::info!("host keyboard layout: unreadable");
            String::new()
        }
    }
}

/// Layout the client should upload. A non-empty report wins. The saved
/// fallback is used only when the host sent nothing. Empty means keep `us`.
pub fn layout_for_client(reported: &str) -> String {
    if let Some(layout) = sanitize_xkb(reported) {
        return layout;
    }
    if !reported.trim().is_empty() {
        tracing::info!("host keyboard layout refused; keeping us");
        return String::new();
    }
    match saved_fallback() {
        Some(layout) => {
            tracing::info!("host did not report a layout; using saved fallback {layout}");
            layout
        }
        None => {
            tracing::info!("host did not report a layout; keeping us");
            String::new()
        }
    }
}

fn saved_fallback() -> Option<String> {
    let dir = crate::data_dir().ok()?;
    let cfg = crate::config::load(&dir).ok()?;
    sanitize_xkb(&cfg.keyboard_layout)
}

#[cfg(target_os = "macos")]
fn detect_host_layout() -> Option<String> {
    let home = std::env::var_os("HOME")?;
    let plist = std::path::Path::new(&home)
        .join("Library/Preferences/com.apple.HIToolbox.plist");
    let output = Command::new("defaults")
        .args([
            "read",
            &plist.to_string_lossy(),
            "AppleSelectedInputSources",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let name = apple_layout_name_from_defaults(&text)?;
    xkb_from_apple_name(&name).and_then(|layout| sanitize_xkb(&layout))
}

#[cfg(target_os = "linux")]
fn detect_host_layout() -> Option<String> {
    if let Some(layout) = command_layout("hyprctl", &["getoption", "input:kb_layout"], parse_hyprctl_kb_layout)
    {
        return Some(layout);
    }
    if let Some(layout) = kde_user_layout() {
        return Some(layout);
    }
    command_layout("localectl", &["status"], parse_localectl_layout)
}

/// Plasma keeps the user's own layouts in kxkbrc and only applies them when
/// `Use=true`; otherwise it falls back to the system layout that
/// `localectl` reports.
#[cfg(target_os = "linux")]
fn kde_user_layout() -> Option<String> {
    let read = |key: &str| {
        let out = Command::new("kreadconfig6")
            .args(["--file", "kxkbrc", "--group", "Layout", "--key", key])
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    if read("Use")? != "true" {
        return None;
    }
    parse_kxkb_layout_list(&read("LayoutList")?).and_then(|layout| sanitize_xkb(&layout))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn detect_host_layout() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
fn command_layout(
    cmd: &str,
    args: &[&str],
    parse: fn(&str) -> Option<String>,
) -> Option<String> {
    let output = Command::new(cmd).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse(&text).and_then(|layout| sanitize_xkb(&layout))
}
