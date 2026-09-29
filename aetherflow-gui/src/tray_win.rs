//! Notification-area icon for the Windows window.
//!
//! Windows has no background service, so the window's own process holds the
//! session and the icon. Closing the window hides it and leaves the session
//! running; the icon's menu opens it again or quits for real.
//!
//! Show and hide go straight to Win32 rather than through egui, because a
//! hidden window may not be redrawn to run a queued egui command.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, PostMessageW, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW, WM_CLOSE,
};

const ON_DARK_TASKBAR: &[u8] = include_bytes!("../assets/tray-white-32.png");
const ON_LIGHT_TASKBAR: &[u8] = include_bytes!("../assets/tray-black-32.png");

pub struct WinTray {
    _icon: TrayIcon,
    status: MenuItem,
    shown: String,
    hwnd: isize,
    quit: Arc<AtomicBool>,
}

fn hwnd_of(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

fn show(raw: isize) {
    let hwnd = hwnd_of(raw);
    // SAFETY: plain window calls on a handle this process owns.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Bring back the window of another running AetherFlow, hidden or not. Used
/// when the app is started again while one is already open.
pub fn show_existing_window() {
    // SAFETY: FindWindowW only reads the title we pass.
    let found = unsafe { FindWindowW(None, w!("AetherFlow")) };
    if let Ok(hwnd) = found {
        show(hwnd.0 as isize);
    }
}

/// Whether the taskbar is light, so the dark icon is the readable one.
fn taskbar_is_light() -> bool {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "SystemUsesLightTheme",
        ])
        .creation_flags(0x0800_0000) // no console window
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).contains("0x1"),
        Err(_) => false,
    }
}

impl WinTray {
    /// None when the icon cannot be made; the window then closes normally.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        // An escape hatch: with this set the window closes normally.
        if std::env::var_os("AETHERFLOW_NO_TRAY").is_some() {
            return None;
        }
        let hwnd = match cc.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => handle.hwnd.get(),
            _ => return None,
        };
        let png = if taskbar_is_light() { ON_LIGHT_TASKBAR } else { ON_DARK_TASKBAR };
        let image = eframe::icon_data::from_png_bytes(png).ok()?;
        let icon = Icon::from_rgba(image.rgba, image.width, image.height).ok()?;

        let status = MenuItem::new("Not sharing", false, None);
        let open = MenuItem::new("Open AetherFlow", true, None);
        let quit_item = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&status, &PredefinedMenuItem::separator(), &open, &quit_item]).ok()?;
        let (open_id, quit_id) = (open.id().clone(), quit_item.id().clone());

        let quit = Arc::new(AtomicBool::new(false));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show(hwnd);
            }
        }));
        let quit_flag = quit.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == open_id {
                show(hwnd);
            } else if event.id == quit_id {
                quit_flag.store(true, Ordering::SeqCst);
                // SAFETY: posts a close request to our own window.
                unsafe {
                    let _ = PostMessageW(hwnd_of(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }));

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("AetherFlow")
            .with_icon(icon)
            .build()
            .ok()?;
        Some(Self { _icon: tray, status, shown: String::new(), hwnd, quit })
    }

    /// Keep the menu line and tooltip in step with the window's status word.
    pub fn set_status(&mut self, text: &str) {
        if self.shown != text {
            self.shown = text.to_string();
            self.status.set_text(text);
            let _ = self._icon.set_tooltip(Some(format!("AetherFlow: {text}")));
        }
    }

    /// True once Quit was chosen from the menu, or Ctrl+Q pressed: the next
    /// close request really ends the app.
    pub fn quit_requested(&self) -> bool {
        self.quit.load(Ordering::SeqCst)
    }

    pub fn request_quit(&self) {
        self.quit.store(true, Ordering::SeqCst);
    }

    pub fn hide_window(&self) {
        // SAFETY: plain window call on our own window.
        unsafe {
            let _ = ShowWindow(hwnd_of(self.hwnd), SW_HIDE);
        }
    }
}
