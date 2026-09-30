//! Windows platform driver: real `SendInput`-based mouse/keyboard
//! injection, `WH_MOUSE_LL`-hook-based edge capture (see `capture.rs`),
//! and a plain-text Win32 clipboard (see `clipboard.rs`). Verified to
//! actually compile, link, and run on a real Windows 11 VM using the
//! `x86_64-pc-windows-msvc` target (Visual Studio Build Tools' C++
//! workload) -- the `x86_64-pc-windows-gnu`/MinGW target was tried first
//! and produces a binary that builds and links cleanly but crashes with
//! `STATUS_ACCESS_VIOLATION` before `main()` even runs anything, a known
//! class of gnullvm/mingw runtime-init bug with `windows`-crate + tokio;
//! MSVC is what real-world Windows Rust binaries use and is the only
//! target this crate is verified against.
//!
//! This crate is also buildable on non-Windows hosts (the Linux/macOS dev
//! machines this workspace is developed on) so the workspace as a whole
//! stays checkable outside a Windows box; the `windows` crate and
//! `capture` module are only pulled in under `cfg(target_os = "windows")`.

use aetherflow_platform::{
    CaptureEvent, Clipboard, ClipboardChange, EventStream, InputCapture, InputInject, KeyState,
    MouseButton, MouseButtonState,
};
use anyhow::Result;
use async_trait::async_trait;
use futures::stream;
#[cfg(target_os = "windows")]
use std::collections::HashSet;
#[cfg(target_os = "windows")]
use std::sync::atomic::AtomicBool;
use tokio::sync::mpsc;
use tracing::warn;

#[cfg(target_os = "windows")]
mod capture;

pub use aetherflow_platform::DisplayInfo;

/// This machine's monitors. Empty off Windows or when they cannot be read.
pub fn displays() -> Vec<DisplayInfo> {
    #[cfg(target_os = "windows")]
    {
        capture::displays()
    }
    #[cfg(not(target_os = "windows"))]
    Vec::new()
}
#[cfg(target_os = "windows")]
mod clipboard;

#[cfg(target_os = "windows")]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};

#[derive(Debug)]
enum InjectCmd {
    MoveRel { dx: i32, dy: i32 },
    MouseButton { button: MouseButton, state: MouseButtonState },
    Scroll { dx: i32, dy: i32 },
    Key { vk_code: u32, state: KeyState },
    ReleaseAll,
}

pub struct WindowsInjector {
    cmd_tx: mpsc::UnboundedSender<InjectCmd>,
}

#[cfg(target_os = "windows")]
fn send_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: MOUSE_EVENT_FLAGS) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
}

#[cfg(target_os = "windows")]
fn send_key_input(vk_code: u32, down: bool) {
    let flags = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk_code as u16),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
}

#[cfg(target_os = "windows")]
fn mouse_button_flags(button: MouseButton, pressed: bool) -> Option<MOUSE_EVENT_FLAGS> {
    Some(match (button, pressed) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        // XBUTTON1/2 injection needs mouseData = XBUTTON1/2 plus
        // MOUSEEVENTF_XDOWN/XUP, not covered by this enum shape yet.
        (MouseButton::Extra(_), _) => return None,
    })
}

impl WindowsInjector {
    pub fn new() -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<InjectCmd>();

        tokio::spawn(async move {
            #[cfg(target_os = "windows")]
            {
                let mut held_keys: HashSet<u32> = HashSet::new();
                let mut held_buttons: HashSet<MouseButton> = HashSet::new();

                while let Some(cmd) = cmd_rx.recv().await {
                    match cmd {
                        InjectCmd::MoveRel { dx, dy } => {
                            send_mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE);
                        }
                        InjectCmd::MouseButton { button, state } => {
                            let pressed = matches!(state, MouseButtonState::Pressed);
                            let Some(flags) = mouse_button_flags(button, pressed) else {
                                warn!(?button, "WindowsInjector: extra mouse buttons not yet supported");
                                continue;
                            };
                            send_mouse_input(0, 0, 0, flags);
                            if pressed {
                                held_buttons.insert(button);
                            } else {
                                held_buttons.remove(&button);
                            }
                        }
                        InjectCmd::Scroll { dx, dy } => {
                            // WHEEL_DELTA = 120 per Win32 convention.
                            if dy != 0 {
                                send_mouse_input(0, 0, (dy * 120) as u32, MOUSEEVENTF_WHEEL);
                            }
                            if dx != 0 {
                                send_mouse_input(0, 0, (dx * 120) as u32, MOUSEEVENTF_HWHEEL);
                            }
                        }
                        InjectCmd::Key { vk_code, state } => {
                            let pressed = matches!(state, KeyState::Pressed);
                            send_key_input(vk_code, pressed);
                            if pressed {
                                held_keys.insert(vk_code);
                            } else {
                                held_keys.remove(&vk_code);
                            }
                        }
                        InjectCmd::ReleaseAll => {
                            for vk in held_keys.drain() {
                                send_key_input(vk, false);
                            }
                            for button in held_buttons.drain() {
                                if let Some(flags) = mouse_button_flags(button, false) {
                                    send_mouse_input(0, 0, 0, flags);
                                }
                            }
                        }
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                while let Some(cmd) = cmd_rx.recv().await {
                    warn!(?cmd, "WindowsInjector: built on a non-Windows host, dropping command");
                }
            }
        });

        Self { cmd_tx }
    }
}

