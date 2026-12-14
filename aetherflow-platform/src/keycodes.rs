//! Canonical USB-HID Usage Page 0x07 (Keyboard/Keypad) keycode tables.
//!
//! This is the single source of truth for the wire format's `hid_usage`
//! field (see `aetherflow-proto`'s `Key` message) -- every platform driver
//! converts its own native keycode to/from this canonical HID usage ID
//! rather than leaking OS-specific numbers onto the wire. Before this
//! module existed, each driver's `key()` silently assumed the wire value
//! was already in its own native encoding (evdev on Wayland, VK codes on
//! Windows), which only worked because every tested session so far paired
//! two machines of the *same* OS; a Wayland host talking to a Windows
//! peer would have sent evdev code 30 ("A") and had Windows try to treat
//! 30 as a Virtual-Key code (VK code 30 is unassigned) -- silent garbage
//! input, not an error.
//!
//! Scope: the common subset used by everyday typing -- letters, digits,
//! whitespace/control keys, punctuation, arrows, function keys F1-F12,
//! the eight standard modifier keys, and (evdev only, for now) the
//! numeric keypad. Codes outside this subset are rejected with a clear
//! error by each driver's `key()` rather than silently mis-mapped or
//! dropped; extending a table is just adding a match arm using the
//! reference below, not a design change.
//!
//! Reference: USB HID Usage Tables 1.12, §10 (Keyboard/Keypad Page).

/// Linux evdev keycode (`linux/input-event-codes.h` `KEY_*` constants) for
/// a HID usage ID, as consumed/produced by `zwp_virtual_keyboard_v1` and
/// libinput on Wayland.
fn hid_to_evdev_keyboard(hid_usage: u32) -> Option<u32> {
    Some(match hid_usage {
        0x04 => 30, // KEY_A
        0x05 => 48, // KEY_B
        0x06 => 46, // KEY_C
        0x07 => 32, // KEY_D
        0x08 => 18, // KEY_E
        0x09 => 33, // KEY_F
        0x0A => 34, // KEY_G
        0x0B => 35, // KEY_H
        0x0C => 23, // KEY_I
        0x0D => 36, // KEY_J
        0x0E => 37, // KEY_K
        0x0F => 38, // KEY_L
        0x10 => 50, // KEY_M
        0x11 => 49, // KEY_N
        0x12 => 24, // KEY_O
        0x13 => 25, // KEY_P
        0x14 => 16, // KEY_Q
        0x15 => 19, // KEY_R
        0x16 => 31, // KEY_S
        0x17 => 20, // KEY_T
        0x18 => 22, // KEY_U
        0x19 => 47, // KEY_V
        0x1A => 17, // KEY_W
        0x1B => 45, // KEY_X
        0x1C => 21, // KEY_Y
        0x1D => 44, // KEY_Z
        0x1E => 2,  // KEY_1
        0x1F => 3,  // KEY_2
        0x20 => 4,  // KEY_3
        0x21 => 5,  // KEY_4
        0x22 => 6,  // KEY_5
        0x23 => 7,  // KEY_6
        0x24 => 8,  // KEY_7
        0x25 => 9,  // KEY_8
        0x26 => 10, // KEY_9
        0x27 => 11, // KEY_0
        0x28 => 28, // KEY_ENTER
        0x29 => 1,  // KEY_ESC
        0x2A => 14, // KEY_BACKSPACE
        0x2B => 15, // KEY_TAB
        0x2C => 57, // KEY_SPACE
        0x2D => 12, // KEY_MINUS
        0x2E => 13, // KEY_EQUAL
        0x2F => 26, // KEY_LEFTBRACE
        0x30 => 27, // KEY_RIGHTBRACE
        0x31 => 43, // KEY_BACKSLASH
        0x33 => 39, // KEY_SEMICOLON
        0x34 => 40, // KEY_APOSTROPHE
        0x35 => 41, // KEY_GRAVE
        0x36 => 51, // KEY_COMMA
        0x37 => 52, // KEY_DOT
        0x38 => 53, // KEY_SLASH
        0x39 => 58, // KEY_CAPSLOCK
        0x3A => 59, // KEY_F1
        0x3B => 60, // KEY_F2
        0x3C => 61, // KEY_F3
        0x3D => 62, // KEY_F4
        0x3E => 63, // KEY_F5
        0x3F => 64, // KEY_F6
        0x40 => 65, // KEY_F7
        0x41 => 66, // KEY_F8
        0x42 => 67, // KEY_F9
        0x43 => 68, // KEY_F10
        0x44 => 87, // KEY_F11
        0x45 => 88, // KEY_F12
        0x68..=0x6F => 183 + (hid_usage - 0x68), // KEY_F13..KEY_F20
        0x4F => 106, // KEY_RIGHT
        0x50 => 105, // KEY_LEFT
        0x51 => 108, // KEY_DOWN
        0x52 => 103, // KEY_UP
        0xE0 => 29,  // KEY_LEFTCTRL
        0xE1 => 42,  // KEY_LEFTSHIFT
        0xE2 => 56,  // KEY_LEFTALT
        0xE3 => 125, // KEY_LEFTMETA
        0xE4 => 97,  // KEY_RIGHTCTRL
        0xE5 => 54,  // KEY_RIGHTSHIFT
        0xE6 => 100, // KEY_RIGHTALT
        0xE7 => 126, // KEY_RIGHTMETA
        // Keypad. A machine with no number pad still has to type these
        // when the other computer's keyboard has one.
        0x53 => 69,  // KEY_NUMLOCK
        0x54 => 98,  // KEY_KPSLASH
        0x55 => 55,  // KEY_KPASTERISK
        0x56 => 74,  // KEY_KPMINUS
        0x57 => 78,  // KEY_KPPLUS
        0x58 => 96,  // KEY_KPENTER
        0x59 => 79,  // KEY_KP1
        0x5A => 80,  // KEY_KP2
        0x5B => 81,  // KEY_KP3
        0x5C => 75,  // KEY_KP4
        0x5D => 76,  // KEY_KP5
        0x5E => 77,  // KEY_KP6
        0x5F => 71,  // KEY_KP7
        0x60 => 72,  // KEY_KP8
        0x61 => 73,  // KEY_KP9
        0x62 => 82,  // KEY_KP0
        0x63 => 83,  // KEY_KPDOT
        _ => return None,
    })
}

