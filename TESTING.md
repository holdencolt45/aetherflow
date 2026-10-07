# AetherFlow — Testing Guide

**State of the project as of 2026-10-06 (see Open work below): M1 + M2 complete on Wayland, plus
a real macOS driver, a real Windows driver, a KDE/uinput fallback for
compositors that don't expose wlroots' virtual-pointer/virtual-keyboard
protocols (KWin), and GNOME through the portals.** Cross-machine mouse/keyboard sharing is expected to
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
| Live two-machine test: GNOME, both roles, against KDE Plasma | ✅ Verified 2026-10-06 on GNOME Shell 50.5 (Fedora 44) against the KDE desktop. **GNOME host to KDE client** (`main`, `b4d2d39`, against a KDE client built from `g815-keyboard`): the InputCapture portal asked once, then three crossings at the left edge, two returns by pushing back, pointer and typing reported working. **KDE host to GNOME client** (`main` on both): four crossings, three returns, entry height matching where the pointer left the host (e.g. 64.9% down the host edge landed at y=560 of 864), clicks, scroll and typing, no warnings in either log. The client injects through `/dev/uinput`, which needed an access rule first (see Prerequisites). Not checked: the uinput client's stale position after the laptop's own trackpad moves. The GNOME client first sent the host no displays, because detection only knew `hyprctl` and `kscreen-doctor`; it now falls back to the compositor's own outputs, and the KDE host shows `eDP-1` 1536x864 |
| GNOME: clipboard through the Clipboard portal | ✅ Works as a client of a KDE host, verified 2026-10-06 on `gnome-portal-clipboard`. mutter has neither data-control protocol, so GNOME uses `PortalClipboard` (`aetherflow-platform-portal`), on a RemoteDesktop portal session opened only for the clipboard. The portal asks once; later starts reuse the saved token and are silent. Text both ways; a 20 MB file from GNOME to KDE arrived with a matching SHA-256; a 64 KB file from KDE was saved under `~/Downloads` on GNOME and pasted there. **GNOME as the host** (installed service, KDE client from the command line), same day: text both ways read back at the far end, a file on the KDE clipboard saved under `~/Downloads` on GNOME, four crossings and four returns, clicks and typing, no warnings. Not run: a file near the 32 MB limit from KDE to GNOME |
| Wayland: clipboard (`ext_data_control_manager_v1`, or `zwlr_data_control_manager_v1` on compositors that only implement the older wlr protocol) | ✅ Works both directions, verified against the system clipboard on both Hyprland (`zwlr_`) and KDE/KWin (`ext_`) |
| macOS: CoreGraphics injection/capture, `pbcopy`/`pbpaste` clipboard | ✅ Implemented and run on real Apple Silicon hardware; requires the user to grant Accessibility + Input Monitoring permission to the built app (see README.md). Entry placement, return, Caps Lock sync and dragging with a button held (branch `mac-handoff-parity-2`) were run on real hardware on 2026-09-30 against a Hyprland Linux peer, in both directions. **Mac host to Linux client:** crossing at several heights, return by pushing back, Caps Lock, typing, scroll, dragging with a button held and fast crossings all behaved as expected, with no warnings in either log. **Linux host to Mac client:** placement matched the height the pointer left the host to the pixel (three crossings checked in the log) and return by pushing back worked each time; the rest was checked by hand and reported working. Media keys are covered by the `media-keys` work below |
| Windows: `SendInput` injection, `WH_MOUSE_LL` hook capture, Win32 clipboard (plain text) | ✅ Implemented, verified to compile/link/run on a real Windows 11 VM with the MSVC target (`x86_64-pc-windows-msvc` — the GNU/MinGW target crashes before `main()`, see the crate's module doc) |
| Shared folder sync | ⚠️ Partial — `--sync-dir` is wired into the CLI; underlying sync is newer than the rest of this list and less exercised in real cross-machine testing |
| Multi-monitor edge handling | ✅ Fixed as part of the KDE host-support work (see git log `5def3fa`) |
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
- **GNOME, what is left.** The installer now installs on GNOME (driver
  `gnome-portal`) and was run with `--role client --apply` on Fedora 44.
  The installed window and its background service (systemd user unit)
  were then run there as a client of the KDE host on 2026-10-06: the
  service connected at start with no portal dialog, the pointer crossed
  and returned, text went both ways and a file copied on the host arrived,
  with no warnings beyond the missing tray. GNOME has no status-notifier
  tray, so the service has no icon and the app menu is the only way to the
  window. The service was also run as the host. A GNOME client still
  injects through `/dev/uinput`; the RemoteDesktop portal session the
  clipboard already opens could inject instead and remove the udev rule.
  GNOME's InputCapture portal is version 1, so the host cannot carry the
  clipboard on its capture session and opens a second one.
- **A uinput client types with its own keyboard layout.** The host sends
  its layout, but only the Hyprland injector has a keymap to load it into;
  a KDE or GNOME client logs that it was not applied and keys follow the
  client's layout. Harmless while both machines use the same one (`us`
  on every machine tested); a host on another layout would type the wrong
  characters.
