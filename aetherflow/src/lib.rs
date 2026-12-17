//! Library API shared by the CLI and the control panel.
//!
//! The GUI thread must not run inside the tokio runtime. Create the
//! runtime on the side and pass `rt.handle()` into [`spawn_session`].
//! Running `eframe` on a tokio worker stalls the runtime.

pub mod config;
pub mod displays;
pub mod layout;
pub mod service;

use aetherflow_core::{
    fingerprint_of, AetherClient, AetherServer, CertManager, PairManager, SessionRole,
};
use aetherflow_platform::Edge;
use aetherflow_proto::v1::{envelope::Msg, Envelope, Hello};
use anyhow::{Context, Result};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::watch;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LinkMode {
    Listen,
    Connect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MachineRole {
    /// This machine's keyboard and mouse are in use.
    Host,
    /// This machine is being controlled.
    Client,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SessionPhase {
    Idle,
    Listening { addr: String },
    Connecting { peer: String },
    Relaying { peer: String },
    /// Lost or could not reach the peer; trying again in `secs`.
    Retrying { message: String, secs: u64 },
    Error { message: String },
}

/// A mistake in the settings or on this machine (bad address, unknown
/// peer, missing permission). Retrying will not fix it, so the session
/// stops with this message instead of looping.
#[derive(Debug)]
struct SetupError(anyhow::Error);

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for SetupError {}

fn setup(e: impl Into<anyhow::Error>) -> anyhow::Error {
    anyhow::Error::new(SetupError(e.into()))
}

/// Start of the message for a missing macOS privacy permission. The
/// service watches for it to restart itself (see `is_permission_message`).
pub const PERMISSION_MESSAGE: &str = "Turn on AetherFlow in System Settings > Privacy & Security > ";

/// Send panics through `tracing` so they reach the service log. Without
/// this the message goes to stderr, which nothing keeps, and a panic during
/// unwinding leaves only "panic in a destructor during cleanup".
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        tracing::error!(
            "panic in thread '{}': {info}\n{}",
            thread.name().unwrap_or("<unnamed>"),
            std::backtrace::Backtrace::force_capture()
        );
        previous(info);
    }));
}

/// The session is waiting for a macOS privacy permission.
pub fn is_permission_message(message: &str) -> bool {
    message.starts_with(PERMISSION_MESSAGE)
}

/// Longest wait between reconnect attempts.
const MAX_BACKOFF_SECS: u64 = 10;
/// Give up on an unanswered connect after this long and try again.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub screen_name: String,
    pub mode: LinkMode,
    pub listen_addr: String,
    pub connect_host: String,
    pub connect_port: u16,
    pub peer_name: String,
    pub role: MachineRole,
    pub edge: Edge,
    pub clipboard: bool,
    /// Compensate Mac pointer acceleration when a Mac is the host.
    pub flatten_mac_accel: bool,
    /// Mac client pointer speed. 1.0 is 1:1 with the host. Linux and
    /// Windows clients ignore this and still scale by edge length.
    pub pointer_scale: f64,
    /// Mac client scroll distance. 1.0 keeps the host's pixel distance.
    pub scroll_scale: f64,
    /// Flip the corrected scroll direction on a Mac client.
    pub invert_scroll: bool,
    /// Mac client only. When true, Ctrl is injected as Command and
    /// Super/Win as Control. Default keeps Ctrl as Control.
    pub ctrl_as_cmd: bool,
    pub sync_dir: Option<PathBuf>,
    /// When true, the injecting side locks NumLock so a number pad on
    /// the other computer types digits. Install default is true.
    pub numpad: bool,
    /// Keyboard profile setting (`auto`, `generic` or a profile id).
    pub keyboard_profile: String,
}

pub struct SessionHandle {
    cancel: CancellationToken,
    phase: watch::Receiver<SessionPhase>,
    peer_displays: watch::Receiver<Vec<displays::Display>>,
    arrangement_edge: watch::Receiver<Option<String>>,
}

