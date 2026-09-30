//! TCP+TLS networking: server listener, client connector, and the `Peer`
//! type wrapping a framed, encrypted stream of `Envelope` messages.

use crate::codec::AetherCodec;
use crate::session::{run_session, ExternalBridge, SessionRole};
use anyhow::Result;
use aetherflow_platform::Clipboard;
use aetherflow_proto::v1::{envelope::Msg, Display, Envelope, Hello};
use futures::StreamExt;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::codec::Framed;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

/// A connected, authenticated peer: a framed stream of `Envelope`s over TLS.
pub struct Peer<S> {
    pub stream: Framed<S, AetherCodec>,
}

impl<S> Peer<S> {
    pub fn new(io: S) -> Self {
        Self {
            stream: Framed::new(io, AetherCodec),
        }
    }
}

impl<S> Peer<S>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    /// Runs the input relay loop appropriate for `role`, plus bidirectional
    /// clipboard sync if `clipboard` is given, plus a bridged external
    /// subsystem (e.g. file sync) if `external` is given, over this
    /// peer's stream until the connection ends. Call after the Hello
    /// handshake.
    pub async fn run_session(
        self,
        role: SessionRole,
        clipboard: Option<Arc<dyn Clipboard>>,
        external: Option<ExternalBridge>,
        cancel: CancellationToken,
    ) -> Result<()> {
        run_session(role, clipboard, external, self.stream, cancel).await
    }
}

pub struct AetherServer {
    addr: SocketAddr,
    acceptor: TlsAcceptor,
    screen_name: String,
    role: SessionRole,
    clipboard: Option<Arc<dyn Clipboard>>,
    external: Option<ExternalBridge>,
    /// Sent in our Hello. Non-empty only when this machine is the host.
    keyboard_layout: String,
    /// On a client, turns the host's reported layout (possibly empty) into
    /// the one to upload; empty means keep `us`. Supplied by the caller so
    /// the server and connect paths validate it the same way.
    choose_layout: fn(&str) -> String,
    /// Called with the peer's screen name once its Hello arrives.
    on_peer: Option<Box<dyn FnOnce(String) + Send>>,
    /// Our displays, sent in our Hello.
    displays: Vec<Display>,
    /// Called with the peer's displays once its Hello arrives.
    on_peer_displays: Option<Box<dyn FnOnce(Vec<Display>) + Send>>,
    /// The side of our screens the peer sits on; sent only when we are the host.
    edge: String,
    /// Called with the edge the host reports (empty if it sent none).
    on_peer_edge: Option<Box<dyn FnOnce(String) + Send>>,
}

impl AetherServer {
    pub fn new(
        addr: SocketAddr,
        acceptor: TlsAcceptor,
        screen_name: String,
        role: SessionRole,
        clipboard: Option<Arc<dyn Clipboard>>,
        external: Option<ExternalBridge>,
        keyboard_layout: String,
        choose_layout: fn(&str) -> String,
    ) -> Self {
        Self {
            addr,
            acceptor,
            screen_name,
            role,
            clipboard,
            external,
            keyboard_layout,
            choose_layout,
            on_peer: None,
            displays: Vec::new(),
            on_peer_displays: None,
            edge: String::new(),
            on_peer_edge: None,
        }
    }

    /// Tell the peer which side of our screens it sits on. Host only.
    pub fn with_edge(mut self, edge: String) -> Self {
        self.edge = edge;
        self
    }

    /// Report the edge the host says we sit on (empty from a client).
    pub fn on_peer_edge(mut self, f: impl FnOnce(String) + Send + 'static) -> Self {
        self.on_peer_edge = Some(Box::new(f));
        self
    }

    /// The displays to tell the peer about in our Hello.
    pub fn with_displays(mut self, displays: Vec<Display>) -> Self {
        self.displays = displays;
        self
    }

    /// Report the peer's displays (empty from an older peer).
    pub fn on_peer_displays(mut self, f: impl FnOnce(Vec<Display>) + Send + 'static) -> Self {
        self.on_peer_displays = Some(Box::new(f));
        self
    }

    /// Report the connected peer's screen name (for a status display).
    pub fn on_peer(mut self, f: impl FnOnce(String) + Send + 'static) -> Self {
        self.on_peer = Some(Box::new(f));
        self
    }

    /// Binds, accepts one peer, then relays until the peer drops.
    /// CLI entry point: never cancelled.
    pub async fn run(self) -> Result<()> {
        self.run_until(CancellationToken::new()).await
    }

