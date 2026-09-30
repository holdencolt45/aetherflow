# Wayland Input Driver — C + libwayland Design

**Status:** Implemented. Kept for the reasoning; the code in
`aetherflow-platform-wayland/c/` is the source of truth.  
**Date:** 2026-09-16 (proposed), done by 2026-09-27

## 1. Goals

- Replace the current fragile Rust `wayland-client` + generated protocol bindings with a stable, long-term maintainable implementation.
- Use the official `libwayland` (C) for maximum compatibility and stability across compositors (especially Hyprland/wlroots).
- Support the required protocols for M1/M2:
  - `zwlr_virtual_pointer_manager_v1`
  - `zwp_virtual_keyboard_manager_v1` + keymap upload
  - `zwlr_layer_shell_v1` (edge capture)
  - `zwp_pointer_constraints_v1` + `zwp_relative_pointer_manager_v1`
  - `ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` (clipboard)
- Provide a clean C ABI that the existing Rust `aetherflow-platform-wayland` crate can call via FFI.

## 2. Non-Goals (for v1)

- Full replacement of the entire Rust driver in one go.
- Supporting every possible Wayland protocol.
- Server-side (compositor) implementation.

## 3. Why C + libwayland?

- `libwayland` is the reference implementation and changes very slowly.
- Generated Rust bindings (`wayland-protocols`, `wayland-protocols-wlr`) have repeatedly changed module structure, causing ongoing maintenance pain.
- C gives us direct, stable access to the protocol XML without generation surprises.
- Easier to debug and reason about Wayland state machines.

## 4. High-Level Architecture

```
Rust side (aetherflow-platform-wayland)
          │
          │  C ABI (stable, versioned)
          ▼
C Driver (libaetherflow_wayland.so / .a)
          │
          │  libwayland-client
          ▼
Wayland Compositor (Hyprland / wlroots)
```

### Components

| Component              | Responsibility                              | Language |
|------------------------|---------------------------------------------|----------|
| `aether_wayland_ctx`   | Connection, registry, event loop            | C        |
| `aether_pointer`       | Virtual pointer injection                   | C        |
| `aether_keyboard`      | Virtual keyboard + keymap upload            | C        |
| `aether_edge_capture`  | Layer shell + pointer constraints for edges | C        |
| `aether_clipboard`     | Data control (ext, then wlr)                | C        |
| Rust FFI wrapper       | Expose safe Rust API to the rest of AetherFlow | Rust   |

## 5. Key Design Decisions

### 5.1 FFI Boundary

- Use a simple, stable C ABI (opaque handles + function pointers where possible).
- Avoid complex Rust `#[repr(C)]` structs crossing the boundary.
- All Wayland objects stay on the C side.

### 5.2 Event Handling

- The C driver owns the Wayland event loop (or integrates with an external loop via `wl_display_get_fd`).
- Rust side receives high-level events (`CaptureEvent::Enter/Leave`, etc.) via callbacks or a channel.

### 5.3 Keymap Upload

- C side will implement `generate_zwlr_keymap()` using `xkbcommon` (recommended) or a simple fallback.
- Keymap data is uploaded via `zwp_virtual_keyboard_v1::keymap`.

### 5.4 Threading

- The C driver will run its own thread (similar to the current Rust design) because Wayland proxies are not thread-safe.
- Rust communicates via a lock-free or mutex-protected command queue.

## 6. Outcome

All phases shipped. The old Rust `wayland-client` code and generated
bindings are gone; the crate talks to `libwayland-client` only through
`c/`. xkbcommon is used for keymap upload. Multiple outputs come from
`wl_output` + `zxdg_output_v1` (logical geometry).

Later findings that changed the design:

- KWin has no wlroots virtual-pointer/virtual-keyboard protocols, so a
  KDE client injects through `/dev/uinput` (`aetherflow-platform-uinput`).
- KWin only grants a pointer lock to the surface with keyboard focus; the
  edge capture clicks its own strip through a uinput "primer" device when
  focus was lost.
- Hyprland 0.55+ reports a lock on a layer surface as `locked` but never
  enforces it (only windows are locked), so a Hyprland host captures
  through the InputCapture portal (`aetherflow-platform-portal`) instead.
- KWin never implemented `zwlr_data_control`; the clipboard prefers
  `ext_data_control_manager_v1`.
