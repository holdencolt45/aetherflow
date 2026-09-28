//! macOS input driver (Apple Silicon target), built and live-verified via
//! SSH on a real Mac (see TESTING.md for the verification log).
//!
//! Uses raw CoreGraphics (`CGEventPost`/`CGEventCreate*` for injection,
//! `CGEventTapCreate` for capture) and shells out to the system's own
//! `pbcopy`/`pbpaste` for clipboard access -- deliberately avoiding a
//! dependency on an Objective-C bridge crate (objc/cocoa) just to reach
//! `NSPasteboard`, since the command-line tools give the same real system
//! clipboard with zero extra permissions or bindings.
//!
//! Permissions: `CGEventPost` (inject) and `CGEventTapCreate` (capture)
//! both require the *executing binary* to be granted Accessibility
//! permission under System Settings -> Privacy & Security -> Accessibility
//! (Input Monitoring is also required for the event tap on recent macOS).
//! There is no way to grant this non-interactively -- the user has to add
//! the built binary once via the GUI. `MacOSCapture::start()` and
//! `MacOSInjector` calls fail loudly (not silently) when the tap/post
//! doesn't take effect, rather than pretending to work.
//!
//! This crate is also buildable on non-macOS hosts (like the Linux dev
//! machine this workspace's other crates are developed on) so the
//! workspace as a whole stays checkable in CI; `core-graphics` is only
//! pulled in under `cfg(target_os = "macos")` in Cargo.toml.

use aetherflow_platform::{
    CaptureEvent, Clipboard, ClipboardChange, EventStream, InputCapture, InputInject, KeyState,
    MouseButton, MouseButtonState,
};
use anyhow::Result;
use async_trait::async_trait;
use futures::stream;
use tokio::sync::mpsc;
#[cfg(target_os = "macos")]
use tracing::info;
use tracing::warn;

// ============================================================================
// ENTRY GEOMETRY — platform-independent so it is testable off a Mac
// ============================================================================

/// Where the pointer lands when control arrives, and when a push back over
/// that edge hands control back. Coordinates are CoreGraphics global
/// display space (origin top-left of the main display, y down). Host edge
/// codes are the wire's: 0=Right, 1=Left, 2=Top, 3=Bottom on the *host*.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod entry {
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) struct Rect {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    impl Rect {
        fn right(&self) -> f64 {
            self.x + self.w
        }
        fn bottom(&self) -> f64 {
            self.y + self.h
        }
    }

    /// The outermost display on the side facing the host. Host crossed its
    /// right edge, so this machine sits to its right and enters on its
    /// leftmost display. Same choice as the Wayland injector.
    pub(crate) fn entry_display(displays: &[Rect], host_edge: i32) -> Option<Rect> {
        let cmp = |a: f64, b: f64| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
        let it = displays.iter().copied();
        match host_edge {
            1 => it.max_by(|a, b| cmp(a.right(), b.right())),
            2 => it.max_by(|a, b| cmp(a.bottom(), b.bottom())),
            3 => it.min_by(|a, b| cmp(a.y, b.y)),
            _ => it.min_by(|a, b| cmp(a.x, b.x)),
        }
    }

    /// Point just inside the entry edge, `along_bp` (0..=10000) of the way
    /// along it.
    pub(crate) fn entry_point(display: Rect, along_bp: i32, host_edge: i32) -> (f64, f64) {
        const INSET: f64 = 8.0;
        let frac = along_bp.clamp(0, 10_000) as f64 / 10_000.0;
        let along_x = display.x + frac * (display.w - 1.0).max(0.0);
        let along_y = display.y + frac * (display.h - 1.0).max(0.0);
        let (x, y) = match host_edge {
            1 => (display.right() - INSET, along_y),
            2 => (along_x, display.bottom() - INSET),
            3 => (along_x, display.y + INSET),
            _ => (display.x + INSET, along_y),
        };
        (
            x.clamp(display.x + 1.0, (display.right() - 2.0).max(display.x + 1.0)),
            y.clamp(display.y + 1.0, (display.bottom() - 2.0).max(display.y + 1.0)),
        )
    }

    /// Same fraction of the crossed edge should take the same hand
    /// movement. One factor on both axes so a diagonal stays a diagonal.
    pub(crate) fn motion_scale(display: Rect, host_edge: i32, host_w: i32, host_h: i32) -> f64 {
        let (host_span, client_span) = match host_edge {
            2 | 3 => (host_w as f64, display.w),
            _ => (host_h as f64, display.h),
        };
        if host_span <= 0.0 || client_span <= 0.0 {
            1.0
        } else {
            client_span / host_span
        }
    }

    /// Watches for the pointer being pushed back out the edge it came in on.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct EntryTrack {
        pub host_edge: i32,
        /// The display control arrived on.
        pub display: Rect,
        /// Bounding box of every display. Only its outer edge on the
        /// entry side counts, so moving onto another local display is not
        /// a return.
        pub bounds: Rect,
    }

    impl EntryTrack {
        /// `(x, y)` is the unclamped target of a move. Returns how far along
        /// the entry display's edge (0..=10000) it left, if it went back
        /// over the entry side.
        pub(crate) fn returned(&self, x: f64, y: f64) -> Option<i32> {
            let b = self.bounds;
            let over = match self.host_edge {
                1 => x >= b.right(),
                2 => y >= b.bottom(),
                3 => y < b.y,
                _ => x < b.x,
            };
            if !over {
                return None;
            }
            let d = self.display;
            // Inverse of `entry_point`, so a straight push back returns
            // to the host where it left.
            let frac = match self.host_edge {
                2 | 3 => (x - d.x) / (d.w - 1.0).max(1.0),
                _ => (y - d.y) / (d.h - 1.0).max(1.0),
            };
            Some((frac.clamp(0.0, 1.0) * 10_000.0).round() as i32)
        }
    }

    pub(crate) fn bounding_box(displays: &[Rect]) -> Option<Rect> {
        let first = displays.first()?;
        let (mut l, mut t, mut r, mut b) = (first.x, first.y, first.right(), first.bottom());
        for d in &displays[1..] {
            l = l.min(d.x);
            t = t.min(d.y);
            r = r.max(d.right());
            b = b.max(d.bottom());
        }
        Some(Rect { x: l, y: t, w: r - l, h: b - t })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
            Rect { x, y, w, h }
        }

        // Laptop-style Mac: 1512x982 built-in, 2560x1440 external above-right.
        fn two() -> Vec<Rect> {
            vec![r(0.0, 0.0, 1512.0, 982.0), r(1512.0, -458.0, 2560.0, 1440.0)]
        }

        #[test]
        fn host_right_enters_leftmost_display() {
            let d = entry_display(&two(), 0).unwrap();
            assert_eq!(d, two()[0]);
            let (x, y) = entry_point(d, 5_000, 0);
            assert_eq!(x, 8.0);
            assert!((y - 490.5).abs() < 0.01);
        }

        #[test]
        fn host_left_enters_rightmost_display() {
            let d = entry_display(&two(), 1).unwrap();
            assert_eq!(d, two()[1]);
            let (x, y) = entry_point(d, 0, 1);
            assert_eq!(x, 1512.0 + 2560.0 - 8.0);
            assert_eq!(y, -457.0); // clamped 1px inside the top
        }

        #[test]
        fn top_and_bottom_pick_facing_display() {
            // External stacked above the built-in.
            let stacked = vec![r(0.0, 0.0, 1512.0, 982.0), r(0.0, -1440.0, 2560.0, 1440.0)];
            // Host crossed its top: we sit above it and enter on our bottom.
            assert_eq!(entry_display(&stacked, 2).unwrap(), stacked[0]);
            assert_eq!(entry_display(&stacked, 3).unwrap(), stacked[1]);
        }

        #[test]
        fn scale_matches_crossed_edge_length() {
            let d = r(0.0, 0.0, 1512.0, 982.0);
            assert!((motion_scale(d, 0, 3440, 1440) - 982.0 / 1440.0).abs() < 1e-9);
            assert!((motion_scale(d, 2, 3440, 1440) - 1512.0 / 3440.0).abs() < 1e-9);
            assert_eq!(motion_scale(d, 0, 0, 0), 1.0);
        }

        #[test]
        fn return_only_past_outer_entry_edge() {
            let displays = two();
            let t = EntryTrack {
                host_edge: 0,
                display: displays[0],
                bounds: bounding_box(&displays).unwrap(),
            };
            assert_eq!(t.returned(0.0, 100.0), None);
            assert_eq!(t.returned(5000.0, 100.0), None); // far right is not the entry side
            assert_eq!(t.returned(-1.0, 490.5), Some(5_000));
            assert_eq!(t.returned(-3.0, -200.0), Some(0));
        }

        #[test]
        fn return_round_trips_entry_fraction() {
            for edge in 0..4 {
                let displays = two();
                let d = entry_display(&displays, edge).unwrap();
                let (x, y) = entry_point(d, 2_500, edge);
                let t = EntryTrack { host_edge: edge, display: d, bounds: bounding_box(&displays).unwrap() };
                let (ox, oy) = match edge {
                    1 => (t.bounds.x + t.bounds.w, y),
                    2 => (x, t.bounds.y + t.bounds.h),
                    3 => (x, t.bounds.y - 1.0),
                    _ => (t.bounds.x - 1.0, y),
                };
                let along = t.returned(ox, oy).unwrap();
                assert!((along - 2_500).abs() <= 1, "edge {edge}: {along}");
            }
        }
    }
}