impl SessionHandle {
    pub fn stop(&self) {
        self.cancel.cancel();
    }

    pub fn phase(&self) -> SessionPhase {
        self.phase.borrow().clone()
    }

    /// The connected computer's displays; empty when not connected or when
    /// it did not say (an older version).
    pub fn peer_displays(&self) -> Vec<displays::Display> {
        self.peer_displays.borrow().clone()
    }

    /// On a client: the side of this machine's screens the host says the
    /// other computer sits on. None on a host, when not connected, or when
    /// the host did not say (an older version).
    pub fn arrangement_edge(&self) -> Option<String> {
        self.arrangement_edge.borrow().clone()
    }
}

/// How an edge goes over the wire.
pub fn edge_name(edge: Edge) -> &'static str {
    match edge {
        Edge::Right => "right",
        Edge::Left => "left",
        Edge::Top => "top",
        Edge::Bottom => "bottom",
    }
}

/// The side the client is on, seen from the host, turned around to the side
/// the host is on, seen from the client. None for a name we do not know.
pub fn opposite_edge(edge: &str) -> Option<&'static str> {
    match edge {
        "right" => Some("left"),
        "left" => Some("right"),
        "top" => Some("bottom"),
        "bottom" => Some("top"),
        _ => None,
    }
}

pub fn data_dir() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("com", "aetherflow", "aetherflow")
        .context("could not determine data directory")?;
    Ok(dirs.data_dir().to_path_buf())
}

pub fn own_fingerprint(data_dir: &Path) -> Result<String> {
    let cert_mgr = CertManager::new(data_dir.to_path_buf());
    let (certs, _) = cert_mgr.get_or_create_identity()?;
    let fp = fingerprint_of(certs[0].as_ref());
    Ok(hex::encode(fp))
}

pub fn save_peer(data_dir: &Path, name: &str, fingerprint: &str) -> Result<()> {
    let name = name.trim();
    let fp = fingerprint.trim();
    if name.is_empty() {
        anyhow::bail!("peer name is empty");
    }
    if fp.len() != 64 || !fp.chars().all(|c| c.is_ascii_hexdigit()) {
        anyhow::bail!("fingerprint must be 64 hex characters");
    }
    PairManager::new(data_dir.to_path_buf()).save_peer(name, fp)
}

/// Forget a paired computer.
pub fn remove_peer(data_dir: &Path, name: &str) -> Result<()> {
    let file = data_dir.join(format!("peer_{name}.txt"));
    std::fs::remove_file(&file).with_context(|| format!("could not remove {}", file.display()))
}

/// Paired computers saved on this machine, as (name, fingerprint), sorted.
pub fn list_peers(data_dir: &Path) -> Vec<(String, String)> {
    let mut peers: Vec<(String, String)> = std::fs::read_dir(data_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().to_string_lossy().to_string();
            let name = file.strip_prefix("peer_")?.strip_suffix(".txt")?.to_string();
            let fp = std::fs::read_to_string(entry.path()).ok()?.trim().to_string();
            (!name.is_empty()).then_some((name, fp))
        })
        .collect();
    peers.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    peers
}

/// Fingerprint saved for `name`. An exact match wins; otherwise a match
/// that differs only in letter case (`Apple` finds `apple`).
pub fn peer_fingerprint(data_dir: &Path, name: &str) -> Result<String> {
    let name = name.trim();
    if let Ok(fp) = PairManager::new(data_dir.to_path_buf()).get_peer_fingerprint(name) {
        return Ok(fp.trim().to_string());
    }
    list_peers(data_dir)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, fp)| fp)
        .with_context(|| {
            let known: Vec<String> = list_peers(data_dir).into_iter().map(|(n, _)| n).collect();
            if known.is_empty() {
                format!("no computer named '{name}' is paired; pair one first")
            } else {
                format!("no computer named '{name}' is paired (paired: {})", known.join(", "))
            }
        })
}

