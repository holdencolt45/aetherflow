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

The installer detects the desktop. On Hyprland it copies the current driver. On KDE Plasma it copies the uinput driver for either role. KDE can be the host or the client. On GNOME and COSMIC it stops and installs nothing. Pass `--role host` or `--role client`. That choice is not inferred. Without `--apply` it only prints the plan. It does not start AetherFlow and does not open a port.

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

The login item runs `AetherFlow.app/Contents/MacOS/aetherflow-gui --service`. That is the same app as the window, so it uses the window's Local Network permission. The nested "AetherFlow Service" helper is not what launchd starts. On macOS 27 that helper was blocked from the LAN ("No route to host") while AetherFlow itself was allowed. `--service` is a menu-bar process and does not keep a Dock icon.

`gui.toml` takes these optional keys. A file that omits one keeps its default. The window does not show them.

- `pointer_scale` (default `1.0`). How far the pointer moves on a Mac client for one pixel of host motion. `1.0` is the same speed as the host. The old scale was this screen's edge length over the host's, so a 1080p Mac against a 4K host moved at half speed. Linux and Windows clients still use that ratio.
- `scroll_scale` (default `1.0`). Multiplies scroll distance on a Mac client.
- `invert_scroll` (default `false`). Flips scroll on a Mac client after the direction has been corrected.
- `ctrl_as_cmd` (default `false`). On a Mac client, Super, Win, and Meta are Command, and Ctrl stays Control. Set this to `true` to swap them: Ctrl is injected as Command, and Super/Win is injected as Control. The key that is Control carries the Control flag. The key that is Command carries the Command flag.

A scale that is not a positive finite number becomes `1.0`. Any other scale is kept inside 0.05–20.

Scroll on the wire is pixels, about 15 per wheel notch, positive vertical meaning down. The KDE/Wayland host sends the axis value (positive is down or right). The portal host sends the same for a smooth delta, and turns one discrete notch into 15 pixels. A Mac host negates the vertical wheel, because macOS positive is up, and sends the pixel delta (or 16 times the line delta when the pixel delta is zero). A Windows host does not send scroll. A Mac client posts that as pixel scroll and flips the vertical sign, so +15 from the host is 15 pixels down. Linux and Windows clients are unchanged.

A KDE Plasma host at 3840×2160 controlling a Mac client at 1920×1080 connects and relays. Before this change the pointer on the Mac was half speed, and scroll was reversed and about 15 times too fast.

On a Mac client, modifier keys are posted as FlagsChanged events. The flags on that event are the modifiers held after the change, including the left/right device bits a real keyboard sets. Every other key carries those same flags, so Command+C is a C with the Command flag, and Shift+letter is a capital. Shift, Control, Option, and Command all work this way. Caps Lock still goes through the HID lock, and that lock is included in the flags. Letting go of the pointer, or the other computer disconnecting, releases held modifiers so none stay stuck.

Super, Win, and Meta arrive as HID 0xE3 (left) and 0xE7 (right). A Linux host sends those for KEY_LEFTMETA and KEY_RIGHTMETA. A Windows host sends them for the Win keys. A Mac host sends them for Command. On a Mac client they are Command.

A KDE host inhibits the compositor's keyboard shortcuts on the capture surface while the pointer is on the other computer (`zwp_keyboard_shortcuts_inhibit_manager_v1`). The inhibitor is destroyed when control comes back, on disconnect, and when AetherFlow shuts down. Without it, KWin treats Meta as its own shortcut. The launcher or overview opens, the capture surface loses the keyboard (so the Meta release is never forwarded), and the pointer leaves the strip. That leave is what ends the capture. KWin 6 advertises the protocol. No KDE setting has to be changed. When the pointer is on the KDE machine, Meta shortcuts work as usual, because the inhibitor exists only while the pointer is captured. If a compositor does not advertise the protocol, AetherFlow logs that once and keeps going.

A sleeping Mac display is not in the active display list. A crossing used to fail to place the cursor, and the host kept the pointer, so it sat trapped on the edge while the panel stayed dark. The Mac client now declares local user activity when control arrives (`IOPMAssertionDeclareUserActivity`), which turns the panel on. It waits up to two seconds for a display to become active. Online displays count as present while the panel is still asleep. If none becomes active, the client sends Leave and the host puts the pointer back. The first input after a wake declares activity once more.

Both sides send Ping once a second and answer Ping with Pong. Any message resets the silence timer. If a peer has sent at least one Ping or Pong and then nothing arrives for three seconds (three missed pings), the session ends, the host releases the pointer onto the local desktop, and the usual reconnect runs. An older peer that never sends Ping or Pong is not dropped for being quiet. TCP keepalive is left at the operating system's own timer: the Rust API only turns the socket option on, and the idle and probe intervals are not the same on macOS and Linux.

The command-line `aetherflow` binary is separate. Installing the app does not replace it.

## Goals

The installer is Rust. It must support more than one Linux desktop. On each machine it detects the desktop and installs the driver that desktop can actually run. The user chooses which computer is the host — the one with the keyboard. That choice is not inferred from the desktop or the operating system. A supported machine must be able to be either side.

Desktops in scope:

- **Hyprland.** Current driver: virtual pointer and keyboard, plus a layer-shell edge strip. A screen disappearing must not abort the session (`wl_registry.global_remove` is required).
- **KDE Plasma.** KWin does not offer those wlroots protocols. As a client it injects with `/dev/uinput` (`aetherflow-platform-uinput`): an absolute pointer that is placed on the entry edge, pushed back to return, with Caps Lock synced. As a host it captures with a layer-shell edge strip and a pointer lock, and uses a uinput click to give the strip keyboard focus, because KWin grants the lock only to the focused surface. While that strip has the pointer, KWin's own keyboard shortcuts are inhibited on it, so Meta is forwarded to the other computer instead of opening the launcher. The inhibitor is dropped as soon as control returns.
- **GNOME.** No wlroots virtual pointer or layer shell. The driver is the Remote Desktop and Input Capture portals, not the Hyprland protocols.
- **COSMIC.** Has layer shell. Does not speak the wlroots virtual-pointer protocol, and its portal does not implement Input Capture or Remote Desktop. It needs its own compositor protocols, or uinput for injection. Do not install the Hyprland driver and hope.

macOS and Windows stay first-class hosts and clients. The Linux installer does not assume this machine is Hyprland, and it does not assume the other computer is a Mac.