// ============================================================================
// INJECTION MODULE
// ============================================================================

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use core_graphics::event::{
        CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, ScrollEventUnit,
    };
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
    use core_graphics::geometry::CGPoint;
    use std::collections::HashSet;

    /// Raw CGEventField IDs not exposed as named constants by the
    /// `core-graphics` crate's `EventField` struct (it only defines one).
    /// Values are from CoreGraphics' `CGEventTypes.h`
    /// (`kCGMouseEventDeltaX`/`Y`, `kCGMouseEventButtonNumber`).
    pub(super) const FIELD_MOUSE_EVENT_DELTA_X: u32 = 4; // kCGMouseEventDeltaX
    pub(super) const FIELD_MOUSE_EVENT_DELTA_Y: u32 = 5; // kCGMouseEventDeltaY
    const FIELD_MOUSE_EVENT_BUTTON_NUMBER: u32 = 6; // kCGMouseEventButtonNumber
    pub(super) const FIELD_KEYBOARD_EVENT_KEYCODE: u32 = 9; // kCGKeyboardEventKeycode
    /// Line deltas. Axis1 is vertical (positive = up). Axis2 is horizontal
    /// (positive = right).
    pub(super) const FIELD_SCROLL_DELTA_AXIS_1: u32 = 11;
    pub(super) const FIELD_SCROLL_DELTA_AXIS_2: u32 = 12;
    /// Pixel deltas. Same axes and signs as the line fields.
    pub(super) const FIELD_SCROLL_POINT_DELTA_AXIS_1: u32 = 96;
    pub(super) const FIELD_SCROLL_POINT_DELTA_AXIS_2: u32 = 97;

    pub(super) fn event_source() -> Result<CGEventSource> {
        CGEventSource::new(CGEventSourceStateID::HIDSystemState)
            .map_err(|_| anyhow::anyhow!("failed to create CGEventSource"))
    }

    /// Queries the real current cursor position via a fresh null event --
    /// `CGEventCreate(NULL)` reports the actual HID cursor location, which
    /// is what we need since CoreGraphics' mouse-move injection API takes
    /// an *absolute* target position, not a delta (unlike Wayland's
    /// relative-pointer protocol).
    pub(super) fn current_mouse_location() -> Result<CGPoint> {
        let source = event_source()?;
        let event = CGEvent::new(source).map_err(|_| anyhow::anyhow!("failed to create CGEvent"))?;
        Ok(event.location())
    }

    /// Every active display's bounds in global coordinates.
    pub(super) fn displays() -> Result<Vec<crate::entry::Rect>> {
        use core_graphics::display::CGDisplay;
        let ids = CGDisplay::active_displays()
            .map_err(|e| anyhow::anyhow!("failed to list displays: CGError {e}"))?;
        Ok(ids
            .into_iter()
            .map(|id| {
                let b = CGDisplay::new(id).bounds();
                crate::entry::Rect { x: b.origin.x, y: b.origin.y, w: b.size.width, h: b.size.height }
            })
            .collect())
    }

    /// Moves the cursor to `target`. `dx`/`dy` fill the relative-motion
    /// fields, matching what a genuine HID mouse-moved event carries --
    /// some apps (games, drawing tools) read these instead of / in
    /// addition to absolute position.
    ///
    /// With a button held this must be a drag event, or apps see a hover
    /// and nothing drags.
    pub(super) fn post_move_to(target: CGPoint, dx: i32, dy: i32, held: Option<MouseButton>) -> Result<()> {
        let source = event_source()?;
        let (event_type, cg_button) = match held {
            None => (CGEventType::MouseMoved, CGMouseButton::Left),
            Some(MouseButton::Left) => (CGEventType::LeftMouseDragged, CGMouseButton::Left),
            Some(MouseButton::Right) => (CGEventType::RightMouseDragged, CGMouseButton::Right),
            Some(_) => (CGEventType::OtherMouseDragged, CGMouseButton::Center),
        };
        let event = CGEvent::new_mouse_event(source, event_type, target, cg_button)
            .map_err(|_| anyhow::anyhow!("failed to create mouse-move CGEvent"))?;
        event.set_integer_value_field(FIELD_MOUSE_EVENT_DELTA_X, dx as i64);
        event.set_integer_value_field(FIELD_MOUSE_EVENT_DELTA_Y, dy as i64);
        event.post(CGEventTapLocation::HID);
        Ok(())
    }

    // A posted Caps Lock key event does not toggle the lock on macOS; the
    // HID system's lock state has to be set directly.
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut std::ffi::c_void) -> u32;
        fn IOServiceOpen(service: u32, owning_task: u32, kind: u32, connect: *mut u32) -> i32;
        fn IOServiceClose(connect: u32) -> i32;
        fn IOObjectRelease(object: u32) -> i32;
        fn IOHIDGetModifierLockState(handle: u32, selector: i32, state: *mut bool) -> i32;
        fn IOHIDSetModifierLockState(handle: u32, selector: i32, state: bool) -> i32;
    }
    extern "C" {
        static mach_task_self_: u32;
    }
    const K_IO_HID_PARAM_CONNECT_TYPE: u32 = 1;
    const K_IO_HID_CAPS_LOCK_STATE: i32 = 1;

    /// Runs `f` with a connection to IOHIDSystem.
    fn with_hid_system<T>(f: impl FnOnce(u32) -> Result<T>) -> Result<T> {
        unsafe {
            // IOServiceGetMatchingService consumes the dictionary.
            let matching = IOServiceMatching(c"IOHIDSystem".as_ptr());
            let service = IOServiceGetMatchingService(0, matching);
            if service == 0 {
                anyhow::bail!("IOHIDSystem service not found");
            }
            let mut connect = 0u32;
            let kr = IOServiceOpen(service, mach_task_self_, K_IO_HID_PARAM_CONNECT_TYPE, &mut connect);
            IOObjectRelease(service);
            if kr != 0 {
                anyhow::bail!("IOServiceOpen(IOHIDSystem) failed: {kr:#x}");
            }
            let result = f(connect);
            IOServiceClose(connect);
            result
        }
    }

    pub(super) fn caps_lock() -> Result<bool> {
        with_hid_system(|connect| {
            let mut on = false;
            let kr = unsafe { IOHIDGetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, &mut on) };
            if kr != 0 {
                anyhow::bail!("IOHIDGetModifierLockState failed: {kr:#x}");
            }
            Ok(on)
        })
    }

    pub(super) fn set_caps_lock(on: bool) -> Result<()> {
        with_hid_system(|connect| {
            let kr = unsafe { IOHIDSetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, on) };
            if kr != 0 {
                anyhow::bail!("IOHIDSetModifierLockState failed: {kr:#x}");
            }
            Ok(())
        })
    }

    fn cg_button_and_types(button: MouseButton) -> (CGMouseButton, CGEventType, CGEventType, Option<i64>) {
        // Returns (CGMouseButton for CGEventCreateMouseEvent, down-type,
        // up-type, explicit button-number field for anything beyond
        // left/right/center since CGMouseButton itself has no "extra"
        // variant -- macOS represents 4th+ buttons purely via the
        // kCGMouseEventButtonNumber integer field on an OtherMouse* event).
        match button {
            MouseButton::Left => (CGMouseButton::Left, CGEventType::LeftMouseDown, CGEventType::LeftMouseUp, None),
            MouseButton::Right => (CGMouseButton::Right, CGEventType::RightMouseDown, CGEventType::RightMouseUp, None),
            MouseButton::Middle => (CGMouseButton::Center, CGEventType::OtherMouseDown, CGEventType::OtherMouseUp, Some(2)),
            MouseButton::Extra(code) => (CGMouseButton::Center, CGEventType::OtherMouseDown, CGEventType::OtherMouseUp, Some(code as i64)),
        }
    }

    pub(super) fn post_mouse_button(button: MouseButton, state: MouseButtonState) -> Result<()> {
        let source = event_source()?;
        let location = current_mouse_location()?;
        let (cg_button, down_type, up_type, button_number) = cg_button_and_types(button);
        let event_type = if matches!(state, MouseButtonState::Pressed) { down_type } else { up_type };

        let event = CGEvent::new_mouse_event(source, event_type, location, cg_button)
            .map_err(|_| anyhow::anyhow!("failed to create mouse-button CGEvent"))?;
        if let Some(n) = button_number {
            event.set_integer_value_field(FIELD_MOUSE_EVENT_BUTTON_NUMBER, n);
        }
        event.post(CGEventTapLocation::HID);
        Ok(())
    }

    pub(super) fn post_scroll(dx: i32, dy: i32) -> Result<()> {
        let source = event_source()?;
        // CGEventCreateScrollWheelEvent2's wheel1 is vertical, wheel2 is
        // horizontal -- matches Apple's documented ordering.
        let event = CGEvent::new_scroll_event(source, ScrollEventUnit::LINE, 2, dy, dx, 0)
            .map_err(|_| anyhow::anyhow!("failed to create scroll CGEvent"))?;
        event.post(CGEventTapLocation::HID);
        Ok(())
    }

    /// Delegates to the canonical HID usage -> macOS virtual keycode table
    /// in `aetherflow_platform::keycodes` (kept there so the inject and
    /// capture directions can never silently drift apart from each other,
    /// and so Wayland/Windows share the exact same HID usage numbering).
    fn hid_usage_to_macos_keycode(hid_usage: u32) -> Option<u16> {
        aetherflow_platform::keycodes::hid_to_macos(hid_usage)
    }

    pub(super) fn post_key(hid_usage: u32, state: KeyState) -> Result<()> {
        let keycode = hid_usage_to_macos_keycode(hid_usage).ok_or_else(|| {
            anyhow::anyhow!(
                "no macOS virtual-keycode mapping for HID usage 0x{hid_usage:02x} -- \
                 only a common subset (letters, digits, whitespace/control, arrows, \
                 modifiers, F1-F12) is mapped so far"
            )
        })?;
        let source = event_source()?;
        let event = CGEvent::new_keyboard_event(source, keycode, matches!(state, KeyState::Pressed))
            .map_err(|_| anyhow::anyhow!("failed to create keyboard CGEvent"))?;
        event.post(CGEventTapLocation::HID);
        Ok(())
    }

    /// HID usage for Caps Lock.
    const HID_CAPS_LOCK: u32 = 0x39;

    /// Everything the injector tracks between commands. CoreGraphics is
    /// stateless per event, so held keys/buttons live here for
    /// `release_all()`, alongside the entry edge being watched for a
    /// return and the motion scale set on entry.
    pub(super) struct Client {
        keys: HashSet<u32>,
        buttons: HashSet<MouseButton>,
        entry: Option<crate::entry::EntryTrack>,
        scale: f64,
        rem_x: f64,
        rem_y: f64,
        return_tx: mpsc::UnboundedSender<i32>,
    }

    impl Client {
        pub(super) fn new(return_tx: mpsc::UnboundedSender<i32>) -> Self {
            Self {
                keys: HashSet::new(),
                buttons: HashSet::new(),
                entry: None,
                scale: 1.0,
                rem_x: 0.0,
                rem_y: 0.0,
                return_tx,
            }
        }

        pub(super) fn handle(&mut self, cmd: &InjectCmd) -> Result<()> {
            match *cmd {
                InjectCmd::MoveRel { dx, dy } => self.move_rel(dx, dy),
                InjectCmd::MouseButton { button, state } => {
                    post_mouse_button(button, state)?;
                    if matches!(state, MouseButtonState::Pressed) {
                        self.buttons.insert(button);
                    } else {
                        self.buttons.remove(&button);
                    }
                    Ok(())
                }
                InjectCmd::Scroll { dx, dy } => post_scroll(dx, dy),
                InjectCmd::Key { hid_usage: HID_CAPS_LOCK, state } => {
                    // The posted key would not change the lock. Hosts that
                    // also send Modifiers follow up with the absolute state.
                    if matches!(state, KeyState::Pressed) {
                        set_caps_lock(!caps_lock()?)?;
                    }
                    Ok(())
                }
                InjectCmd::Key { hid_usage, state } => {
                    post_key(hid_usage, state)?;
                    if matches!(state, KeyState::Pressed) {
                        self.keys.insert(hid_usage);
                    } else {
                        self.keys.remove(&hid_usage);
                    }
                    Ok(())
                }
                InjectCmd::ReleaseAll => {
                    self.entry = None;
                    self.release_held();
                    Ok(())
                }
                InjectCmd::EnterAt { along_bp, host_edge, host_w, host_h } => {
                    self.enter_at(along_bp, host_edge, host_w, host_h)
                }
                InjectCmd::SetCapsLock(on) => {
                    if caps_lock()? != on {
                        set_caps_lock(on)?;
                    }
                    Ok(())
                }
            }
        }

        fn release_held(&mut self) {
            for k in self.keys.drain() {
                let _ = post_key(k, KeyState::Released);
            }
            for b in self.buttons.drain() {
                let _ = post_mouse_button(b, MouseButtonState::Released);
            }
        }

        fn move_rel(&mut self, dx: i32, dy: i32) -> Result<()> {
            let sx = dx as f64 * self.scale + self.rem_x;
            let sy = dy as f64 * self.scale + self.rem_y;
            let (ox, oy) = (sx.trunc(), sy.trunc());
            self.rem_x = sx - ox;
            self.rem_y = sy - oy;
            if ox == 0.0 && oy == 0.0 {
                return Ok(());
            }
            let current = current_mouse_location()?;
            let target = CGPoint::new(current.x + ox, current.y + oy);
            if let Some(along_bp) = self.entry.and_then(|t| t.returned(target.x, target.y)) {
                // Pushed back over the entry edge: hand control back, and
                // release anything held since the host stops sending.
                self.entry = None;
                self.release_held();
                let _ = self.return_tx.send(along_bp);
                info!(along_bp, "pointer pushed back over entry edge, returning control");
                return Ok(());
            }
            post_move_to(target, ox as i32, oy as i32, self.buttons.iter().next().copied())
        }

        fn enter_at(&mut self, along_bp: i32, host_edge: i32, host_w: i32, host_h: i32) -> Result<()> {
            let displays = displays()?;
            let display = crate::entry::entry_display(&displays, host_edge)
                .ok_or_else(|| anyhow::anyhow!("no displays to place the entry cursor on"))?;
            let bounds = crate::entry::bounding_box(&displays).expect("displays is non-empty");
            let (x, y) = crate::entry::entry_point(display, along_bp, host_edge);
            self.scale = crate::entry::motion_scale(display, host_edge, host_w, host_h);
            self.rem_x = 0.0;
            self.rem_y = 0.0;
            self.entry = Some(crate::entry::EntryTrack { host_edge, display, bounds });
            post_move_to(CGPoint::new(x, y), 0, 0, None)?;
            info!(x, y, along_bp, host_edge, host_w, host_h, scale = self.scale, "warped pointer to entry edge");
            Ok(())
        }
    }
}

