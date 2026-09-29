//! Status-bar icon for the background service (Linux StatusNotifierItem).
//!
//! The icon lives in the service, not the window: a Wayland window cannot be
//! hidden and brought back, so closing the window ends it and "Open" starts a
//! new one. The service keeps sharing either way.

use aetherflow::SessionPhase;
use ksni::menu::{MenuItem, StandardItem};
use ksni::{Handle, Icon, ToolTip, TrayMethods};

pub struct AetherTray {
    phase: SessionPhase,
    icon: Vec<Icon>,
}

impl ksni::Tray for AetherTray {
    fn id(&self) -> String {
        "aetherflow".into()
    }

    fn title(&self) -> String {
        "AetherFlow".into()
    }

    fn icon_name(&self) -> String {
        "aetherflow".into()
    }

    // Used when the theme has no "aetherflow" icon.
    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "AetherFlow".into(),
            description: crate::status_text(&self.phase),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        open_window();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: crate::status_text(&self.phase),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open AetherFlow".into(),
                activate: Box::new(|_| open_window()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Stop sharing".into(),
                icon_name: "application-exit".into(),
                // SIGTERM to ourselves: the service's own shutdown path.
                activate: Box::new(|_| {
                    let _ = std::process::Command::new("kill")
                        .arg(std::process::id().to_string())
                        .status();
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Start the settings window, or raise the one that is already open.
fn open_window() {
    if crate::window_is_open() {
        // Best effort: only Hyprland can be asked to focus a window.
        let _ = std::process::Command::new("hyprctl")
            .args(["dispatch", "focuswindow", "class:aetherflow-gui"])
            .status();
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Err(e) = std::process::Command::new(exe).spawn() {
            tracing::warn!("could not open the window: {e}");
        }
    }
}

/// RGBA to the ARGB order the StatusNotifierItem spec wants.
fn icon_from_png(png: &[u8]) -> Vec<Icon> {
    let Ok(image) = eframe::icon_data::from_png_bytes(png) else {
        return Vec::new();
    };
    let mut data = image.rgba;
    for pixel in data.chunks_exact_mut(4) {
        pixel.rotate_right(1);
    }
    vec![Icon { width: image.width as i32, height: image.height as i32, data }]
}

/// Show the icon. Without a status bar that supports it (no
/// StatusNotifierWatcher) this returns `None` and the service runs anyway.
pub async fn spawn(png: &[u8], phase: SessionPhase) -> Option<Handle<AetherTray>> {
    match (AetherTray { phase, icon: icon_from_png(png) }).spawn().await {
        Ok(handle) => Some(handle),
        Err(e) => {
            tracing::warn!("no status-bar icon: {e}");
            None
        }
    }
}

pub async fn set_phase(handle: &Handle<AetherTray>, phase: SessionPhase) {
    handle.update(move |tray: &mut AetherTray| tray.phase = phase).await;
}