    /// Same as `run`, but returns `Ok(())` if `cancel` fires while waiting
    /// for a peer. A connection that fails before the Hello exchange (a
    /// port probe, a peer with the wrong key, a stalled handshake) is
    /// logged and the listener keeps waiting; one bad connection must not
    /// end the session. Once a session is running, `cancel` is passed in so
    /// the reader loop exits through `release_all` / `capture.stop()`. Do
    /// not `select` around that call — dropping the future skips that
    /// cleanup and leaves stuck modifiers.
    pub async fn run_until(mut self, cancel: CancellationToken) -> Result<()> {
        let listener = TcpListener::bind(self.addr).await?;
        info!("Listening on {}", self.addr);

        loop {
            let (stream, peer_addr) = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                accepted = listener.accept() => match accepted {
                    Ok(pair) => pair,
                    Err(e) => {
                        warn!("accept failed: {e}");
                        continue;
                    }
                },
            };
            info!("New connection from {}", peer_addr);

            let handshake = Self::handshake(
                stream,
                &self.acceptor,
                &self.screen_name,
                &self.keyboard_layout,
                &self.displays,
                &self.edge,
            );
            let (peer, hello) = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                result = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake) => match result {
                    Ok(Ok(done)) => done,
                    Ok(Err(e)) => {
                        warn!("Handshake with {peer_addr} failed, still listening: {e:#}");
                        continue;
                    }
                    Err(_) => {
                        warn!("Handshake with {peer_addr} timed out, still listening");
                        continue;
                    }
                },
            };

            let peer_displays = hello.as_ref().map(|h| h.displays.clone()).unwrap_or_default();
            let peer_edge = hello.as_ref().map(|h| h.edge.clone()).unwrap_or_default();
            let peer_name = hello
                .as_ref()
                .map(|h| h.screen_name.clone())
                .unwrap_or_else(|| peer_addr.to_string());
            if let Some(hello) = hello {
                info!(
                    "Peer identified as '{}' (protocol v{}, platform '{}')",
                    hello.screen_name, hello.protocol_version, hello.platform
                );
                self.role.note_peer_platform(&hello.platform);
                if matches!(self.role, SessionRole::Client { .. }) {
                    let chosen = (self.choose_layout)(&hello.keyboard_layout);
                    if !chosen.is_empty() {
                        self.role.apply_host_layout(&chosen);
                    }
                }
            }

            info!("Handshake complete, starting session relay...");
            if let Some(f) = self.on_peer_displays.take() {
                f(peer_displays);
            }
            if let Some(f) = self.on_peer_edge.take() {
                f(peer_edge);
            }
            if let Some(f) = self.on_peer.take() {
                f(peer_name);
            }
            let result = peer
                .run_session(self.role, self.clipboard, self.external, cancel)
                .await;
            if let Err(e) = &result {
                error!("Connection error with {}: {:?}", peer_addr, e);
            }
            return result;
        }
    }

    /// TLS, then our Hello, then theirs. Touches nothing but the socket.
    async fn handshake(
        stream: TcpStream,
        acceptor: &TlsAcceptor,
        screen_name: &str,
        keyboard_layout: &str,
        displays: &[Display],
        edge: &str,
    ) -> Result<(Peer<tokio_rustls::server::TlsStream<TcpStream>>, Option<Hello>)> {
        use futures::SinkExt;

        let tls_stream = acceptor.accept(stream).await?;
        let mut peer = Peer::new(tls_stream);
        info!("TLS handshake complete");

        // Say hello, then wait for theirs.
        peer.stream
            .send(Envelope {
                msg: Some(Msg::Hello(Hello {
                    protocol_version: 1,
                    screen_name: screen_name.to_string(),
                    width: 0,
                    height: 0,
                    stream_id: 0,
                    platform: crate::session::local_platform().into(),
                    keyboard_layout: keyboard_layout.to_string(),
                    displays: displays.to_vec(),
                    edge: edge.to_string(),
                })),
            })
            .await?;

        let hello = match peer.stream.next().await {
            Some(msg) => match msg?.msg {
                Some(Msg::Hello(hello)) => Some(hello),
                _ => None,
            },
            None => anyhow::bail!("peer closed before saying hello"),
        };
        Ok((peer, hello))
    }
}

/// A peer that connects but never finishes TLS + Hello is dropped after this.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub struct AetherClient {
    connector: TlsConnector,
}

impl AetherClient {
    pub fn new(connector: TlsConnector) -> Self {
        Self { connector }
    }

