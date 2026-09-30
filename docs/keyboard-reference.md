# Keyboard reference (from upstream sources, not hardware-tested)

Baseline data for major keyboard brands, gathered on 2026-09-30 from public
sources. **Nothing here has been pressed on real hardware with Aetherflow.**
Only `docs/keyboards.md` records verified keyboards (today the Logitech
MX Keys S for Mac). Treat every row below as a starting hypothesis: survey the
real keyboard (`docs/agent-keyboard-setup.md`) and move confirmed rows into
`docs/keyboards.md`.

Wire values are `(page << 16) | usage`, as in
`aetherflow-platform/src/consumer.rs`.

## Sources

- Linux `drivers/hid/hid-input.c`: consumer usage to `KEY_*` (authoritative
  for what a usage means).
- Linux `drivers/hid/hid-apple.c` and `hid-ids.h`: Apple function-key
  tables and product IDs.
- systemd `hwdb.d/60-keyboard.hwdb`: vendor quirks (Logitech, Microsoft).
- QMK `tmk_core/protocol/report.h` and `docs/keycodes.md`: the consumer
  usages QMK firmware (Keychron, most enthusiast boards) actually sends.
- Keychron/qmk_firmware and `keyboards/keychron/*/keymaps/default`.

## Consumer usages keyboards commonly send

| Usage (page 0x0C) | Meaning | Linux key | In `consumer.rs` today |
|---|---|---|---|
| `0x06F` / `0x070` | brightness up / down | `KEY_BRIGHTNESSUP/DOWN` | yes |
| `0x0B5` / `0x0B6` | next / previous track | `KEY_NEXTSONG/PREVIOUSSONG` | yes |
| `0x0B7` | stop | `KEY_STOPCD` | yes |
| `0x0CD` | play/pause | `KEY_PLAYPAUSE` | yes |
| `0x0E2` | mute | `KEY_MUTE` | yes |
| `0x0E9` / `0x0EA` | volume up / down | `KEY_VOLUMEUP/DOWN` | yes |
| `0x221` | search | `KEY_SEARCH` | yes (not forwarded yet) |
| `0x0B8` | eject | `KEY_EJECTCD` | no |
| `0x0B3` / `0x0B4` | fast forward / rewind | `KEY_FASTFORWARD/REWIND` | no |
| `0x079` / `0x07A` | keyboard backlight up / down | `KEY_KBDILLUMUP/DOWN` | no |
| `0x07C` | keyboard backlight toggle | `KEY_KBDILLUMTOGGLE` | no |
| `0x0CF` | voice command | `KEY_VOICECOMMAND` | no |
| `0x0D8` | dictate | `KEY_DICTATE` | no |
| `0x0D9` | emoji picker | `KEY_EMOJI_PICKER` | no |
| `0x18A` | mail | `KEY_MAIL` | no |
| `0x192` | calculator | `KEY_CALC` | no |
| `0x194` | local browser | `KEY_FILE` | no |
| `0x196` | internet browser | `KEY_WWW` | no |
| `0x19F` | control panel | `KEY_CONTROLPANEL` | no |
| `0x1CB` | assistant | `KEY_ASSISTANT` | no |
| `0x223` | browser home | `KEY_HOMEPAGE` | no |
| `0x29F` | show all windows (Mission Control) | `KEY_SCALE` | no |
| `0x2A0` | Launchpad (QMK name; Linux has no entry) | none | no |
| Generic Desktop `0x9B` | Do Not Disturb | `KEY_DO_NOT_DISTURB` | yes (no other platform has a key) |

The "no" rows are candidates for new `consumer.rs` rows, but only add one when
a real keyboard sends it and the client has something to do with it.

## Brands

### Apple (vendor `0x05AC`, Bluetooth `0x004C`)

Product IDs (Linux `hid-ids.h`): Aluminium wired `0x0220` ANSI, `0x0221` ISO,
`0x0222` JIS; Aluminium wireless `0x022C/D/E`; Magic Keyboard 2015 `0x0267`,
with numpad `0x026C`; 2021 `0x029C`, with Touch ID `0x029A`, with numpad
`0x029F`; 2024 `0x0320`, with Touch ID `0x0321`, with numpad `0x0322`.