#[derive(Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum InjectCmd {
    MoveRel { dx: i32, dy: i32 },
    MouseButton { button: MouseButton, state: MouseButtonState },
    Scroll { dx: i32, dy: i32 },
    Key { hid_usage: u32, state: KeyState },
    ReleaseAll,
    EnterAt { along_bp: i32, host_edge: i32, host_w: i32, host_h: i32 },
    SetCapsLock(bool),
}

pub struct MacOSInjector {
    cmd_tx: mpsc::UnboundedSender<InjectCmd>,
    return_rx: std::sync::Mutex<Option<mpsc::UnboundedReceiver<i32>>>,
}

impl MacOSInjector {
    pub fn new() -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<InjectCmd>();
        let (return_tx, return_rx) = mpsc::unbounded_channel::<i32>();

        tokio::spawn(async move {
            #[cfg(target_os = "macos")]
            let mut client = mac::Client::new(return_tx);
            #[cfg(not(target_os = "macos"))]
            drop(return_tx);

            while let Some(cmd) = cmd_rx.recv().await {
                #[cfg(target_os = "macos")]
                if let Err(e) = client.handle(&cmd) {
                    warn!("MacOSInjector: {e}");
                }
                #[cfg(not(target_os = "macos"))]
                {
                    warn!(?cmd, "MacOSInjector: built on a non-macOS host, dropping command");
                }
            }
        });

        Self {
            cmd_tx,
            return_rx: std::sync::Mutex::new(Some(return_rx)),
        }
    }
}

impl Default for MacOSInjector {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl InputInject for MacOSInjector {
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
        self.cmd_tx.send(InjectCmd::Key { hid_usage, state })?;
        Ok(())
    }

    async fn release_all(&self) -> Result<()> {
        self.cmd_tx.send(InjectCmd::ReleaseAll)?;
        Ok(())
    }

    async fn enter_at(&self, along_bp: i32, host_edge: i32, host_w: i32, host_h: i32) -> Result<()> {
        self.cmd_tx.send(InjectCmd::EnterAt { along_bp, host_edge, host_w, host_h })?;
        Ok(())
    }

    fn take_return_events(&self) -> Option<mpsc::UnboundedReceiver<i32>> {
        self.return_rx.lock().unwrap().take()
    }

    /// Caps Lock follows the host. A Mac has no Num Lock: its keypad
    /// always types digits.
    fn set_locked_modifiers(&self, _num_lock: bool, caps_lock: bool) {
        let _ = self.cmd_tx.send(InjectCmd::SetCapsLock(caps_lock));
    }
}

// ============================================================================
// CAPTURE MODULE — Deskflow-style virtual-desktop-layout architecture
// ============================================================================

#[cfg(target_os = "macos")]
mod capture {
    use super::*;
    use core_graphics::display::{CGDisplay, CGMainDisplayID};
    use core_graphics::event::{
        CGEvent, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    };
    use core_graphics::geometry::CGPoint;
    use core_foundation::base::TCFType;
    use core_foundation::mach_port::CFMachPort;
    use core_foundation::runloop::{CFRunLoop, CFRunLoopRunResult};
    use foreign_types_shared::ForeignType;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    // Not wrapped by the `core-graphics` crate -- declared directly against
    // the CoreGraphics framework (already linked transitively via
    // core-graphics). These are what let this driver behave like Deskflow's
    // cursor warping: pin the real cursor at one point and hide it while
    // "captured", instead of letting it sit clamped at the physical screen
    // edge where no further `MouseMoved` events fire at all once macOS stops
    // moving it.
    #[allow(non_snake_case)]
    extern "C" {
        fn CGWarpMouseCursorPosition(newCursorPosition: CGPoint) -> i32;
        fn CGDisplayHideCursor(display: u32) -> i32;
        fn CGDisplayShowCursor(display: u32) -> i32;
        fn CGAssociateMouseAndMouseCursorPosition(connected: bool) -> i32;
        /// Default is 0.25s. A cursor warp then freezes local motion and
        /// snaps when the interval ends. Deskflow sets this so the return
        /// to the primary screen does not hesitate.
        fn CGSetLocalEventsSuppressionInterval(seconds: f64);
        fn dlsym(handle: *mut std::ffi::c_void, symbol: *const i8) -> *mut std::ffi::c_void;
        static kCFBooleanTrue: *const std::ffi::c_void;
        fn CFStringCreateWithCString(
            alloc: *const std::ffi::c_void,
            c_str: *const i8,
            encoding: u32,
        ) -> *const std::ffi::c_void;
        fn CFRelease(cf: *const std::ffi::c_void);
    }

    const RTLD_DEFAULT: *mut std::ffi::c_void = -2isize as *mut std::ffi::c_void;
    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    /// Deskflow does this before CGDisplayHideCursor. A process that is not
    /// the frontmost app (we are a Terminal session) is ignored by the
    /// window server unless this connection property is set, so the cursor
    /// stays visible even though Hide returned.
    fn allow_background_cursor() {
        unsafe {
            let conn_sym = dlsym(RTLD_DEFAULT, b"_CGSDefaultConnection\0".as_ptr() as *const i8);
            let set_sym = dlsym(RTLD_DEFAULT, b"CGSSetConnectionProperty\0".as_ptr() as *const i8);
            if conn_sym.is_null() || set_sym.is_null() {
                warn!("SetsCursorInBackground unavailable (private CGS symbols missing)");
                return;
            }
            let conn_fn: unsafe extern "C" fn() -> i32 = std::mem::transmute(conn_sym);
            let set_fn: unsafe extern "C" fn(
                i32,
                i32,
                *const std::ffi::c_void,
                *const std::ffi::c_void,
            ) -> i32 = std::mem::transmute(set_sym);
            let conn = conn_fn();
            let key = CFStringCreateWithCString(
                std::ptr::null(),
                b"SetsCursorInBackground\0".as_ptr() as *const i8,
                CF_STRING_ENCODING_UTF8,
            );
            if key.is_null() {
                return;
            }
            let rc = set_fn(conn, conn, key, kCFBooleanTrue);
            CFRelease(key);
            if rc != 0 {
                warn!("SetsCursorInBackground failed rc={rc}");
            }
        }
    }