/// Spawn a session on `rt`. Do not call this from inside that runtime's
/// worker if the caller is also driving a GUI on the same thread.
pub fn spawn_session(cfg: SessionConfig, rt: &tokio::runtime::Handle) -> SessionHandle {
    // Off unless AETHERFLOW_KEY_SURVEY is set: logs what the attached keyboards send.
    #[cfg(target_os = "macos")]
    aetherflow_platform_macos::start_key_survey();
    let cancel = CancellationToken::new();
    let initial = match cfg.mode {
        LinkMode::Listen => SessionPhase::Listening {
            addr: cfg.listen_addr.clone(),
        },
        LinkMode::Connect => SessionPhase::Connecting {
            peer: cfg.peer_name.clone(),
        },
    };
    let (tx, rx) = watch::channel(initial);
    let (displays_tx, displays_rx) = watch::channel(Vec::new());
    let (edge_tx, edge_rx) = watch::channel(None);
    let cancel_task = cancel.clone();
    rt.spawn(async move {
        let next = supervise(cfg, cancel_task, tx.clone(), displays_tx, edge_tx).await;
        let _ = tx.send(next);
    });
    SessionHandle { cancel, phase: rx, peer_displays: displays_rx, arrangement_edge: edge_rx }
}

/// Run the session until cancelled. A dropped or refused connection is
/// retried with backoff; a [`SetupError`] ends it with the message.
async fn supervise(
    cfg: SessionConfig,
    cancel: CancellationToken,
    phase: watch::Sender<SessionPhase>,
    peer_displays: watch::Sender<Vec<displays::Display>>,
    arrangement_edge: watch::Sender<Option<String>>,
) -> SessionPhase {
    let mut backoff = 1;
    loop {
        let started = std::time::Instant::now();
        let outcome = run_configured(
            cfg.clone(),
            cancel.clone(),
            phase.clone(),
            peer_displays.clone(),
            arrangement_edge.clone(),
        )
        .await;
        let _ = peer_displays.send(Vec::new());
        let _ = arrangement_edge.send(None);
        if cancel.is_cancelled() {
            return SessionPhase::Idle;
        }
        let message = match outcome {
            Ok(()) => "Disconnected".to_string(),
            Err(e) if e.downcast_ref::<SetupError>().is_some() => {
                return SessionPhase::Error {
                    message: format!("{e:#}"),
                }
            }
            Err(e) => format!("{e:#}"),
        };
        // A session that ran a while was healthy; start the backoff over.
        if started.elapsed() > std::time::Duration::from_secs(30) {
            backoff = 1;
        }
        tracing::warn!("{message}; retrying in {backoff}s");
        let _ = phase.send(SessionPhase::Retrying {
            message,
            secs: backoff,
        });
        tokio::select! {
            _ = cancel.cancelled() => return SessionPhase::Idle,
            _ = tokio::time::sleep(std::time::Duration::from_secs(backoff)) => {}
        }
        backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
    }
}

