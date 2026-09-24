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

## macOS

Build on the Mac, in Terminal (the graphical session), then:

```sh
cargo build --release -p aetherflow-gui
./packaging/macos/install-app.sh
```

Drag `packaging/macos/AetherFlow.app` to `/Applications`, open it once, then grant **Accessibility** and **Input Monitoring** to **AetherFlow**. Reopen it. macOS does not show that prompt by itself. Do not grant `target/debug/aetherflow` — that path changes and the grant does nothing.

The command-line `aetherflow` binary is separate. Installing the app does not replace it.
