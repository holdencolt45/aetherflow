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

## Logitech G815 (clicky), on a Linux host

Vendor `0x046d`, product `0xc33f`, USB. Probed on a KDE Plasma host
(CachyOS) on 2026-09-30. The profile is `logitech-g815`; Auto picks it when
the keyboard is connected.

The keyboard is two USB interfaces. Interface 0 is the typing keys and goes
through the desktop like any keyboard. Interface 1 carries the volume wheel
and media keys, and the HID++ channel used for the G-keys. A profile marked
`direct` makes the host read the media interface itself, only while it
controls the other computer, and take the media keys so they do not also act
on the host.

| Key | Sends | Forwarded |
|---|---|---|
| Volume wheel | `KEY_VOLUMEUP` / `KEY_VOLUMEDOWN` on interface 1 | yes, verified: 11 clicks on the KDE host raised a Hyprland client 40% to 95% and left the host's volume alone |
| Mute | `KEY_MUTE`, same interface | forwarded (two presses logged); the client's state was not checked |
| Play/pause | Consumer `0xCD` | forwarded (two presses logged on the host); the client's player was not checked |
| Next, previous | the same interface's Consumer usages | no press was seen by the host, so untested |
| G1 to G5 | its onboard profile types `1` to `5` | as those digits, the way the keyboard sends them; not reprogrammed |
| M1 to M3, MR, Game Mode, backlight | handled by the keyboard | no |

### Why the G-keys and lighting are left alone

The keyboard can be made to send G1 to G5 as distinct keys (HID++ G-key
software mode, feature `0x8010`, notifications with mask `0x01`..`0x10`), and
the driver can forward them as F13 to F17 (`gkeys = 5` in the profile). That
was built and verified on 2026-09-30. But while they are distinct the
keyboard also types the digits, unless it is put in HID++ host mode
(feature `0x8100`, mode 2), and host mode turns off the keyboard's stored
lighting profile. Lighting is left to the keyboard, so the shipped profile
has `gkeys = 0`. Set it to 5 to get F13 to F17 at the cost of the backlight
going out while the client has control. If a service was stopped while in host
mode the keyboard can stay there; set mode 1 (function 1 of feature `0x8100`
with parameter 1), or unplug it.

### Permissions

A user cannot read a keyboard's device nodes by default. Install the udev
rule once, as root, and unplug and replug or run the trigger:

```
sudo install -m644 packaging/linux/70-aetherflow-g815.rules /etc/udev/rules.d/
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=input --subsystem-match=hidraw
```

The rule names this keyboard only: read access to a keyboard is read access
to everything typed on it. Without it the service logs
"no permission to read /dev/input/eventN" once and the keyboard works as
before, minus the extra keys.