async fn run_configured(
    cfg: SessionConfig,
    cancel: CancellationToken,
    phase: watch::Sender<SessionPhase>,
    peer_displays: watch::Sender<Vec<displays::Display>>,
    arrangement_edge: watch::Sender<Option<String>>,
) -> Result<()> {
    let dir = data_dir().map_err(setup)?;
    // The host owns the arrangement; a client shows the opposite of its edge.
    let we_are_host = cfg.role == MachineRole::Host;
    let our_edge = if we_are_host { edge_name(cfg.edge) } else { "" };
    // Read once per connection attempt; both sides tell the other in the Hello.
    let local_displays = tokio::task::spawn_blocking(displays::detect).await.unwrap_or_default();
    // A Mac host without permission would accept the peer and drop it at
    // once. Wait here instead (retried) with a message saying what to turn on.
    #[cfg(target_os = "macos")]
    if cfg.role == MachineRole::Host {
        let missing = aetherflow_platform_macos::missing_input_permissions();
        if !missing.is_empty() {
            anyhow::bail!("{PERMISSION_MESSAGE}{}", missing.join(" and "));
        }
    }
    let cert_mgr = CertManager::new(dir.clone());
    let session_role = build_session_role(
        cfg.role,
        cfg.edge,
        cfg.flatten_mac_accel,
        cfg.numpad,
        &cfg.keyboard_profile,
        cfg.pointer_scale,
        cfg.scroll_scale,
        cfg.invert_scroll,
        cfg.ctrl_as_cmd,
    )
    .map_err(setup)?;
    let clip = build_clipboard(cfg.clipboard).map_err(setup)?;
    let (external, _sync_task) = match &cfg.sync_dir {
        Some(dir) => {
            let (bridge, task) = aetherflow_sync::spawn_file_sync(dir.clone());
            (Some(bridge), Some(task))
        }
        None => (None, None),
    };

    match cfg.mode {
        LinkMode::Listen => {
            let addr: SocketAddr = cfg
                .listen_addr
                .parse()
                .with_context(|| format!("bad listen address {}", cfg.listen_addr))
                .map_err(setup)?;
            let _ = phase.send(SessionPhase::Listening {
                addr: cfg.listen_addr.clone(),
            });
            let acceptor =
                TlsAcceptor::from(Arc::new(cert_mgr.build_server_config().map_err(setup)?));
            let keyboard_layout = crate::layout::hello_layout(cfg.role == MachineRole::Host).await;
            let server = AetherServer::new(
                addr,
                acceptor,
                cfg.screen_name,
                session_role,
                clip,
                external,
                keyboard_layout,
                crate::layout::layout_for_client,
            )
            .with_displays(displays::to_wire(&local_displays))
            .on_peer_displays(move |wire| {
                let _ = peer_displays.send(displays::from_wire(&wire));
            })
            .with_edge(our_edge.to_string())
            .on_peer_edge(move |edge| {
                if !we_are_host {
                    let _ = arrangement_edge.send(opposite_edge(&edge).map(String::from));
                }
            })
            .on_peer({
                let phase = phase.clone();
                move |peer| {
                    let _ = phase.send(SessionPhase::Relaying { peer });
                }
            });
            server.run_until(cancel).await
        }
        LinkMode::Connect => {
            if cfg.peer_name.trim().is_empty() {
                return Err(setup(anyhow::anyhow!("choose which paired computer to connect to")));
            }
            if cfg.connect_host.trim().is_empty() {
                return Err(setup(anyhow::anyhow!("enter the other computer's address")));
            }
            let _ = phase.send(SessionPhase::Connecting {
                peer: cfg.peer_name.clone(),
            });
            let fingerprint_hex = peer_fingerprint(&dir, &cfg.peer_name).map_err(setup)?;
            let fingerprint_bytes = hex::decode(fingerprint_hex.trim()).map_err(setup)?;
            let fingerprint: [u8; 32] = fingerprint_bytes.try_into().map_err(|_| {
                setup(anyhow::anyhow!(
                    "stored fingerprint for '{}' is not 32 bytes",
                    cfg.peer_name
                ))
            })?;
            let connector = TlsConnector::from(Arc::new(
                cert_mgr.build_client_config(fingerprint).map_err(setup)?,
            ));
            let client = AetherClient::new(connector);
            let addr = resolve(cfg.connect_host.trim(), cfg.connect_port).await?;
            let connect = tokio::time::timeout(CONNECT_TIMEOUT, client.connect(addr, "aetherflow.local"));
            let mut peer_conn = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                result = connect => result
                    .map_err(|_| anyhow::anyhow!("{addr} did not answer"))?
                    .with_context(|| format!("could not reach {} at {addr}", cfg.peer_name))?,
            };
            use futures::{SinkExt, StreamExt};
            let hello = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                msg = peer_conn.stream.next() => msg,
            };
            let mut reported_layout = String::new();
            if let Some(msg) = hello {
                let envelope = msg.map_err(|e| explain_refusal(e, &cfg.peer_name))?;
                if let Some(Msg::Hello(hello)) = envelope.msg {
                    tracing::info!(
                        "Peer identified as '{}' (protocol v{}, platform '{}')",
                        hello.screen_name,
                        hello.protocol_version,
                        hello.platform
                    );
                    session_role.note_peer_platform(&hello.platform);
                    let _ = peer_displays.send(displays::from_wire(&hello.displays));
                    if !we_are_host {
                        let _ = arrangement_edge.send(opposite_edge(&hello.edge).map(String::from));
                    }
                    reported_layout = hello.keyboard_layout;
                }
            }
            let layout = crate::layout::layout_for_client(&reported_layout);
            session_role.apply_host_layout(&layout);
            let our_layout = crate::layout::hello_layout(cfg.role == MachineRole::Host).await;
            peer_conn
                .stream
                .send(Envelope {
                    msg: Some(Msg::Hello(Hello {
                        protocol_version: 1,
                        screen_name: cfg.screen_name.clone(),
                        width: 0,
                        height: 0,
                        stream_id: 0,
                        platform: aetherflow_core::local_platform().into(),
                        keyboard_layout: our_layout,
                        displays: displays::to_wire(&local_displays),
                        edge: our_edge.to_string(),
                    })),
                })
                .await?;
            let _ = phase.send(SessionPhase::Relaying {
                peer: cfg.peer_name.clone(),
            });
            tracing::info!("Connected to {} at {addr}", cfg.peer_name);
            peer_conn
                .run_session(session_role, clip, external, cancel)
                .await
        }
    }
}

