use aetherflow_core::{fingerprint_of, AetherClient, AetherServer, CertManager, PairManager, SessionRole};
use aetherflow_platform::Edge;
use aetherflow_proto::v1::{envelope::Msg, Envelope, Hello};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use directories::ProjectDirs;
use futures::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use tracing::info;

/// Which side of the input relay this process plays for a session,
/// independent of which side dialed the TCP connection: a machine can
/// `serve` (accept the connection) while still being the input *source*
/// (Host) if e.g. it's behind a firewall and the controlled machine has
/// to dial out. Decoupling "who connects" from "who captures vs. injects"
/// matches how KVM-switch tools like Synergy/Barrier/deskflow actually
/// need to be configured in practice.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum Role {
    /// This machine's physical keyboard/mouse are in use; watches the
    /// local edge-capture surface and forwards Enter/Leave/Motion to the
    /// peer as real input for them to inject.
    Host,
    /// This machine is being controlled; receives Enter/Leave/Motion/Key
    /// envelopes from the peer and injects them as real synthetic input
    /// via the platform driver.
    Client,
}

/// CLI-facing mirror of `aetherflow_platform::Edge` (clap's `ValueEnum`
/// can't be derived on a type from another crate) -- which single edge of
/// this machine's desktop hands off to the peer. Only meaningful when
/// `--role host`: the peer being controlled never watches for edges
/// itself. Required reading before wiring up a real two-machine session --
/// without a matching, sensible `--edge` on the host side, capture either
/// never engages (wrong direction picked) or engages on the wrong side of
/// the desktop.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum CliEdge {
    Right,
    Left,
    Top,
    Bottom,
}

impl From<CliEdge> for Edge {
    fn from(e: CliEdge) -> Self {
        match e {
            CliEdge::Right => Edge::Right,
            CliEdge::Left => Edge::Left,
            CliEdge::Top => Edge::Top,
            CliEdge::Bottom => Edge::Bottom,
        }
    }
}

#[derive(Parser)]
#[command(name = "aetherflow", about = "AetherFlow - keyboard, mouse, clipboard and folder sharing")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the daemon: listen for incoming connections.
    Serve {
        #[arg(long, default_value = "0.0.0.0:24800")]
        addr: String,
        #[arg(long, default_value = "this-machine")]
        name: String,
        /// Whether this machine is the input source (Host) or sink (Client)
        /// for this session.
        #[arg(long, value_enum, default_value = "client")]
        role: Role,
        /// Which single edge of THIS machine's desktop hands off to the
        /// peer -- only meaningful with --role host. e.g. --edge right
        /// means "the peer is positioned to my right; crossing my right
        /// screen edge starts controlling it". Defaults to right.
        #[arg(long, value_enum, default_value = "right")]
        edge: CliEdge,
        /// Sync the system clipboard bidirectionally with the peer. On by
        /// default; pass --no-clipboard to disable (e.g. on a machine
        /// where you don't want remote clipboard content landing locally).
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        clipboard: bool,
        /// Compensate Mac pointer acceleration when the host is a Mac.
        /// Only affects a controlled (client) machine; has no effect when
        /// the host is Linux or Windows. Pass --flatten-mac-accel=false
        /// for plain 1:1 motion.
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        flatten_mac_accel: bool,
        /// Bidirectionally sync a local directory with the peer's shared
        /// folder. Off by default (folder sharing is opt-in, unlike
        /// clipboard sync) -- pass a path to enable it.
        #[arg(long)]
        sync_dir: Option<PathBuf>,
    },
    /// Connect out to a peer that is already `serve`-ing, using a pinned
    /// fingerprint saved by a previous `pair`.
    Connect {
        #[arg(long)]
        host: String,
        #[arg(long, default_value_t = 24800)]
        port: u16,
        /// Name this peer was saved under via `pair`.
        #[arg(long)]
        peer: String,
        /// Whether this machine is the input source (Host) or sink (Client)
        /// for this session.
        #[arg(long, value_enum, default_value = "host")]
        role: Role,
        /// Which single edge of THIS machine's desktop hands off to the
        /// peer -- only meaningful with --role host. See `serve --edge`
        /// for the full explanation. Defaults to right.
        #[arg(long, value_enum, default_value = "right")]
        edge: CliEdge,
        /// Sync the system clipboard bidirectionally with the peer. On by
        /// default; pass --no-clipboard to disable.
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        clipboard: bool,
        /// Compensate Mac pointer acceleration when the host is a Mac.
        /// Only affects a controlled (client) machine. Pass
        /// --flatten-mac-accel=false for plain 1:1 motion.
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        flatten_mac_accel: bool,
        /// Bidirectionally sync a local directory with the peer's shared
        /// folder. Off by default -- pass a path to enable it.
        #[arg(long)]
        sync_dir: Option<PathBuf>,
    },
    /// Print this machine's own certificate fingerprint, and optionally save
    /// a peer's fingerprint under a name (TOFU pairing, done out-of-band for
    /// now - compare the printed fingerprint on both machines yourself).
    Pair {
        #[arg(long)]
        name: String,
        /// Hex-encoded SHA-256 fingerprint of the peer's certificate.
        #[arg(long)]
        fingerprint: Option<String>,
    },
    /// Show this machine's own identity/fingerprint.
    Status,
}