/// Inverse of [`hid_to_evdev`], for the Wayland capture side once a real
/// keyboard-capture mechanism exists there (see this crate's module doc
/// for why that's not implemented yet).
fn evdev_to_hid_keyboard(evdev_code: u32) -> Option<u32> {
    // Small table, built by inverting hid_to_evdev's match arms by hand
    // rather than at runtime -- kept in sync manually; a unit test below
    // asserts the two tables round-trip for every entry.
    Some(match evdev_code {
        30 => 0x04,
        48 => 0x05,
        46 => 0x06,
        32 => 0x07,
        18 => 0x08,
        33 => 0x09,
        34 => 0x0A,
        35 => 0x0B,
        23 => 0x0C,
        36 => 0x0D,
        37 => 0x0E,
        38 => 0x0F,
        50 => 0x10,
        49 => 0x11,
        24 => 0x12,
        25 => 0x13,
        16 => 0x14,
        19 => 0x15,
        31 => 0x16,
        20 => 0x17,
        22 => 0x18,
        47 => 0x19,
        17 => 0x1A,
        45 => 0x1B,
        21 => 0x1C,
        44 => 0x1D,
        2 => 0x1E,
        3 => 0x1F,
        4 => 0x20,
        5 => 0x21,
        6 => 0x22,
        7 => 0x23,
        8 => 0x24,
        9 => 0x25,
        10 => 0x26,
        11 => 0x27,
        28 => 0x28,
        1 => 0x29,
        14 => 0x2A,
        15 => 0x2B,
        57 => 0x2C,
        12 => 0x2D,
        13 => 0x2E,
        26 => 0x2F,
        27 => 0x30,
        43 => 0x31,
        39 => 0x33,
        40 => 0x34,
        41 => 0x35,
        51 => 0x36,
        52 => 0x37,
        53 => 0x38,
        58 => 0x39,
        59 => 0x3A,
        60 => 0x3B,
        61 => 0x3C,
        62 => 0x3D,
        63 => 0x3E,
        64 => 0x3F,
        65 => 0x40,
        66 => 0x41,
        67 => 0x42,
        68 => 0x43,
        87 => 0x44,
        88 => 0x45,
        183..=190 => 0x68 + (evdev_code - 183), // KEY_F13..KEY_F20
        106 => 0x4F,
        105 => 0x50,
        108 => 0x51,
        103 => 0x52,
        29 => 0xE0,
        42 => 0xE1,
        56 => 0xE2,
        125 => 0xE3,
        97 => 0xE4,
        54 => 0xE5,
        100 => 0xE6,
        126 => 0xE7,
        69 => 0x53,
        98 => 0x54,
        55 => 0x55,
        74 => 0x56,
        78 => 0x57,
        96 => 0x58,
        79 => 0x59,
        80 => 0x5A,
        81 => 0x5B,
        75 => 0x5C,
        76 => 0x5D,
        77 => 0x5E,
        71 => 0x5F,
        72 => 0x60,
        73 => 0x61,
        82 => 0x62,
        83 => 0x63,
        _ => return None,
    })
}

