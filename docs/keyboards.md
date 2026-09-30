# Keyboards

What specific keyboards send, so their function keys can be mapped. Media
and system keys travel as USB HID usages: the usage page goes above the low
16 bits of the `hid_usage` field (see `aetherflow-platform/src/consumer.rs`),
so a value above `0xFFFF` is a media key and anything below it is an ordinary
keyboard usage.

To find out what a new keyboard sends on a Mac, run the service with
`AETHERFLOW_KEY_SURVEY=1`. It logs the keyboard's name, vendor and product ID
and the raw HID page and usage of every function, modifier, media and vendor
key at `info` level in `service.log`. It skips letters, digits and
punctuation so typing is not recorded.

## Logitech MX Keys S for Mac

Vendor `0x046d`, product `0xb37c`, Bluetooth Low Energy, reported as
"MX KEYS S MAC". Surveyed on macOS on 2026-09-30, function row with no Fn
held.

| Key | Printed | Sends | Forwarded |
|---|---|---|---|
| F1 | brightness down | Consumer `0x70` | yes, verified |
| F2 | brightness up | Consumer `0x6F` | yes, verified |
| F3, F4 | keyboard backlight down, up | Logitech vendor page `0xFF43` | no, it only changes the keyboard's own light |
| F5 | dictation | Control tapped twice | as two ordinary Control taps |
| F6 | emoji | Control + Command + Space | as an ordinary chord |
| F7 | mic mute | nothing seen | no |
| F8 | previous | Consumer `0xB6` | yes, verified |
| F9 | play/pause | Consumer `0xCD` | yes, verified |
| F10 | next | Consumer `0xB5` | yes, verified |
| F11 | mute | Consumer `0xE2` | yes, verified |
| F12 | volume down | Consumer `0xEA` | yes, verified |
| 13th key | volume up | Consumer `0xE9` | yes, verified |
| F13 to F15 | Easy-Switch 1 to 3 | nothing, handled by the keyboard | no |
| F16 | (notes/panel) | nothing seen | no |
| F17 | screen capture | Command + Shift + a letter or digit | as an ordinary chord |
| F18 | search | Consumer `0x221` | not yet |
| F19 | Do Not Disturb | Generic Desktop `0x9B` | not yet |

"Forwarded" is about what the Mac host sends to a client. On the Mac the
volume and brightness keys arrive as system-defined events, not key presses,
so the host's event tap handles them separately and keeps them from also
acting on the Mac while control is on the other machine.

Related work: Omarchy has Linux support for the regular, S and Mini MX Keys
but leaves out the "for Mac" version (omacom/omarchy#8610).
