//! Low-level mouse (`WH_MOUSE_LL`) and keyboard (`WH_KEYBOARD_LL`) hook
//! based edge capture, migrated to the same Deskflow-style virtual-desktop-
//! layout architecture as the macOS/Wayland drivers:
//!
//! 1. Real multi-monitor layout via `EnumDisplayMonitors`/`GetMonitorInfoW`
//!    (was: a single hardcoded bottom-edge-of-primary-display check).
//! 2. Capture only engages at a TRUE outer edge of the whole virtual
//!    desktop -- one with no local neighbor monitor in that direction.
//!    An edge with a local neighbor is left alone; Windows' own cursor
//!    movement onto that monitor already does the right thing. This
//!    mirrors Deskflow's model (every screen edge is either linked to a
//!    neighbor, or it's a release/capture point) and fixes the same class
//!    of bug found and fixed on macOS this session: the old code's
//!    "primary display bottom edge only" special-case never generalized
//!    to more than one monitor and had no concept of an outer boundary.
//! 3. Once captured, the real Windows cursor is recentered to the
//!    entered screen's center via `SetCursorPos` every tick and hidden
//!    via `ShowCursor(FALSE)`, instead of letting it drift and clamp
//!    (silently) at the physical screen edge. WH_MOUSE_LL reports
//!    absolute coordinates that DO respond to our own SetCursorPos calls
//!    (unlike CoreGraphics's CGAssociateMouseAndMouseCursorPosition,
//!    which fully disconnects the cursor from hardware input) -- so
//!    without recentering, the OS cursor would just clamp at the true
//!    edge and every subsequent WH_MOUSE_LL delta would read as (0, 0)
//!    forever, the exact bug found and fixed on macOS this session (there
//!    caused by CGEventCreate(nullptr) re-polling a frozen absolute
//!    position instead of using the event's own delta field).
//! 4. SetCursorPos-driven recentering necessarily generates its own
//!    synthetic WM_MOUSEMOVE, which WH_MOUSE_LL sees exactly like real
//!    hardware input (Windows does not distinguish low-level hook sources
//!    this way) -- `pending_recenter`/`recenter_target` below let the
//!    hook recognize and skip processing its own synthetic move without
//!    ever swallowing it (CallNextHookEx is still always called).
//!
//! Win32 hook procedures are plain `extern "system" fn` pointers -- they
//! cannot capture a closure's environment -- so the hook procs communicate
//! with the rest of this crate through process-wide statics guarded by
//! atomics/mutexes, the same pattern Win32 low-level hooks always require
//! (this is not a shortcut; there is no other way to get data out of a
//! `SetWindowsHookEx` callback).
//!
//! Both `WH_MOUSE_LL` and `WH_KEYBOARD_LL` additionally require the
//! calling thread to run a real Win32 message loop
//! (`GetMessage`/`DispatchMessage`) for as long as the hooks should stay
//! installed -- so both are installed and pumped from the same dedicated
//! `std::thread`, mirroring the macOS driver's single `CFRunLoop` thread
//! (which likewise multiplexes mouse+keyboard+button on one `CGEventTap`).
//!
//! NOTE: the SetCursorPos-recentering + self-move-filtering interaction
//! (point 3/4 above) is new this session and has only been verified via
//! `cargo build` on a real Windows toolchain (MSVC target) -- the
//! project's Windows VM was down during this migration, so it has NOT
//! yet been exercised interactively. Treat it with the same "compiled,
//! not yet run" caution the macOS/Wayland fixes had before their live
//! verification passes.

