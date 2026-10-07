# AetherFlow

Share one keyboard and mouse between this computer and another.

## Linux

The window is `aetherflow-gui`. After install it is on the app menu as AetherFlow.

```sh
cargo build --release -p aetherflow-gui
install -Dm755 target/release/aetherflow-gui ~/.local/bin/aetherflow-gui
install -Dm644 packaging/linux/aetherflow-gui.desktop ~/.local/share/applications/aetherflow-gui.desktop
```

Do not run it as a systemd system service. A system service has no desktop session, so it cannot see the pointer.

The installer detects the desktop. On Hyprland it copies the current driver. On KDE Plasma it copies the uinput driver for either role. KDE can be the host or the client. On GNOME it copies the portal driver for either role. On COSMIC it stops and installs nothing. If this desktop needs `/dev/uinput` and this user cannot open it, it prints the udev rule to add. Pass `--role host` or `--role client`. That choice is not inferred. Without `--apply` it only prints the plan. It does not start AetherFlow and does not open a port.

```sh
cargo build -p aetherflow-install
./target/debug/aetherflow-install --role client
```

## macOS

Build on the Mac, in Terminal (the graphical session), then:

```sh
cargo build --release -p aetherflow-gui
./packaging/macos/install-app.sh
```

Drag `packaging/macos/AetherFlow.app` to `/Applications`, open it once, then grant **Accessibility** and **Input Monitoring** to **AetherFlow**. Reopen it. macOS does not show that prompt by itself. Do not grant `target/debug/aetherflow` — that path changes and the grant does nothing.

The command-line `aetherflow` binary is separate. Installing the app does not replace it.

## Goals

The installer is Rust. It must support more than one Linux desktop. On each machine it detects the desktop and installs the driver that desktop can actually run. The user chooses which computer is the host — the one with the keyboard. That choice is not inferred from the desktop or the operating system. A supported machine must be able to be either side.

Desktops in scope:

- **Hyprland.** Current driver: virtual pointer and keyboard, plus a layer-shell edge strip. A screen disappearing must not abort the session (`wl_registry.global_remove` is required).
- **KDE Plasma.** KWin does not offer those wlroots protocols. As a client it injects with `/dev/uinput` (`aetherflow-platform-uinput`): an absolute pointer that is placed on the entry edge, pushed back to return, with Caps Lock synced. As a host it captures with a layer-shell edge strip and a pointer lock, and uses a uinput click to give the strip keyboard focus, because KWin grants the lock only to the focused surface.
- **GNOME.** No wlroots virtual pointer, layer shell or data control. As a host it captures with the Input Capture portal. Its clipboard is the Clipboard portal, on a Remote Desktop portal session. As a client it still injects with `/dev/uinput`; moving that to the Remote Desktop session is not done.
- **COSMIC.** Has layer shell. Does not speak the wlroots virtual-pointer protocol, and its portal does not implement Input Capture or Remote Desktop. It needs its own compositor protocols, or uinput for injection. Do not install the Hyprland driver and hope.

macOS and Windows stay first-class hosts and clients. The Linux installer does not assume this machine is Hyprland, and it does not assume the other computer is a Mac.
