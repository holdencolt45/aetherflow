//! Platform abstraction traits: every OS-specific driver (Wayland, macOS)
//! implements these so `aetherflow-core` never needs `#[cfg(target_os = ...)]`.

use anyhow::Result;
use async_trait::async_trait;
use futures::Stream;
use std::pin::Pin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Extra(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButtonState {
    Pressed,
    Released,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Pressed,
    Released,
}

/// Which side of this machine's virtual desktop hands off to the peer.
/// Set once per session via `--edge` and passed into the platform's
/// capture constructor -- without this, "true outer edge" alone is
/// ambiguous whenever the local desktop has more than one true outer
/// edge (which is every desktop: top/bottom/left/right of a single
/// monitor are all outer edges, and a 2-monitor Mac still has 6+ outer
/// edges across both screens). This is the piece of Deskflow's
/// screen-layout config ("Linux is to my right") that a real deployment
/// needs and AetherFlow didn't have until this fix -- Deskflow itself
/// keeps a full N x N grid of named-screen neighbors; a two-machine
/// point-to-point tool only ever needs "which one direction is the peer,"
/// so a single `Edge` covers the whole use case without pulling in that
/// full model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Edge {
    #[default]
    Right,
    Left,
    Top,
    Bottom,
}

/// One display, in logical pixels of the process reading it. Each platform
/// reports its own; the app turns them into the list sent in `Hello`.
#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

/// Emitted by an `InputCapture` implementation when the cursor crosses a
/// screen edge. The names are the peer's: `Enter` is what the peer is told
/// when the pointer reaches the edge and control goes across (with the
/// position it left at), `Leave` when control comes back. While the peer has
/// control (between `Enter` and the next `Leave`), `Motion`/`Button`/`Key`
/// stream the real device's activity so the host can forward it to
/// whichever peer now "owns" input.
#[derive(Debug, Clone, PartialEq)]
pub enum CaptureEvent {
    Enter { x: i32, y: i32, host_w: i32, host_h: i32 },
    Leave,
    Motion { dx: f64, dy: f64 },
    Button { button: MouseButton, state: MouseButtonState },
    /// `hid_usage` is always a canonical USB-HID usage ID here (see
    /// `keycodes` module) -- every capture driver converts its own native
    /// keycode to HID *before* emitting this, the same way every inject
    /// driver converts HID -> native on the way in. Never a raw
    /// platform-specific code.
    Key { hid_usage: u32, state: KeyState },
    /// Wheel deltas in pixels. Positive `dy` is down, positive `dx` is
    /// right — the Wayland axis direction. A Mac capture driver flips
    /// its vertical sign before emitting this.
    Scroll { dx: i32, dy: i32 },
    /// The host's real Num Lock / Caps Lock state, whenever it's known
    /// (typically once, right as capture begins) -- lets the controlled
    /// machine's injector match it instead of starting from a fresh
    /// virtual keyboard's default unlocked state. See
    /// `InputInject::set_locked_modifiers`.
    Modifiers { num_lock: bool, caps_lock: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardChange {
    pub mime: String,
    pub hash: Vec<u8>,
}

pub type EventStream<T> = Pin<Box<dyn Stream<Item = T> + Send>>;

/// Injects synthetic input on the local machine (used when this machine is
/// being *controlled* by a peer).
#[async_trait]
pub trait InputInject: Send + Sync {
    async fn move_rel(&self, dx: i32, dy: i32) -> Result<()>;
    async fn mouse_button(&self, button: MouseButton, state: MouseButtonState) -> Result<()>;
    async fn scroll(&self, dx: i32, dy: i32) -> Result<()>;
    async fn key(&self, hid_usage: u32, state: KeyState) -> Result<()>;
    /// Releases every currently-held key/button. Must be called on every
    /// `Leave`/disconnect to avoid stuck modifiers.
    async fn release_all(&self) -> Result<()>;
    /// Place the pointer on the edge facing the peer.
    ///
    /// `along_bp` is 0..=10000, the fraction along the host edge that was
    /// crossed (top→bottom for a left/right edge, left→right for a
    /// top/bottom edge). `host_edge` is 0=Right, 1=Left, 2=Top, 3=Bottom
    /// on the *host*. The controlled machine enters on the opposite edge
    /// at the same fraction, so leaving the bottom of the host's right
    /// edge arrives at the bottom of this machine's left edge.
    /// Default is a no-op for injectors that have no pointer to place.
    async fn enter_at(&self, _along_bp: i32, _host_edge: i32, _host_w: i32, _host_h: i32) -> Result<()> {
        Ok(())
    }
    /// Requests to hand control back to the host, one per time the pointer
    /// is pushed back over the edge it entered on. Each value is how far
    /// along that edge it left (0..=10000). Injectors that cannot tell
    /// return `None`. Called once per session.
    fn take_return_events(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<i32>> {
        None
    }
    /// Tells the injector which OS the controlling host runs (`"macos"`,
    /// `"linux"`, `"windows"`, or empty if the peer did not say), learned
    /// from the handshake. Lets a driver adapt to the source's pointer
    /// feel. Default is a no-op.
    fn set_host_platform(&self, _platform: &str) {}
    /// Upload the host keyboard layout. Empty, and injectors with no
    /// keymap, are a no-op. Returns false when the layout cannot be compiled.
    fn set_keyboard_layout(&self, _layout: &str) -> bool {
        false
    }
    /// Forces this machine's Num Lock / Caps Lock state to match the real
    /// host keyboard's current state. Called once per session, when
    /// control first hands over to this machine -- without it, a fresh
    /// virtual keyboard's lock-modifier state depends on how many toggle
    /// keypresses happened to be forwarded during the session, not on the
    /// host's actual state, so the numpad can silently send navigation
    /// keys instead of digits. Default is a no-op for injectors that don't
    /// track their own separate modifier state (e.g. `/dev/uinput`, where
    /// the kernel already keeps every device's LEDs in sync).
    fn set_locked_modifiers(&self, _num_lock: bool, _caps_lock: bool) {}
}

/// Captures local input at the screen edges (used when this machine is the
/// *host*, i.e. its physical keyboard/mouse are in use).
#[async_trait]
pub trait InputCapture: Send + Sync {
    async fn start(&self) -> Result<()>;
    async fn stop(&self) -> Result<()>;
    fn event_stream(&self) -> EventStream<CaptureEvent>;
    /// The peer pushed its pointer back over the entry edge: stop
    /// capturing and put the local pointer back at `along_bp` (0..=10000)
    /// along the capture edge. Default is a no-op.
    async fn release(&self, _along_bp: i32) -> Result<()> {
        Ok(())
    }
}

/// Reads/writes the local clipboard and reports change notifications.
#[async_trait]
pub trait Clipboard: Send + Sync {
    async fn watch(&self) -> Result<EventStream<ClipboardChange>>;
    async fn read(&self, mime: &str) -> Result<Vec<u8>>;
    async fn write(&self, mime: &str, data: &[u8]) -> Result<()>;
}

pub mod entry;
pub mod keyboard_layout;
pub mod consumer;
pub mod keyboards;
pub mod keycodes;
pub mod stub;
pub use stub::PlatformStub;