    /// Represents a single display in the virtual desktop layout.
    #[derive(Debug, Clone)]
    struct ScreenGeometry {
        id: u32,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        is_primary: bool,
    }

    /// Virtual desktop layout — all screens arranged in 2D space.
    #[derive(Debug, Clone)]
    struct VirtualDesktopLayout {
        screens: Vec<ScreenGeometry>,
    }

    impl VirtualDesktopLayout {
        /// Builds the virtual desktop layout by querying all connected displays.
        fn build() -> Result<Self> {
            let main_id = unsafe { CGMainDisplayID() };
            if main_id == 0 {
                return Err(anyhow::anyhow!("failed to get main display ID"));
            }

            // Query all active displays using CGGetActiveDisplayList, the standard
            // CoreGraphics API for enumerating all connected/active displays. This
            // is more reliable than CGGetDisplaysWithPoint which queries near a
            // point and may miss monitors or return inconsistent results across
            // macOS versions. (Note: core-graphics 0.24 does not expose
            // CGGetOnlineDisplayList or a named kCGErrorSuccess constant --
            // CGError is a raw OSStatus where 0 means success.)
            let mut display_ids: Vec<u32> = vec![0; 16]; // Max 16 displays
            let mut count: u32 = 0;

            // SAFETY: CGGetActiveDisplayList is a standard CoreGraphics API.
            // We pass a valid buffer and get the actual count back.
            let result = unsafe {
                core_graphics::display::CGGetActiveDisplayList(
                    16, // max displays in buffer
                    display_ids.as_mut_ptr(),
                    &mut count,
                )
            };

            if result != 0 {
                return Err(anyhow::anyhow!("failed to query displays: CGError {}", result));
            }

            let mut screens = Vec::with_capacity(count as usize);
            for i in 0..count {
                let display_id = unsafe { *display_ids.get_unchecked(i as usize) };
                if display_id == 0 {
                    continue;
                }

                let display = CGDisplay::new(display_id);
                let bounds = display.bounds();
                let is_primary = display_id == main_id;

                screens.push(ScreenGeometry {
                    id: display_id,
                    x: bounds.origin.x as i32,
                    y: bounds.origin.y as i32,
                    width: bounds.size.width as u32,
                    height: bounds.size.height as u32,
                    is_primary,
                });
            }

            if screens.is_empty() {
                return Err(anyhow::anyhow!("no displays found"));
            }

            info!(screen_count = screens.len(), "built virtual desktop layout");
            Ok(Self { screens })
        }

        /// Finds which screen contains the given point.
        fn find_screen_at_point(&self, x: i32, y: i32) -> Option<usize> {
            for (idx, screen) in self.screens.iter().enumerate() {
                if x >= screen.x && x < (screen.x + screen.width as i32)
                    && y >= screen.y && y < (screen.y + screen.height as i32)
                {
                    return Some(idx);
                }
            }
            None
        }

        /// Returns the center point of a screen in virtual desktop coordinates.
        fn screen_center(&self, idx: usize) -> Option<CGPoint> {
            let screen = self.screens.get(idx)?;
            Some(CGPoint::new(
                (screen.x + screen.width as i32 / 2) as f64,
                (screen.y + screen.height as i32 / 2) as f64,
            ))
        }

        /// Checks if a point is near any edge of its screen (within margin).
        fn is_near_edge(&self, screen_idx: usize, x: f64, y: f64) -> bool {
            let margin = 5.0; // pixels from edge to trigger capture
            let screen = match self.screens.get(screen_idx) {
                Some(s) => s,
                None => return false,
            };

            let x_min = screen.x as f64 + margin;
            let y_min = screen.y as f64 + margin;
            let x_max = (screen.x + screen.width as i32) as f64 - margin;
            let y_max = (screen.y + screen.height as i32) as f64 - margin;

            x <= x_min || y <= y_min || x >= x_max || y >= y_max
        }

        /// Deskflow's model: every screen edge is either linked to a local
        /// neighbor (crossing it should just be normal OS cursor movement
        /// onto that other monitor -- do nothing here) or it's a release/
        /// capture edge with no neighbor in that direction (crossing it is
        /// the real KVM handoff point to the peer machine). This checks
        /// which case `(x, y)` on `screen_idx` currently is.
        ///
        /// The previous version of this logic had it backwards: it called
        /// `find_target_screen()` and only captured when a LOCAL neighbor
        /// screen existed in that direction (`Some(idx)`), i.e. exactly
        /// the case Deskflow says should be left alone -- meaning on a
        /// single-monitor Mac (or at any genuine desktop boundary) capture
        /// could never engage at all, since there's never a local screen
        /// beyond the true edge.
        fn is_true_outer_edge(&self, screen_idx: usize, x: f64, y: f64) -> bool {
            self.find_target_screen(screen_idx, x, y).is_none()
        }

        /// Which specific direction of `screen_idx` the point `(x, y)` is
        /// pressed against, if any -- independent of whether a local
        /// neighbor exists there. Combined with `is_true_outer_edge()`,
        /// this lets the caller require "crossed the true outer edge AND
        /// it was specifically the edge configured for this peer"
        /// (`aetherflow_platform::Edge`) rather than firing on whichever
        /// true outer edge happens to be crossed first -- without this, a
        /// two-monitor Mac has 6+ true outer edges (top/bottom of each
        /// display, left of the leftmost, right of the rightmost) and
        /// there is no way to say "only my right edge goes to Linux".
        fn edge_direction(&self, screen_idx: usize, x: f64, y: f64) -> Option<aetherflow_platform::Edge> {
            use aetherflow_platform::Edge;
            let margin = 5.0;
            let screen = self.screens.get(screen_idx)?;
            let x_min = screen.x as f64 + margin;
            let y_min = screen.y as f64 + margin;
            let x_max = (screen.x + screen.width as i32) as f64 - margin;
            let y_max = (screen.y + screen.height as i32) as f64 - margin;

            // Checked in this order so a corner press picks one edge
            // deterministically rather than being ambiguous.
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

        /// Finds which adjacent screen the cursor is moving toward.
        fn find_target_screen(&self, current_idx: usize, x: f64, y: f64) -> Option<usize> {
            let current = self.screens.get(current_idx)?;

            for (idx, screen) in self.screens.iter().enumerate() {
                if idx == current_idx {
                    continue;
                }

                // Check if cursor is past the barrier between current and target screen.
                // Simple heuristic: if cursor is beyond the edge of current screen
                // and within the bounds of target screen, it's crossing that barrier.
                let current_right = (current.x + current.width as i32) as f64;
                let current_bottom = (current.y + current.height as i32) as f64;
                let current_left = current.x as f64;
                let current_top = current.y as f64;

                let target_right = (screen.x + screen.width as i32) as f64;
                let target_bottom = (screen.y + screen.height as i32) as f64;
                let target_left = screen.x as f64;
                let target_top = screen.y as f64;

                // Check right barrier (current -> target to the right)
                if x >= current_right && y >= current_top && y < current_bottom
                    && x <= target_right && y >= target_top && y < target_bottom
                {
                    return Some(idx);
                }

                // Check left barrier (current -> target to the left)
                if x <= current_left && y >= current_top && y < current_bottom
                    && x >= target_left && x <= target_right
                    && y >= target_top && y < target_bottom
                {
                    return Some(idx);
                }

                // Check bottom barrier (current -> target below)
                if y >= current_bottom && x >= current_left && x < current_right
                    && y <= target_bottom && x >= target_left && x < target_right
                {
                    return Some(idx);
                }

                // Check top barrier (current -> target above)
                if y <= current_top && x >= current_left && x < current_right
                    && y >= target_top && y <= target_bottom
                    && x >= target_left && x < target_right
                {
                    return Some(idx);
                }
            }

            None
        }
    }

    /// Capture state — tracks whether we're currently in "captured" mode.
    #[derive(Debug)]
    struct CaptureState {
        entered: bool,
        entered_screen_idx: usize, // which local screen we captured from -- for restore_cursor()
        entered_edge: aetherflow_platform::Edge,
        warp_x: f64,  // Warp center X (screen center when entered) -- where the real OS cursor is parked
        warp_y: f64,  // Warp center Y
        // Once entered, the real OS cursor is disassociated and parked at
        // (warp_x, warp_y) -- CGEventCreate(nullptr) would just keep
        // reading that same frozen point forever, so re-polling absolute
        // position while captured can't detect real motion or a Leave.
        // Deskflow's model instead tracks a virtual cursor position driven
        // by the raw per-event deltas (kCGMouseEventDeltaX/Y) while
        // captured: virtual_x/y start at the real crossing point and move
        // exactly as far as the physical mouse moves, so is_near_edge()/
        // is_true_outer_edge() keep working on a position that actually
        // reflects continued motion, and Leave can be detected by the
        // virtual position moving back away from the edge.
        virtual_x: f64,
        virtual_y: f64,
        /// How many post-enter motion events may still be the warp to
        /// center. `CGAssociateMouseAndMouseCursorPosition(false)` does
        /// not reliably suppress that event: the live test entered and
        /// left 5–15ms later because the warp delta was applied to
        /// `virtual_x/y` and looked like a move back onto the screen.
        warp_drops_left: u8,
        /// Ignore a pull-back for a short beat after enter. The warp and
        /// the hand's last pixel of the cross both look like "come back."
        entered_at: Option<std::time::Instant>,
        /// Ignore a recapture for a beat after Leave. The warp from center
        /// back to the edge is a mouse event, and it used to throw the
        /// cursor straight back to Linux.
        left_at: Option<std::time::Instant>,
        /// Expected delta of the warp from center back to the edge.
        /// That event arrives after we reassociate. Letting it through
        /// flings the cursor by half a screen — the return skip.
        restore_echo: Option<(f64, f64)>,
        /// Which modifier keycodes we have told the peer are down.
        /// Bit per physical key so left and right Shift stay independent.
        mod_down: u16,
    }

    impl Default for CaptureState {
        fn default() -> Self {
            Self {
                entered: false,
                entered_screen_idx: 0,
                entered_edge: aetherflow_platform::Edge::Right,
                warp_x: 0.0,
                warp_y: 0.0,
                virtual_x: 0.0,
                virtual_y: 0.0,
                warp_drops_left: 0,
                entered_at: None,
                left_at: None,
                restore_echo: None,
                mod_down: 0,
            }
        }
    }


