//! Library API shared by the CLI and the control panel.
//!
//! The GUI thread must not run inside the tokio runtime. Create the
//! runtime on the side and pass `rt.handle()` into [`spawn_session`].
//! Running `eframe` on a tokio worker stalls the runtime.

pub mod config;
pub mod layout;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionPhase {
    Idle,
    Listening { addr: String },
    Connecting { peer: String },
    Relaying { peer: String },
    Error { message: String },
}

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
    pub sync_dir: Option<PathBuf>,
    /// When true, the injecting side locks NumLock so a number pad on
    /// the other computer types digits. Install default is true.
    pub numpad: bool,
}

pub struct SessionHandle {
    cancel: CancellationToken,
    phase: watch::Receiver<SessionPhase>,
}

impl SessionHandle {
    pub fn stop(&self) {
        self.cancel.cancel();
    }

    pub fn phase(&self) -> SessionPhase {
        self.phase.borrow().clone()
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

/// Spawn a session on `rt`. Do not call this from inside that runtime's
/// worker if the caller is also driving a GUI on the same thread.
pub fn spawn_session(cfg: SessionConfig, rt: &tokio::runtime::Handle) -> SessionHandle {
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
    let cancel_task = cancel.clone();
    rt.spawn(async move {
        let phase = tx.clone();
        let outcome = run_configured(cfg, cancel_task, phase.clone()).await;
        let next = match outcome {
            Ok(()) => SessionPhase::Idle,
            Err(e) => SessionPhase::Error {
                message: e.to_string(),
            },
        };
        let _ = phase.send(next);
    });
    SessionHandle { cancel, phase: rx }
}

async fn run_configured(
    cfg: SessionConfig,
    cancel: CancellationToken,
    phase: watch::Sender<SessionPhase>,
) -> Result<()> {
    let dir = data_dir()?;
    let cert_mgr = CertManager::new(dir);
    let session_role = build_session_role(cfg.role, cfg.edge, cfg.flatten_mac_accel, cfg.numpad)?;
    let clip = build_clipboard(cfg.clipboard)?;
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
                .with_context(|| format!("bad listen address {}", cfg.listen_addr))?;
            let _ = phase.send(SessionPhase::Listening {
                addr: cfg.listen_addr.clone(),
            });
            let acceptor = TlsAcceptor::from(Arc::new(cert_mgr.build_server_config()?));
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
            );
            server.run_until(cancel).await
        }
        LinkMode::Connect => {
            if cfg.peer_name.trim().is_empty() {
                anyhow::bail!("peer name is empty");
            }
            if cfg.connect_host.trim().is_empty() {
                anyhow::bail!("connect host is empty");
            }
            let _ = phase.send(SessionPhase::Connecting {
                peer: cfg.peer_name.clone(),
            });
            let pair_mgr = PairManager::new(data_dir()?);
            let fingerprint_hex = pair_mgr.get_peer_fingerprint(&cfg.peer_name)?;
            let fingerprint_bytes = hex::decode(fingerprint_hex.trim())?;
            let fingerprint: [u8; 32] = fingerprint_bytes.try_into().map_err(|_| {
                anyhow::anyhow!("stored fingerprint for '{}' is not 32 bytes", cfg.peer_name)
            })?;
            let connector =
                TlsConnector::from(Arc::new(cert_mgr.build_client_config(fingerprint)?));
            let client = AetherClient::new(connector);
            let addr: SocketAddr = format!("{}:{}", cfg.connect_host, cfg.connect_port).parse()?;
            let connect = client.connect(addr, "aetherflow.local");
            let mut peer_conn = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                result = connect => result?,
            };
            use futures::{SinkExt, StreamExt};
            let hello = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                msg = peer_conn.stream.next() => msg,
            };
            let mut reported_layout = String::new();
            if let Some(msg) = hello {
                let envelope = msg?;
                if let Some(Msg::Hello(hello)) = envelope.msg {
                    tracing::info!(
                        "Peer identified as '{}' (protocol v{}, platform '{}')",
                        hello.screen_name,
                        hello.protocol_version,
                        hello.platform
                    );
                    session_role.note_peer_platform(&hello.platform);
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
                    })),
                })
                .await?;
            let _ = phase.send(SessionPhase::Relaying {
                peer: cfg.peer_name.clone(),
            });
            peer_conn
                .run_session(session_role, clip, external, cancel)
                .await
        }
    }
}

#[cfg(target_os = "linux")]
pub fn build_session_role(
    role: MachineRole,
    edge: Edge,
    flatten_mac_accel: bool,
    numpad: bool,
) -> Result<SessionRole> {
    use aetherflow_platform_wayland::{WaylandCapture, WaylandInjector};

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
            if can_use_wayland_capture {
                Ok(SessionRole::Host {
                    capture: Arc::new(WaylandCapture::with_edge(edge)),
                })
            } else {
                tracing::info!("capturing via the freedesktop InputCapture portal");
                Ok(SessionRole::Host {
                    capture: Arc::new(aetherflow_platform_portal::PortalCapture::with_edge(edge)),
                })
            }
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
) -> Result<SessionRole> {
    use aetherflow_platform_macos::{MacOSCapture, MacOSInjector};

    match role {
        MachineRole::Host => Ok(SessionRole::Host {
            capture: Arc::new(MacOSCapture::with_edge(edge)),
        }),
        MachineRole::Client => Ok(SessionRole::Client {
            injector: Arc::new(MacOSInjector::new()),
        }),
    }
}

#[cfg(target_os = "windows")]
pub fn build_session_role(
    role: MachineRole,
    edge: Edge,
    _flatten_mac_accel: bool,
    _numpad: bool,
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