/// Windows Virtual-Key code (`winuser.h` `VK_*` constants) for a HID usage
/// ID, as consumed/produced by `SendInput`/`WH_KEYBOARD_LL`.
fn hid_to_vk_keyboard(hid_usage: u32) -> Option<u32> {
    Some(match hid_usage {
        0x04..=0x1D => 0x41 + (hid_usage - 0x04), // A-Z: VK_A=0x41..VK_Z=0x5A
        0x1E..=0x26 => 0x31 + (hid_usage - 0x1E),  // 1-9: VK_1=0x31..VK_9=0x39
        0x27 => 0x30,                              // 0: VK_0
        0x28 => 0x0D, // VK_RETURN
        0x29 => 0x1B, // VK_ESCAPE
        0x2A => 0x08, // VK_BACK
        0x2B => 0x09, // VK_TAB
        0x2C => 0x20, // VK_SPACE
        0x2D => 0xBD, // VK_OEM_MINUS
        0x2E => 0xBB, // VK_OEM_PLUS
        0x2F => 0xDB, // VK_OEM_4 ([)
        0x30 => 0xDD, // VK_OEM_6 (])
        0x31 => 0xDC, // VK_OEM_5 (\)
        0x33 => 0xBA, // VK_OEM_1 (;)
        0x34 => 0xDE, // VK_OEM_7 (')
        0x35 => 0xC0, // VK_OEM_3 (`)
        0x36 => 0xBC, // VK_OEM_COMMA
        0x37 => 0xBE, // VK_OEM_PERIOD
        0x38 => 0xBF, // VK_OEM_2 (/)
        0x39 => 0x14, // VK_CAPITAL
        0x3A..=0x45 => 0x70 + (hid_usage - 0x3A), // F1-F12: VK_F1=0x70..VK_F12=0x7B
        0x68..=0x6F => 0x7C + (hid_usage - 0x68), // F13-F20: VK_F13=0x7C..VK_F20=0x83
        0x4F => 0x27, // VK_RIGHT
        0x50 => 0x25, // VK_LEFT
        0x51 => 0x28, // VK_DOWN
        0x52 => 0x26, // VK_UP
        0xE0 => 0xA2, // VK_LCONTROL
        0xE1 => 0xA0, // VK_LSHIFT
        0xE2 => 0xA4, // VK_LMENU (Alt)
        0xE3 => 0x5B, // VK_LWIN
        0xE4 => 0xA3, // VK_RCONTROL
        0xE5 => 0xA1, // VK_RSHIFT
        0xE6 => 0xA5, // VK_RMENU (Alt)
        0xE7 => 0x5C, // VK_RWIN
        _ => return None,
    })
}