impl Default for WindowsInjector {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl InputInject for WindowsInjector {
    async fn move_rel(&self, dx: i32, dy: i32) -> Result<()> {
        self.cmd_tx.send(InjectCmd::MoveRel { dx, dy })?;
        Ok(())
    }

    async fn mouse_button(&self, button: MouseButton, state: MouseButtonState) -> Result<()> {
        self.cmd_tx.send(InjectCmd::MouseButton { button, state })?;
        Ok(())
    }

    async fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        self.cmd_tx.send(InjectCmd::Scroll { dx, dy })?;
        Ok(())
    }

    async fn key(&self, hid_usage: u32, state: KeyState) -> Result<()> {
        let vk_code = aetherflow_platform::keycodes::hid_to_vk(hid_usage).ok_or_else(|| {
            anyhow::anyhow!(
                "no Windows Virtual-Key mapping for HID usage 0x{hid_usage:02x} -- only a \
                 common subset (letters, digits, whitespace/control, arrows, modifiers, \
                 F1-F12) is mapped so far"
            )
        })?;
        self.cmd_tx.send(InjectCmd::Key { vk_code, state })?;
        Ok(())
    }

    async fn release_all(&self) -> Result<()> {
        self.cmd_tx.send(InjectCmd::ReleaseAll)?;
        Ok(())
    }
}

pub struct WindowsCapture {
    #[cfg(target_os = "windows")]
    running: std::sync::Arc<AtomicBool>,
    #[cfg(target_os = "windows")]
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(target_os = "windows")]
    rx_holder: std::sync::Mutex<Option<mpsc::UnboundedReceiver<CaptureEvent>>>,
    #[cfg(target_os = "windows")]
    tx: mpsc::UnboundedSender<CaptureEvent>,
    // Which single edge hands off to the peer -- see Edge doc comment in
    // aetherflow-platform.
    edge: aetherflow_platform::Edge,
}

impl WindowsCapture {
    pub fn new() -> Self {
        Self::with_edge(aetherflow_platform::Edge::default())
    }

    pub fn with_edge(edge: aetherflow_platform::Edge) -> Self {
        #[cfg(target_os = "windows")]
        {
            let (tx, rx) = mpsc::unbounded_channel();
            Self {
                running: std::sync::Arc::new(AtomicBool::new(false)),
                thread: std::sync::Mutex::new(None),
                rx_holder: std::sync::Mutex::new(Some(rx)),
                tx,
                edge,
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self { edge }
        }
    }
}

impl Default for WindowsCapture {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl InputCapture for WindowsCapture {
    async fn start(&self) -> Result<()> {
        #[cfg(target_os = "windows")]
        {
            if self.running.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Ok(()); // already running
            }
            let running = self.running.clone();
            let tx = self.tx.clone();
            let edge = self.edge;
            let handle = std::thread::spawn(move || {
                if let Err(e) = capture::run_capture_thread(tx, running.clone(), edge) {
                    warn!("WindowsCapture thread ended: {e}");
                }
                running.store(false, std::sync::atomic::Ordering::SeqCst);
            });
            *self.thread.lock().unwrap() = Some(handle);
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            warn!("WindowsCapture::start called on a non-Windows host -- no-op");
            Ok(())
        }
    }

    async fn stop(&self) -> Result<()> {
        #[cfg(target_os = "windows")]
        {
            self.running.store(false, std::sync::atomic::Ordering::SeqCst);
            if let Some(handle) = self.thread.lock().unwrap().take() {
                let _ = handle.join();
            }
        }
        Ok(())
    }

    fn event_stream(&self) -> EventStream<CaptureEvent> {
        #[cfg(target_os = "windows")]
        {
            if let Some(rx) = self.rx_holder.lock().unwrap().take() {
                return Box::pin(tokio_stream::wrappers::UnboundedReceiverStream::new(rx));
            }
        }
        Box::pin(stream::empty())
    }
}

pub struct WindowsClipboard;

impl WindowsClipboard {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WindowsClipboard {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Clipboard for WindowsClipboard {
    async fn watch(&self) -> Result<EventStream<ClipboardChange>> {
        #[cfg(target_os = "windows")]
        {
            let (tx, rx) = mpsc::unbounded_channel();
            tokio::spawn(clipboard::watch_loop(tx));
            return Ok(Box::pin(tokio_stream::wrappers::UnboundedReceiverStream::new(rx)));
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(Box::pin(stream::empty()))
        }
    }

    async fn read(&self, mime: &str) -> Result<Vec<u8>> {
        #[cfg(target_os = "windows")]
        {
            if mime != clipboard::TEXT_MIME && !mime.starts_with("text/plain") {
                anyhow::bail!("WindowsClipboard only supports plain-text mime types, got '{mime}'");
            }
            return clipboard::read_text();
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = mime;
            anyhow::bail!("WindowsClipboard::read not available on a non-Windows host")
        }
    }

    async fn write(&self, mime: &str, data: &[u8]) -> Result<()> {
        #[cfg(target_os = "windows")]
        {
            if mime != clipboard::TEXT_MIME && !mime.starts_with("text/plain") {
                anyhow::bail!("WindowsClipboard only supports plain-text mime types, got '{mime}'");
            }
            return clipboard::write_text(data);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (mime, data);
            anyhow::bail!("WindowsClipboard::write not available on a non-Windows host")
        }
    }
}