/// The host refuses a computer it has not paired with (TLS access_denied).
/// Say that, and how to fix it, instead of a TLS alert name.
fn explain_refusal(e: anyhow::Error, peer: &str) -> anyhow::Error {
    if format!("{e:#}").contains("AccessDenied") {
        anyhow::anyhow!(
            "{peer} does not recognise this computer. On {peer}, pair it using this \
             computer's Security Key"
        )
    } else {
        e
    }
}

/// `host` may be an IP address or a name (`studio.local`).
async fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("could not find {host} on the network"))?
        .next()
        .with_context(|| format!("could not find {host} on the network"))
}

#[cfg(target_os = "linux")]
pub fn build_session_role(
    role: MachineRole,
    edge: Edge,
    flatten_mac_accel: bool,
    numpad: bool,
    keyboard_profile: &str,
    _pointer_scale: f64,
    _scroll_scale: f64,
    _invert_scroll: bool,
    _ctrl_as_cmd: bool,
) -> Result<SessionRole> {
    use aetherflow_platform_wayland::{WaylandCapture, WaylandInjector};
    use aetherflow_platform::InputCapture;

    match role {
        MachineRole::Host => {
            // Probe compositor capabilities the same way the Client branch
            // below already does. Hyprland/wlroots compositors expose
            // layer-shell + pointer-constraints, which is what real edge
            // capture + pointer lock needs; KWin (KDE Plasma) does not, so
            // fall back to the freedesktop InputCapture portal instead
            // (see aetherflow-platform-portal).
            // Hyprland 0.55+ grants a pointer lock to a layer surface but
            // never enforces it (only windows are locked), so the edge
            // strip loses the pointer half a second after each crossing.
            // Its portal does InputCapture, so use that there.
            let force_portal = std::env::var_os("AETHERFLOW_FORCE_PORTAL").is_some()
                || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some();
            let can_use_wayland_capture = !force_portal
                && WaylandInjector::connect()
                    .map(|probe| probe.protocols.layer_shell && probe.protocols.pointer_constraints)
                    .unwrap_or(false);
            let capture: Arc<dyn InputCapture> = if can_use_wayland_capture {
                Arc::new(WaylandCapture::with_edge(edge))
            } else {
                tracing::info!("capturing via the freedesktop InputCapture portal");
                Arc::new(aetherflow_platform_portal::PortalCapture::with_edge(edge))
            };
            // A keyboard whose profile says so is also read directly: media
            // keys the desktop keeps for itself, and keys it never sees.
            let profile = aetherflow_platform::keyboards::resolve(keyboard_profile, &detected_keyboards());
            tracing::info!(setting = keyboard_profile, profile = %profile.id, "keyboard profile");
            let capture: Arc<dyn InputCapture> = if profile.direct {
                Arc::new(aetherflow_platform_evdev::DirectCapture::new(capture, profile.clone()))
            } else {
                capture
            };
            Ok(SessionRole::Host { capture })
        }
        MachineRole::Client => {
            let injector = WaylandInjector::connect()
                .context("failed to connect to the local Wayland compositor")?;
            // Hyprland has both protocols. Keep that path, including Mac
            // pointer-acceleration flattening and the number-pad lock.
            // uinput is only for a compositor that has neither -- it does
            // not lock NumLock. It still reads the monitor layout through
            // this connection to place the pointer.
            let force_uinput = std::env::var("AETHERFLOW_FORCE_UINPUT").is_ok();
            if !force_uinput && injector.protocols.virtual_pointer && injector.protocols.virtual_keyboard {
                injector.set_flatten_mac_accel(flatten_mac_accel);
                injector.set_numpad(numpad);
                Ok(SessionRole::Client {
                    injector: Arc::new(injector),
                })
            } else {
                tracing::warn!(
                    "compositor lacks virtual pointer/keyboard protocols; injecting via /dev/uinput"
                );
                let uinput = aetherflow_platform_uinput::UinputInjector::new()
                    .context("no compositor input protocols, and /dev/uinput is unavailable")?
                    .with_monitors(Box::new(move || injector.monitor_rects()));
                Ok(SessionRole::Client {
                    injector: Arc::new(uinput),
                })
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub fn build_session_role(
    role: MachineRole,
    edge: Edge,
    _flatten_mac_accel: bool,
    _numpad: bool,
    keyboard_profile: &str,
    pointer_scale: f64,
    scroll_scale: f64,
    invert_scroll: bool,
    ctrl_as_cmd: bool,
) -> Result<SessionRole> {
    use aetherflow_platform_macos::{MacOSCapture, MacOSInjector};

    match role {
        MachineRole::Host => Ok(SessionRole::Host {
            capture: Arc::new(MacOSCapture::with_edge(edge).with_keyboard_profile(keyboard_profile)),
        }),
        MachineRole::Client => Ok(SessionRole::Client {
            injector: Arc::new(MacOSInjector::with_motion(
                pointer_scale,
                scroll_scale,
                invert_scroll,
                ctrl_as_cmd,
            )),
        }),
    }
}

#[cfg(target_os = "windows")]
pub fn build_session_role(
    role: MachineRole,
    edge: Edge,
    _flatten_mac_accel: bool,
    _numpad: bool,
    _keyboard_profile: &str,
    _pointer_scale: f64,
    _scroll_scale: f64,
    _invert_scroll: bool,
    _ctrl_as_cmd: bool,
) -> Result<SessionRole> {
    use aetherflow_platform_windows::{WindowsCapture, WindowsInjector};

    match role {
        MachineRole::Host => Ok(SessionRole::Host {
            capture: Arc::new(WindowsCapture::with_edge(edge)),
        }),
        MachineRole::Client => Ok(SessionRole::Client {
            injector: Arc::new(WindowsInjector::new()),
        }),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn build_session_role(
    _role: MachineRole,
    _edge: Edge,
    _flatten_mac_accel: bool,
    _numpad: bool,
    _keyboard_profile: &str,
    _pointer_scale: f64,
    _scroll_scale: f64,
    _invert_scroll: bool,
    _ctrl_as_cmd: bool,
) -> Result<SessionRole> {
    anyhow::bail!("no platform input driver wired up for this OS yet")
}

#[cfg(target_os = "linux")]
fn build_clipboard(enabled: bool) -> Result<Option<Arc<dyn aetherflow_platform::Clipboard>>> {
    use aetherflow_platform_wayland::WaylandClipboard;
    if !enabled {
        return Ok(None);
    }
    Ok(Some(Arc::new(WaylandClipboard::new())))
}

#[cfg(target_os = "macos")]
fn build_clipboard(enabled: bool) -> Result<Option<Arc<dyn aetherflow_platform::Clipboard>>> {
    use aetherflow_platform_macos::MacOSClipboard;
    if !enabled {
        return Ok(None);
    }
    Ok(Some(Arc::new(MacOSClipboard::new())))
}

#[cfg(target_os = "windows")]
fn build_clipboard(enabled: bool) -> Result<Option<Arc<dyn aetherflow_platform::Clipboard>>> {
    use aetherflow_platform_windows::WindowsClipboard;
    if !enabled {
        return Ok(None);
    }
    Ok(Some(Arc::new(WindowsClipboard::new())))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn build_clipboard(enabled: bool) -> Result<Option<Arc<dyn aetherflow_platform::Clipboard>>> {
    if !enabled {
        return Ok(None);
    }
    anyhow::bail!("no platform clipboard driver wired up for this OS yet")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_client_shows_the_opposite_of_the_hosts_edge() {
        assert_eq!(opposite_edge("right"), Some("left"));
        assert_eq!(opposite_edge("left"), Some("right"));
        assert_eq!(opposite_edge("top"), Some("bottom"));
        assert_eq!(opposite_edge("bottom"), Some("top"));
        // An older host sends none; the client keeps its saved setting.
        assert_eq!(opposite_edge(""), None);
        assert_eq!(opposite_edge("diagonal"), None);
    }

    #[test]
    fn edges_go_over_the_wire_by_name() {
        for edge in [Edge::Right, Edge::Left, Edge::Top, Edge::Bottom] {
            assert!(opposite_edge(edge_name(edge)).is_some());
        }
    }

    use super::*;

    const FP: &str = "993034813ace18d91ce8883bbcf499295bb3a36468df92977834b291f7522c73";

    #[test]
    fn peer_lookup_ignores_case_and_lists_what_is_paired() {
        let dir = std::env::temp_dir().join(format!("aetherflow-peers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        save_peer(&dir, "mac", FP).unwrap();
        assert_eq!(peer_fingerprint(&dir, "mac").unwrap(), FP);
        assert_eq!(peer_fingerprint(&dir, "MAC").unwrap(), FP);
        let err = peer_fingerprint(&dir, "Apple").unwrap_err().to_string();
        assert!(err.contains("paired: mac"), "{err}");
        assert_eq!(list_peers(&dir), vec![("mac".to_string(), FP.to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setup_errors_are_recognised_through_context() {
        let e = setup(anyhow::anyhow!("bad address")).context("starting");
        assert!(e.downcast_ref::<SetupError>().is_some());
        assert!(anyhow::anyhow!("refused").downcast_ref::<SetupError>().is_none());
    }
}

/// The keyboards attached to this computer, for choosing a keyboard profile.
/// macOS and Linux report them; elsewhere the list is empty.
pub fn detected_keyboards() -> Vec<aetherflow_platform::keyboards::Detected> {
    #[cfg(target_os = "macos")]
    return aetherflow_platform_macos::detected_keyboards();
    #[cfg(target_os = "linux")]
    return aetherflow_platform_evdev::detected_keyboards();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Vec::new()
}