/// Inverse of [`hid_to_vk`], for the Windows `WH_KEYBOARD_LL` capture side.
fn vk_to_hid_keyboard(vk_code: u32) -> Option<u32> {
    Some(match vk_code {
        0x41..=0x5A => 0x04 + (vk_code - 0x41), // A-Z
        0x31..=0x39 => 0x1E + (vk_code - 0x31), // 1-9
        0x30 => 0x27,                            // 0
        0x0D => 0x28, // Enter
        0x1B => 0x29, // Escape
        0x08 => 0x2A, // Backspace
        0x09 => 0x2B, // Tab
        0x20 => 0x2C, // Space
        0xBD => 0x2D, // -
        0xBB => 0x2E, // =
        0xDB => 0x2F, // [
        0xDD => 0x30, // ]
        0xDC => 0x31, // \
        0xBA => 0x33, // ;
        0xDE => 0x34, // '
        0xC0 => 0x35, // `
        0xBC => 0x36, // ,
        0xBE => 0x37, // .
        0xBF => 0x38, // /
        0x14 => 0x39, // Caps Lock
        0x70..=0x7B => 0x3A + (vk_code - 0x70), // F1-F12
        0x7C..=0x83 => 0x68 + (vk_code - 0x7C), // F13-F20
        0x27 => 0x4F, // Right
        0x25 => 0x50, // Left
        0x28 => 0x51, // Down
        0x26 => 0x52, // Up
        0xA2 => 0xE0, // L-Ctrl
        0xA0 => 0xE1, // L-Shift
        0xA4 => 0xE2, // L-Alt
        0x5B => 0xE3, // L-Win
        0xA3 => 0xE4, // R-Ctrl
        0xA1 => 0xE5, // R-Shift
        0xA5 => 0xE6, // R-Alt
        0x5C => 0xE7, // R-Win
        _ => return None,
    })
}

