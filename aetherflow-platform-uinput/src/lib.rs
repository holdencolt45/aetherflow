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
//! Limitation: the virtual mouse is relative-only, so `enter_at` is the
//! trait's default no-op and the pointer is not warped to the entry edge.

#[cfg(target_os = "linux")]
pub use imp::UinputInjector;

#[cfg(target_os = "linux")]
mod imp {
    use aetherflow_platform::keycodes::hid_to_evdev;
    use aetherflow_platform::{InputInject, KeyState, MouseButton, MouseButtonState};
    use anyhow::{anyhow, Context, Result};
    use async_trait::async_trait;
    use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
    use evdev::{AttributeSet, EventType, InputEvent, Key, RelativeAxisType};
    use std::collections::HashSet;
    use std::sync::Mutex;
    use tracing::info;

    /// evdev codes 1..=248 cover every standard keyboard key.
    const MAX_KEY: u16 = 248;
    /// One wheel notch in the kernel's hi-res scroll units.
    const HI_RES_PER_NOTCH: i32 = 120;
    /// Wire scroll is in pixels; Wayland compositors report one wheel
    /// notch as 15.
    const PIXELS_PER_NOTCH: i32 = 15;
    const HI_RES_PER_PIXEL: i32 = HI_RES_PER_NOTCH / PIXELS_PER_NOTCH;

    struct State {
        keyboard: VirtualDevice,
        mouse: VirtualDevice,
        held_keys: HashSet<u16>,
        held_buttons: HashSet<u16>,
        /// Hi-res scroll not yet emitted as a whole legacy REL_WHEEL /
        /// REL_HWHEEL notch (x, y).
        wheel_remainder: (i32, i32),
    }

    pub struct UinputInjector {
        state: Mutex<State>,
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

            info!("created uinput virtual keyboard and mouse");
            Ok(Self {
                state: Mutex::new(State {
                    keyboard,
                    mouse,
                    held_keys: HashSet::new(),
                    held_buttons: HashSet::new(),
                    wheel_remainder: (0, 0),
                }),
            })
        }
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
            s.mouse
                .emit(&[rel(RelativeAxisType::REL_X, dx), rel(RelativeAxisType::REL_Y, dy)])?;
            Ok(())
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
            if pressed {
                s.held_keys.insert(code);
            } else {
                s.held_keys.remove(&code);
            }
            Ok(())
        }

        async fn release_all(&self) -> Result<()> {
            let mut s = self.state.lock().unwrap();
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
    }
}
