//! Which macOS event to post for one wire key, and which flags it carries.
//!
//! Menu shortcuts and most apps ignore a bare Command key-down. They read
//! `kCGEventFlagMaskCommand` (and Shift, Control, Option) off the event.
//! Modifier keys arrive as `FlagsChanged`; every other key is a key-down
//! or key-up that carries the modifiers still held.
//!
//! The capture side (`modifier_info`) tells left from right by the virtual
//! keycode and reads only the device-independent flag those two keys share.
//! A real keyboard also sets the device-dependent bit for the side that is
//! down (`NX_DEVICELCMDKEYMASK` and the rest in `IOLLEvent.h`). Both are
//! set here, so a posted Command+C looks like the hardware event.

use aetherflow_platform::keycodes::hid_to_macos;

/// `kCGEventFlagMaskAlphaShift` / `NX_ALPHASHIFTMASK`. Caps Lock.
pub const FLAG_ALPHA_SHIFT: u64 = 0x0001_0000;
/// `kCGEventFlagMaskShift` / `NX_SHIFTMASK`.
pub const FLAG_SHIFT: u64 = 0x0002_0000;
/// `kCGEventFlagMaskControl` / `NX_CONTROLMASK`.
pub const FLAG_CONTROL: u64 = 0x0004_0000;
/// `kCGEventFlagMaskAlternate` / `NX_ALTERNATEMASK`.
pub const FLAG_OPTION: u64 = 0x0008_0000;
/// `kCGEventFlagMaskCommand` / `NX_COMMANDMASK`.
pub const FLAG_COMMAND: u64 = 0x0010_0000;

/// `NX_DEVICELSHIFTKEYMASK`.
pub const DEV_LEFT_SHIFT: u64 = 0x0000_0002;
/// `NX_DEVICERSHIFTKEYMASK`.
pub const DEV_RIGHT_SHIFT: u64 = 0x0000_0004;
/// `NX_DEVICELCTLKEYMASK`.
pub const DEV_LEFT_CONTROL: u64 = 0x0000_0001;
/// `NX_DEVICERCTLKEYMASK`.
pub const DEV_RIGHT_CONTROL: u64 = 0x0000_2000;
/// `NX_DEVICELALTKEYMASK`.
pub const DEV_LEFT_OPTION: u64 = 0x0000_0020;
/// `NX_DEVICERALTKEYMASK`.
pub const DEV_RIGHT_OPTION: u64 = 0x0000_0040;
/// `NX_DEVICELCMDKEYMASK`.
pub const DEV_LEFT_COMMAND: u64 = 0x0000_0008;
/// `NX_DEVICERCMDKEYMASK`.
pub const DEV_RIGHT_COMMAND: u64 = 0x0000_0010;

const BIT_LSHIFT: u8 = 1 << 0;
const BIT_RSHIFT: u8 = 1 << 1;
const BIT_LCTRL: u8 = 1 << 2;
const BIT_RCTRL: u8 = 1 << 3;
const BIT_LOPT: u8 = 1 << 4;
const BIT_ROPT: u8 = 1 << 5;
const BIT_LCMD: u8 = 1 << 6;
const BIT_RCMD: u8 = 1 << 7;

/// Left Command, Right Command, Left Control, Right Control, and the rest.
/// Caps Lock is a lock, not one of these bits.
const RELEASE_ORDER: [(u8, u16); 8] = [
    (BIT_LCMD, 0x37),
    (BIT_RCMD, 0x36),
    (BIT_LOPT, 0x3A),
    (BIT_ROPT, 0x3D),
    (BIT_LCTRL, 0x3B),
    (BIT_RCTRL, 0x3E),
    (BIT_LSHIFT, 0x38),
    (BIT_RSHIFT, 0x3C),
];

/// Modifiers currently held on the injecting Mac. Copied by value; a failed
/// post leaves the previous copy in place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeldMods {
    bits: u8,
    caps_lock: bool,
}

impl HeldMods {
    pub fn new(caps_lock: bool) -> Self {
        Self { bits: 0, caps_lock }
    }

    /// No Shift, Control, Option, or Command held. Caps Lock can still be on.
    #[cfg(test)]
    fn modifiers_clear(&self) -> bool {
        self.bits == 0
    }
}

/// One keyboard event the injector should post.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPlan {
    /// macOS virtual keycode (`kVK_*`).
    pub keycode: u16,
    /// `true` means `CGEventType::FlagsChanged`. `false` means key-down or key-up.
    pub flags_changed: bool,
    pub down: bool,
    /// Flags after this event is applied. Includes device-dependent side bits.
    pub flags: u64,
}