/// macOS virtual keycode (`Carbon HIToolbox/Events.h` `kVK_*` constants)
/// for a HID usage ID, as consumed/produced by `CGEvent`. Kept here as the
/// canonical copy; `aetherflow-platform-macos` re-exports/uses this
/// directly instead of keeping its own separate table, so the inject and
/// capture directions can never silently drift apart from each other.
pub fn hid_to_macos(hid_usage: u32) -> Option<u16> {
    Some(match hid_usage {
        0x04 => 0x00, // A
        0x05 => 0x0B, // B
        0x06 => 0x08, // C
        0x07 => 0x02, // D
        0x08 => 0x0E, // E
        0x09 => 0x03, // F
        0x0A => 0x05, // G
        0x0B => 0x04, // H
        0x0C => 0x22, // I
        0x0D => 0x26, // J
        0x0E => 0x28, // K
        0x0F => 0x25, // L
        0x10 => 0x2E, // M
        0x11 => 0x2D, // N
        0x12 => 0x1F, // O
        0x13 => 0x23, // P
        0x14 => 0x0C, // Q
        0x15 => 0x0F, // R
        0x16 => 0x01, // S
        0x17 => 0x11, // T
        0x18 => 0x20, // U
        0x19 => 0x09, // V
        0x1A => 0x0D, // W
        0x1B => 0x07, // X
        0x1C => 0x10, // Y
        0x1D => 0x06, // Z
        0x1E => 0x12, // 1
        0x1F => 0x13, // 2
        0x20 => 0x14, // 3
        0x21 => 0x15, // 4
        0x22 => 0x17, // 5
        0x23 => 0x16, // 6
        0x24 => 0x1A, // 7
        0x25 => 0x1C, // 8
        0x26 => 0x19, // 9
        0x27 => 0x1D, // 0
        0x28 => 0x24, // Enter/Return
        0x29 => 0x35, // Escape
        0x2A => 0x33, // Backspace/Delete
        0x2B => 0x30, // Tab
        0x2C => 0x31, // Space
        0x2D => 0x1B, // - (minus)
        0x2E => 0x18, // = (equals)
        0x2F => 0x21, // [ (left bracket)
        0x30 => 0x1E, // ] (right bracket)
        0x31 => 0x2A, // \ (backslash)
        0x33 => 0x29, // ; (semicolon)
        0x34 => 0x27, // ' (quote)
        0x35 => 0x32, // ` (grave)
        0x36 => 0x2B, // , (comma)
        0x37 => 0x2F, // . (period)
        0x38 => 0x2C, // / (slash)
        0x39 => 0x39, // Caps Lock
        0x3A => 0x7A, // F1
        0x3B => 0x78, // F2
        0x3C => 0x63, // F3
        0x3D => 0x76, // F4
        0x3E => 0x60, // F5
        0x3F => 0x61, // F6
        0x40 => 0x62, // F7
        0x41 => 0x64, // F8
        0x42 => 0x65, // F9
        0x43 => 0x6D, // F10
        0x44 => 0x67, // F11
        0x45 => 0x6F, // F12
        0x68 => 0x69, // F13 (kVK_F13)
        0x69 => 0x6B, // F14
        0x6A => 0x71, // F15
        0x6B => 0x6A, // F16
        0x6C => 0x40, // F17
        0x6D => 0x4F, // F18
        0x6E => 0x50, // F19
        0x6F => 0x5A, // F20
        0x4F => 0x7C, // Right Arrow
        0x50 => 0x7B, // Left Arrow
        0x51 => 0x7D, // Down Arrow
        0x52 => 0x7E, // Up Arrow
        0xE0 => 0x3B, // Left Control
        0xE1 => 0x38, // Left Shift
        0xE2 => 0x3A, // Left Option/Alt
        0xE3 => 0x37, // Left Command/GUI
        0xE4 => 0x3E, // Right Control
        0xE5 => 0x3C, // Right Shift
        0xE6 => 0x3D, // Right Option/Alt
        0xE7 => 0x36, // Right Command/GUI
        // Keypad. Values are the kVK_ANSI_Keypad* codes Deskflow uses
        // (Clear is 0x47). A host keyboard's number pad must survive
        // even when this Mac has no pad of its own.
        0x53 => 0x47,
        0x54 => 0x4B,
        0x55 => 0x43,
        0x56 => 0x4E,
        0x57 => 0x45,
        0x58 => 0x4C,
        0x59 => 0x53,
        0x5A => 0x54,
        0x5B => 0x55,
        0x5C => 0x56,
        0x5D => 0x57,
        0x5E => 0x58,
        0x5F => 0x59,
        0x60 => 0x5B,
        0x61 => 0x5C,
        0x62 => 0x52,
        0x63 => 0x41,
        _ => return None,
    })
}

