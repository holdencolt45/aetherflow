//! Compositor-independent Linux input injection via `/dev/uinput`.
//!
//! Used when the local Wayland compositor does not expose
//! `zwlr_virtual_pointer_v1` / `zwp_virtual_keyboard_v1` (KWin on KDE
//! Plasma is the main case). The kernel then treats AetherFlow as two
//! ordinary input devices -- a keyboard and a relative mouse -- so this
//! works under any compositor, X11 or a TTY.
//!
//! Needs write access to `/dev/uinput`. On systemd desktops that is
//! normally granted to the seat's active user by a udev ACL; otherwise
//! add the user to the `input` group or install a udev rule.
//!
//! Once control arrives (`enter_at`) and the monitor layout is known, motion
//! goes through a third, absolute device instead of the relative mouse.
//! AetherFlow then knows where the pointer is without asking the
//! compositor, so it can place it on the entry edge and notice a push back
//! over that edge. The compositor maps the absolute range onto the
//! bounding box of all monitors, and applies no acceleration to it. Moving
//! the pointer with a real mouse on this machine mid-session makes the
//! tracked position stale until the next entry.

#[cfg(target_os = "linux")]
pub use imp::{MonitorSource, UinputInjector};

#[cfg(target_os = "linux")]
mod imp {
    use aetherflow_platform::keycodes::hid_to_evdev;
    use aetherflow_platform::entry::{self, EntryTrack, Rect};
    use aetherflow_platform::{InputInject, KeyState, MouseButton, MouseButtonState};
    use anyhow::{anyhow, Context, Result};
    use async_trait::async_trait;
    use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
    use evdev::{
        AbsInfo, AbsoluteAxisType, AttributeSet, EventType, InputEvent, Key, PropType,
        RelativeAxisType, UinputAbsSetup,
    };
    use std::collections::HashSet;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;
    use tracing::{debug, info, warn};

    /// evdev codes 1..=248 cover every standard keyboard key.
    const MAX_KEY: u16 = 248;
    /// One wheel notch in the kernel's hi-res scroll units.
    const HI_RES_PER_NOTCH: i32 = 120;
    /// Wire scroll is in pixels; Wayland compositors report one wheel
    /// notch as 15.
    const PIXELS_PER_NOTCH: i32 = 15;
    const HI_RES_PER_PIXEL: i32 = HI_RES_PER_NOTCH / PIXELS_PER_NOTCH;
    /// Absolute axis range. The compositor scales it onto the monitors'
    /// bounding box, so it only needs to be finer than a pixel.
    const ABS_MAX: i32 = 32767;
    const KEY_CAPSLOCK: u16 = 58;
    /// How long after a Caps Lock press the keyboard light may still show
    /// the old state. A lock-state message inside it is not acted on.
    const CAPS_SETTLE: Duration = Duration::from_millis(500);

    /// Returns the current monitors in logical layout coordinates.
    pub type MonitorSource = Box<dyn Fn() -> Vec<Rect> + Send + Sync>;

    /// Pointer position tracked since the last entry.
    struct Track {
        x: f64,
        y: f64,
        displays: Vec<Rect>,
        bounds: Rect,
        entry: EntryTrack,
        scale: f64,
    }

    struct State {
        keyboard: VirtualDevice,
        mouse: VirtualDevice,
        held_keys: HashSet<u16>,
        held_buttons: HashSet<u16>,
        /// Hi-res scroll not yet emitted as a whole legacy REL_WHEEL /
        /// REL_HWHEEL notch (x, y).
        wheel_remainder: (i32, i32),
        /// None if the kernel refused it; motion then stays relative.
        pointer: Option<VirtualDevice>,
        track: Option<Track>,
        caps_settle_until: Option<Instant>,
        return_tx: mpsc::UnboundedSender<i32>,
    }

    pub struct UinputInjector {
        state: Mutex<State>,
        monitors: Option<MonitorSource>,
        return_rx: Mutex<Option<mpsc::UnboundedReceiver<i32>>>,
    }

