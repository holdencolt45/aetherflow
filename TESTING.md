# AetherFlow — Install & Testing Instructions (office trip)

**State of the project as of this build: early M0/M1.** This is NOT yet a
usable KVM. Read "What actually works" below before testing so expectations
are set correctly — the goal of tomorrow's session is to validate the network
handshake cross-platform and see what the Wayland driver reports on real
Hyprland, not to move a mouse between machines yet.

---

## 1. What actually works right now

| Feature | Status |
|---|---|
| TLS 1.3 handshake + certificate pairing (TOFU fingerprint) | ✅ Works, tested Linux↔Linux |
| `serve` / `connect` / `pair` / `status` CLI | ✅ Works |
| Hello protocol exchange over the wire | ✅ Works |
| Wayland: connect + enumerate compositor globals | ✅ Works, tested on KDE/KWin |
| Wayland: bind virtual-pointer/virtual-keyboard **if compositor supports them** | ✅ Code path works; **needs Hyprland to verify** (KWin doesn't expose these protocols) |
| Wayland: actually move the mouse / type a key | ⚠️ Requests are sent, but no keymap is uploaded yet — a real compositor will likely reject `key` events. Mouse `motion`/`button`/`scroll` should work if Hyprland exposes the protocol. |
| Wayland: edge capture (detect cursor hitting screen edge) | ❌ Not implemented (stub, logs a warning) |
| Wayland: clipboard | ❌ Not implemented (stub) |
| macOS: anything (CoreGraphics injection/capture/clipboard) | ❌ Not implemented — compiles, but every call just logs a warning and does nothing |
| Shared folder sync | ❌ Not implemented (only a tested file-hash helper exists) |
| Cross-machine mouse/keyboard sharing end-to-end | ❌ Not yet possible |

**Bottom line for tomorrow:** you can test the network layer between the Mac
and the Omarchy box, and you can see what the Omarchy box's Wayland driver
detects/does on real Hyprland (which is new information — this was built and
tested against KWin, not Hyprland). The Mac side of input will not do
anything yet.

---

## 2. Prerequisites

### Both machines
- Rust toolchain: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`, then `rustup default stable`
- `protoc` (Protocol Buffers compiler):
  - Omarchy/Arch: `sudo pacman -S protobuf`
  - macOS: `brew install protobuf`
- This whole `kbm` folder, copied to both machines (USB stick / git / rsync — whatever's easiest)

### Omarchy (Hyprland) machine additionally
- `sudo pacman -S base-devel cmake pkgconf wayland wayland-protocols libxkbcommon`
- Must be logged into an actual Hyprland session (not a TTY) — the driver connects to `$WAYLAND_DISPLAY`
- Optional sanity check before building: `echo $WAYLAND_DISPLAY` should print something (e.g. `wayland-1`)

### Mac (Apple Silicon) machine additionally
- Xcode Command Line Tools: `xcode-select --install`
- Nothing else — the macOS driver crate builds fine, it just doesn't do anything real yet

---

## 3. Build

On **each** machine, from inside the `kbm` folder:

```bash
cargo build --workspace
```

Expected: `Finished` with only warnings (dead-code warnings in the platform
driver crates are expected and harmless). If it fails to compile, that's a
real bug — capture the full output.

Also build the examples (needed for step 5):

```bash
cargo build --workspace --examples
```

---

## 4. Test 1 — Network handshake between the two machines

This is the main thing worth validating tomorrow: a real TLS pairing and
handshake between an actual Mac and an actual Omarchy box, on a real network,
instead of localhost.

**On the Omarchy machine** (find its LAN IP first with `ip addr` — call it
`OMARCHY_IP`):

```bash
cargo run -p aetherflow -- status
```

Copy the printed fingerprint (64 hex characters).

**On the Mac:**

```bash
cargo run -p aetherflow -- status
```

Copy the Mac's fingerprint too.

**Pair the Mac to trust the Omarchy machine** (on the Mac):

```bash
cargo run -p aetherflow -- pair --name omarchy-box --fingerprint <OMARCHY_FINGERPRINT_FROM_ABOVE>
```

**Start the server on the Omarchy machine:**

```bash
cargo run -p aetherflow -- serve --addr 0.0.0.0:24800 --name omarchy-box
```

Leave it running. It should print:
```
INFO aetherflow: AetherFlow serving on 0.0.0.0:24800
INFO aetherflow_core::network: Listening on 0.0.0.0:24800
```

**Connect from the Mac** (in a new terminal):

```bash
cargo run -p aetherflow -- connect --host <OMARCHY_IP> --port 24800 --peer omarchy-box
```

### Expected success output

Mac side:
```
INFO aetherflow: Connecting to omarchy-box at <ip>:24800...
INFO aetherflow: TLS handshake complete with 'omarchy-box'.
INFO aetherflow: Peer identified as 'omarchy-box' (protocol v1)
INFO aetherflow: Connected and paired with 'omarchy-box'.
```

Omarchy side (in the `serve` terminal):
```
INFO aetherflow_core::network: New connection from <mac-ip>:<port>
INFO aetherflow_core::network: TLS handshake complete
INFO aetherflow_core::network: Peer identified as 'client' (protocol v1)
```

### If it fails

- **Connection refused / timeout**: check firewall on the Omarchy box allows
  port 24800 (`sudo ufw allow 24800/tcp` or equivalent), and that both
  machines are actually on the same network/VLAN.
- **Fingerprint mismatch error**: you pasted the wrong fingerprint, or the
  Omarchy machine's identity was regenerated (deleting
  `~/.local/share/aetherflow/` on Linux or
  `~/Library/Application Support/aetherflow/` on macOS wipes and regenerates
  it — don't do this between `status` and `pair`).
- **Note**: the current `connect` command doesn't check the peer's hostname
  against anything DNS-related, so it's fine that `--host` is a bare IP.

---

## 5. Test 2 — Wayland protocol probe on real Hyprland

This is the interesting new data point: what does Hyprland actually expose,
compared to the KWin session this was developed against.

**On the Omarchy machine, inside a real Hyprland session:**

```bash
cargo run -p aetherflow-platform-wayland --example list_globals
```

This dumps every Wayland global the compositor advertises. Save the full
output (`... > hyprland-globals.txt`) — worth bringing back for the record.

Then run the actual driver smoke test:

```bash
RUST_LOG=info cargo run -p aetherflow-platform-wayland --example smoke_inject
```

### What to look for

```
Available protocols on this compositor: AvailableProtocols {
    virtual_pointer: ...,
    virtual_keyboard: ...,
    layer_shell: ...,
    pointer_constraints: ...,
    relative_pointer: ...,
    data_control: ...,
}
```

- If `virtual_pointer: true` and `virtual_keyboard: true` — that's the
  important confirmation that Hyprland supports what this project needs (KWin
  did not). This is genuinely new information from testing on real hardware.
- The example then sends a few mouse/keyboard commands. **Nothing on screen
  is expected to move** — even if `virtual_pointer` is `true`, the compositor
  requires the pointer to be moved via `motion` deltas that accumulate against
  its internal cursor state, and no other app is watching for it in a way
  that's visually obvious in a 200ms window. What matters is whether the log
  shows `WARN ... no backing protocol object` (protocol unavailable, expected
  and fine) versus no warning at all (protocol was there and the request was
  sent without erroring — also fine, that's success for this stage).
- If the process panics or the connection errors out, that's a real bug —
  capture the full output including `RUST_LOG=debug` if needed.

---

## 6. Test 3 — Unit test suite on both machines

Quick sanity check that nothing platform-specific broke:

```bash
cargo test --workspace
```

Expected: all tests pass (currently 4 real tests total: codec round-trip,
codec truncation handling, cert generation/reload, file hashing). Should be
identical on both machines since none of these tests touch platform-specific
code yet.

---

## 7. What NOT to expect

- Do not expect the mouse or keyboard to actually cross between the two
  machines — that requires M2 (edge capture) which isn't built yet.
- Do not expect clipboard sync — not built.
- Do not expect anything to happen on the Mac side beyond the network
  handshake — the macOS input driver is an unimplemented stub.
- Do not test the packaging files (`packaging/arch/PKGBUILD`, Homebrew
  formula, etc.) yet — they reference a `v0.1.0` GitHub release that doesn't
  exist. They're written for when there's something to release.

---

## 8. What to bring back / report

For each machine, please capture:

1. `cargo build --workspace` output (pass/fail, full text if it fails)
2. `cargo test --workspace` output
3. The network handshake test (§4) — success or the exact error
4. `list_globals` full output from the Hyprland machine (§5) — this is the
   most valuable single piece of data, it tells us exactly which Wayland
   protocols we can rely on
5. `smoke_inject` output from the Hyprland machine
6. Any panics or crashes, with the full terminal output

This will directly decide what M1 (Wayland) and M2 (capture) look like next:
if Hyprland confirms `virtual_pointer`/`virtual_keyboard`/`layer_shell`, the
plan in `AETHERFLOW_GUIDE.md` proceeds as written; if something's missing or
behaves differently, the guide gets updated to match reality before more code
is written against assumptions.