    /// Polls the current cursor position via a fresh null event.
    /// This gives us ground truth about where the cursor actually is,
    /// regardless of whether an event fired.
    fn poll_cursor_position() -> Result<CGPoint> {
        let source = mac::event_source()?;
        let event = CGEvent::new(source).map_err(|_| anyhow::anyhow!("failed to create CGEvent"))?;
        Ok(event.location())
    }

    /// Warps the cursor to a specific point and hides it.
    fn warp_and_hide_cursor(point: CGPoint, display_ids: &[u32]) -> Result<()> {
        allow_background_cursor();
        unsafe {
            // Hide while the cursor is still associated with the mouse.
            // Deskflow does this order on purpose: hiding after
            // CGAssociateMouseAndMouseCursorPosition(false) is the
            // "cursor randomly stays visible" bug.
            if display_ids.is_empty() {
                let rc = CGDisplayHideCursor(0);
                if rc != 0 {
                    warn!("CGDisplayHideCursor(main) failed rc={rc}");
                }
            }
            for id in display_ids {
                let rc = CGDisplayHideCursor(*id);
                if rc != 0 {
                    warn!("CGDisplayHideCursor({id}) failed rc={rc}");
                }
            }
            CGAssociateMouseAndMouseCursorPosition(false);
            let warp_rc = CGWarpMouseCursorPosition(point);
            if warp_rc != 0 {
                warn!("CGWarpMouseCursorPosition failed rc={warp_rc}");
            }
        }
        Ok(())
    }

    fn disable_warp_suppression() {
        unsafe { CGSetLocalEventsSuppressionInterval(0.0001); }
    }

    /// Puts the cursor back on the crossed edge, then shows it.
    /// Must warp *before* reassociating, or the user is left at the
    /// warp-center from capture entry. Suppression must already be ~0
    /// or the warp freezes the cursor and then snaps it.
    fn restore_cursor(display_ids: &[u32], at: CGPoint) -> Result<()> {
        disable_warp_suppression();
        allow_background_cursor();
        unsafe {
            CGWarpMouseCursorPosition(at);
            if display_ids.is_empty() {
                CGDisplayShowCursor(0);
            }
            for id in display_ids {
                let rc = CGDisplayShowCursor(*id);
                if rc != 0 {
                    warn!("CGDisplayShowCursor({id}) failed rc={rc}");
                }
            }
            CGAssociateMouseAndMouseCursorPosition(true);
        }
        Ok(())
    }

    /// True only for the warp-to-center jump, or a leftover fragment of it
    /// that still points at screen center. A fast hand move is also "huge"
    /// and must be forwarded — dropping it is the hitch at the edge.
    fn is_warp_delta(dx: f64, dy: f64, expected_dx: f64, expected_dy: f64) -> bool {
        let near_expected = (dx - expected_dx).abs() < 80.0 && (dy - expected_dy).abs() < 80.0;
        let toward_center = dx * expected_dx + dy * expected_dy > 0.0;
        let residual = toward_center && (dx.abs() > 40.0 || dy.abs() > 40.0);
        near_expected || residual
    }

    /// Leave only when the hand has come back onto the host by a real
    /// margin. `is_near_edge` is a 5px band: the first pixel of jitter
    /// after a cross satisfies it and snaps the cursor home. Moving
    /// further onto the peer must never release.
    fn pulled_back_onto_host(
        screen: &ScreenGeometry,
        edge: aetherflow_platform::Edge,
        vx: f64,
        vy: f64,
    ) -> bool {
        use aetherflow_platform::Edge;
        const SLOP: f64 = 6.0;
        match edge {
            Edge::Right => vx < (screen.x + screen.width as i32) as f64 - SLOP,
            Edge::Left => vx > screen.x as f64 + SLOP,
            Edge::Top => vy > screen.y as f64 + SLOP,
            Edge::Bottom => vy < (screen.y + screen.height as i32) as f64 - SLOP,
        }
    }

    /// Park the virtual cursor on the outer edge, not inside the 5px
    /// entry band. Leave is `edge - SLOP`, so starting at `edge - 4`
    /// makes a 1px twitch a return.
    fn virtual_origin(screen: &ScreenGeometry, edge: aetherflow_platform::Edge, x: f64, y: f64) -> (f64, f64) {
        use aetherflow_platform::Edge;
        let left = screen.x as f64;
        let top = screen.y as f64;
        let right = left + screen.width as f64;
        let bottom = top + screen.height as f64;
        let along_x = x.clamp(left, (right - 1.0).max(left));
        let along_y = y.clamp(top, (bottom - 1.0).max(top));
        match edge {
            Edge::Right => (right, along_y),
            Edge::Left => (left, along_y),
            Edge::Top => (along_x, top),
            Edge::Bottom => (along_x, bottom),
        }
    }

    /// Motion back onto this computer. For a right-edge cross that is a
    /// leftward delta. Warp-to-center is the same direction.
    fn is_host_ward(edge: aetherflow_platform::Edge, dx: f64, dy: f64) -> bool {
        use aetherflow_platform::Edge;
        match edge {
            Edge::Right => dx < -0.5,
            Edge::Left => dx > 0.5,
            Edge::Top => dy > 0.5,
            Edge::Bottom => dy < -0.5,
        }
    }

    /// Pixel deltas for the wire. Mac vertical positive is up; Wayland
    /// positive is down. A notch wheel often reports a line delta and a
    /// zero point delta — scale that so the peer actually moves.
    fn scroll_wire_delta(event: &CGEvent) -> (i32, i32) {
        let mut vertical = event.get_integer_value_field(mac::FIELD_SCROLL_POINT_DELTA_AXIS_1) as i32;
        let mut horizontal = event.get_integer_value_field(mac::FIELD_SCROLL_POINT_DELTA_AXIS_2) as i32;
        if vertical == 0 && horizontal == 0 {
            vertical = event.get_integer_value_field(mac::FIELD_SCROLL_DELTA_AXIS_1) as i32 * 16;
            horizontal = event.get_integer_value_field(mac::FIELD_SCROLL_DELTA_AXIS_2) as i32 * 16;
        }
        (horizontal, -vertical)
    }

    /// Fraction along the crossed edge, 0..=10000. Left/right edges use Y;
    /// top/bottom edges use X. The client maps this onto its facing edge.
    fn edge_along_bp(screen: &ScreenGeometry, edge: aetherflow_platform::Edge, x: f64, y: f64) -> i32 {
        use aetherflow_platform::Edge;
        let frac = match edge {
            Edge::Left | Edge::Right => {
                let h = (screen.height as f64).max(1.0);
                ((y - screen.y as f64) / h).clamp(0.0, 1.0)
            }
            Edge::Top | Edge::Bottom => {
                let w = (screen.width as f64).max(1.0);
                ((x - screen.x as f64) / w).clamp(0.0, 1.0)
            }
        };
        (frac * 10_000.0).round() as i32
    }

    fn host_edge_code(edge: aetherflow_platform::Edge) -> i32 {
        use aetherflow_platform::Edge;
        match edge {
            Edge::Right => 0,
            Edge::Left => 1,
            Edge::Top => 2,
            Edge::Bottom => 3,
        }
    }

