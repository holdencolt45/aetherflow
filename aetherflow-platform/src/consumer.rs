//! Media and system keys (volume, brightness, play/pause, search, ...).
//!
//! They are not on the keyboard usage page the rest of `keycodes` covers.
//! USB HID puts them on the Consumer page (0x0C) and, for Do Not Disturb, on
//! Generic Desktop (0x01). On the wire they use the same `hid_usage` field:
//! the usage page goes in the bits above the low 16, so a value above 0xFFFF
//! is one of these and a value below it is an ordinary keyboard usage. Older
//! peers do not know these values and drop them, which is what they did with
//! these keys before.
//!
//! One row per key keeps the four platforms' numbers side by side so they
//! cannot drift apart. Sources: the USB HID Usage Tables (consumer page),
//! Linux `input-event-codes.h`, Apple's `ev_keymap.h` (`NX_KEYTYPE_*`) and
//! the Windows `VK_*` constants. What a real keyboard sends was checked on
//! a Logitech MX Keys S for Mac.

pub const PAGE_DESKTOP: u32 = 0x01;
pub const PAGE_CONSUMER: u32 = 0x0C;

/// A page and usage as one wire value.
pub const fn wire(page: u32, usage: u32) -> u32 {
    (page << 16) | usage
}

/// Whether a wire `hid_usage` is a media key rather than a keyboard usage.
pub const fn is_wire(hid_usage: u32) -> bool {
    hid_usage > 0xFFFF
}

pub const VOLUME_UP: u32 = wire(PAGE_CONSUMER, 0xE9);
pub const VOLUME_DOWN: u32 = wire(PAGE_CONSUMER, 0xEA);
pub const MUTE: u32 = wire(PAGE_CONSUMER, 0xE2);
pub const PLAY_PAUSE: u32 = wire(PAGE_CONSUMER, 0xCD);
pub const NEXT_TRACK: u32 = wire(PAGE_CONSUMER, 0xB5);
pub const PREVIOUS_TRACK: u32 = wire(PAGE_CONSUMER, 0xB6);
pub const STOP: u32 = wire(PAGE_CONSUMER, 0xB7);
pub const BRIGHTNESS_UP: u32 = wire(PAGE_CONSUMER, 0x6F);
pub const BRIGHTNESS_DOWN: u32 = wire(PAGE_CONSUMER, 0x70);
/// "AC Search".
pub const SEARCH: u32 = wire(PAGE_CONSUMER, 0x221);
/// "System Do Not Disturb" (Generic Desktop page).
pub const DO_NOT_DISTURB: u32 = wire(PAGE_DESKTOP, 0x9B);

struct Row {
    wire: u32,
    /// Linux evdev `KEY_*`.
    evdev: Option<u32>,
    /// macOS `NX_KEYTYPE_*`, as carried by a system-defined event.
    nx: Option<u32>,
    /// Windows virtual-key code.
    vk: Option<u32>,
}

const fn row(wire: u32, evdev: Option<u32>, nx: Option<u32>, vk: Option<u32>) -> Row {
    Row { wire, evdev, nx, vk }
}

const ROWS: &[Row] = &[
    row(VOLUME_UP, Some(115), Some(0), Some(0xAF)),       // KEY_VOLUMEUP, SOUND_UP, VK_VOLUME_UP
    row(VOLUME_DOWN, Some(114), Some(1), Some(0xAE)),     // KEY_VOLUMEDOWN, SOUND_DOWN, VK_VOLUME_DOWN
    row(MUTE, Some(113), Some(7), Some(0xAD)),            // KEY_MUTE, MUTE, VK_VOLUME_MUTE
    row(PLAY_PAUSE, Some(164), Some(16), Some(0xB3)),     // KEY_PLAYPAUSE, PLAY, VK_MEDIA_PLAY_PAUSE
    row(NEXT_TRACK, Some(163), Some(17), Some(0xB0)),     // KEY_NEXTSONG, NEXT, VK_MEDIA_NEXT_TRACK
    row(PREVIOUS_TRACK, Some(165), Some(18), Some(0xB1)), // KEY_PREVIOUSSONG, PREVIOUS, VK_MEDIA_PREV_TRACK
    row(STOP, Some(166), None, Some(0xB2)),               // KEY_STOPCD, -, VK_MEDIA_STOP
    row(BRIGHTNESS_UP, Some(225), Some(2), None),         // KEY_BRIGHTNESSUP, BRIGHTNESS_UP
    row(BRIGHTNESS_DOWN, Some(224), Some(3), None),       // KEY_BRIGHTNESSDOWN, BRIGHTNESS_DOWN
    row(SEARCH, Some(217), None, Some(0xAA)),             // KEY_SEARCH, -, VK_BROWSER_SEARCH
    row(DO_NOT_DISTURB, None, None, None),                // no key on any platform's key tables
];