    /// Connects, performs the TLS handshake, and returns the raw `Peer`.
    /// `server_name` need not resolve to anything real — we pin by
    /// certificate fingerprint, not by hostname/CA.
    pub async fn connect(
        &self,
        addr: SocketAddr,
        server_name: &str,
    ) -> Result<Peer<tokio_rustls::client::TlsStream<TcpStream>>> {
        let stream = TcpStream::connect(addr).await?;
        let name = rustls::pki_types::ServerName::try_from(server_name.to_string())
            .map_err(|_| anyhow::anyhow!("invalid server name '{server_name}'"))?;

        let tls_stream = self.connector.connect(name, stream).await?;
        Ok(Peer::new(tls_stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// A bare TCP connect-and-close (a port probe) must not end the
    /// listener: a paired client that connects afterwards still gets in.
    #[tokio::test]
    async fn probe_does_not_stop_the_listener() {
        use crate::crypto::{fingerprint_of, CertManager};
        use aetherflow_platform::PlatformStub;
        use futures::SinkExt;

        let dir = std::env::temp_dir().join(format!("aetherflow-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let certs = CertManager::new(dir.clone());
        let (chain, _) = certs.get_or_create_identity().unwrap();
        let fp = fingerprint_of(chain[0].as_ref());
        // Pair the server with the client (here the same identity).
        crate::pairing::PairManager::new(dir.clone())
            .save_peer("client", &hex::encode(fp))
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(certs.build_server_config().unwrap()));

        let addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let role = SessionRole::Client {
            injector: Arc::new(PlatformStub::new()),
        };
        let server = AetherServer::new(
            addr,
            acceptor,
            "server".into(),
            role,
            None,
            None,
            String::new(),
            |_| String::new(),
        );
        let cancel = CancellationToken::new();
        let task = tokio::spawn(server.run_until(cancel.clone()));

        let mut probed = false;
        for _ in 0..50 {
            if let Ok(s) = TcpStream::connect(addr).await {
                drop(s);
                probed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(probed, "listener never came up");

        let connector = TlsConnector::from(Arc::new(certs.build_client_config(fp).unwrap()));
        let mut peer = AetherClient::new(connector)
            .connect(addr, "aetherflow.local")
            .await
            .expect("listener must survive the probe");
        let first = peer.stream.next().await.unwrap().unwrap();
        assert!(matches!(first.msg, Some(Msg::Hello(ref h)) if h.screen_name == "server"));
        peer.stream
            .send(Envelope {
                msg: Some(Msg::Hello(Hello {
                    protocol_version: 1,
                    screen_name: "client".into(),
                    width: 0,
                    height: 0,
                    stream_id: 0,
                    platform: "linux".into(),
                    keyboard_layout: String::new(),
                    displays: Vec::new(),
                    edge: String::new(),
                })),
            })
            .await
            .unwrap();

        cancel.cancel();
        drop(peer);
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("server did not stop")
            .unwrap()
            .ok();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A client whose certificate is not among the server's paired
    /// computers is refused, and the server keeps listening for one that is.
    #[tokio::test]
    async fn unpaired_client_is_refused() {
        use crate::crypto::{fingerprint_of, CertManager};
        use aetherflow_platform::PlatformStub;

        let base = std::env::temp_dir().join(format!("aetherflow-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let server_certs = CertManager::new(base.join("server"));
        let (chain, _) = server_certs.get_or_create_identity().unwrap();
        let server_fp = fingerprint_of(chain[0].as_ref());
        let paired = CertManager::new(base.join("paired"));
        let (chain, _) = paired.get_or_create_identity().unwrap();
        crate::pairing::PairManager::new(base.join("server"))
            .save_peer("paired", &hex::encode(fingerprint_of(chain[0].as_ref())))
            .unwrap();
        let stranger = CertManager::new(base.join("stranger"));

        let addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let server = AetherServer::new(
            addr,
            TlsAcceptor::from(Arc::new(server_certs.build_server_config().unwrap())),
            "server".into(),
            SessionRole::Client {
                injector: Arc::new(PlatformStub::new()),
            },
            None,
            None,
            String::new(),
            |_| String::new(),
        );
        let cancel = CancellationToken::new();
        let task = tokio::spawn(server.run_until(cancel.clone()));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // The stranger may finish its side of TLS 1.3, but it never gets
        // the server's Hello: the next read fails.
        let connector =
            TlsConnector::from(Arc::new(stranger.build_client_config(server_fp).unwrap()));
        let refused = match AetherClient::new(connector).connect(addr, "aetherflow.local").await {
            Err(_) => true,
            Ok(mut peer) => match peer.stream.next().await {
                Some(Err(e)) => {
                    assert!(e.to_string().contains("AccessDenied"), "{e}");
                    true
                }
                _ => false,
            },
        };
        assert!(refused, "an unpaired client must not get a session");

        let connector =
            TlsConnector::from(Arc::new(paired.build_client_config(server_fp).unwrap()));
        let mut peer = AetherClient::new(connector)
            .connect(addr, "aetherflow.local")
            .await
            .expect("paired client connects after a refusal");
        let first = peer.stream.next().await.unwrap().unwrap();
        assert!(matches!(first.msg, Some(Msg::Hello(_))));

        cancel.cancel();
        drop(peer);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task).await;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn cancel_unblocks_accept() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let cancel = CancellationToken::new();
        let cancel2 = cancel.clone();
        let accept = tokio::spawn(async move {
            tokio::select! {
                _ = cancel2.cancelled() => "cancelled",
                _ = listener.accept() => "accepted",
            }
        });
        cancel.cancel();
        assert_eq!(accept.await.unwrap(), "cancelled");
        let _ = addr;
    }
}