    /// Where the cursor should reappear on Leave: just inside the edge
    /// that was crossed, at the along-edge point where the hand crossed.
    /// Landing on `vx`/`vy` is the skip — the one delta that crossed back
    /// has already jumped hundreds of pixels into the screen.
    fn reentry_point(
        screen: &ScreenGeometry,
        edge: aetherflow_platform::Edge,
        vx: f64,
        vy: f64,
        dx: f64,
        dy: f64,
    ) -> CGPoint {
        use aetherflow_platform::Edge;
        let inset = 2.0;
        let left = screen.x as f64;
        let top = screen.y as f64;
        let right = left + screen.width as f64;
        let bottom = top + screen.height as f64;
        let prev_x = vx - dx;
        let prev_y = vy - dy;
        let (along_x, along_y) = match edge {
            Edge::Right => {
                let boundary = right - 1.0;
                let t = if dx.abs() > 0.5 {
                    ((boundary - prev_x) / dx).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                (boundary, prev_y + dy * t)
            }
            Edge::Left => {
                let boundary = left + 1.0;
                let t = if dx.abs() > 0.5 {
                    ((boundary - prev_x) / dx).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                (boundary, prev_y + dy * t)
            }
            Edge::Top => {
                let boundary = top + 1.0;
                let t = if dy.abs() > 0.5 {
                    ((boundary - prev_y) / dy).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                (prev_x + dx * t, boundary)
            }
            Edge::Bottom => {
                let boundary = bottom - 1.0;
                let t = if dy.abs() > 0.5 {
                    ((boundary - prev_y) / dy).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                (prev_x + dx * t, boundary)
            }
        };
        match edge {
            Edge::Right => CGPoint::new(right - inset, along_y.clamp(top + inset, bottom - inset)),
            Edge::Left => CGPoint::new(left + inset, along_y.clamp(top + inset, bottom - inset)),
            Edge::Top => CGPoint::new(along_x.clamp(left + inset, right - inset), top + inset),
            Edge::Bottom => {
                CGPoint::new(along_x.clamp(left + inset, right - inset), bottom - inset)
            }
        }
    }

    const CAPS_LOCK_KEYCODE: u16 = 0x39;
    const FLAG_ALPHA_SHIFT: u64 = 0x0001_0000; // kCGEventFlagMaskAlphaShift

    /// A Mac keypad always types digits, so Num Lock is reported on.
    fn locked_modifiers(flags: u64) -> CaptureEvent {
        CaptureEvent::Modifiers { num_lock: true, caps_lock: flags & FLAG_ALPHA_SHIFT != 0 }
    }

    /// Hands control back to this Mac: cursor to `back`, shown and
    /// reassociated, and the session told.
    fn leave_capture(
        cap_state: &mut CaptureState,
        layout: &VirtualDesktopLayout,
        back: CGPoint,
        tx: &mpsc::UnboundedSender<CaptureEvent>,
    ) {
        let display_ids: Vec<u32> = layout.screens.iter().map(|s| s.id).collect();
        // Warp delta the next event will report. Swallow it or the cursor
        // flings from the edge by half a screen.
        cap_state.restore_echo = Some((back.x - cap_state.warp_x, back.y - cap_state.warp_y));
        if let Err(e) = restore_cursor(&display_ids, back) {
            warn!("failed to restore cursor: {}", e);
        }
        cap_state.entered = false;
        cap_state.warp_x = 0.0;
        cap_state.warp_y = 0.0;
        cap_state.warp_drops_left = 0;
        cap_state.entered_at = None;
        cap_state.left_at = Some(std::time::Instant::now());
        cap_state.mod_down = 0;
        let _ = tx.send(CaptureEvent::Leave);
    }

    /// What `MacOSCapture::release` needs from the running tap thread.
    pub(super) struct Shared {
        state: Arc<Mutex<CaptureState>>,
        layout: VirtualDesktopLayout,
        tx: mpsc::UnboundedSender<CaptureEvent>,
    }

    impl Shared {
        /// The peer pushed its pointer back over the entry edge. Its
        /// pointer stops at its far edge, but this side's virtual cursor
        /// does not, so waiting for a local pull-back could take a long
        /// drag. Come back now, `along_bp` along the crossed edge.
        pub(super) fn release(&self, along_bp: i32) {
            use aetherflow_platform::Edge;
            let mut cap_state = self.state.lock().unwrap();
            if !cap_state.entered {
                return;
            }
            let screen = &self.layout.screens[cap_state.entered_screen_idx];
            let frac = along_bp.clamp(0, 10_000) as f64 / 10_000.0;
            let along_x = screen.x as f64 + frac * (screen.width as f64 - 1.0);
            let along_y = screen.y as f64 + frac * (screen.height as f64 - 1.0);
            let (vx, vy) = match cap_state.entered_edge {
                Edge::Right | Edge::Left => (0.0, along_y),
                Edge::Top | Edge::Bottom => (along_x, 0.0),
            };
            // reentry_point with no motion only reads the along-edge axis.
            let back = reentry_point(screen, cap_state.entered_edge, vx, vy, 0.0, 0.0);
            leave_capture(&mut cap_state, &self.layout, back, &self.tx);
            info!(x = back.x, y = back.y, along_bp, "peer returned control");
        }
    }

    /// Left Shift, Right Shift, Control, Option, Command. `bit` is our
    /// tracking bit; `flag` is the CGEvent flag those keys share.
    fn modifier_info(keycode: u16) -> Option<(u32, u64, u16)> {
        match keycode {
            0x38 => Some((0xE1, 0x0002_0000, 1 << 0)), // left shift
            0x3C => Some((0xE5, 0x0002_0000, 1 << 1)), // right shift
            0x3B => Some((0xE0, 0x0004_0000, 1 << 2)), // left control
            0x3E => Some((0xE4, 0x0004_0000, 1 << 3)), // right control
            0x3A => Some((0xE2, 0x0008_0000, 1 << 4)), // left option
            0x3D => Some((0xE6, 0x0008_0000, 1 << 5)), // right option
            0x37 => Some((0xE3, 0x0010_0000, 1 << 6)), // left command
            0x36 => Some((0xE7, 0x0010_0000, 1 << 7)), // right command
            _ => None,
        }
    }

    /// core-graphics 0.24's `CGEventTap` callback treats `None` as
    /// "pass the original event through". Returning NULL from our own
    /// `CGEventTapCreate` callback is the only way to swallow a key so it
    /// does not also type on this machine while captured.
    struct TapCb {
        cb: Box<dyn Fn(CGEventType, &CGEvent) -> bool>,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventTapCreate(
            tap: CGEventTapLocation,
            place: CGEventTapPlacement,
            options: CGEventTapOptions,
            events_of_interest: u64,
            callback: unsafe extern "C" fn(
                proxy: *const std::ffi::c_void,
                etype: CGEventType,
                event: *mut std::ffi::c_void,
                user_info: *mut std::ffi::c_void,
            ) -> *mut std::ffi::c_void,
            user_info: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
        fn CGEventTapEnable(tap: *mut std::ffi::c_void, enable: bool);
        fn CGEventTapIsEnabled(tap: *mut std::ffi::c_void) -> bool;
    }

    unsafe extern "C" fn swallowing_tap_callback(
        _proxy: *const std::ffi::c_void,
        etype: CGEventType,
        event_ref: *mut std::ffi::c_void,
        user_info: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void {
        if event_ref.is_null() || user_info.is_null() {
            return event_ref;
        }
        let user = unsafe { &*(user_info as *const TapCb) };
        let event = std::mem::ManuallyDrop::new(unsafe {
            CGEvent::from_ptr(event_ref as *mut _)
        });
        if (user.cb)(etype, &event) {
            std::ptr::null_mut()
        } else {
            event_ref
        }
    }

    /// The main capture thread — runs the event tap and forwards events.
    pub(super) fn run_capture_thread(
        tx: mpsc::UnboundedSender<CaptureEvent>,
        running: Arc<AtomicBool>,
        edge: aetherflow_platform::Edge,
        shared: Arc<Mutex<Option<Shared>>>,
    ) -> Result<()> {
        // Build virtual desktop layout from all displays.
        let layout = VirtualDesktopLayout::build()?;
        // A warp otherwise freezes the cursor for 250ms and then snaps.
        // Set this before the first return, not only inside restore.
        disable_warp_suppression();

        // Capture state — shared between the callback and the main loop.
        let state = Arc::new(std::sync::Mutex::new(CaptureState::default()));
        let state_for_cb = state.clone();
        *shared.lock().unwrap() = Some(Shared {
            state: state.clone(),
            layout: layout.clone(),
            tx: tx.clone(),
        });

        // Create the event tap with full mask (all events).
        let tx_for_cb = tx.clone();
        let layout_for_cb = layout.clone();

        let events = [
            CGEventType::MouseMoved,
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGEventType::RightMouseDown,
            CGEventType::RightMouseUp,
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
            CGEventType::LeftMouseDragged,
            CGEventType::RightMouseDragged,
            CGEventType::OtherMouseDragged,
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::FlagsChanged,
            CGEventType::ScrollWheel,
        ];
        let event_mask: u64 = events
            .iter()
            .fold(0u64, |mask, etype| mask | (1u64 << (*etype as u64)));
        // true = swallow (return NULL). false = pass the original event through.
        let tap_cb = Box::new(TapCb {
            cb: Box::new(move |etype, event| {
                // Get current capture state.
                let mut cap_state = state_for_cb.lock().unwrap();

                // Poll cursor position for ground truth.
                let loc = match poll_cursor_position() {
                    Ok(pos) => pos,
                    Err(_) => return false, // Can't poll — pass through.
                };

                // Find which screen the cursor is currently on.
                let current_screen_idx = match layout_for_cb.find_screen_at_point(loc.x as i32, loc.y as i32) {
                    Some(idx) => idx,
                    None => return false, // Cursor off-screen — pass through.
                };

                let was_entered = cap_state.entered;

                // Shift, Control, Option, and Command arrive as FlagsChanged,
                // not KeyDown. Without this, Shift+/ is just `/` on Linux.
                if matches!(etype, CGEventType::FlagsChanged) {
                    if cap_state.entered {
                        let mac_keycode = event
                            .get_integer_value_field(super::mac::FIELD_KEYBOARD_EVENT_KEYCODE)
                            as u16;
                        let flags = event.get_flags().bits();
                        if mac_keycode == CAPS_LOCK_KEYCODE {
                            // Caps Lock is a lock, not a held key. Send the
                            // state it landed in, not a press.
                            let _ = tx_for_cb.send(locked_modifiers(flags));
                        } else if let Some((hid, flag, bit)) = modifier_info(mac_keycode) {
                            // `==` binds tighter than `&`. Without the
                            // parentheses this is `mod_down & false`, so
                            // every modifier was sent as a release.
                            let flag_down = (flags & flag) != 0;
                            if !flag_down {
                                // Left and right share one flag. When it
                                // clears, both physical keys are up.
                                for (other_hid, other_flag, other_bit) in [
                                    (0xE1u32, 0x0002_0000u64, 1u16 << 0),
                                    (0xE5, 0x0002_0000, 1 << 1),
                                    (0xE0, 0x0004_0000, 1 << 2),
                                    (0xE4, 0x0004_0000, 1 << 3),
                                    (0xE2, 0x0008_0000, 1 << 4),
                                    (0xE6, 0x0008_0000, 1 << 5),
                                    (0xE3, 0x0010_0000, 1 << 6),
                                    (0xE7, 0x0010_0000, 1 << 7),
                                ] {
                                    if other_flag == flag && (cap_state.mod_down & other_bit) != 0 {
                                        cap_state.mod_down &= !other_bit;
                                        let _ = tx_for_cb.send(CaptureEvent::Key {
                                            hid_usage: other_hid,
                                            state: KeyState::Released,
                                        });
                                        info!(keycode = mac_keycode, hid = other_hid, down = false, "modifier");
                                    }
                                }
                            } else if (cap_state.mod_down & bit) == 0 {
                                cap_state.mod_down |= bit;
                                let _ = tx_for_cb.send(CaptureEvent::Key {
                                    hid_usage: hid,
                                    state: KeyState::Pressed,
                                });
                                info!(keycode = mac_keycode, hid, down = true, "modifier");
                            }
                        } else {
                            info!(keycode = mac_keycode, flags, "flags changed, unmapped");
                        }
                    }
                    return cap_state.entered;
                }

                // Handle keyboard events — only forward if captured.
                if matches!(etype, CGEventType::KeyDown | CGEventType::KeyUp) {
                    if cap_state.entered {
                        let mac_keycode = event
                            .get_integer_value_field(super::mac::FIELD_KEYBOARD_EVENT_KEYCODE)
                            as u16;
                        if let Some(hid_usage) =
                            aetherflow_platform::keycodes::macos_to_hid(mac_keycode)
                        {
                            let key_state = if matches!(etype, CGEventType::KeyDown) {
                                KeyState::Pressed
                            } else {
                                KeyState::Released
                            };
                            let _ = tx_for_cb.send(CaptureEvent::Key { hid_usage, state: key_state });
                        } else if matches!(etype, CGEventType::KeyDown) {
                            info!(keycode = mac_keycode, "key unmapped, dropped");
                        }
                    }
                    return cap_state.entered;
                }

                // Handle mouse button events — only forward if captured.
                if matches!(
                    etype,
                    CGEventType::LeftMouseDown
                        | CGEventType::LeftMouseUp
                        | CGEventType::RightMouseDown
                        | CGEventType::RightMouseUp
                        | CGEventType::OtherMouseDown
                        | CGEventType::OtherMouseUp
                ) {
                    if cap_state.entered {
                        let button = match etype {
                            CGEventType::LeftMouseDown | CGEventType::LeftMouseUp => MouseButton::Left,
                            CGEventType::RightMouseDown | CGEventType::RightMouseUp => MouseButton::Right,
                            _ => MouseButton::Middle,
                        };
                        let button_state = if matches!(
                            etype,
                            CGEventType::LeftMouseDown
                                | CGEventType::RightMouseDown
                                | CGEventType::OtherMouseDown
                        ) {
                            MouseButtonState::Pressed
                        } else {
                            MouseButtonState::Released
                        };
                        let _ = tx_for_cb.send(CaptureEvent::Button { button, state: button_state });
                    }
                    return cap_state.entered;
                }

                // The wheel is not a mouse-move. If it is left out of the
                // tap, the Mac window under the parked cursor keeps
                // scrolling while the peer also moves. Swallow it only
                // while captured, and forward pixel deltas.
                if matches!(etype, CGEventType::ScrollWheel) {
                    if !cap_state.entered {
                        return false;
                    }
                    let (dx, dy) = scroll_wire_delta(&event);
                    if dx != 0 || dy != 0 {
                        let _ = tx_for_cb.send(CaptureEvent::Scroll { dx, dy });
                    }
                    return true;
                }

                // Handle mouse motion events — the core of capture logic.
                if matches!(etype, CGEventType::MouseMoved | CGEventType::LeftMouseDragged | CGEventType::RightMouseDragged | CGEventType::OtherMouseDragged) {
                    if !was_entered {
                        // The warp from center back to the edge arrives as a
                        // normal move after we reassociate. Same direction as
                        // that warp, and huge. The hand coming home moves the
                        // other way — do not swallow that.
                        if let Some((ex, ey)) = cap_state.restore_echo {
                            let edx = event.get_integer_value_field(mac::FIELD_MOUSE_EVENT_DELTA_X) as f64;
                            let edy = event.get_integer_value_field(mac::FIELD_MOUSE_EVENT_DELTA_Y) as f64;
                            let near = (edx - ex).abs() < 160.0 && (edy - ey).abs() < 160.0;
                            let same_way = edx * ex + edy * ey > 0.0
                                && (edx.abs() > 400.0 || edy.abs() > 400.0);
                            if near || same_way {
                                cap_state.restore_echo = None;
                                info!(dx = edx, dy = edy, "dropped restore warp echo");
                                return true;
                            }
                            if cap_state
                                .left_at
                                .map(|t| t.elapsed() > std::time::Duration::from_millis(80))
                                .unwrap_or(true)
                            {
                                cap_state.restore_echo = None;
                            }
                        }
                        // Not captured: use the real (ground-truth) cursor
                        // position, which is meaningful here since the
                        // cursor is still normally associated with mouse
                        // input. Capture triggers only at a TRUE outer
                        // edge -- one with no local neighbor screen in
                        // that direction (Deskflow's model: edges with a
                        // local neighbor are just normal OS cursor
                        // movement onto that monitor, left alone here).
                        let near_edge = layout_for_cb.is_near_edge(current_screen_idx, loc.x, loc.y);
                        let crossed_configured_edge = layout_for_cb
                            .edge_direction(current_screen_idx, loc.x, loc.y)
                            == Some(edge);
                        let cooling_down = cap_state
                            .left_at
                            .map(|t| t.elapsed() < std::time::Duration::from_millis(120))
                            .unwrap_or(false);
                        if !cooling_down
                            && near_edge
                            && crossed_configured_edge
                            && layout_for_cb.is_true_outer_edge(current_screen_idx, loc.x, loc.y)
                        {
                            let display_ids: Vec<u32> =
                                layout_for_cb.screens.iter().map(|s| s.id).collect();
                            // Park the real OS cursor at the crossing
                            // point's own screen center (not a "target
                            // screen" -- there is no local one here, the
                            // peer machine isn't part of this layout at
                            // all) and hide it so it stops visibly
                            // wandering while every further movement is
                            // forwarded to the peer instead.
                            let center = layout_for_cb
                                .screen_center(current_screen_idx)
                                .unwrap_or(CGPoint::new(loc.x, loc.y));

                            if let Err(e) = warp_and_hide_cursor(center, &display_ids) {
                                warn!("failed to warp cursor: {}", e);
                                return true;
                            }

                            cap_state.entered = true;
                            cap_state.entered_screen_idx = current_screen_idx;
                            cap_state.entered_edge = edge;
                            cap_state.warp_x = center.x;
                            cap_state.warp_y = center.y;
                            // Start on the outer edge, not inside the 5px
                            // entry band. Leave is `edge - SLOP`. Entering
                            // at `edge - 4` means a 1px twitch after grace
                            // is already a return.
                            let (ox, oy) = virtual_origin(
                                &layout_for_cb.screens[current_screen_idx],
                                edge,
                                loc.x,
                                loc.y,
                            );
                            cap_state.virtual_x = ox;
                            cap_state.virtual_y = oy;
                            cap_state.warp_drops_left = 3;
                            cap_state.entered_at = Some(std::time::Instant::now());
                            // A Shift already held when the cursor crossed
                            // never generated a FlagsChanged we could see.
                            let flags = event.get_flags().bits();
                            for (hid, flag, bit) in [
                                (0xE1u32, 0x0002_0000u64, 1u16 << 0),
                                (0xE0, 0x0004_0000, 1 << 2),
                                (0xE2, 0x0008_0000, 1 << 4),
                                (0xE3, 0x0010_0000, 1 << 6),
                            ] {
                                if (flags & flag) != 0 && (cap_state.mod_down & bit) == 0 {
                                    cap_state.mod_down |= bit;
                                    let _ = tx_for_cb.send(CaptureEvent::Key {
                                        hid_usage: hid,
                                        state: KeyState::Pressed,
                                    });
                                }
                            }

                            let along = edge_along_bp(
                                &layout_for_cb.screens[current_screen_idx],
                                edge,
                                loc.x,
                                loc.y,
                            );
                            let screen = &layout_for_cb.screens[current_screen_idx];
                            let _ = tx_for_cb.send(CaptureEvent::Enter {
                                x: along,
                                y: host_edge_code(edge),
                                host_w: screen.width as i32,
                                host_h: screen.height as i32,
                            });
                            let _ = tx_for_cb.send(locked_modifiers(flags));
                            info!(screen = current_screen_idx, along, "entered capture mode (true outer edge)");
                        }
                        return cap_state.entered;
                    }

                    // Captured: the real OS cursor is disassociated and
                    // parked at (warp_x, warp_y) -- re-polling absolute
                    // position via CGEventCreate(nullptr) would just keep
                    // reading that same frozen point, so track a virtual
                    // cursor position driven by this event's own raw delta
                    // fields instead (see CaptureState::virtual_x/y doc).
                    let dx = event.get_integer_value_field(mac::FIELD_MOUSE_EVENT_DELTA_X) as f64;
                    let dy = event.get_integer_value_field(mac::FIELD_MOUSE_EVENT_DELTA_Y) as f64;

                    if cap_state.warp_drops_left > 0 {
                        let expected_dx = cap_state.warp_x - cap_state.virtual_x;
                        let expected_dy = cap_state.warp_y - cap_state.virtual_y;
                        if is_warp_delta(dx, dy, expected_dx, expected_dy) {
                            cap_state.warp_drops_left -= 1;
                            info!(
                                dx,
                                dy,
                                left = cap_state.warp_drops_left,
                                "dropped warp-induced motion"
                            );
                            return true;
                        }
                        cap_state.warp_drops_left = 0;
                    }

                    // Warp echo and edge jitter point back onto the host.
                    // Counting them during grace moves the virtual cursor
                    // inside the leave margin, so the first event after
                    // grace snaps the pointer home on a 1px twitch.
                    let grace = cap_state
                        .entered_at
                        .map(|t| t.elapsed() < std::time::Duration::from_millis(180))
                        .unwrap_or(false);
                    if grace && is_host_ward(cap_state.entered_edge, dx, dy) {
                        return true;
                    }

                    cap_state.virtual_x += dx;
                    cap_state.virtual_y += dy;

                    let entered_idx = cap_state.entered_screen_idx;
                    let screen = &layout_for_cb.screens[entered_idx];
                    let pulled_back = pulled_back_onto_host(
                        screen,
                        cap_state.entered_edge,
                        cap_state.virtual_x,
                        cap_state.virtual_y,
                    );

                    if pulled_back && !grace {
                        // Virtual cursor drifted back away from the edge --
                        // treat as the user pulling back onto their own
                        // desktop and release capture. Warp back to that
                        // virtual point first so the cursor does not stay
                        // parked at screen center.
                        let screen = &layout_for_cb.screens[entered_idx];
                        let back = reentry_point(
                            screen,
                            cap_state.entered_edge,
                            cap_state.virtual_x,
                            cap_state.virtual_y,
                            dx,
                            dy,
                        );
                        leave_capture(&mut cap_state, &layout_for_cb, back, &tx_for_cb);
                        info!(x = back.x, y = back.y, dx, dy, "left capture mode");
                        return true;
                    }

                    if dx != 0.0 || dy != 0.0 {
                        let _ = tx_for_cb.send(CaptureEvent::Motion { dx, dy });
                    }

                    return true;
                }

                false
            }),
        });

        let tap_ref = unsafe {
            CGEventTapCreate(
                CGEventTapLocation::HID,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                event_mask,
                swallowing_tap_callback,
                &*tap_cb as *const TapCb as *mut std::ffi::c_void,
            )
        };
        if tap_ref.is_null() {
            anyhow::bail!(
                "CGEventTapCreate failed -- this almost always means the running binary \
                 hasn't been granted Accessibility + Input Monitoring permission yet \
                 (System Settings -> Privacy & Security). Add the built `aetherflow` \
                 binary there and try again."
            );
        }
        let tap_port = unsafe { CFMachPort::wrap_under_create_rule(tap_ref as *mut _) };

        // Add the tap to the current run loop.
        let run_loop = CFRunLoop::get_current();
        unsafe {
            run_loop.add_source(
                &tap_port.create_runloop_source(0).unwrap(),
                core_foundation::runloop::kCFRunLoopDefaultMode,
            );
        }

        // Run the event loop until the running flag is cleared.
        while running.load(Ordering::SeqCst) {
            // Copy, secure input, or a slow callback disables the tap and
            // macOS does not turn it back on. Without this, edge crossing
            // dies after a clipboard copy and stays dead.
            if unsafe { !CGEventTapIsEnabled(tap_ref) } {
                warn!("event tap was disabled, re-enabling");
                unsafe { CGEventTapEnable(tap_ref, true) };
            }
            let result = CFRunLoop::run_in_mode(
                unsafe { core_foundation::runloop::kCFRunLoopDefaultMode },
                std::time::Duration::from_millis(200),
                false,
            );
            if result == CFRunLoopRunResult::Stopped {
                break;
            }
        }

        // Safety net: if the thread is stopping while still "entered" (a
        // Leave never fired, e.g. the caller called stop() or the
        // connection dropped mid-drag), make sure the real cursor is
        // restored rather than leaving it permanently hidden/disconnected.
        let cap_state = state.lock().unwrap();
        if cap_state.entered {
            // Restore on the actual screen we captured from, not a
            // hardcoded guess -- entered_screen_idx is always valid here
            // since it's only ever set alongside entered = true.
            let screen = &layout.screens[cap_state.entered_screen_idx];
            let display_ids: Vec<u32> = layout.screens.iter().map(|s| s.id).collect();
            let back = reentry_point(
                screen,
                cap_state.entered_edge,
                cap_state.virtual_x,
                cap_state.virtual_y,
                0.0,
                0.0,
            );
            let _ = restore_cursor(&display_ids, back);
        }
        drop(cap_state);
        *shared.lock().unwrap() = None;

        Ok(())
    }
}

pub struct MacOSCapture {
    #[cfg(target_os = "macos")]
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(target_os = "macos")]
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(target_os = "macos")]
    rx_holder: std::sync::Mutex<Option<mpsc::UnboundedReceiver<CaptureEvent>>>,
    #[cfg(target_os = "macos")]
    tx: mpsc::UnboundedSender<CaptureEvent>,
    /// Set while the tap thread runs, for `release`.
    #[cfg(target_os = "macos")]
    shared: std::sync::Arc<std::sync::Mutex<Option<capture::Shared>>>,
    // Which single edge hands off to the peer -- see Edge doc comment in
    // aetherflow-platform: "true outer edge" alone is ambiguous whenever
    // there's more than one (every desktop has at least 4).
    edge: aetherflow_platform::Edge,
}

impl MacOSCapture {
    pub fn new() -> Self {
        Self::with_edge(aetherflow_platform::Edge::default())
    }

    pub fn with_edge(edge: aetherflow_platform::Edge) -> Self {
        #[cfg(target_os = "macos")]
        {
            let (tx, rx) = mpsc::unbounded_channel();
            Self {
                running: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                thread: std::sync::Mutex::new(None),
                rx_holder: std::sync::Mutex::new(Some(rx)),
                tx,
                shared: Default::default(),
                edge,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self { edge }
        }
    }
}

impl Default for MacOSCapture {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl InputCapture for MacOSCapture {
    async fn start(&self) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            use std::sync::atomic::Ordering;
            if self.running.swap(true, Ordering::SeqCst) {
                return Ok(()); // already running
            }
            let running = self.running.clone();
            let tx = self.tx.clone();
            let edge = self.edge;
            let shared = self.shared.clone();
            let handle = std::thread::spawn(move || {
                if let Err(e) = capture::run_capture_thread(tx, running.clone(), edge, shared) {
                    warn!("MacOSCapture thread ended: {e}");
                }
                running.store(false, Ordering::SeqCst);
            });
            *self.thread.lock().unwrap() = Some(handle);
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            warn!("MacOSCapture::start called on a non-macOS host -- no-op");
            Ok(())
        }
    }

    async fn stop(&self) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            use std::sync::atomic::Ordering;
            self.running.store(false, Ordering::SeqCst);
            if let Some(handle) = self.thread.lock().unwrap().take() {
                let _ = handle.join();
            }
        }
        Ok(())
    }

    fn event_stream(&self) -> EventStream<CaptureEvent> {
        #[cfg(target_os = "macos")]
        {
            if let Some(rx) = self.rx_holder.lock().unwrap().take() {
                return Box::pin(tokio_stream::wrappers::UnboundedReceiverStream::new(rx));
            }
        }
        Box::pin(stream::empty())
    }

    async fn release(&self, along_bp: i32) -> Result<()> {
        #[cfg(target_os = "macos")]
        if let Some(shared) = self.shared.lock().unwrap().as_ref() {
            shared.release(along_bp);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = along_bp;
        Ok(())
    }
}

pub struct MacOSClipboard;

impl MacOSClipboard {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MacOSClipboard {
    fn default() -> Self {
        Self::new()
    }
}

/// `pbpaste` cannot see an image. The compiled helper next to the build
/// talks to NSPasteboard and reports `image/png` when a picture is there.
#[cfg(target_os = "macos")]
fn clipboard_tool() -> Option<std::path::PathBuf> {
    if let Ok(path) = std::env::var("AETHERFLOW_CLIPBOARD_TOOL") {
        let p = std::path::PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("../clipboard-tool");
            if sibling.is_file() {
                return Some(sibling);
            }
            let beside = dir.join("clipboard-tool");
            if beside.is_file() {
                return Some(beside);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn pasteboard_info() -> Option<(i64, String)> {
    let tool = clipboard_tool()?;
    let output = std::process::Command::new(tool).arg("info").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let mut parts = line.split_whitespace();
    let count = parts.next()?.parse().ok()?;
    let mime = parts.next().unwrap_or("").to_string();
    Some((count, mime))
}

#[cfg(target_os = "macos")]
fn pasteboard_read(mime: &str) -> Result<Vec<u8>> {
    if let Some(tool) = clipboard_tool() {
        let output = std::process::Command::new(tool).args(["read", mime]).output()?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        anyhow::bail!("clipboard-tool read {mime} failed: {:?}", output.status);
    }
    if mime.starts_with("image/") {
        anyhow::bail!("image clipboard needs clipboard-tool; {mime} is not available via pbpaste");
    }
    pbpaste()
}

#[cfg(target_os = "macos")]
fn pasteboard_write(mime: &str, data: &[u8]) -> Result<()> {
    use std::io::Write;
    if let Some(tool) = clipboard_tool() {
        let mut child = std::process::Command::new(tool)
            .args(["write", mime])
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(data)?;
        let status = child.wait()?;
        if !status.success() {
            anyhow::bail!("clipboard-tool write {mime} exited with {status:?}");
        }
        return Ok(());
    }
    if mime.starts_with("image/") {
        anyhow::bail!("image clipboard needs clipboard-tool; cannot write {mime} via pbcopy");
    }
    pbcopy(data)
}

/// Reads the current clipboard text via the system `pbpaste` CLI tool.
/// Images go through `clipboard-tool` (NSPasteboard). `pbpaste` never
/// returns a picture, which is why an image copy used to stay on the Mac.
#[cfg(target_os = "macos")]
fn pbpaste() -> Result<Vec<u8>> {
    let output = std::process::Command::new("/usr/bin/pbpaste").output()?;
    if !output.status.success() {
        anyhow::bail!("pbpaste exited with {:?}", output.status);
    }
    Ok(output.stdout)
}

#[cfg(target_os = "macos")]
fn pbcopy(data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut child = std::process::Command::new("/usr/bin/pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(data)?;
    let status = child.wait()?;
    if !status.success() {
        anyhow::bail!("pbcopy exited with {:?}", status);
    }
    Ok(())
}

#[async_trait]
impl Clipboard for MacOSClipboard {
    async fn watch(&self) -> Result<EventStream<ClipboardChange>> {
        #[cfg(target_os = "macos")]
        {
            let (tx, rx) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                // changeCount sees an image copy. Hashing pbpaste does not:
                // the text is unchanged, so the picture never gets offered.
                let mut last_count: Option<i64> = None;
                let mut last_hash: Option<[u8; 32]> = None;
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                    let Some((count, mime)) = pasteboard_info() else {
                        let Ok(data) = pbpaste() else { continue };
                        let hash = *blake3::hash(&data).as_bytes();
                        if last_hash != Some(hash) {
                            last_hash = Some(hash);
                            if tx
                                .send(ClipboardChange {
                                    mime: "text/plain;charset=utf-8".to_string(),
                                    hash: hash.to_vec(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        continue;
                    };
                    if mime.is_empty() || last_count == Some(count) {
                        last_count = Some(count);
                        continue;
                    }
                    last_count = Some(count);
                    let Ok(data) = pasteboard_read(&mime) else { continue };
                    let hash = *blake3::hash(&data).as_bytes();
                    if last_hash == Some(hash) {
                        continue;
                    }
                    last_hash = Some(hash);
                    if tx
                        .send(ClipboardChange {
                            mime,
                            hash: hash.to_vec(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            Ok(Box::pin(tokio_stream::wrappers::UnboundedReceiverStream::new(rx)))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(Box::pin(stream::empty()))
        }
    }

    async fn read(&self, mime: &str) -> Result<Vec<u8>> {
        #[cfg(target_os = "macos")]
        {
            return pasteboard_read(mime);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = mime;
            anyhow::bail!("MacOSClipboard::read not available on a non-macOS host")
        }
    }

    async fn write(&self, mime: &str, data: &[u8]) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            return pasteboard_write(mime, data);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (mime, data);
            anyhow::bail!("MacOSClipboard::write not available on a non-macOS host")
        }
    }
}