use aetherflow_platform::{keycodes, CaptureEvent, KeyState, MouseButton, MouseButtonState};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use tokio::sync::mpsc;
use tracing::info;
use windows::Win32::Foundation::{BOOL, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, PeekMessageW, SetCursorPos, SetWindowsHookExW, ShowCursor,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MONITORINFOF_PRIMARY, MSG,
    MSLLHOOKSTRUCT, PM_REMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// How close (in pixels) the cursor must get to the edge of its current
/// monitor to trigger a capture `Enter`. See the macOS/Wayland drivers'
/// matching constants for the same live-tested reasoning: real mouse
/// hardware settles/decelerates over a few pixels even when a human is
/// trying to hold still against a screen edge, and WH_MOUSE_LL only fires
/// on actual movement -- a too-tight margin causes spurious false-Leave
/// from that settle-jitter alone.
const EDGE_MARGIN_PX: i32 = 15;

/// A single connected monitor in the virtual desktop layout.
#[derive(Debug, Clone, Copy)]
struct ScreenGeometry {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    is_primary: bool,
}

/// The monitors, for the arrangement view. Empty if they cannot be read.
pub(super) fn displays() -> Vec<crate::DisplayInfo> {
    match VirtualDesktopLayout::build() {
        Ok(layout) => layout
            .screens
            .iter()
            .enumerate()
            .map(|(i, s)| crate::DisplayInfo {
                name: format!("Display {}", i + 1),
                x: s.x,
                y: s.y,
                w: s.width,
                h: s.height,
                primary: s.is_primary,
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Virtual desktop layout -- all monitors arranged in 2D space, queried
/// fresh from `EnumDisplayMonitors` (was: a single hardcoded
/// `GetSystemMetrics(SM_CYSCREEN)` value covering only the primary
/// display).
#[derive(Debug, Clone)]
struct VirtualDesktopLayout {
    screens: Vec<ScreenGeometry>,
}

impl VirtualDesktopLayout {
    /// Builds the virtual desktop layout by querying all connected monitors.
    fn build() -> Result<Self> {
        // extern "system" callbacks can't capture state either (same
        // constraint as the WH_MOUSE_LL/WH_KEYBOARD_LL hook procs below) --
        // collect into a Vec<ScreenGeometry> via the lparam pointer.
        unsafe extern "system" fn monitor_enum_proc(
            hmonitor: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            let screens = &mut *(lparam.0 as *mut Vec<ScreenGeometry>);

            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmonitor, &mut info).as_bool() {
                let r = info.rcMonitor;
                screens.push(ScreenGeometry {
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                    is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
                });
            }
            BOOL(1) // continue enumeration
        }

        let mut screens: Vec<ScreenGeometry> = Vec::new();
        let ok = unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(monitor_enum_proc),
                LPARAM(&mut screens as *mut _ as isize),
            )
            .as_bool()
        };
        if !ok {
            anyhow::bail!("EnumDisplayMonitors failed");
        }
        if screens.is_empty() {
            anyhow::bail!("no monitors found");
        }

        info!(screen_count = screens.len(), "built virtual desktop layout");
        Ok(Self { screens })
    }

    /// Finds which screen contains the given point.
    fn find_screen_at_point(&self, x: i32, y: i32) -> Option<usize> {
        self.screens.iter().position(|s| {
            x >= s.x && x < s.x + s.width && y >= s.y && y < s.y + s.height
        })
    }

    /// Returns the center point of a screen in virtual desktop coordinates.
    fn screen_center(&self, idx: usize) -> Option<(i32, i32)> {
        let s = self.screens.get(idx)?;
        Some((s.x + s.width / 2, s.y + s.height / 2))
    }

    /// Checks if a point is near any edge of its screen (within margin).
    fn is_near_edge(&self, screen_idx: usize, x: i32, y: i32) -> bool {
        let Some(s) = self.screens.get(screen_idx) else { return false };
        x <= s.x + EDGE_MARGIN_PX
            || y <= s.y + EDGE_MARGIN_PX
            || x >= s.x + s.width - EDGE_MARGIN_PX
            || y >= s.y + s.height - EDGE_MARGIN_PX
    }

    /// Finds which adjacent screen the cursor is moving toward, if any --
    /// used only by `is_true_outer_edge` below, mirroring the macOS
    /// driver's helper of the same name and purpose.
    fn find_target_screen(&self, current_idx: usize, x: i32, y: i32) -> Option<usize> {
        let current = *self.screens.get(current_idx)?;
        for (idx, screen) in self.screens.iter().enumerate() {
            if idx == current_idx {
                continue;
            }
            let (cl, ct, cr, cb) = (current.x, current.y, current.x + current.width, current.y + current.height);
            let (tl, tt, tr, tb) = (screen.x, screen.y, screen.x + screen.width, screen.y + screen.height);

            let crosses_right = x >= cr && y >= ct && y < cb && x <= tr && y >= tt && y < tb;
            let crosses_left = x <= cl && y >= ct && y < cb && x >= tl && x <= tr && y >= tt && y < tb;
            let crosses_bottom = y >= cb && x >= cl && x < cr && y <= tb && x >= tl && x < tr;
            let crosses_top = y <= ct && x >= cl && x < cr && y >= tt && y <= tb && x >= tl && x < tr;

            if crosses_right || crosses_left || crosses_bottom || crosses_top {
                return Some(idx);
            }
        }
        None
    }

    /// Deskflow's model: an edge with a local neighbor monitor in that
    /// direction is normal OS cursor movement (left alone); an edge with
    /// NO local neighbor is the true outer boundary of the whole virtual
    /// desktop, and only there does crossing it mean "hand off to the
    /// peer machine". Matches the fix applied to the macOS driver this
    /// session -- the previous single-monitor Windows code had no
    /// equivalent concept at all (bottom-of-primary-only, no layout).
    fn is_true_outer_edge(&self, screen_idx: usize, x: i32, y: i32) -> bool {
        self.find_target_screen(screen_idx, x, y).is_none()
    }

    /// Which specific direction of `screen_idx` the point `(x, y)` is
    /// pressed against, if any -- independent of whether a local neighbor
    /// exists there. See the matching macOS helper of the same name and
    /// purpose: without this, "true outer edge" alone can't distinguish
    /// "the peer is to my right" from any other true outer edge of this
    /// machine's desktop.
    fn edge_direction(&self, screen_idx: usize, x: i32, y: i32) -> Option<aetherflow_platform::Edge> {
        use aetherflow_platform::Edge;
        let Some(s) = self.screens.get(screen_idx) else { return None };
        let x_min = s.x + EDGE_MARGIN_PX;
        let y_min = s.y + EDGE_MARGIN_PX;
        let x_max = s.x + s.width - EDGE_MARGIN_PX;
        let y_max = s.y + s.height - EDGE_MARGIN_PX;

        if x <= x_min {
            Some(Edge::Left)
        } else if x >= x_max {
            Some(Edge::Right)
        } else if y <= y_min {
            Some(Edge::Top)
        } else if y >= y_max {
            Some(Edge::Bottom)
        } else {
            None
        }
    }
}

struct SharedState {
    tx: mpsc::UnboundedSender<CaptureEvent>,
    layout: VirtualDesktopLayout,
    entered: AtomicBool,
    entered_screen_idx: std::sync::atomic::AtomicUsize,
    // Where the cursor was last recentered to while captured -- the
    // matching macOS field is CaptureState::warp_x/y.
    center_x: AtomicI32,
    center_y: AtomicI32,
    // Set immediately before each SetCursorPos(center) call while
    // captured; cleared (and the synthetic move skipped) the next time
    // the hook sees pt == (center_x, center_y). See module doc point 4.
    pending_recenter: AtomicBool,
    // Which single edge hands off to the peer -- see Edge doc comment in
    // aetherflow-platform.
    edge: aetherflow_platform::Edge,
}

static SHARED: OnceLock<Mutex<Option<SharedState>>> = OnceLock::new();

fn shared_cell() -> &'static Mutex<Option<SharedState>> {
    SHARED.get_or_init(|| Mutex::new(None))
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let POINT { x, y } = info.pt;
        let msg = wparam.0 as u32;

        if let Ok(guard) = shared_cell().lock() {
            if let Some(state) = guard.as_ref() {
                if msg == WM_MOUSEMOVE {
                    let was_entered = state.entered.load(Ordering::SeqCst);

                    if !was_entered {
                        // Not captured: use the real cursor position
                        // directly -- meaningful here since nothing is
                        // recentering/hiding it yet.
                        if let Some(screen_idx) = state.layout.find_screen_at_point(x, y) {
                            let near_edge = state.layout.is_near_edge(screen_idx, x, y);
                            let crossed_configured_edge =
                                state.layout.edge_direction(screen_idx, x, y) == Some(state.edge);
                            if near_edge
                                && crossed_configured_edge
                                && state.layout.is_true_outer_edge(screen_idx, x, y)
                            {
                                if let Some((cx, cy)) = state.layout.screen_center(screen_idx) {
                                    state.entered.store(true, Ordering::SeqCst);
                                    state.entered_screen_idx.store(screen_idx, Ordering::SeqCst);
                                    state.center_x.store(cx, Ordering::SeqCst);
                                    state.center_y.store(cy, Ordering::SeqCst);

                                    ShowCursor(BOOL(0));
                                    state.pending_recenter.store(true, Ordering::SeqCst);
                                    let _ = SetCursorPos(cx, cy);

                                    let _ = state.tx.send(CaptureEvent::Enter { x, y, host_w: 0, host_h: 0 });
                                }
                            }
                        }
                    } else {
                        // Captured. If this move exactly matches the
                        // recenter target we just requested, it's our own
                        // synthetic SetCursorPos echo, not real input --
                        // consume it silently (still call CallNextHookEx
                        // below; "consume" here just means "don't treat
                        // as motion/edge data", never "swallow the OS
                        // event").
                        let expected_recenter = state.pending_recenter.load(Ordering::SeqCst)
                            && x == state.center_x.load(Ordering::SeqCst)
                            && y == state.center_y.load(Ordering::SeqCst);
                        if expected_recenter {
                            state.pending_recenter.store(false, Ordering::SeqCst);
                        } else {
                            let cx = state.center_x.load(Ordering::SeqCst);
                            let cy = state.center_y.load(Ordering::SeqCst);
                            let dx = (x - cx) as f64;
                            let dy = (y - cy) as f64;

                            let entered_idx = state.entered_screen_idx.load(Ordering::SeqCst);
                            if state.layout.is_near_edge(entered_idx, x, y) {
                                if dx != 0.0 || dy != 0.0 {
                                    let _ = state.tx.send(CaptureEvent::Motion { dx, dy });
                                }
                                // Recenter so the next real move's delta is
                                // measured from here again, exactly like
                                // the macOS driver's warp-to-center (there
                                // done once on Enter since CoreGraphics can
                                // fully disconnect the cursor; Windows has
                                // no such disconnect, so it must be redone
                                // every tick here instead).
                                state.pending_recenter.store(true, Ordering::SeqCst);
                                let _ = SetCursorPos(cx, cy);
                            } else {
                                // Moved back away from the edge -- release.
                                state.entered.store(false, Ordering::SeqCst);
                                ShowCursor(BOOL(1));
                                let _ = state.tx.send(CaptureEvent::Leave);
                            }
                        }
                    }
                } else if state.entered.load(Ordering::SeqCst) {
                    // Mouse buttons: only forward while actually captured,
                    // same rule the keyboard hook below applies -- clicks
                    // on this machine's own desktop otherwise leak to the
                    // peer. (Live-tested unconditionally first to confirm
                    // WH_MOUSE_LL really delivers WM_LBUTTONDOWN/UP/etc.
                    // before trusting this gate -- see
                    // windows-rust-dev-vm skill for the debug procedure.)
                    let button_and_state = match msg {
                        _ if msg == WM_LBUTTONDOWN => {
                            Some((MouseButton::Left, MouseButtonState::Pressed))
                        }
                        _ if msg == WM_LBUTTONUP => {
                            Some((MouseButton::Left, MouseButtonState::Released))
                        }
                        _ if msg == WM_RBUTTONDOWN => {
                            Some((MouseButton::Right, MouseButtonState::Pressed))
                        }
                        _ if msg == WM_RBUTTONUP => {
                            Some((MouseButton::Right, MouseButtonState::Released))
                        }
                        _ if msg == WM_MBUTTONDOWN => {
                            Some((MouseButton::Middle, MouseButtonState::Pressed))
                        }
                        _ if msg == WM_MBUTTONUP => {
                            Some((MouseButton::Middle, MouseButtonState::Released))
                        }
                        _ => None,
                    };
                    if let Some((button, btn_state)) = button_and_state {
                        let _ = state.tx.send(CaptureEvent::Button { button, state: btn_state });
                    }
                }
            }
        }
    }

    // Never swallow the event -- this is an observation-only tap, exactly
    // like the macOS `ListenOnly` CGEventTap and the Wayland driver's
    // non-grabbing pointer watch. The user's own input must always keep
    // working normally on this machine.
    CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam)
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        // WM_SYSKEYDOWN/UP fire instead of the plain WM_KEY* variants when
        // Alt is held (or for a few system keys like F10) -- both must be
        // handled or Alt-chords would silently vanish while captured.
        if msg == WM_KEYDOWN || msg == WM_KEYUP || msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP {
            let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk_code = info.vkCode;

            if let Ok(guard) = shared_cell().lock() {
                if let Some(state) = guard.as_ref() {
                    // Only forward while actually captured (cursor at the
                    // edge) -- otherwise every keystroke typed on this
                    // machine's own desktop at any time would leak to
                    // whichever peer last captured it. (Live-tested
                    // unconditionally first, see mouse button handler's
                    // matching comment above.)
                    if state.entered.load(Ordering::SeqCst) {
                        if let Some(hid_usage) = keycodes::vk_to_hid(vk_code) {
                            let key_state = if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                                KeyState::Pressed
                            } else {
                                KeyState::Released
                            };
                            let _ =
                                state.tx.send(CaptureEvent::Key { hid_usage, state: key_state });
                        }
                    }
                }
            }
        }
    }

    CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam)
}