/// Flags a real event would carry for this held set.
pub fn event_flags(held: HeldMods) -> u64 {
    let mut flags = 0u64;
    let bits = held.bits;
    if bits & (BIT_LSHIFT | BIT_RSHIFT) != 0 {
        flags |= FLAG_SHIFT;
    }
    if bits & BIT_LSHIFT != 0 {
        flags |= DEV_LEFT_SHIFT;
    }
    if bits & BIT_RSHIFT != 0 {
        flags |= DEV_RIGHT_SHIFT;
    }
    if bits & (BIT_LCTRL | BIT_RCTRL) != 0 {
        flags |= FLAG_CONTROL;
    }
    if bits & BIT_LCTRL != 0 {
        flags |= DEV_LEFT_CONTROL;
    }
    if bits & BIT_RCTRL != 0 {
        flags |= DEV_RIGHT_CONTROL;
    }
    if bits & (BIT_LOPT | BIT_ROPT) != 0 {
        flags |= FLAG_OPTION;
    }
    if bits & BIT_LOPT != 0 {
        flags |= DEV_LEFT_OPTION;
    }
    if bits & BIT_ROPT != 0 {
        flags |= DEV_RIGHT_OPTION;
    }
    if bits & (BIT_LCMD | BIT_RCMD) != 0 {
        flags |= FLAG_COMMAND;
    }
    if bits & BIT_LCMD != 0 {
        flags |= DEV_LEFT_COMMAND;
    }
    if bits & BIT_RCMD != 0 {
        flags |= DEV_RIGHT_COMMAND;
    }
    if held.caps_lock {
        flags |= FLAG_ALPHA_SHIFT;
    }
    flags
}

/// HID modifier → (tracking bit, virtual keycode).
///
/// Default: Super/Win/Meta (`0xE3`/`0xE7`) is Command and Ctrl stays Control.
/// `ctrl_as_cmd` swaps those two. The key that lands on Control carries the
/// Control flag; the key that lands on Command carries the Command flag.
fn modifier_slot(hid: u32, ctrl_as_cmd: bool) -> Option<(u8, u16)> {
    Some(match hid {
        0xE1 => (BIT_LSHIFT, 0x38),
        0xE5 => (BIT_RSHIFT, 0x3C),
        0xE2 => (BIT_LOPT, 0x3A),
        0xE6 => (BIT_ROPT, 0x3D),
        0xE0 if !ctrl_as_cmd => (BIT_LCTRL, 0x3B),
        0xE4 if !ctrl_as_cmd => (BIT_RCTRL, 0x3E),
        0xE3 if !ctrl_as_cmd => (BIT_LCMD, 0x37),
        0xE7 if !ctrl_as_cmd => (BIT_RCMD, 0x36),
        0xE0 => (BIT_LCMD, 0x37),
        0xE4 => (BIT_RCMD, 0x36),
        0xE3 => (BIT_LCTRL, 0x3B),
        0xE7 => (BIT_RCTRL, 0x3E),
        _ => return None,
    })
}

/// Plan the event for `hid` without changing `held`. The returned mods are
/// the state after a successful post. `None` means this HID usage has no
/// macOS key.
pub fn plan_key(
    held: &HeldMods,
    hid: u32,
    down: bool,
    ctrl_as_cmd: bool,
) -> Option<(KeyPlan, HeldMods)> {
    if let Some((bit, keycode)) = modifier_slot(hid, ctrl_as_cmd) {
        let mut next = *held;
        if down {
            next.bits |= bit;
        } else {
            next.bits &= !bit;
        }
        return Some((
            KeyPlan {
                keycode,
                flags_changed: true,
                down,
                flags: event_flags(next),
            },
            next,
        ));
    }
    let keycode = hid_to_macos(hid)?;
    Some((
        KeyPlan {
            keycode,
            flags_changed: false,
            down,
            flags: event_flags(*held),
        },
        *held,
    ))
}

/// Caps Lock changed. `None` when the lock is already in that state, so a
/// repeated absolute update does not post a second event.
pub fn sync_caps(held: &HeldMods, on: bool) -> Option<(KeyPlan, HeldMods)> {
    if held.caps_lock == on {
        return None;
    }
    let next = HeldMods {
        caps_lock: on,
        ..*held
    };
    Some((
        KeyPlan {
            keycode: 0x39,
            flags_changed: true,
            down: on,
            flags: event_flags(next),
        },
        next,
    ))
}

/// One `FlagsChanged` release per held modifier, Command first. Caps Lock
/// stays as it is. Clears the modifier bits even though the caller posts.
pub fn release_modifiers(held: &mut HeldMods) -> Vec<KeyPlan> {
    let mut plans = Vec::new();
    for (bit, keycode) in RELEASE_ORDER {
        if held.bits & bit == 0 {
            continue;
        }
        held.bits &= !bit;
        plans.push(KeyPlan {
            keycode,
            flags_changed: true,
            down: false,
            flags: event_flags(*held),
        });
    }
    plans
}