fn data_dir() -> Result<std::path::PathBuf> {
    let dirs = ProjectDirs::from("com", "aetherflow", "aetherflow")
        .context("could not determine data directory")?;
    Ok(dirs.data_dir().to_path_buf())
}

/// Builds the platform-appropriate `SessionRole` for this machine.
/// Linux/Wayland (`aetherflow-platform-wayland`) and macOS
/// (`aetherflow-platform-macos`) are wired up; other targets get a clear
/// error rather than a silent no-op, since a session that "connects" but
/// never actually relays input is worse than one that refuses to start.
#[cfg(target_os = "linux")]
fn build_session_role(role: Role, edge: Edge, flatten_mac_accel: bool) -> Result<SessionRole> {
    use aetherflow_platform_wayland::{WaylandCapture, WaylandInjector};

    match role {
        Role::Host => {
            let capture = WaylandCapture::with_edge(edge);
            Ok(SessionRole::Host {
                capture: Arc::new(capture),
            })
        }
        Role::Client => {
            let injector = WaylandInjector::connect()
                .context("failed to connect to the local Wayland compositor")?;
            // Hyprland has both protocols. Keep that path. uinput is only
            // for a compositor that has neither, such as KWin. It cannot
            // capture, and it cannot warp the pointer to the entry edge.
            if injector.protocols.virtual_pointer && injector.protocols.virtual_keyboard {
                injector.set_flatten_mac_accel(flatten_mac_accel);
                Ok(SessionRole::Client {
                    injector: Arc::new(injector),
                })
            } else {
                tracing::warn!(
                    "compositor lacks virtual pointer/keyboard protocols; injecting via /dev/uinput"
                );
                let uinput = aetherflow_platform_uinput::UinputInjector::new()
                    .context("no compositor input protocols, and /dev/uinput is unavailable")?;
                Ok(SessionRole::Client {
                    injector: Arc::new(uinput),
                })
            }
        }
    }
}

/// macOS: `CGEventPost`/`CGEventTapCreate`-based driver.
#[cfg(target_os = "macos")]
fn build_session_role(role: Role, edge: Edge, flatten_mac_accel: bool) -> Result<SessionRole> {
    use aetherflow_platform_macos::{MacOSCapture, MacOSInjector};

    match role {
        Role::Host => Ok(SessionRole::Host {
            capture: Arc::new(MacOSCapture::with_edge(edge)),
        }),
        Role::Client => Ok(SessionRole::Client {
            injector: Arc::new(MacOSInjector::new()),
        }),
    }
}

