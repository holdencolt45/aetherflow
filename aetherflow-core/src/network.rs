//! TCP+TLS networking: server listener, client connector, and the `Peer`
//! type wrapping a framed, encrypted stream of `Envelope` messages.

use crate::codec::AetherCodec;
use crate::session::{run_session, ExternalBridge, SessionRole};
use anyhow::Result;
use aetherflow_platform::Clipboard;
use aetherflow_proto::v1::{envelope::Msg, Envelope, Hello};
use futures::StreamExt;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::codec::Framed;
use tokio_util::sync::CancellationToken;
use tracing::{error, info};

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
    /// Used only when this machine is the client and the peer sent nothing.
    layout_fallback: String,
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
        layout_fallback: String,
    ) -> Self {
        Self {
            addr,
            acceptor,
            screen_name,
            role,
            clipboard,
            external,
            keyboard_layout,
            layout_fallback,
        }
    }

    /// Binds, accepts one peer, then relays until the peer drops.
    /// CLI entry point: never cancelled.
    pub async fn run(self) -> Result<()> {
        self.run_until(CancellationToken::new()).await
    }

    /// Same as `run`, but returns `Ok(())` if `cancel` fires while waiting
    /// for a peer. Once a session is running, `cancel` is passed in so the
    /// reader loop exits through `release_all` / `capture.stop()`. Do not
    /// `select` around that call — dropping the future skips that cleanup
    /// and leaves stuck modifiers.
    pub async fn run_until(self, cancel: CancellationToken) -> Result<()> {
        let listener = TcpListener::bind(self.addr).await?;
        info!("Listening on {}", self.addr);

        let (stream, peer_addr) = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            accepted = listener.accept() => accepted?,
        };
        info!("New connection from {}", peer_addr);

        if let Err(e) = Self::handle_connection(
            stream,
            self.acceptor,
            self.screen_name,
            self.role,
            self.clipboard,
            self.external,
            self.keyboard_layout,
            self.layout_fallback,
            cancel,
        )
        .await
        {
            error!("Connection error with {}: {:?}", peer_addr, e);
            return Err(e);
        }
        Ok(())
    }

    async fn handle_connection(
        stream: TcpStream,
        acceptor: TlsAcceptor,
        screen_name: String,
        role: SessionRole,
        clipboard: Option<Arc<dyn Clipboard>>,
        external: Option<ExternalBridge>,
        keyboard_layout: String,
        layout_fallback: String,
        cancel: CancellationToken,
    ) -> Result<()> {
        use futures::SinkExt;

        let tls_stream = acceptor.accept(stream).await?;
        let mut peer = Peer::new(tls_stream);
        info!("TLS handshake complete");

        // Say hello, then wait for theirs.
        peer.stream
            .send(Envelope {
                msg: Some(Msg::Hello(Hello {
                    protocol_version: 1,
                    screen_name,
                    width: 0,
                    height: 0,
                    stream_id: 0,
                    platform: crate::session::local_platform().into(),
                    keyboard_layout,
                })),
            })
            .await?;

        if let Some(msg) = peer.stream.next().await {
            let envelope = msg?;
            if let Some(Msg::Hello(hello)) = envelope.msg {
                info!(
                    "Peer identified as '{}' (protocol v{}, platform '{}')",
                    hello.screen_name, hello.protocol_version, hello.platform
                );
                role.note_peer_platform(&hello.platform);
                if matches!(role, SessionRole::Client { .. }) {
                    let reported = hello.keyboard_layout.trim();
                    let chosen = if !reported.is_empty() {
                        reported.to_string()
                    } else {
                        layout_fallback
                    };
                    if chosen.trim().is_empty() {
                        info!("host did not report a layout; keeping us");
                    } else {
                        role.apply_host_layout(&chosen);
                    }
                }
            }
        }

        info!("Handshake complete, starting session relay...");
        peer.run_session(role, clipboard, external, cancel).await
    }
}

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