/// Inverse of [`hid_to_macos`], for the macOS `CGEventTap` capture side.
pub fn macos_to_hid(keycode: u16) -> Option<u32> {
    Some(match keycode {
        0x00 => 0x04,
        0x0B => 0x05,
        0x08 => 0x06,
        0x02 => 0x07,
        0x0E => 0x08,
        0x03 => 0x09,
        0x05 => 0x0A,
        0x04 => 0x0B,
        0x22 => 0x0C,
        0x26 => 0x0D,
        0x28 => 0x0E,
        0x25 => 0x0F,
        0x2E => 0x10,
        0x2D => 0x11,
        0x1F => 0x12,
        0x23 => 0x13,
        0x0C => 0x14,
        0x0F => 0x15,
        0x01 => 0x16,
        0x11 => 0x17,
        0x20 => 0x18,
        0x09 => 0x19,
        0x0D => 0x1A,
        0x07 => 0x1B,
        0x10 => 0x1C,
        0x06 => 0x1D,
        0x12 => 0x1E,
        0x13 => 0x1F,
        0x14 => 0x20,
        0x15 => 0x21,
        0x17 => 0x22,
        0x16 => 0x23,
        0x1A => 0x24,
        0x1C => 0x25,
        0x19 => 0x26,
        0x1D => 0x27,
        0x24 => 0x28,
        0x35 => 0x29,
        0x33 => 0x2A,
        0x30 => 0x2B,
        0x31 => 0x2C,
        0x1B => 0x2D,
        0x18 => 0x2E,
        0x21 => 0x2F,
        0x1E => 0x30,
        0x2A => 0x31,
        0x29 => 0x33,
        0x27 => 0x34,
        0x32 => 0x35,
        0x2B => 0x36,
        0x2F => 0x37,
        0x2C => 0x38,
        0x39 => 0x39,
        0x7A => 0x3A,
        0x78 => 0x3B,
        0x63 => 0x3C,
        0x76 => 0x3D,
        0x60 => 0x3E,
        0x61 => 0x3F,
        0x62 => 0x40,
        0x64 => 0x41,
        0x65 => 0x42,
        0x6D => 0x43,
        0x67 => 0x44,
        0x6F => 0x45,
        0x69 => 0x68, // F13
        0x6B => 0x69, // F14
        0x71 => 0x6A, // F15
        0x6A => 0x6B, // F16
        0x40 => 0x6C, // F17
        0x4F => 0x6D, // F18
        0x50 => 0x6E, // F19
        0x5A => 0x6F, // F20
        0x7C => 0x4F,
        0x7B => 0x50,
        0x7D => 0x51,
        0x7E => 0x52,
        0x3B => 0xE0,
        0x38 => 0xE1,
        0x3A => 0xE2,
        0x37 => 0xE3,
        0x3E => 0xE4,
        0x3C => 0xE5,
        0x3D => 0xE6,
        0x36 => 0xE7,
        0x47 => 0x53,
        0x4B => 0x54,
        0x43 => 0x55,
        0x4E => 0x56,
        0x45 => 0x57,
        0x4C => 0x58,
        0x53 => 0x59,
        0x54 => 0x5A,
        0x55 => 0x5B,
        0x56 => 0x5C,
        0x57 => 0x5D,
        0x58 => 0x5E,
        0x59 => 0x5F,
        0x5B => 0x60,
        0x5C => 0x61,
        0x52 => 0x62,
        0x41 => 0x63,
        _ => return None,
    })
}

/// Linux evdev keycode for a wire `hid_usage`: a keyboard usage or, above 16
/// bits, a media key (see `consumer`).
pub fn hid_to_evdev(hid_usage: u32) -> Option<u32> {
    if crate::consumer::is_wire(hid_usage) {
        crate::consumer::wire_to_evdev(hid_usage)
    } else {
        hid_to_evdev_keyboard(hid_usage)
    }
}

/// The wire `hid_usage` for a Linux evdev keycode, including media keys.
pub fn evdev_to_hid(evdev_code: u32) -> Option<u32> {
    evdev_to_hid_keyboard(evdev_code).or_else(|| crate::consumer::evdev_to_wire(evdev_code))
}

/// Windows virtual-key code for a wire `hid_usage`, including media keys.
pub fn hid_to_vk(hid_usage: u32) -> Option<u32> {
    if crate::consumer::is_wire(hid_usage) {
        crate::consumer::wire_to_vk(hid_usage)
    } else {
        hid_to_vk_keyboard(hid_usage)
    }
}

