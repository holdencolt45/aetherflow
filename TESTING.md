# AetherFlow — Testing Guide

**State of the project as of 2026-09-29 (see Open work below): M1 + M2 complete on Wayland, plus
a real macOS driver, a real Windows driver, and a KDE/uinput fallback for
compositors that don't expose wlroots' virtual-pointer/virtual-keyboard
protocols (KWin).** Cross-machine mouse/keyboard sharing is expected to
work end-to-end on Linux↔Linux, and the macOS/Windows drivers are real
(not stubs), though less exercised in practice than the Wayland/uinput
path. Read "What actually works" below before testing.

---

## 1. What actually works right now

| Feature | Status |
|---|---|
| TLS 1.3 handshake + certificate pairing (TOFU fingerprint) | ✅ Works, tested Linux↔Linux and Linux↔macOS |
| `serve` / `connect` / `pair` / `status` CLI, with `--role`, `--edge`, `--clipboard`, `--flatten-mac-accel`, `--sync-dir` | ✅ Works — see `cargo run -p aetherflow -- serve --help` for the current flags |
| Wayland: connect + enumerate compositor globals | ✅ Works, tested on KDE/KWin and Hyprland |
| Wayland: virtual-pointer/virtual-keyboard injection | ✅ Works on compositors that expose `zwlr_virtual_pointer_manager_v1` + `zwp_virtual_keyboard_manager_v1` (Hyprland; **not** KWin) |
| KDE/KWin: input injection via `/dev/uinput` | ✅ Works — automatic fallback when the compositor lacks the wlroots virtual-input protocols; see `aetherflow-platform-uinput` |
| KDE/KWin client: pointer placed on the entry edge, push back returns control, Caps Lock follows the host | ✅ Works — absolute uinput pointer, position tracked against the monitor layout; live-verified Hyprland → KDE |
| Wayland: edge capture (layer-shell surface + pointer-constraints lock + relative-pointer motion) | ✅ Works on KDE/KWin (live-verified as host). ❌ Not used on Hyprland 0.55+, which reports the lock but never enforces it for a layer surface |
| Host capture via the InputCapture portal | ✅ Used automatically on Hyprland (or with `AETHERFLOW_FORCE_PORTAL=1`); live-verified Hyprland → KDE |
| Live two-machine test: KDE Plasma host, Hyprland client | ✅ Verified 2026-09-29 on `linux-handoff` (`afc5c00`), both machines running the GUI service: edge crossing on both monitors and both edges, return, typing, scroll, Num Lock and Caps Lock sync, file and text clipboard in both directions, trackpad use mid-session, and the client reconnecting by itself after a host restart. The uinput client's stale-position gap is not exercised by this pairing (Hyprland uses the real pointer) |
| Wayland: clipboard (`ext_data_control_manager_v1`, or `zwlr_data_control_manager_v1` on compositors that only implement the older wlr protocol) | ✅ Works both directions, verified against the system clipboard on both Hyprland (`zwlr_`) and KDE/KWin (`ext_`) |
| macOS: CoreGraphics injection/capture, `pbcopy`/`pbpaste` clipboard | ✅ Implemented and run on real Apple Silicon hardware; requires the user to grant Accessibility + Input Monitoring permission to the built app (see README.md). Entry placement, return, Caps Lock sync and dragging with a button held (branch `mac-handoff-parity-2`) were run on real hardware on 2026-09-30 against a Hyprland Linux peer, in both directions. **Mac host to Linux client:** crossing at several heights, return by pushing back, Caps Lock, typing, scroll, dragging with a button held and fast crossings all behaved as expected, with no warnings in either log. **Linux host to Mac client:** placement matched the height the pointer left the host to the pixel (three crossings checked in the log) and return by pushing back worked each time; the rest was checked by hand and reported working. Media keys are covered by the `media-keys` work below |
| KDE Plasma host (3840×2160) to Mac client (1920×1080) | ✅ The connection relays. Before the input fixes the pointer on the Mac was half speed, because the client scaled motion by its edge over the host's (`1080/2160 = 0.5`), and scroll was reversed and about 15× too fast, because wire pixels (positive = down, one notch ≈ 15) were posted as line units without flipping the sign. `pointer_scale` now defaults to 1.0 on the Mac client. Scroll is posted as pixels with the sign converted. The LaunchAgent runs the main app binary so Local Network permission is the window's; the nested service helper was denied with "No route to host". See README for `pointer_scale`, `scroll_scale`, and `invert_scroll` |
| Mac client modifiers | Implemented. The injector tracks Shift, Control, Option, Command, and Caps Lock, posts modifiers as FlagsChanged, and puts those flags on every other key. Super/Win/Meta (HID 0xE3/0xE7) is Command. `ctrl_as_cmd` in `gui.toml` defaults to false and swaps Ctrl with Command when set. Before this, a posted Command or Shift had no flags, so Meta+C typed a plain c and Shift+letter did not capitalize. Live presses (Meta+C, Meta+V, Meta+A, Meta+Tab, Shift+letter, Ctrl+C) are still Holden's |
| KDE host: inhibit shortcuts while captured | Implemented. While the pointer is on the client, the capture surface inhibits compositor shortcuts (`zwp_keyboard_shortcuts_inhibit_manager_v1`) and destroys that inhibitor when control returns, on disconnect, and on shutdown. KWin was eating Meta: the launcher opened, keyboard focus left the strip (so Meta-up was never forwarded), and `wl_pointer.leave` sent Leave, which is the only path that ends capture. The host log lines are `shortcuts inhibitor created` and `shortcuts inhibitor destroyed`. KWin 6 advertises the protocol. No KDE setting is changed. If the compositor does not advertise the manager, the log says so once and capture continues |
| Mac client, display asleep | Implemented. A sleeping panel is omitted from `CGDisplay::active_displays`, so entry failed with "no displays" and the host stayed captured. Entry now wakes the panel with `IOPMAssertionDeclareUserActivity` (local user), waits up to 2s, and sends Leave if no display becomes active. Live check is still Holden's: let the mini's display sleep, then cross from nobara. The panel should wake and the pointer should appear on the mini |
| Session liveness | Implemented. Each side sends Ping every 1s and answers with Pong. After the peer has sent a Ping or Pong, 3s with no envelope ends the session and the host releases the pointer. An older peer that never sends Ping or Pong is left connected. Live check is still Holden's: if the mini is unreachable, the pointer should be back on nobara within that timeout |
| Windows: `SendInput` injection, `WH_MOUSE_LL` hook capture, Win32 clipboard (plain text) | ✅ Implemented, verified to compile/link/run on a real Windows 11 VM with the MSVC target (`x86_64-pc-windows-msvc` — the GNU/MinGW target crashes before `main()`, see the crate's module doc) |
| Shared folder sync | ⚠️ Partial — `--sync-dir` is wired into the CLI; underlying sync is newer than the rest of this list and less exercised in real cross-machine testing |
| Multi-monitor edge handling | ✅ Fixed as part of the KDE host-support work (see git log `5def3fa`) |
| Linux host: keyboard picker and direct reading (Logitech G815: volume wheel and media keys) | ✅ Verified 2026-09-30, KDE host to Hyprland client: Auto picks the G815; 11 volume-wheel clicks moved the client only; the host's own wheel still moves the host. Play/pause works on the client; mute was forwarded but its effect was not checked; next and previous produced nothing the host saw. G-keys as F13-F17 (HID++) work but are off in the profile, because they need a mode that turns off the keyboard's lighting |
| GUI (`aetherflow-gui`) | ✅ Card layout, status pill, KDE theme support |

## Open work

This is the list of what is *not* solved. Check it before starting
something; if an item is done, move it into the table above.

- **Windows handoff hooks.** No `enter_at` (pointer not placed on
  arrival), no return events (pushing back cannot hand control back, so
  control can get stuck on Windows), no Caps Lock sync, no
  `InputCapture::release`, and a Windows host does not capture scroll.
  Mac and Linux have these; the geometry is shared in
  `aetherflow_platform::entry`.
- **Media keys, first cut (branch `media-keys`).** Volume, mute, play/pause,
  next/previous, stop, brightness and search travel as HID consumer-page
  usages (`consumer.rs`). Verified on 2026-09-30, Mac host with a Logitech MX
  Keys S for Mac to a Hyprland Linux client: volume up and down, mute and
  brightness up and down arrive and act on the client and do not also act on
  the Mac. Play/pause, next and previous were then checked against a
  browser test page: each press arrived as the matching media-session action
  and changed the video, with the counts in the Mac's log matching the page.
  Not built:
  injecting them on a Mac client (needs system-defined events), Search and
  Do Not Disturb from the Mac host, and a Windows run (Windows converts them
  through the same table but has not been tried). Keyboards seen so far:
  `docs/keyboards.md`.
- **Test the reverse Linux direction** (Hyprland host, KDE client). Only
  KDE host to Hyprland client has been run live (2026-09-29). This is the
  path that exercises the two uinput-client items below.
- **uinput client ignores two settings:** "Number pad" and "Flatten Mac
  pointer acceleration" only apply to the Hyprland injector.
- **uinput client position goes stale** if this machine's own mouse moves
  mid-session, until the next crossing.
- **GNOME** is refused by the installer: untested, though its pieces
  (portal host, uinput client) exist. **COSMIC** needs its own driver.
- **Firewall check is untested with firewalld.** The installer prints
  the `ufw` and `firewalld` commands for a host; only `ufw` has run on a
  real machine.
- **Hyprland regression** is not reported upstream
  (`CInputManager::isConstrained` ignores non-window surfaces since 0.55).
- **Shared folder sync** is lightly exercised across real machines.
- **No distro packages.** The Arch, systemd and Homebrew templates were
  unfinished and are removed; the Rust installer (`aetherflow-install`) and
  `packaging/macos/install-app.sh` are the supported install paths.
- **Windows tray icon is only tested in a VM.** The window hides to a
  notification-area icon on close (Open and Quit in its menu; Ctrl+Q also
  quits; starting the app again shows the hidden window). Checked on a
  Windows 11 VM by closing, relaunching and quitting; the icon's own menu was
  not clicked and no real Windows PC has run it. Set `AETHERFLOW_NO_TRAY=1`
  to make the window close normally. That VM has no OpenGL 2, so the window
  only starts with a software OpenGL next to the exe (Mesa, `GALLIUM_DRIVER=softpipe`).
- **Arrangement is drawn but not yet per display (issue #3).** Both sides
  send their displays in `Hello` and the view draws the peer's real displays
  at one scale. The host owns the arrangement: it sends its edge in `Hello`
  and a client shows the opposite side and cannot drag it (the client's own
  `edge` setting is not used to run a session). Still to do: place each
  display on its own, and make edge crossing pick the local and remote
  display from that arrangement (it still uses one edge and a position along
  it). Windows now sends its displays too (read from the same monitor
  layout its capture uses); not yet tried against a live host.
- **No automated end-to-end test** (two processes, simulated network);
  input capture/injection has only been verified by hand.

---

## 2. Prerequisites

### All machines
- Rust toolchain: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`, then `rustup default stable`
- `protoc` (Protocol Buffers compiler):
  - Arch/Omarchy: `sudo pacman -S protobuf`
  - macOS: `brew install protobuf`
- This whole workspace, copied to each machine (git clone/pull — all machines should track the same branch)

### Linux (Wayland) machine additionally
- `sudo pacman -S base-devel cmake pkgconf wayland wayland-protocols libxkbcommon` (or your distro's equivalents)
- Must be logged into a real Wayland session (not a TTY) — the driver connects to `$WAYLAND_DISPLAY`
- On KWin (KDE Plasma): input injection automatically falls back to `/dev/uinput`; the invoking user generally needs permission to open `/dev/uinput` (e.g. membership in an `input`/`uinput` group, or a udev rule) — see `aetherflow-platform-uinput`
- On Hyprland/other wlroots compositors: virtual-pointer/virtual-keyboard protocols are used directly, no extra permission needed

### macOS machine additionally
- Xcode Command Line Tools: `xcode-select --install`
- After building/installing the app (see README.md), grant **Accessibility** and **Input Monitoring** to it under System Settings → Privacy & Security — required for `CGEventPost`/`CGEventTapCreate` to actually take effect

### Windows machine additionally
- Visual Studio Build Tools (C++ workload) and the `x86_64-pc-windows-msvc` target — **not** MinGW/GNU, which is known to crash before `main()` with this crate's dependencies

---

## 3. Build

On **each** machine, from the workspace root:

```bash
cargo build --workspace
```

Expected: `Finished` with only warnings (dead-code warnings in the
platform-driver crates for the *other* platforms' stub fields are expected
and harmless — e.g. building on Linux will warn about unused fields in the
macOS/Windows stub structs). If it fails to compile, that's a real bug —
capture the full output.

---

## 4. Test 1 — Network handshake between two machines

**On machine A** (find its LAN IP with `ip addr` / `ifconfig` — call it `PEER_IP`):

```bash
cargo run -p aetherflow -- status
```

Copy the printed fingerprint (64 hex characters).

**On machine B:**

```bash
cargo run -p aetherflow -- status
```

Copy machine B's fingerprint too.

**Pair machine B to trust machine A** (on machine B):

```bash
cargo run -p aetherflow -- pair --name machine-a --fingerprint <MACHINE_A_FINGERPRINT>
```

**Start the server on machine A**, choosing which side is the input
source (`--role host`) vs. sink (`--role client`), and which screen edge
hands off to the peer:

```bash
cargo run -p aetherflow -- serve --addr 0.0.0.0:24800 --name machine-a --role host --edge right
```

**Connect from machine B** (the input sink, in this example):

```bash
cargo run -p aetherflow -- connect --host <PEER_IP> --port 24800 --peer machine-a --role client
```

### If it fails

- **Using the GUI service instead of the CLI:** the GUI's default listen port is **24801**, not 24800, and its role and edge come from `~/.local/share/aetherflow/gui.toml` (check `role` is `Host` on the machine with the keyboard). If a connect hangs and never completes (stuck in `SYN-SENT`, as opposed to "refused"), a firewall such as `ufw` is dropping the port.

- **Connection refused / timeout**: check the firewall on machine A allows
  the port (`sudo ufw allow 24800/tcp` or equivalent), and that both
  machines are on the same network/VLAN.
- **Fingerprint mismatch error**: wrong fingerprint pasted, or the peer's
  identity was regenerated (deleting `~/.local/share/aetherflow/` on
  Linux, or `~/Library/Application Support/aetherflow/` on macOS, wipes
  and regenerates it — don't do this between `status` and `pair`).
- Run `cargo run -p aetherflow -- serve --help` / `connect --help` for the
  full current flag list (`--clipboard`, `--flatten-mac-accel`,
  `--sync-dir`, etc.) — this doc only shows the minimum to get a session up.

---

## 5. Test 2 — Wayland driver smoke tests

From `aetherflow-platform-wayland`, inside a real Wayland session:

```bash
RUST_LOG=info cargo run -p aetherflow-platform-wayland --example smoke_inject
```

Other examples worth running for deeper checks: `capture_live` (exercises
real edge capture + pointer lock against your live session), `click_test`,
and `monitor_smoke` (multi-monitor layout detection). See
`aetherflow-platform-wayland/examples/`.

- On KWin, expect the driver to report the wlroots virtual-input protocols
  as unavailable and fall back to uinput when actually running a session
  via the `aetherflow` CLI (the Wayland examples themselves only exercise
  the Wayland protocol path, not the uinput fallback).
- On Hyprland, expect `virtual_pointer`/`virtual_keyboard`/`layer_shell`/
  `pointer_constraints`/`relative_pointer`/`data_control` all `true`.
- A panic or connection error is a real bug — capture full output,
  `RUST_LOG=debug` if needed.

---

## 6. Test 3 — Unit test suite

```bash
cargo test --workspace
```

Expected: all tests pass, on Linux too (the macOS/Windows crates build
there as stubs). Counts as of 2026-09-27: `aetherflow-platform` (17),
`aetherflow-install` (9), `aetherflow-platform-wayland` (5), `aetherflow-core` (4),
`aetherflow-sync` (4), `aetherflow-platform-portal` (4), `aetherflow` (2),
`aetherflow-gui` (2). The uinput, macOS and Windows crates have no unit
tests of their own; their pure logic lives in `aetherflow-platform`.

---

## 7. What to bring back / report

For each machine tested, capture:

1. `cargo build --workspace` output (pass/fail, full text if it fails)
2. `cargo test --workspace` output
3. The network handshake test (§4) — success or the exact error
4. Wayland smoke-test output (§5) if applicable
5. Whether real end-to-end mouse/keyboard crossing worked, and on which
   compositor/OS pairing
6. Any panics or crashes, with the full terminal output
