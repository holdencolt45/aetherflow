//! This machine's displays, for the arrangement view and for telling the
//! other computer about them in the handshake.

use aetherflow_proto::v1::Display as WireDisplay;
use serde::{Deserialize, Serialize};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use std::process::Command;

/// One display, in logical pixels (after scaling).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Display {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    #[serde(default)]
    pub primary: bool,
}

impl From<&Display> for WireDisplay {
    fn from(d: &Display) -> Self {
        WireDisplay {
            name: d.name.clone(),
            x: d.x,
            y: d.y,
            width: d.w.max(0) as u32,
            height: d.h.max(0) as u32,
            primary: d.primary,
        }
    }
}

/// The displays as they go in a Hello.
pub fn to_wire(displays: &[Display]) -> Vec<WireDisplay> {
    displays.iter().map(WireDisplay::from).collect()
}

/// The peer's displays from its Hello. Anything without a size is dropped,
/// and a peer that sent none gives an empty list.
pub fn from_wire(displays: &[WireDisplay]) -> Vec<Display> {
    displays
        .iter()
        .filter(|d| d.width > 0 && d.height > 0)
        .map(|d| Display {
            name: d.name.clone(),
            x: d.x,
            y: d.y,
            w: d.width as i32,
            h: d.height as i32,
            primary: d.primary,
        })
        .collect()
}

/// This machine's displays, or empty when they cannot be read. Runs
/// `hyprctl` or `kscreen-doctor` on Linux, and asks the compositor itself
/// when neither is there (GNOME), so call it off the UI thread.
pub fn detect() -> Vec<Display> {
    #[cfg(target_os = "macos")]
    {
        aetherflow_platform_macos::displays()
            .into_iter()
            .map(|d| Display { name: d.name, x: d.x, y: d.y, w: d.w, h: d.h, primary: d.primary })
            .collect()
    }
    #[cfg(target_os = "windows")]
    {
        aetherflow_platform_windows::displays()
            .into_iter()
            .map(|d| Display { name: d.name, x: d.x, y: d.y, w: d.w, h: d.h, primary: d.primary })
            .collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        hyprctl_displays()
            .or_else(kscreen_displays)
            .or_else(wayland_displays)
            .unwrap_or_default()
    }
}

/// The compositor's own outputs (wl_output + xdg-output), which every
/// Wayland desktop has. The sizes are already logical.
#[cfg(target_os = "linux")]
fn wayland_displays() -> Option<Vec<Display>> {
    let displays: Vec<Display> = aetherflow_platform_wayland::wayland_debug_get_monitors()
        .into_iter()
        .map(|(_id, name, x, y, w, h, primary)| Display { name, x, y, w, h, primary })
        .filter(|d| d.w > 0 && d.h > 0)
        .collect();
    if displays.is_empty() {
        None
    } else {
        Some(displays)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn wayland_displays() -> Option<Vec<Display>> {
    None
}

/// Mode sizes are physical pixels while positions are logical, so a
/// scaled monitor has to be shrunk by its scale to line up with the
/// positions of its neighbours.
#[allow(dead_code)] // only the Linux detection uses it
fn logical(px: i64, scale: f64) -> i32 {
    if scale > 0.0 {
        (px as f64 / scale).round() as i32
    } else {
        px as i32
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn hyprctl_displays() -> Option<Vec<Display>> {
    let out = Command::new("hyprctl").args(["monitors", "-j"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let list = value.as_array()?;
    let displays: Vec<Display> = list
        .iter()
        .filter(|m| m.get("disabled").and_then(|d| d.as_bool()) != Some(true))
        .filter_map(|m| {
            let scale = m.get("scale").and_then(|s| s.as_f64()).unwrap_or(1.0);
            Some(Display {
                name: m.get("name")?.as_str()?.to_string(),
                x: m.get("x")?.as_i64()? as i32,
                y: m.get("y")?.as_i64()? as i32,
                w: logical(m.get("width")?.as_i64()?, scale),
                h: logical(m.get("height")?.as_i64()?, scale),
                primary: false,
            })
        })
        .filter(|d| d.w > 0 && d.h > 0)
        .collect();
    if displays.is_empty() {
        None
    } else {
        Some(displays)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn kscreen_displays() -> Option<Vec<Display>> {
    let out = Command::new("kscreen-doctor").arg("-j").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let outputs = value.get("outputs")?.as_array()?;
    let displays: Vec<Display> = outputs
        .iter()
        .filter(|o| o.get("connected").and_then(|c| c.as_bool()) == Some(true))
        .filter(|o| o.get("enabled").and_then(|e| e.as_bool()) == Some(true))
        .filter_map(|o| {
            let name = o.get("name")?.as_str()?.to_string();
            let pos = o.get("pos")?;
            let x = pos.get("x")?.as_i64()? as i32;
            let y = pos.get("y")?.as_i64()? as i32;
            let current_mode_id = o.get("currentModeId")?.as_str()?;
            let modes = o.get("modes")?.as_array()?;
            let mode = modes.iter().find(|m| m.get("id").and_then(|i| i.as_str()) == Some(current_mode_id))?;
            let size = mode.get("size")?;
            let scale = o.get("scale").and_then(|s| s.as_f64()).unwrap_or(1.0);
            Some(Display {
                name,
                x,
                y,
                w: logical(size.get("width")?.as_i64()?, scale),
                h: logical(size.get("height")?.as_i64()?, scale),
                primary: false,
            })
        })
        .filter(|d| d.w > 0 && d.h > 0)
        .collect();
    if displays.is_empty() {
        None
    } else {
        Some(displays)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hello_round_trips_and_drops_empty_displays() {
        let ours = vec![
            Display { name: "A".into(), x: -2560, y: 0, w: 2560, h: 1440, primary: true },
            Display { name: "B".into(), x: 0, y: 0, w: 1920, h: 1080, primary: false },
        ];
        let mut wire = to_wire(&ours);
        wire.push(WireDisplay { name: "broken".into(), x: 0, y: 0, width: 0, height: 0, primary: false });
        assert_eq!(from_wire(&wire), ours);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_reports_at_least_one_sized_display() {
        let found = detect();
        assert!(!found.is_empty(), "no displays reported");
        assert!(found.iter().all(|d| d.w > 0 && d.h > 0));
        assert!(found.iter().any(|d| d.primary), "no primary display");
    }

    #[test]
    fn an_older_peer_sends_none() {
        assert!(from_wire(&[]).is_empty());
    }

    #[test]
    fn scaled_sizes_shrink_to_logical_pixels() {
        assert_eq!(logical(3840, 1.5), 2560);
        assert_eq!(logical(1920, 0.0), 1920);
    }
}