- **A clipboard file is saved again on every connect.** The side that
  holds a copied file offers it when a session starts, and the receiver
  saves it under `~/Downloads` each time (`name (2)`, `name (3)`, ...).
  Seen on GNOME on 2026-10-06; the code is shared, so it is not specific
  to it.
- **COSMIC** needs its own driver.
- **The command-line `connect` does not retry.** It exits when the host
  goes away, and a host stops listening for about a second after a peer
  drops ("Disconnected; retrying in 1s"), so a reconnect inside that
  second is refused and the client exits again. The GUI service retries.
- **Firewall check is untested with firewalld.** The installer prints
  the `ufw` and `firewalld` commands for a host; only `ufw` has run on a
  real machine. Fedora Workstation's default zone already opens ports
  1025-65535, so a GNOME host on Fedora needed no rule.
- **`g815-keyboard` is not merged.** The KDE desktop ran that branch until
  2026-10-06 and now runs `main`, so it does not forward the G815's media
  keys until the branch lands.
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
  - Fedora: `sudo dnf install protobuf-compiler protobuf-devel`
  - macOS: `brew install protobuf`
- This whole workspace, copied to each machine (git clone/pull — all machines should track the same branch)

### Linux (Wayland) machine additionally
- `sudo pacman -S base-devel cmake pkgconf wayland wayland-protocols libxkbcommon` (or your distro's equivalents; Fedora: `sudo dnf install gcc make cmake wayland-devel wayland-protocols-devel libxkbcommon-devel`)
- If the distro's own `rustc` is broken, use rustup. On CachyOS on 2026-10-06 `rust 1.99.0-1` from Arch's `extra` failed to start against CachyOS's `llvm-libs 23.1.1-2` (`symbol lookup error ... version LLVM_23.1`) with the system fully up to date
- Must be logged into a real Wayland session (not a TTY) — the driver connects to `$WAYLAND_DISPLAY`
- On KWin (KDE Plasma): input injection automatically falls back to `/dev/uinput`; the invoking user generally needs permission to open `/dev/uinput` (e.g. membership in an `input`/`uinput` group, or a udev rule) — see `aetherflow-platform-uinput`
- On Hyprland/other wlroots compositors: virtual-pointer/virtual-keyboard protocols are used directly, no extra permission needed
- On GNOME: a host captures through the InputCapture portal and a client injects through `/dev/uinput`, so a client needs the same permission as KDE. Fedora ships no rule for it (`/dev/uinput` is root-only); `aetherflow-install` prints the udev rule to add (`packaging/linux/70-aetherflow-uinput.rules`). The clipboard uses the Clipboard portal. Each portal asks the user once, in a dialog on that machine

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
- On GNOME, expect only `pointer_constraints` `true`, and the example's
  clipboard step to fail: it only exercises the Wayland driver. The portal
  paths have their own examples in `aetherflow-platform-portal/examples/`:
  `capture_probe` (host capture) and `clipboard_probe` (clipboard).
- A panic or connection error is a real bug — capture full output,
  `RUST_LOG=debug` if needed.

---

## 6. Test 3 — Unit test suite

```bash
cargo test --workspace
```

Expected: all tests pass, on Linux too (the macOS/Windows crates build
there as stubs). Counts as of 2026-10-06: `aetherflow-platform` (31),
`aetherflow-install` (17), `aetherflow` (16), `aetherflow-core` (6),
`aetherflow-platform-portal` (6), `aetherflow-platform-wayland` (5),
`aetherflow-gui` (5), `aetherflow-sync` (4). The uinput, macOS and Windows crates have no unit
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