/// Windows: `SendInput` + low-level hook driver.
#[cfg(target_os = "windows")]
fn build_session_role(role: Role, edge: Edge, flatten_mac_accel: bool) -> Result<SessionRole> {
    use aetherflow_platform_windows::{WindowsCapture, WindowsInjector};

    match role {
        Role::Host => Ok(SessionRole::Host {
            capture: Arc::new(WindowsCapture::with_edge(edge)),
        }),
        Role::Client => Ok(SessionRole::Client {
            injector: Arc::new(WindowsInjector::new()),
        }),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn build_session_role(_role: Role, _edge: Edge, _flatten_mac_accel: bool) -> Result<SessionRole> {
    anyhow::bail!(
        "no platform input driver wired up for this OS yet -- Linux, macOS, and Windows \
         are implemented so far."
    )
}

/// Builds the platform-appropriate `Clipboard` driver, or `None` if
/// clipboard sync was disabled via `--clipboard=false`. Same
/// clear-error-over-silent-no-op policy as `build_session_role`.
#[cfg(target_os = "linux")]
fn build_clipboard(enabled: bool) -> Result<Option<Arc<dyn aetherflow_platform::Clipboard>>> {
    use aetherflow_platform_wayland::WaylandClipboard;

    if !enabled {
        return Ok(None);
    }
    Ok(Some(Arc::new(WaylandClipboard::new())))
}

/// macOS: `pbcopy`/`pbpaste`-backed, plain-text only.
#[cfg(target_os = "macos")]
fn build_clipboard(enabled: bool) -> Result<Option<Arc<dyn aetherflow_platform::Clipboard>>> {
    use aetherflow_platform_macos::MacOSClipboard;

    if !enabled {
        return Ok(None);
    }
    Ok(Some(Arc::new(MacOSClipboard::new())))
}

/// Windows: Win32 clipboard (stub for now).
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
    anyhow::bail!(
        "no platform clipboard driver wired up for this OS yet -- pass --clipboard=false \
         to run without clipboard sync."
    )
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();
    let cert_mgr = CertManager::new(data_dir()?);
    let pair_mgr = PairManager::new(data_dir()?);

    match cli.command {
        Commands::Serve { addr, name, role, edge, clipboard, flatten_mac_accel, sync_dir } => {
            let socket_addr: SocketAddr = addr.parse()?;
            let server_config = cert_mgr.build_server_config()?;
            let acceptor = TlsAcceptor::from(Arc::new(server_config));
            let session_role = build_session_role(role, edge.into(), flatten_mac_accel)?;
            let clip = build_clipboard(clipboard)?;
            let (external, _sync_task) = match &sync_dir {
                Some(dir) => {
                    let (bridge, task) = aetherflow_sync::spawn_file_sync(dir.clone());
                    (Some(bridge), Some(task))
                }
                None => (None, None),
            };

            let (keyboard_layout, layout_fallback) =
                aetherflow::layout::hello_layouts(matches!(role, Role::Host));
            let server = AetherServer::new(
                socket_addr,
                acceptor,
                name,
                session_role,
                clip,
                external,
                keyboard_layout,
                layout_fallback,
            );
            info!(
                "AetherFlow serving on {socket_addr} (role: {role:?}, clipboard: {clipboard}, sync_dir: {:?})",
                sync_dir
            );
            server.run().await?;
        }

        Commands::Connect { host, port, peer, role, edge, clipboard, flatten_mac_accel, sync_dir } => {
            let fingerprint_hex = pair_mgr.get_peer_fingerprint(&peer)?;
            let fingerprint_bytes = hex::decode(fingerprint_hex.trim())?;
            let fingerprint: [u8; 32] = fingerprint_bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("stored fingerprint for '{peer}' is not 32 bytes"))?;

            let client_config = cert_mgr.build_client_config(fingerprint)?;
            let connector = TlsConnector::from(Arc::new(client_config));
            let client = AetherClient::new(connector);
            let session_role = build_session_role(role, edge.into(), flatten_mac_accel)?;
            let clip = build_clipboard(clipboard)?;
            let (external, _sync_task) = match &sync_dir {
                Some(dir) => {
                    let (bridge, task) = aetherflow_sync::spawn_file_sync(dir.clone());
                    (Some(bridge), Some(task))
                }
                None => (None, None),
            };

            let addr: SocketAddr = format!("{host}:{port}").parse()?;
            info!(
                "Connecting to {peer} at {addr} (role: {role:?}, clipboard: {clipboard}, sync_dir: {:?})...",
                sync_dir
            );
            let mut peer_conn = client.connect(addr, "aetherflow.local").await?;
            info!("TLS handshake complete with '{peer}'.");

            // Wait for the server's Hello, then reply with ours, so the
            // connection is a clean two-way handshake instead of a dangling
            // TLS socket the server is left waiting to read from.
            let mut reported_layout = String::new();
            if let Some(msg) = peer_conn.stream.next().await {
                let envelope = msg?;
                if let Some(Msg::Hello(hello)) = envelope.msg {
                    info!(
                        "Peer identified as '{}' (protocol v{}, platform '{}')",
                        hello.screen_name, hello.protocol_version, hello.platform
                    );
                    session_role.note_peer_platform(&hello.platform);
                    reported_layout = hello.keyboard_layout;
                }
            }
            let layout = aetherflow::layout::layout_for_client(&reported_layout);
            session_role.apply_host_layout(&layout);
            let (our_layout, _) = aetherflow::layout::hello_layouts(matches!(role, Role::Host));
            peer_conn
                .stream
                .send(Envelope {
                    msg: Some(Msg::Hello(Hello {
                        protocol_version: 1,
                        screen_name: "client".into(),
                        width: 0,
                        height: 0,
                        stream_id: 0,
                        platform: aetherflow_core::local_platform().into(),
                        keyboard_layout: our_layout,
                    })),
                })
                .await?;
            info!("Connected and paired with '{peer}'. Starting session relay...");
            peer_conn
                .run_session(
                    session_role,
                    clip,
                    external,
                    CancellationToken::new(),
                )
                .await?;
        }

        Commands::Pair { name, fingerprint } => {
            if let Some(fp) = fingerprint {
                pair_mgr.save_peer(&name, &fp)?;
                println!("Saved fingerprint for peer '{name}'.");
            } else {
                let own_cert = cert_mgr.own_cert_pem();
                match own_cert {
                    Ok(_) => {
                        let (certs, _) = cert_mgr.get_or_create_identity()?;
                        let fp = fingerprint_of(certs[0].as_ref());
                        println!("This machine's fingerprint: {}", hex::encode(fp));
                        println!(
                            "Run on the other machine: aetherflow pair --name {name} --fingerprint <this-fingerprint>"
                        );
                    }
                    Err(_) => {
                        let (certs, _) = cert_mgr.get_or_create_identity()?;
                        let fp = fingerprint_of(certs[0].as_ref());
                        println!("This machine's fingerprint: {}", hex::encode(fp));
                    }
                }
            }
        }

        Commands::Status => {
            let (certs, _) = cert_mgr.get_or_create_identity()?;
            let fp = fingerprint_of(certs[0].as_ref());
            println!("Identity fingerprint: {}", hex::encode(fp));
            println!("Data dir: {}", data_dir()?.display());
        }
    }

    Ok(())
}
