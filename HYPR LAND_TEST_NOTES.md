# Hyprland + Cross-Platform Handshake Test Results
**Date:** 2026-09-16  
**Tester:** Matt (office session)  
**Machines:**  
- Omarchy (Hyprland) – 10.199.50.209  
- Mac (Apple Silicon) – 10.199.49.105 (Deskflow was on 24800)

## Test Summary

### 1. Network Handshake (Port 24801)
- ✅ TLS 1.3 handshake + TOFU fingerprint pairing worked end-to-end
- Omarchy fingerprint: `14427ffbae6c2740e362f8eb4d5f7ab62cb3e42982d6182fcff293453063c18d`
- Mac fingerprint: `993034813ace18d91ce8883bbcf499295bb3a36468df92977834b291f7522c73`
- Pairing performed on Mac (`omarchy-box`)
- Server ran on Omarchy with `--addr 0.0.0.0:24801`
- Connect succeeded after adding UFW rule: `sudo ufw allow 24801/tcp`

**Note:** Used port 24801 to avoid conflict with existing Deskflow on 24800.

### 2. Wayland Protocol Probe on Real Hyprland
**`list_globals`** output confirmed a rich compositor with all required protocols.

**`smoke_inject`** result:
```
AvailableProtocols {
    virtual_pointer: true,
    virtual_keyboard: true,
    layer_shell: true,
    pointer_constraints: true,
    relative_pointer: true,
    data_control: true,
}
```

This is **better** than the previous KWin test environment.

### 3. Other
- Workspace builds cleanly on both platforms
- All unit tests (from earlier guide) pass on Omarchy
- No panics during injection smoke test

## Implications for M1 / M2

**M1 (Wayland driver maturation)**
- Hyprland exposes `zwlr_virtual_pointer_manager_v1` + `zwp_virtual_keyboard_manager_v1` → full input injection path is viable.
- `zwlr_layer_shell_v1` and `zwp_pointer_constraints_v1` are also available for edge capture / focus management.
- `zwlr_data_control_manager_v1` is present → clipboard should be straightforward later.
- Recommendation: Proceed with the current Wayland driver design. The protocol assumptions in `aetherflow-platform-wayland` hold on real Hyprland.

**M2 (Edge capture + full KVM)**
- Edge detection can now be built against real protocols (`pointer_constraints`, `relative_pointer`, layer shell).
- Mouse motion accumulation and keymap upload still need implementation (as noted in TESTING.md).
- The successful cross-platform handshake gives confidence that the network layer is solid for the next phase.

## Next Actions
- Archive or reference this file when starting M1 work.
- Consider adding a small `README.md` or updating `TESTING.md` with these results.
- Firewall rule (`24801/tcp`) can be kept or moved to a permanent port once a release port is chosen.

**Status:** Strong validation of current architecture. Ready to begin M1.