/// The wire `hid_usage` for a Windows virtual-key code, including media keys.
pub fn vk_to_hid(vk_code: u32) -> Option<u32> {
    vk_to_hid_keyboard(vk_code).or_else(|| crate::consumer::vk_to_wire(vk_code))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every HID usage this module claims to support must round-trip
    /// through each platform's forward+inverse table pair. This is the
    /// test that would have caught a typo'd reverse-table entry before it
    /// silently mis-mapped one specific key on one specific platform.
    const ALL_HID_USAGES: &[u32] = &[
        0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x12,
        0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F, 0x20, 0x21,
        0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x30,
        0x31, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40,
        0x41, 0x42, 0x43, 0x44, 0x45, 0x4F, 0x50, 0x51, 0x52, 0xE0, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5,
        0xE6, 0xE7, 0x68, 0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F,
    ];

    #[test]
    fn evdev_round_trips_for_every_supported_hid_usage() {
        for &hid in ALL_HID_USAGES {
            let evdev = hid_to_evdev(hid).unwrap_or_else(|| panic!("hid_to_evdev missing 0x{hid:02x}"));
            let back = evdev_to_hid(evdev).unwrap_or_else(|| panic!("evdev_to_hid missing evdev {evdev}"));
            assert_eq!(back, hid, "evdev round-trip mismatch for HID 0x{hid:02x}");
        }
    }

    /// Numeric keypad HID usages -- evdev-only for now (see module doc), so
    /// kept out of [`ALL_HID_USAGES`] rather than failing the vk/macOS
    /// round-trip tests, which don't have keypad entries yet.
    const KEYPAD_HID_USAGES: &[u32] = &[
        0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x5B, 0x5C, 0x5D, 0x5E, 0x5F, 0x60, 0x61,
        0x62, 0x63,
    ];

    #[test]
    fn evdev_round_trips_for_every_supported_keypad_usage() {
        for &hid in KEYPAD_HID_USAGES {
            let evdev = hid_to_evdev(hid).unwrap_or_else(|| panic!("hid_to_evdev missing 0x{hid:02x}"));
            let back = evdev_to_hid(evdev).unwrap_or_else(|| panic!("evdev_to_hid missing evdev {evdev}"));
            assert_eq!(back, hid, "evdev round-trip mismatch for HID 0x{hid:02x}");
        }
    }

    #[test]
    fn vk_round_trips_for_every_supported_hid_usage() {
        for &hid in ALL_HID_USAGES {
            let vk = hid_to_vk(hid).unwrap_or_else(|| panic!("hid_to_vk missing 0x{hid:02x}"));
            let back = vk_to_hid(vk).unwrap_or_else(|| panic!("vk_to_hid missing vk 0x{vk:02x}"));
            assert_eq!(back, hid, "vk round-trip mismatch for HID 0x{hid:02x}");
        }
    }

    #[test]
    fn macos_round_trips_for_every_supported_hid_usage() {
        for &hid in ALL_HID_USAGES {
            let mac = hid_to_macos(hid).unwrap_or_else(|| panic!("hid_to_macos missing 0x{hid:02x}"));
            let back = macos_to_hid(mac).unwrap_or_else(|| panic!("macos_to_hid missing keycode 0x{mac:02x}"));
            assert_eq!(back, hid, "macos round-trip mismatch for HID 0x{hid:02x}");
        }
    }

    #[test]
    fn keypad_round_trips_on_evdev_and_macos() {
        for hid in 0x53..=0x63 {
            let evdev = hid_to_evdev(hid).unwrap_or_else(|| panic!("hid_to_evdev missing 0x{hid:02x}"));
            let back = evdev_to_hid(evdev).unwrap_or_else(|| panic!("evdev_to_hid missing {evdev}"));
            assert_eq!(back, hid, "evdev keypad mismatch for 0x{hid:02x}");
            let mac = hid_to_macos(hid).unwrap_or_else(|| panic!("hid_to_macos missing 0x{hid:02x}"));
            let back = macos_to_hid(mac).unwrap_or_else(|| panic!("macos_to_hid missing 0x{mac:02x}"));
            assert_eq!(back, hid, "macos keypad mismatch for 0x{hid:02x}");
        }
    }
}
