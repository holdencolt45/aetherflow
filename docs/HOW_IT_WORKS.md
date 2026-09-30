# How AetherFlow works

AetherFlow shares one keyboard and mouse between two computers on a local
network. Push the pointer off the edge of the screen on the computer that
has the keyboard, and it appears on the other computer. The keyboard,
mouse buttons, scroll, Num Lock and Caps Lock state, and the clipboard
(text, images and copied files) follow it.

This document describes the design. For build and install steps see
`README.md`; for what has been tested, and what has not, see `TESTING.md`.

## The two roles

Each session has a **host** and a **client**. The user chooses which
computer is which. The desktop environment does not decide it.

- The **host** has the physical keyboard and mouse. It watches one edge of
  its desktop. When the pointer crosses that edge, the host captures its
  own input, stops delivering it locally, and forwards it to the client.
- The **client** is the computer being controlled. It receives input and
  injects it as if a local keyboard and mouse had produced it.

Any supported computer can be either. A session is one host and one
client. The client's screen sits on one side of the host's screens (the
`edge` setting on the host), and the host owns that arrangement: the client
only displays it.

## What happens during a session

1. **Connect.** One side listens (`serve`, or "Wait" in the GUI) and the
   other dials out (`connect`, or "Connect"). Which side listens is
   independent of which side is the host.
2. **Authenticate.** The connection is TCP with TLS 1.3. Each computer has a
   self-signed certificate. A computer trusts a peer only if the peer's
   certificate fingerprint was saved earlier (see Pairing). A stranger
   never gets past the handshake to the session.
3. **Hello.** Each side sends its screen name, platform, screen size and
   list of displays. The host also sends its keyboard layout and which
   edge the client sits on. The client applies the host's keyboard layout
   so typed characters match.
4. **Cross.** When the host's pointer crosses the configured edge, the host
   sends `Enter` with where it crossed and the size of the screen it
   crossed. The client places its pointer on the facing edge at the same
   relative position, scales motion so the pointer covers the same fraction
   of each screen, and starts injecting the events that follow.
   The host also sends its real Num Lock and Caps Lock state so the client
   matches it.
5. **Return.** When the client's pointer is pushed back past the edge it
   entered from, the client sends `Leave` with how far along the edge it
   left. The host releases its capture and puts its pointer at the matching
   position.

Input events on the wire are small: relative mouse motion, button
down/up, scroll (in pixels), and keys as USB HID usage codes, so the two
computers do not need to share a keyboard layout table.

## Clipboard

The clipboard is synced both ways, on demand. When the local clipboard
changes, a side sends a small offer (a hash and the available formats).
The peer asks for the data only when it needs it, and the data is sent in
256 KiB chunks. Text, images and copied files are handled. A file copy is
offered as a special `application/x-aetherflow-file` type and the file
contents are transferred when the peer pastes. This can be turned off per
machine.

## Shared folder sync

An optional feature (`--sync-dir`). Each side keeps a manifest of a
folder (path, content hash, size, modification time), exchanges manifests
on connect, and pulls any file the peer has that is different and newer
(last write wins). A file watcher re-announces changes while connected.
Transfers go to a temporary file and are renamed into place when
complete. It runs on the same connection as input and clipboard. It is
less exercised than the rest.

## Pairing and trust

There is no account and no server. Pairing is done by comparing
fingerprints yourself:

- Each machine prints its own certificate fingerprint (the "Security Key"
  in the GUI, `aetherflow status` on the command line).
- Save the other machine's fingerprint under a name (`aetherflow pair
  --name <peer> --fingerprint <hex>`, or the Pair button in the GUI). It
  is stored as `peer_<name>.txt` in the data directory.
- On connect, the peer's certificate must match the saved fingerprint.
  Pair both directions, since each side checks the other.

The data directory is `~/.local/share/aetherflow` on Linux and
`~/Library/Application Support/aetherflow` on macOS. Deleting it
regenerates the identity, and every peer must re-pair.

A saved peer can be removed in the GUI, and a machine's own identity is
only replaced by deleting its data directory. Pairing is manual, so check
the fingerprints carefully. On the machine that listens, open its port
only to the other computer's address.

## Code layout

The workspace is split so that the networking and session logic never
contains operating-system code.

| Crate | Job |
|---|---|
| `aetherflow-proto` | The wire messages (`aetherflow.proto`, protocol buffers). |
| `aetherflow-core` | TLS, pairing, framing, and the session state machine: handshake, enter/leave, clipboard sync. Knows nothing about any OS. |
| `aetherflow-platform` | The traits every OS driver implements (`InputInject`, `InputCapture`, `Clipboard`), plus shared pure logic: the HID keycode tables and `entry`, the geometry for placing the pointer on arrival and detecting a push back. |
| `aetherflow-platform-wayland` | Linux, compositors with the wlroots virtual-pointer and virtual-keyboard protocols (Hyprland). A C driver over `libwayland` injects input, captures at the screen edge with a layer-shell surface and pointer lock, and syncs the clipboard. The design and reasoning are in `WAYLAND_DRIVER_C_DESIGN.md`. |
| `aetherflow-platform-uinput` | Linux injection through `/dev/uinput`, for compositors without the virtual-input protocols (KDE Plasma). An absolute pointer, so it can be placed on arrival. |
| `aetherflow-platform-portal` | Linux host capture through the freedesktop InputCapture portal. Used on Hyprland 0.55 and later, and available for GNOME. |
| `aetherflow-platform-macos` | macOS driver using CoreGraphics event taps and posting, IOKit for Caps Lock, and an AppKit helper for the clipboard. |
| `aetherflow-platform-windows` | Windows driver using `SendInput`, a low-level mouse hook, and the Win32 clipboard. Text only. |
| `aetherflow-sync` | The shared folder sync engine. |
| `aetherflow` | The command-line program (`serve`, `connect`, `pair`, `status`) and the library the GUI uses to start sessions and pick drivers. |
| `aetherflow-gui` | The control panel window and background service, with a tray or status-bar icon. |
| `aetherflow-install` | The installer: detects the desktop, installs the driver it can run, and records the choice. |

### Which Linux driver is used

The choice is made when the session starts, from what the compositor offers:

| Role | Condition | Driver |
|---|---|---|
| Host | Hyprland 0.55+ (or `AETHERFLOW_FORCE_PORTAL=1`) | InputCapture portal |
| Host | compositor has layer-shell and pointer constraints (KDE Plasma) | Wayland edge strip and pointer lock |
| Host | otherwise | InputCapture portal |
| Client | compositor has virtual pointer and keyboard (Hyprland) | Wayland virtual input |
| Client | otherwise, or `AETHERFLOW_FORCE_UINPUT=1` | `/dev/uinput` |

On KDE, KWin grants a pointer lock only to the surface that has keyboard
focus. When AetherFlow hosts on KDE it therefore uses a small uinput
device to click its own edge strip whenever it has lost focus.

## The GUI and background service

`aetherflow-gui` is both the window and, when started with `--service`,
the long-running background process. The window edits `gui.toml` in the
data directory; the service reads it, runs the session, retries when the
connection drops, and writes its state to `status.json` and its log to
`service.log`. On Linux the service is a systemd user unit; on macOS it is
a background helper app. Closing the window does not stop sharing. The GUI
default port is 24801; the command-line default is 24800.

## Known limits

The authoritative list is the Open work section of `TESTING.md`. In short:
Windows cannot hand control back or place the pointer, GNOME and COSMIC
are not supported by the installer, the macOS changes for placement and
return have not run on hardware yet, and there is no automated
end-to-end test.
