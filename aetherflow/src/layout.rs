//! Read the keyboard layout on the machine that has the keyboard.
//!
//! The client uses that name. A saved fallback is used only when the host
//! sent nothing. Number lock is not read here.

use aetherflow_platform::keyboard_layout::sanitize_xkb;
#[cfg(target_os = "linux")]
use aetherflow_platform::keyboard_layout::{parse_hyprctl_kb_layout, parse_localectl_layout};
#[cfg(target_os = "macos")]
use aetherflow_platform::keyboard_layout::{apple_layout_name_from_defaults, xkb_from_apple_name};
use std::process::Command;

/// What this machine puts in Hello, and the fallback used only if we are
/// the client and the peer sent nothing.
pub fn hello_layouts(is_host: bool) -> (String, String) {
    if is_host {
        (host_keyboard_layout(), String::new())
    } else {
        (String::new(), saved_fallback().unwrap_or_default())
    }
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
    command_layout("localectl", &["status"], parse_localectl_layout)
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