    impl UinputInjector {
        pub fn new() -> Result<Self> {
            let mut keys = AttributeSet::<Key>::new();
            for code in 1..=MAX_KEY {
                keys.insert(Key::new(code));
            }
            let keyboard = VirtualDeviceBuilder::new()
                .context("cannot open /dev/uinput (need write access to it)")?
                .name("AetherFlow virtual keyboard")
                .with_keys(&keys)?
                .build()
                .context("failed to create virtual keyboard")?;

            let mut buttons = AttributeSet::<Key>::new();
            // BTN_LEFT..BTN_TASK (0x110..=0x117): left, right, middle, side, extra, ...
            for code in 0x110..=0x117u16 {
                buttons.insert(Key::new(code));
            }
            let mut axes = AttributeSet::<RelativeAxisType>::new();
            for axis in [
                RelativeAxisType::REL_X,
                RelativeAxisType::REL_Y,
                RelativeAxisType::REL_WHEEL,
                RelativeAxisType::REL_HWHEEL,
                RelativeAxisType::REL_WHEEL_HI_RES,
                RelativeAxisType::REL_HWHEEL_HI_RES,
            ] {
                axes.insert(axis);
            }
            let mouse = VirtualDeviceBuilder::new()?
                .name("AetherFlow virtual mouse")
                .with_keys(&buttons)?
                .with_relative_axes(&axes)?
                .build()
                .context("failed to create virtual mouse")?;

            let pointer = match absolute_pointer(&buttons) {
                Ok(p) => Some(p),
                Err(e) => {
                    warn!("no absolute virtual pointer, entry placement and return are off: {e:#}");
                    None
                }
            };

            info!("created uinput virtual keyboard and mouse");
            let (return_tx, return_rx) = mpsc::unbounded_channel();
            Ok(Self {
                state: Mutex::new(State {
                    keyboard,
                    mouse,
                    held_keys: HashSet::new(),
                    held_buttons: HashSet::new(),
                    wheel_remainder: (0, 0),
                    pointer,
                    track: None,
                    caps_settle_until: None,
                    return_tx,
                }),
                monitors: None,
                return_rx: Mutex::new(Some(return_rx)),
            })
        }

        /// Where to read the monitor layout from on each entry. Without
        /// it the pointer is never placed and cannot be pushed back.
        pub fn with_monitors(mut self, source: MonitorSource) -> Self {
            self.monitors = Some(source);
            self
        }
    }