#[cfg(test)]
mod tests {
    use super::*;

    const HID_A: u32 = 0x04;
    const HID_C: u32 = 0x06;
    const HID_SLASH: u32 = 0x38;
    const HID_LCTRL: u32 = 0xE0;
    const HID_LSHIFT: u32 = 0xE1;
    const HID_LOPT: u32 = 0xE2;
    const HID_LCMD: u32 = 0xE3;
    const HID_RSHIFT: u32 = 0xE5;
    const HID_RCMD: u32 = 0xE7;

    fn press(held: &mut HeldMods, hid: u32, ctrl_as_cmd: bool) -> KeyPlan {
        let (plan, next) = plan_key(held, hid, true, ctrl_as_cmd).unwrap();
        *held = next;
        plan
    }

    fn release(held: &mut HeldMods, hid: u32, ctrl_as_cmd: bool) -> KeyPlan {
        let (plan, next) = plan_key(held, hid, false, ctrl_as_cmd).unwrap();
        *held = next;
        plan
    }

    #[test]
    fn command_down_sets_command_flag() {
        let mut held = HeldMods::new(false);
        let plan = press(&mut held, HID_LCMD, false);
        assert!(plan.flags_changed);
        assert!(plan.down);
        assert_eq!(plan.keycode, 0x37);
        assert_ne!(plan.flags & FLAG_COMMAND, 0);
        assert_ne!(plan.flags & DEV_LEFT_COMMAND, 0);
        assert_eq!(plan.flags & DEV_RIGHT_COMMAND, 0);
        assert_eq!(plan.flags & FLAG_CONTROL, 0);
        assert_eq!(plan.flags & FLAG_SHIFT, 0);
    }

    #[test]
    fn c_while_command_held_carries_command_flag() {
        let mut held = HeldMods::new(false);
        press(&mut held, HID_LCMD, false);
        let (plan, next) = plan_key(&held, HID_C, true, false).unwrap();
        assert!(!plan.flags_changed);
        assert!(plan.down);
        assert_eq!(plan.keycode, 0x08);
        assert_ne!(plan.flags & FLAG_COMMAND, 0);
        assert_ne!(plan.flags & DEV_LEFT_COMMAND, 0);
        assert_eq!(next, held);
    }

    #[test]
    fn release_clears_command_flag() {
        let mut held = HeldMods::new(false);
        press(&mut held, HID_LCMD, false);
        let plan = release(&mut held, HID_LCMD, false);
        assert!(plan.flags_changed);
        assert!(!plan.down);
        assert_eq!(plan.keycode, 0x37);
        assert_eq!(plan.flags & FLAG_COMMAND, 0);
        assert_eq!(plan.flags & DEV_LEFT_COMMAND, 0);
        assert!(held.modifiers_clear());
    }

    #[test]
    fn left_and_right_command_are_distinct() {
        let mut held = HeldMods::new(false);
        let left = press(&mut held, HID_LCMD, false);
        let right = press(&mut held, HID_RCMD, false);
        assert_eq!(left.keycode, 0x37);
        assert_eq!(right.keycode, 0x36);
        assert_ne!(right.flags & DEV_LEFT_COMMAND, 0);
        assert_ne!(right.flags & DEV_RIGHT_COMMAND, 0);
        assert_ne!(right.flags & FLAG_COMMAND, 0);
        let released_left = release(&mut held, HID_LCMD, false);
        assert_eq!(released_left.flags & DEV_LEFT_COMMAND, 0);
        assert_ne!(released_left.flags & DEV_RIGHT_COMMAND, 0);
        assert_ne!(released_left.flags & FLAG_COMMAND, 0);
        let released_right = release(&mut held, HID_RCMD, false);
        assert_eq!(released_right.flags & FLAG_COMMAND, 0);
        assert!(held.modifiers_clear());
    }

    #[test]
    fn release_all_clears_modifiers_and_keeps_caps() {
        let mut held = HeldMods::new(true);
        press(&mut held, HID_LCMD, false);
        press(&mut held, HID_RSHIFT, false);
        press(&mut held, HID_LCTRL, false);
        let plans = release_modifiers(&mut held);
        assert_eq!(plans.len(), 3);
        assert!(plans.iter().all(|plan| plan.flags_changed && !plan.down));
        assert!(held.modifiers_clear());
        assert!(held.caps_lock);
        let last = plans.last().unwrap();
        assert_eq!(
            last.flags & (FLAG_COMMAND | FLAG_SHIFT | FLAG_CONTROL | FLAG_OPTION),
            0
        );
        assert_ne!(last.flags & FLAG_ALPHA_SHIFT, 0);
        assert!(release_modifiers(&mut held).is_empty());
    }

