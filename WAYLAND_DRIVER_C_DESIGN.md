# Wayland Input Driver — C + libwayland Design

**Status:** Proposed (M0.5 / M1)  
**Date:** 2026-09-16  
**Owner:** TBD

## 1. Goals

- Replace the current fragile Rust `wayland-client` + generated protocol bindings with a stable, long-term maintainable implementation.
- Use the official `libwayland` (C) for maximum compatibility and stability across compositors (especially Hyprland/wlroots).
- Support the required protocols for M1/M2:
  - `zwlr_virtual_pointer_manager_v1`
  - `zwp_virtual_keyboard_manager_v1` + keymap upload
  - `zwlr_layer_shell_v1` (edge capture)
  - `zwp_pointer_constraints_v1` + `zwp_relative_pointer_manager_v1`
  - `zwlr_data_control_manager_v1` (future clipboard)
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
| `aether_clipboard`     | Data control (future)                       | C        |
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

## 6. Migration Plan

1. **Phase 0** — Write this design + spike a minimal C connection + registry binder.
2. **Phase 1** — Implement virtual pointer + virtual keyboard (no keymap yet).
3. **Phase 2** — Add keymap upload + edge capture.
4. **Phase 3** — Wire the C driver into `aetherflow-platform-wayland` via FFI.
5. **Phase 4** — Deprecate / remove the old Rust `wayland-client` code.

## 7. Open Questions

- Should we use `wlroots` protocols directly or stay with the official wlr unstable protocols?
- Do we want to depend on `xkbcommon` for keymap generation?
- How do we handle multiple seats / multiple outputs?
- Should the C driver be a separate crate (`aetherflow-platform-wayland-c`) or built as part of the existing crate?

## 8. Risks

- FFI complexity and ownership rules.
- Build system complexity (mixing Rust + C).
- Potential performance cost of crossing the FFI boundary on every input event.

---

This document can be used as the starting point for a C implementation or as justification for staying in Rust with better abstractions.