    /// Buttons are declared, never sent: without them the device is not
    /// classified as a pointer. Clicks go through the relative mouse.
    fn absolute_pointer(buttons: &AttributeSet<Key>) -> Result<VirtualDevice> {
        let info = AbsInfo::new(0, 0, ABS_MAX, 0, 0, 0);
        let mut props = AttributeSet::<PropType>::new();
        props.insert(PropType::POINTER);
        Ok(VirtualDeviceBuilder::new()?
            .name("AetherFlow virtual pointer")
            .with_properties(&props)?
            .with_keys(buttons)?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_X, info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_Y, info))?
            .build()?)
    }

    /// Layout position to absolute axis value. The compositor maps value
    /// `v` to `v * span / (ABS_MAX + 1)`.
    fn to_abs(pos: f64, origin: f64, span: f64) -> i32 {
        (((pos - origin) * (ABS_MAX as f64 + 1.0) / span.max(1.0)).round() as i32).clamp(0, ABS_MAX)
    }

    fn emit_abs(pointer: &mut VirtualDevice, t: &Track) -> Result<()> {
        pointer.emit(&[
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_X.0, to_abs(t.x, t.bounds.x, t.bounds.w)),
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_Y.0, to_abs(t.y, t.bounds.y, t.bounds.h)),
        ])?;
        Ok(())
    }

    fn release_held(s: &mut State) -> Result<()> {
        let buttons: Vec<u16> = s.held_buttons.drain().collect();
        if !buttons.is_empty() {
            let events: Vec<_> = buttons.into_iter().map(|c| key_event(c, false)).collect();
            s.mouse.emit(&events)?;
        }
        let keys: Vec<u16> = s.held_keys.drain().collect();
        if !keys.is_empty() {
            let events: Vec<_> = keys.into_iter().map(|c| key_event(c, false)).collect();
            s.keyboard.emit(&events)?;
        }
        Ok(())
    }

    /// Caps Lock state from the keyboard lights, which the compositor keeps
    /// in step for every keyboard. None if this machine has none.
    fn caps_lock_led() -> Option<bool> {
        let mut seen = None;
        for entry in std::fs::read_dir("/sys/class/leds").ok()?.flatten() {
            if !entry.file_name().to_string_lossy().ends_with("::capslock") {
                continue;
            }
            if let Ok(v) = std::fs::read_to_string(entry.path().join("brightness")) {
                let on = v.trim() != "0";
                seen = Some(seen.unwrap_or(false) || on);
            }
        }
        seen
    }

    fn rel(axis: RelativeAxisType, value: i32) -> InputEvent {
        InputEvent::new(EventType::RELATIVE, axis.0, value)
    }

    fn key_event(code: u16, pressed: bool) -> InputEvent {
        InputEvent::new(EventType::KEY, code, pressed as i32)
    }

    fn button_code(button: MouseButton) -> Result<u16> {
        Ok(match button {
            MouseButton::Left => 0x110,
            MouseButton::Right => 0x111,
            MouseButton::Middle => 0x112,
            MouseButton::Extra(code) => u16::try_from(code)
                .ok()
                .filter(|c| (0x110..=0x117).contains(c))
                .ok_or_else(|| anyhow!("unsupported mouse button code 0x{code:x}"))?,
        })
    }

    #[async_trait]
    impl InputInject for UinputInjector {
        async fn move_rel(&self, dx: i32, dy: i32) -> Result<()> {
            if dx == 0 && dy == 0 {
                return Ok(());
            }
            let mut s = self.state.lock().unwrap();
            let s = &mut *s;
            let (Some(pointer), Some(t)) = (s.pointer.as_mut(), s.track.as_mut()) else {
                s.mouse
                    .emit(&[rel(RelativeAxisType::REL_X, dx), rel(RelativeAxisType::REL_Y, dy)])?;
                return Ok(());
            };
            let tx = t.x + dx as f64 * t.scale;
            let ty = t.y + dy as f64 * t.scale;
            if let Some(along_bp) = t.entry.returned(tx, ty) {
                // Pushed back over the entry edge: hand control back, and
                // release anything held since the host stops sending.
                s.track = None;
                release_held(s)?;
                let _ = s.return_tx.send(along_bp);
                info!(along_bp, "pointer pushed back over entry edge, returning control");
                return Ok(());
            }
            (t.x, t.y) = entry::confine(&t.displays, (t.x, t.y), tx, ty);
            emit_abs(pointer, t)
        }

        async fn mouse_button(&self, button: MouseButton, state: MouseButtonState) -> Result<()> {
            let code = button_code(button)?;
            let pressed = matches!(state, MouseButtonState::Pressed);
            let mut s = self.state.lock().unwrap();
            s.mouse.emit(&[key_event(code, pressed)])?;
            if pressed {
                s.held_buttons.insert(code);
            } else {
                s.held_buttons.remove(&code);
            }
            Ok(())
        }

        /// Wire scroll values are pixels; positive `dy` scrolls down and
        /// positive `dx` scrolls right (evdev's vertical wheel is inverted).
        /// Hi-res units go out as they arrive; the legacy notch axes only
        /// once a whole notch has accumulated, so smooth scrolling isn't
        /// turned into one full notch per event.
        async fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
            let mut s = self.state.lock().unwrap();
            let mut events = Vec::with_capacity(4);
            if dy != 0 {
                let hi = -dy * HI_RES_PER_PIXEL;
                events.push(rel(RelativeAxisType::REL_WHEEL_HI_RES, hi));
                s.wheel_remainder.1 += hi;
                let notches = s.wheel_remainder.1 / HI_RES_PER_NOTCH;
                if notches != 0 {
                    events.push(rel(RelativeAxisType::REL_WHEEL, notches));
                    s.wheel_remainder.1 -= notches * HI_RES_PER_NOTCH;
                }
            }
            if dx != 0 {
                let hi = dx * HI_RES_PER_PIXEL;
                events.push(rel(RelativeAxisType::REL_HWHEEL_HI_RES, hi));
                s.wheel_remainder.0 += hi;
                let notches = s.wheel_remainder.0 / HI_RES_PER_NOTCH;
                if notches != 0 {
                    events.push(rel(RelativeAxisType::REL_HWHEEL, notches));
                    s.wheel_remainder.0 -= notches * HI_RES_PER_NOTCH;
                }
            }
            if events.is_empty() {
                return Ok(());
            }
            s.mouse.emit(&events)?;
            Ok(())
        }

        async fn key(&self, hid_usage: u32, state: KeyState) -> Result<()> {
            let code = hid_to_evdev(hid_usage)
                .and_then(|c| u16::try_from(c).ok())
                .ok_or_else(|| anyhow!("no evdev mapping for HID usage 0x{hid_usage:02x}"))?;
            let pressed = matches!(state, KeyState::Pressed);
            let mut s = self.state.lock().unwrap();
            s.keyboard.emit(&[key_event(code, pressed)])?;
            if code == KEY_CAPSLOCK {
                s.caps_settle_until = Some(Instant::now() + CAPS_SETTLE);
            }
            if pressed {
                s.held_keys.insert(code);
            } else {
                s.held_keys.remove(&code);
            }
            Ok(())
        }

        async fn release_all(&self) -> Result<()> {
            let mut s = self.state.lock().unwrap();
            s.track = None;
            release_held(&mut s)
        }

        async fn enter_at(&self, along_bp: i32, host_edge: i32, host_w: i32, host_h: i32) -> Result<()> {
            let displays = self.monitors.as_ref().map(|m| m()).unwrap_or_default();
            let mut s = self.state.lock().unwrap();
            let s = &mut *s;
            let Some(pointer) = s.pointer.as_mut() else {
                return Ok(());
            };
            let (Some(display), Some(bounds)) =
                (entry::entry_display(&displays, host_edge), entry::bounding_box(&displays))
            else {
                debug!("no monitor layout, pointer not placed");
                return Ok(());
            };
            let (x, y) = entry::entry_point(display, along_bp, host_edge);
            let scale = entry::motion_scale(display, host_edge, host_w, host_h);
            let t = Track {
                x,
                y,
                bounds,
                entry: EntryTrack { host_edge, display, bounds },
                displays,
                scale,
            };
            emit_abs(pointer, &t)?;
            s.track = Some(t);
            info!(x, y, along_bp, host_edge, host_w, host_h, scale, "placed pointer on entry edge");
            Ok(())
        }

        fn take_return_events(&self) -> Option<mpsc::UnboundedReceiver<i32>> {
            self.return_rx.lock().unwrap().take()
        }

        /// Caps Lock follows the host by tapping the key when the lights
        /// disagree. Num Lock is left to the kernel, which keeps every
        /// keyboard on this machine in step already.
        fn set_locked_modifiers(&self, _num_lock: bool, caps_lock: bool) {
            let mut s = self.state.lock().unwrap();
            if s.caps_settle_until.is_some_and(|t| Instant::now() < t) {
                return;
            }
            let Some(led) = caps_lock_led() else { return };
            if led == caps_lock {
                return;
            }
            let tap = s
                .keyboard
                .emit(&[key_event(KEY_CAPSLOCK, true)])
                .and_then(|_| s.keyboard.emit(&[key_event(KEY_CAPSLOCK, false)]));
            match tap {
                Ok(()) => {
                    s.caps_settle_until = Some(Instant::now() + CAPS_SETTLE);
                    info!(caps_lock, "matched Caps Lock to host");
                }
                Err(e) => warn!("Caps Lock sync failed: {e}"),
            }
        }
    }
}