    #[test]
    fn ctrl_stays_control_by_default() {
        let mut held = HeldMods::new(false);
        let plan = press(&mut held, HID_LCTRL, false);
        assert!(plan.flags_changed);
        assert_eq!(plan.keycode, 0x3B);
        assert_ne!(plan.flags & FLAG_CONTROL, 0);
        assert_ne!(plan.flags & DEV_LEFT_CONTROL, 0);
        assert_eq!(plan.flags & FLAG_COMMAND, 0);
        let (letter, _) = plan_key(&held, HID_C, true, false).unwrap();
        assert_ne!(letter.flags & FLAG_CONTROL, 0);
        assert_eq!(letter.flags & FLAG_COMMAND, 0);
    }

    #[test]
    fn ctrl_as_cmd_swaps_ctrl_and_command() {
        let mut held = HeldMods::new(false);
        let ctrl = press(&mut held, HID_LCTRL, true);
        assert!(ctrl.flags_changed);
        assert_eq!(ctrl.keycode, 0x37);
        assert_ne!(ctrl.flags & FLAG_COMMAND, 0);
        assert_ne!(ctrl.flags & DEV_LEFT_COMMAND, 0);
        assert_eq!(ctrl.flags & FLAG_CONTROL, 0);
        let meta = press(&mut held, HID_LCMD, true);
        assert_eq!(meta.keycode, 0x3B);
        assert_ne!(meta.flags & FLAG_CONTROL, 0);
        assert_ne!(meta.flags & DEV_LEFT_CONTROL, 0);
        assert_ne!(meta.flags & FLAG_COMMAND, 0);
        let (letter, _) = plan_key(&held, HID_C, true, true).unwrap();
        assert_ne!(letter.flags & FLAG_COMMAND, 0);
        assert_ne!(letter.flags & FLAG_CONTROL, 0);
    }

    #[test]
    fn shift_option_and_slash_carry_their_flags() {
        let mut held = HeldMods::new(false);
        let shift = press(&mut held, HID_RSHIFT, false);
        assert!(shift.flags_changed);
        assert_eq!(shift.keycode, 0x3C);
        assert_ne!(shift.flags & FLAG_SHIFT, 0);
        assert_ne!(shift.flags & DEV_RIGHT_SHIFT, 0);
        assert_eq!(shift.flags & DEV_LEFT_SHIFT, 0);
        let (slash, _) = plan_key(&held, HID_SLASH, true, false).unwrap();
        assert!(!slash.flags_changed);
        assert_eq!(slash.keycode, 0x2C);
        assert_ne!(slash.flags & FLAG_SHIFT, 0);
        release(&mut held, HID_RSHIFT, false);

        let mut held = HeldMods::new(false);
        let left_shift = press(&mut held, HID_LSHIFT, false);
        assert_eq!(left_shift.keycode, 0x38);
        assert_ne!(left_shift.flags & DEV_LEFT_SHIFT, 0);
        let (letter, _) = plan_key(&held, HID_A, true, false).unwrap();
        assert_eq!(letter.keycode, 0x00);
        assert_ne!(letter.flags & FLAG_SHIFT, 0);

        let mut held = HeldMods::new(false);
        let option = press(&mut held, HID_LOPT, false);
        assert_eq!(option.keycode, 0x3A);
        assert_ne!(option.flags & FLAG_OPTION, 0);
        assert_ne!(option.flags & DEV_LEFT_OPTION, 0);
        assert_eq!(option.flags & FLAG_COMMAND, 0);
    }

    #[test]
    fn caps_lock_flag_sticks_until_it_changes() {
        let held = HeldMods::new(false);
        let (on, held) = sync_caps(&held, true).unwrap();
        assert!(on.flags_changed);
        assert_eq!(on.keycode, 0x39);
        assert_ne!(on.flags & FLAG_ALPHA_SHIFT, 0);
        assert!(sync_caps(&held, true).is_none());
        let (letter, _) = plan_key(&held, HID_A, true, false).unwrap();
        assert_ne!(letter.flags & FLAG_ALPHA_SHIFT, 0);
        let (off, held) = sync_caps(&held, false).unwrap();
        assert_eq!(off.flags & FLAG_ALPHA_SHIFT, 0);
        assert!(!held.caps_lock);
    }

    #[test]
    fn unknown_hid_is_not_a_key() {
        let held = HeldMods::new(false);
        assert!(plan_key(&held, 0xFFFF, true, false).is_none());
    }
}