Function row per Linux `hid-apple.c`: the driver's table of which media key
each F-key position stands for. Which one you get depends on the Fn setting.

| Key | 2015 Magic Keyboard | 2021 and 2024 Magic Keyboard |
|---|---|---|
| F1 / F2 | brightness down / up | brightness down / up |
| F3 | Mission Control (`KEY_SCALE`) | Mission Control (`KEY_SCALE`) |
| F4 | Dashboard (`KEY_DASHBOARD`) | search (`KEY_SEARCH`) |
| F5 | none | dictation (`KEY_MICMUTE`) |
| F6 | none | `KEY_SLEEP` in Linux (macOS may use it for Do Not Disturb; unconfirmed) |
| F7 / F8 / F9 | previous / play-pause / next | same |
| F10 / F11 / F12 | mute / volume down / volume up | same |

On a Mac host, Apple keyboards' media keys reach macOS as system-defined
events, the same path as the verified MX Keys S volume and brightness keys.
Expect F3, F4, F5 and F6 to be Apple-private and not to appear as the
consumer usages above; verify with the survey.

### Logitech (vendor `0x046D`)

Verified: MX Keys S for Mac (`0xB37C`), see `docs/keyboards.md`. The
non-Mac MX Keys / MX Keys S and MX Mechanical should send the same standard
consumer usages for volume, playback and brightness, but their function-row
layout differs (Windows-style F-keys, plus a mic-mute key, an emoji key and
Easy-Switch keys). Unverified. Logitech's programmable keys (REPROG_CONTROLS,
Logi Options+) are remapped by HID++ in software and are not visible as
standard usages; the Linux HID++ driver handles the protocol but the survey
will only see what the keyboard reports. Older Logitech boards in the hwdb use
`c0183` (consumer `0x183`, "media") and MX5000's `c1038`/`c1040` vendor keys.

### Microsoft (vendor `0x045E`)

Linux and systemd know only a few boards (Office Keyboard `0x0048`, Comfort
Keyboard `0x00E3`, Natural Ergonomic 4000 `0x00DB`). Microsoft keyboards send
the standard consumer usages for volume, mute, playback, mail (`0x18A`),
calculator (`0x192`), browser home (`0x223`) and search (`0x221`). Surface
and Sculpt models are not documented in these sources.

### Keychron (vendor `0x3434`, QMK)

Runs QMK, so its media keys are QMK consumer keycodes that map to the usages in
the table above: `KC_MUTE` `0xE2`, `KC_VOLU` `0xE9`, `KC_VOLD` `0xEA`,
`KC_MNXT` `0xB5`, `KC_MPRV` `0xB6`, `KC_MPLY` `0xCD`, `KC_BRIU` `0x6F`,
`KC_BRID` `0x70`. In the default Mac layer, F3 and F4 are Mission Control
and Launchpad (QMK `KC_MCTL`/`KC_LPAD`, usages `0x29F` and `0x2A0`). The
default keymap file also defines `KC_TASK` (Command+Tab) and `KC_FLXP`
(Command+E) as plain chords, which forward as ordinary keys. Mac and Windows
layers are switched with a hardware slider, so the survey must be run with the
slider in the position the user actually uses. Users can also remap keys with
VIA/Keychron Launcher, which changes what is sent.

### Corsair (`0x1B1C`), Razer (`0x1532`)

Linux lists the product IDs (Corsair K65/K70/K90/K95/Strafe, Razer
BlackWidow family). Their dedicated media keys are standard consumer
usages (volume wheel or keys, mute, play/pause, next, previous). Macro keys
and lighting keys are vendor-specific and handled in software; the survey
will show them as vendor pages, and they should be recorded as not forwarded.

### Others

QMK-based boards (Ducky, Glorious, Lemokey, most custom boards) use the QMK
keycode to usage mapping above. Laptop keyboards (Lenovo, Dell, HP, Asus and
others in the systemd hwdb) mostly use vendor scancodes for their special keys
and are not a fit for this table.

## What this means for a picker

The data above supports a per-keyboard profile keyed by `(vendor, product)`
that says which keys to forward and which to ignore. Because most boards send
standard usages, a generic default profile (forward everything in
`consumer.rs`) already covers most keyboards; profiles matter for the
exceptions: vendor pages to ignore, Fn-layer behaviour, and Apple-private keys.