/// Runs on a dedicated thread. Blocks until `stop_flag` is observed (checked
/// between messages) or the thread is torn down by `UnhookWindowsHookEx`
/// racing a `WM_QUIT`-free peek loop -- both low-level hooks specifically
/// require the installing thread to keep pumping messages to fire.
pub(super) fn run_capture_thread(
    tx: mpsc::UnboundedSender<CaptureEvent>,
    running: std::sync::Arc<AtomicBool>,
    edge: aetherflow_platform::Edge,
) -> Result<()> {
    let layout = VirtualDesktopLayout::build()?;

    *shared_cell().lock().unwrap() = Some(SharedState {
        tx,
        layout,
        entered: AtomicBool::new(false),
        entered_screen_idx: std::sync::atomic::AtomicUsize::new(0),
        center_x: AtomicI32::new(0),
        center_y: AtomicI32::new(0),
        pending_recenter: AtomicBool::new(false),
        edge,
    });

    let mouse_hook =
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) }.map_err(|e| {
            anyhow::anyhow!(
                "SetWindowsHookExW(WH_MOUSE_LL) failed: {e} -- low-level hooks can be \
                 blocked by some antivirus/EDR software or Group Policy; check the caller \
                 has an active desktop session (this cannot run from a headless service)."
            )
        })?;
    let keyboard_hook =
        match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) } {
            Ok(hook) => hook,
            Err(e) => {
                unsafe {
                    let _ = UnhookWindowsHookEx(mouse_hook);
                }
                *shared_cell().lock().unwrap() = None;
                anyhow::bail!("SetWindowsHookExW(WH_KEYBOARD_LL) failed: {e}");
            }
        };

    // Pump messages so both hooks keep firing, polling `running` between
    // messages so `stop()` can end this thread promptly.
    let mut msg = MSG::default();
    while running.load(Ordering::SeqCst) {
        let has_msg = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool();
        if has_msg {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    // Safety net: if the thread is stopping while still "entered" (a
    // Leave never fired, e.g. the caller called stop() mid-drag), make
    // sure the cursor is shown again rather than leaving it permanently
    // hidden -- matches the macOS driver's equivalent safety net.
    if let Ok(guard) = shared_cell().lock() {
        if let Some(state) = guard.as_ref() {
            if state.entered.load(Ordering::SeqCst) {
                unsafe {
                    ShowCursor(BOOL(1));
                }
            }
        }
    }

    unsafe {
        let _ = UnhookWindowsHookEx(keyboard_hook);
        let _ = UnhookWindowsHookEx(mouse_hook);
    }
    *shared_cell().lock().unwrap() = None;
    Ok(())
}