pub fn wire_to_evdev(w: u32) -> Option<u32> {
    ROWS.iter().find(|r| r.wire == w).and_then(|r| r.evdev)
}

pub fn evdev_to_wire(code: u32) -> Option<u32> {
    ROWS.iter().find(|r| r.evdev == Some(code)).map(|r| r.wire)
}

pub fn wire_to_nx(w: u32) -> Option<u32> {
    ROWS.iter().find(|r| r.wire == w).and_then(|r| r.nx)
}

pub fn nx_to_wire(key_type: u32) -> Option<u32> {
    ROWS.iter().find(|r| r.nx == Some(key_type)).map(|r| r.wire)
}

pub fn wire_to_vk(w: u32) -> Option<u32> {
    ROWS.iter().find(|r| r.wire == w).and_then(|r| r.vk)
}

pub fn vk_to_wire(vk: u32) -> Option<u32> {
    ROWS.iter().find(|r| r.vk == Some(vk)).map(|r| r.wire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_platform_number_round_trips() {
        for r in ROWS {
            if let Some(e) = r.evdev {
                assert_eq!(evdev_to_wire(e), Some(r.wire), "evdev {e}");
                assert_eq!(wire_to_evdev(r.wire), Some(e));
            }
            if let Some(n) = r.nx {
                assert_eq!(nx_to_wire(n), Some(r.wire), "nx {n}");
                assert_eq!(wire_to_nx(r.wire), Some(n));
            }
            if let Some(v) = r.vk {
                assert_eq!(vk_to_wire(v), Some(r.wire), "vk {v:#x}");
                assert_eq!(wire_to_vk(r.wire), Some(v));
            }
        }
    }

    #[test]
    fn no_two_keys_share_a_number_on_a_platform() {
        for (i, a) in ROWS.iter().enumerate() {
            for b in &ROWS[i + 1..] {
                assert_ne!(a.wire, b.wire);
                assert!(a.evdev.is_none() || a.evdev != b.evdev, "evdev clash {:#x}/{:#x}", a.wire, b.wire);
                assert!(a.nx.is_none() || a.nx != b.nx, "nx clash {:#x}/{:#x}", a.wire, b.wire);
                assert!(a.vk.is_none() || a.vk != b.vk, "vk clash {:#x}/{:#x}", a.wire, b.wire);
            }
        }
    }

    #[test]
    fn wire_values_are_told_apart_from_keyboard_usages() {
        // Ordinary keyboard usages are 8-bit here; every media key is above 16 bits.
        assert!(!is_wire(0x04));
        assert!(!is_wire(0xE7));
        assert!(ROWS.iter().all(|r| is_wire(r.wire)));
    }

    #[test]
    fn the_codes_the_mx_keys_s_for_mac_sends_are_all_known() {
        // Seen with the device-level survey on 2026-09-30.
        assert_eq!(wire(PAGE_CONSUMER, 0x70), BRIGHTNESS_DOWN); // F1
        assert_eq!(wire(PAGE_CONSUMER, 0x6F), BRIGHTNESS_UP); // F2
        assert_eq!(wire(PAGE_CONSUMER, 0xB6), PREVIOUS_TRACK); // F8
        assert_eq!(wire(PAGE_CONSUMER, 0xCD), PLAY_PAUSE); // F9
        assert_eq!(wire(PAGE_CONSUMER, 0xB5), NEXT_TRACK); // F10
        assert_eq!(wire(PAGE_CONSUMER, 0xE2), MUTE); // F11
        assert_eq!(wire(PAGE_CONSUMER, 0xEA), VOLUME_DOWN); // F12
        assert_eq!(wire(PAGE_CONSUMER, 0xE9), VOLUME_UP); // 13th key
        assert_eq!(wire(PAGE_CONSUMER, 0x221), SEARCH); // F18
        assert_eq!(wire(PAGE_DESKTOP, 0x9B), DO_NOT_DISTURB); // F19
    }

    #[test]
    fn linux_media_codes_seen_in_the_field_map() {
        // The four codes a Linux host logged as unmapped on 2026-09-30.
        assert_eq!(evdev_to_wire(164), Some(PLAY_PAUSE));
        assert_eq!(evdev_to_wire(165), Some(PREVIOUS_TRACK));
        assert_eq!(evdev_to_wire(114), Some(VOLUME_DOWN));
        assert_eq!(evdev_to_wire(115), Some(VOLUME_UP));
    }
}
