//! Input relay + clipboard sync: wires a platform's `InputCapture`/
//! `InputInject`/`Clipboard` implementations to the network `Peer` stream.
//!
//! This module is platform-agnostic on purpose -- it only depends on the
//! `aetherflow_platform` traits, never on a concrete backend crate (e.g.
//! `aetherflow-platform-wayland`). The caller wires up whichever platform
//! crate is appropriate for the current OS and hands this module `Arc<dyn
//! ...>` trait objects.
//!
//! Input relay is directional (`SessionRole::Host` sends, `::Client`
//! injects). Clipboard sync is bidirectional and runs concurrently with
//! whichever input role is active, multiplexed over the same connection.

use aetherflow_platform::{
    CaptureEvent, Clipboard, InputCapture, InputInject, KeyState, MouseButton, MouseButtonState,
};
use aetherflow_proto::v1::{
    envelope::Msg, ClipboardChunk, ClipboardOffer, ClipboardRequest, Enter, Envelope, Key, Leave,
    ModifierState, MouseButton as PbMouseButton, MouseMove, Ping, Pong, Scroll,
};
use crate::liveness::{Liveness, PeerMessage, LIVENESS_TIMEOUT, PING_INTERVAL};
use anyhow::Result;
use futures::{Sink, SinkExt, Stream, StreamExt};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

/// Clipboard payloads are split into chunks well under the codec's 64 MiB
/// frame cap so a large transfer doesn't hold up input-relay envelopes
/// sharing the same TLS stream for too long at a time.
const CLIPBOARD_CHUNK_SIZE: usize = 256 * 1024;

/// Which side of the *input* relay a session participant plays, independent
/// of which side dialed the TCP connection and independent of clipboard
/// sync (which is always bidirectional when enabled).
#[derive(Clone)]
pub enum SessionRole {
    /// This machine's physical keyboard/mouse are in use; forwards local
    /// edge-capture events to the peer as real input for them to inject.
    Host { capture: Arc<dyn InputCapture> },
    /// This machine is being controlled; injects input events arriving
    /// from the peer via the local platform driver.
    Client { injector: Arc<dyn InputInject> },
}

impl SessionRole {
    /// Passes the peer's OS (from its `Hello`) to the injector, if this
    /// machine is the one being controlled.
    pub fn note_peer_platform(&self, platform: &str) {
        if let SessionRole::Client { injector } = self {
            injector.set_host_platform(platform);
        }
    }

    /// Upload the host layout on the client. Empty leaves the keymap that
    /// was already installed. The host ignores this.
    pub fn apply_host_layout(&self, layout: &str) -> bool {
        let layout = layout.trim();
        if layout.is_empty() {
            return false;
        }
        match self {
            SessionRole::Client { injector } => {
                let ok = injector.set_keyboard_layout(layout);
                info!(layout, ok, "applied host keyboard layout");
                ok
            }
            SessionRole::Host { .. } => false,
        }
    }
}

/// OS name sent in `Hello.platform`: "linux", "macos" or "windows".
pub fn local_platform() -> &'static str {
    std::env::consts::OS
}

/// Bridges an external subsystem (e.g. `aetherflow-sync`'s file-sync
/// engine) into the multiplexed session without `aetherflow-core` ever
/// depending on that subsystem's crate: `to_engine` receives file-related
/// envelopes arriving from the network, `from_engine` carries envelopes
/// the external engine wants sent out over the network.
pub struct ExternalBridge {
    pub to_engine: mpsc::UnboundedSender<Envelope>,
    pub from_engine: mpsc::UnboundedReceiver<Envelope>,
}

fn is_file_sync_envelope(msg: &Option<Msg>) -> bool {
    matches!(
        msg,
        Some(Msg::Manifest(_))
            | Some(Msg::FileOffer(_))
            | Some(Msg::FileRequest(_))
            | Some(Msg::FileChunk(_))
            | Some(Msg::FileDelete(_))
            | Some(Msg::FileRename(_))
    )
}

/// Runs the full multiplexed session: input relay per `role`, plus
/// bidirectional clipboard sync if `clipboard` is provided, plus a
/// bridged external subsystem (e.g. file sync) if `external` is provided.
/// All duties share one underlying framed connection via an internal
/// outbound queue, so a large transfer never has to complete before an
/// input envelope can be sent, and vice versa.
///
/// Runs until the connection closes, then makes sure any held input is
/// released (`release_all`) and background tasks are cleaned up.
pub async fn run_session<S>(
    role: SessionRole,
    clipboard: Option<Arc<dyn Clipboard>>,
    external: Option<ExternalBridge>,
    stream: S,
    cancel: CancellationToken,
) -> Result<()>
where
    S: Stream<Item = std::result::Result<Envelope, anyhow::Error>>
        + Sink<Envelope, Error = anyhow::Error>
        + Unpin
        + Send
        + 'static,
{
    // Start capture before anything else: if this machine cannot capture
    // (no permission), the session must fail, not look connected.
    if let SessionRole::Host { capture } = &role {
        capture.start().await?;
    }

    let (sink, mut source) = stream.split();

    // Single writer task owns the sink; every other task sends outbound
    // envelopes through this channel so writes never race each other.
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Envelope>();
    let writer = tokio::spawn(async move {
        let mut sink = sink;
        while let Some(env) = out_rx.recv().await {
            let kind = match &env.msg {
                Some(Msg::ClipChunk(c)) => format!("clip-chunk {} bytes last={}", c.data.len(), c.last),
                Some(Msg::ClipOffer(_)) => "clip-offer".to_string(),
                Some(Msg::ClipRequest(r)) => format!("clip-request {}", r.mime),
                Some(other) => format!("{other:?}").chars().take(40).collect(),
                None => "empty".to_string(),
            };
            // A ping every second would bury the log. Keep those at debug.
            let keepalive = matches!(env.msg, Some(Msg::Ping(_)) | Some(Msg::Pong(_)));
            if keepalive {
                debug!("session writer: sending {kind}");
            } else {
                info!("session writer: sending {kind}");
            }
            if let Err(e) = sink.send(env).await {
                warn!("session writer: send failed, stopping: {e}");
                break;
            }
            if keepalive {
                debug!("session writer: sent {kind}");
            } else {
                info!("session writer: sent {kind}");
            }
        }
    });

    // Host role streams local capture events out; Client role injects
    // input arriving from the reader loop below.
    let capture_task = match &role {
        SessionRole::Host { capture } => {
            let capture = capture.clone();
            let out_tx = out_tx.clone();
            Some(tokio::spawn(async move {
                if let Err(e) = run_host_capture_loop(capture, out_tx).await {
                    warn!("host capture loop ended: {e}");
                }
            }))
        }
        SessionRole::Client { .. } => None,
    };

    let clip_state = Arc::new(ClipboardSyncState::default());
    let clip_watch_task = if let Some(clipboard) = clipboard.clone() {
        let out_tx = out_tx.clone();
        let clip_state = clip_state.clone();
        Some(tokio::spawn(async move {
            if let Err(e) = run_clipboard_watch_loop(clipboard, out_tx, clip_state).await {
                warn!("clipboard watch loop ended: {e}");
            }
        }))
    } else {
        None
    };

    let injector = match &role {
        SessionRole::Client { injector } => Some(injector.clone()),
        SessionRole::Host { .. } => None,
    };

    // Client role: tell the host when the pointer is pushed back over the
    // edge it entered on, so the host can take control back.
    let return_task = injector.as_ref().and_then(|inj| inj.take_return_events()).map(|mut rx| {
        let out_tx = out_tx.clone();
        tokio::spawn(async move {
            while let Some(along_bp) = rx.recv().await {
                let envelope = Envelope {
                    msg: Some(Msg::Leave(Leave { along_bp })),
                };
                if out_tx.send(envelope).is_err() {
                    break;
                }
            }
        })
    });

    // Pump the external engine's outbound envelopes (e.g. file-sync
    // manifests/chunks) into the same writer queue as everything else.
    let (external_in, external_pump_task) = if let Some(bridge) = external {
        let ExternalBridge {
            to_engine,
            mut from_engine,
        } = bridge;
        let out_tx = out_tx.clone();
        let pump = tokio::spawn(async move {
            while let Some(env) = from_engine.recv().await {
                if out_tx.send(env).is_err() {
                    break;
                }
            }
        });
        (Some(to_engine), Some(pump))
    } else {
        (None, None)
    };

    // Reader loop: demultiplexes incoming envelopes to input injection
    // (if Client), clipboard handling (if enabled), and/or the external
    // file-sync bridge (if enabled), inline and in order -- there's only
    // one reader, so no extra synchronization needed beyond the shared
    // state each handler touches.
    //
    // Keepalive is in this loop so it covers every platform. The timeout
    // starts only after the peer has sent a Ping or Pong (see liveness).
    let mut liveness = Liveness::new();
    let mut last_rx = std::time::Instant::now();
    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let msg = tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ping.tick() => {
                liveness.silent_for = last_rx.elapsed();
                if liveness.is_dead(LIVENESS_TIMEOUT) {
                    warn!(
                        silent_ms = liveness.silent_for.as_millis(),
                        "peer stopped sending; ending session"
                    );
                    break;
                }
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                if out_tx
                    .send(Envelope {
                        msg: Some(Msg::Ping(Ping { ts })),
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            next = source.next() => match next {
                Some(m) => m,
                None => break,
            },
        };
        let envelope = match msg {
            Ok(e) => e,
            Err(e) => {
                warn!("session reader: stream error: {e}");
                break;
            }
        };

        let kind = if matches!(&envelope.msg, Some(Msg::Ping(_)) | Some(Msg::Pong(_))) {
            PeerMessage::Keepalive
        } else {
            PeerMessage::Other
        };
        liveness.on_message(kind);
        last_rx = std::time::Instant::now();
        if let Some(Msg::Ping(ping)) = &envelope.msg {
            if out_tx
                .send(Envelope {
                    msg: Some(Msg::Pong(Pong { ts: ping.ts })),
                })
                .is_err()
            {
                break;
            }
        }

        if is_file_sync_envelope(&envelope.msg) {
            if let Some(to_engine) = &external_in {
                let _ = to_engine.send(envelope);
            }
            continue;
        }

        match &envelope.msg {
            Some(Msg::ClipOffer(_)) | Some(Msg::ClipRequest(_)) | Some(Msg::ClipChunk(_)) => {
                if let Some(clipboard) = &clipboard {
                    handle_clipboard_envelope(envelope, clipboard, &out_tx, &clip_state).await;
                }
            }
            _ => {
                if let Some(injector) = &injector {
                    if let Some(along_bp) = handle_input_envelope(envelope, injector).await {
                        // The client could not take the pointer. Hand it back
                        // so the host does not stay captured.
                        if out_tx
                            .send(Envelope {
                                msg: Some(Msg::Leave(Leave { along_bp })),
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                } else if let (SessionRole::Host { capture }, Some(Msg::Leave(leave))) = (&role, &envelope.msg) {
                    // The client pushed back over its entry edge.
                    info!("client returned control (along_bp={})", leave.along_bp);
                    if let Err(e) = capture.release(leave.along_bp).await {
                        warn!("capture release failed: {e}");
                    }
                }
            }
        }
    }

    // Connection ended: clean up. Always release held input so a peer
    // that disappears mid-keypress never leaves a stuck key/button.
    if let Some(injector) = &injector {
        if let Err(e) = injector.release_all().await {
            warn!("release_all on stream end failed: {e}");
        }
    }
    if let SessionRole::Host { capture } = &role {
        // Put the pointer back on this desktop before the capture surface
        // goes away. release is a no-op when the pointer was not captured.
        if let Err(e) = capture.release(5_000).await {
            warn!("capture release on stream end failed: {e}");
        }
        if let Err(e) = capture.stop().await {
            warn!("capture.stop() on stream end failed: {e}");
        }
    }

    drop(out_tx);
    if let Some(t) = capture_task {
        t.abort();
    }
    if let Some(t) = return_task {
        t.abort();
    }
    if let Some(t) = clip_watch_task {
        t.abort();
    }
    if let Some(t) = external_pump_task {
        t.abort();
    }
    drop(external_in);
    let _ = writer.await;

    Ok(())
}

/// Watches the local `InputCapture` for edge crossings and continuous
/// motion while captured, and forwards them as `Envelope`s to `out`.
async fn run_host_capture_loop(
    capture: Arc<dyn InputCapture>,
    out: mpsc::UnboundedSender<Envelope>,
) -> Result<()> {
    capture.start().await?;
    let mut events = capture.event_stream();

    while let Some(ev) = events.next().await {
        let envelope = match ev {
            CaptureEvent::Enter { x, y, host_w, host_h } => {
                debug!("capture: Enter x={x} y={y} host={host_w}x{host_h}, sending over network");
                Envelope {
                    msg: Some(Msg::Enter(Enter { x, y, host_w, host_h })),
                }
            }
            CaptureEvent::Leave => {
                debug!("capture: Leave, sending over network");
                Envelope {
                    msg: Some(Msg::Leave(Leave { along_bp: 0 })),
                }
            }
            CaptureEvent::Motion { dx, dy } => {
                debug!("capture: Motion dx={dx:.2} dy={dy:.2}, sending over network");
                Envelope {
                    msg: Some(Msg::MouseMove(MouseMove {
                        // Wire format is integer deltas; relative-pointer motion
                        // is sub-pixel float on the source side. Round rather
                        // than truncate so small repeated motions (e.g. a slow
                        // drag) don't get silently eaten by float->int flooring.
                        dx: dx.round() as i32,
                        dy: dy.round() as i32,
                    })),
                }
            }
            CaptureEvent::Button { button, state } => {
                debug!("capture: Button {button:?} {state:?}, sending over network");
                Envelope {
                    msg: Some(Msg::MouseButton(PbMouseButton {
                        button: platform_button_to_pb(button),
                        down: matches!(state, MouseButtonState::Pressed),
                    })),
                }
            }
            CaptureEvent::Key { hid_usage, state } => {
                debug!("capture: Key hid_usage=0x{hid_usage:02x} {state:?}, sending over network");
                Envelope {
                    msg: Some(Msg::Key(Key {
                        hid_usage,
                        down: matches!(state, KeyState::Pressed),
                    })),
                }
            }
            CaptureEvent::Scroll { dx, dy } => {
                debug!("capture: Scroll dx={dx} dy={dy}, sending over network");
                Envelope {
                    msg: Some(Msg::Scroll(Scroll { dx, dy })),
                }
            }
            CaptureEvent::Modifiers { num_lock, caps_lock } => {
                debug!(num_lock, caps_lock, "capture: Modifiers, sending over network");
                Envelope {
                    msg: Some(Msg::Modifiers(ModifierState {
                        mask: (num_lock as u32) | (caps_lock as u32) << 1,
                    })),
                }
            }
        };

        if out.send(envelope).is_err() {
            break; // writer task gone, connection is closing
        }
    }

    capture.stop().await?;
    Ok(())
}

/// Dispatches one incoming input-related envelope to the local injector.
/// `Some(along_bp)` means enter failed and the host should take the pointer
/// back at that point along the edge.
async fn handle_input_envelope(envelope: Envelope, injector: &Arc<dyn InputInject>) -> Option<i32> {
    match envelope.msg {
        Some(Msg::MouseMove(MouseMove { dx, dy })) => {
            if let Err(e) = injector.move_rel(dx, dy).await {
                debug!("move_rel failed: {e}");
            } else {
                debug!("injected move_rel(dx={dx}, dy={dy})");
            }
        }
        Some(Msg::MouseButton(mb)) => {
            let button = pb_button_to_platform(mb.button);
            let state = if mb.down {
                MouseButtonState::Pressed
            } else {
                MouseButtonState::Released
            };
            if let Err(e) = injector.mouse_button(button, state).await {
                debug!("mouse_button failed: {e}");
            }
        }
        Some(Msg::Scroll(Scroll { dx, dy })) => {
            if let Err(e) = injector.scroll(dx, dy).await {
                debug!("scroll failed: {e}");
            }
        }
        Some(Msg::Key(Key { hid_usage, down })) => {
            // Wire field is a canonical USB-HID usage ID (see
            // `aetherflow_platform::keycodes`); each platform's `key()`
            // implementation converts HID -> its own native keycode
            // internally, so this dispatch loop stays platform-agnostic.
            let state = if down { KeyState::Pressed } else { KeyState::Released };
            if let Err(e) = injector.key(hid_usage, state).await {
                debug!("key failed: {e}");
            }
        }
        Some(Msg::Modifiers(ModifierState { mask })) => {
            // Bit 0 = Num Lock, bit 1 = Caps Lock (see `Envelope.Modifiers`
            // in the .proto) -- the host's real lock-key state, sent once
            // as control hands over, so this machine's virtual keyboard
            // doesn't have to guess it from toggle keys forwarded so far
            // this session (see `InputInject::set_locked_modifiers`).
            injector.set_locked_modifiers(mask & 0x1 != 0, mask & 0x2 != 0);
        }
        Some(Msg::Leave(_)) => {
            // Control handed back to the peer: release anything we're
            // holding down on this (controlled) machine.
            if let Err(e) = injector.release_all().await {
                warn!("release_all on Leave failed: {e}");
            }
        }
        Some(Msg::Enter(Enter { x, y, host_w, host_h })) => {
            // x = fraction along the host edge (0..=10000), y = host edge
            // code. host_w/host_h let us scale motion so the cursor covers
            // the same fraction of each screen. Warp to the facing edge.
            if let Err(e) = injector.enter_at(x, y, host_w, host_h).await {
                warn!("enter_at failed: {e}; returning control");
                return Some(x);
            }
        }
        Some(Msg::Hello(_)) | Some(Msg::Ping(_)) | Some(Msg::Pong(_)) => {
            // Handshake/keepalive messages handled by the caller's
            // connection setup, not this loop.
        }
        other => {
            debug!("input dispatch: ignoring unhandled envelope: {other:?}");
        }
    }
    None
}

fn pb_button_to_platform(button: u32) -> MouseButton {
    // Matches the evdev BTN_* codes used by aetherflow-platform-wayland's
    // button_code() mapping (0x110 = left, 0x111 = right, 0x112 = middle).
    match button {
        0x110 => MouseButton::Left,
        0x111 => MouseButton::Right,
        0x112 => MouseButton::Middle,
        other => MouseButton::Extra(other),
    }
}

fn platform_button_to_pb(button: MouseButton) -> u32 {
    match button {
        MouseButton::Left => 0x110,
        MouseButton::Right => 0x111,
        MouseButton::Middle => 0x112,
        MouseButton::Extra(code) => code,
    }
}

/// Convenience: build a `MouseButton` envelope from platform types, for
/// callers on the host side that want to forward a real local click (not
/// currently wired into the capture loop since `InputCapture` today only
/// reports Enter/Leave/Motion, not button state -- see
/// `aetherflow-platform`'s `CaptureEvent` enum. Exposed here so the wire
/// format and the mapping logic live in one place once button capture is
/// added).
pub fn mouse_button_envelope(button: MouseButton, state: MouseButtonState) -> Envelope {
    Envelope {
        msg: Some(Msg::MouseButton(PbMouseButton {
            button: platform_button_to_pb(button),
            down: matches!(state, MouseButtonState::Pressed),
        })),
    }
}

/// Ordered so a copied picture is not reduced to its alt text. Text-only
/// copies do not advertise image/*, so they still match the text entries.
const MIME_PREFERENCE: &[&str] = &[
    "application/x-aetherflow-file",
    "image/png",
    "image/jpeg",
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "text/html",
];

fn pick_preferred_mime(mimes: &[String]) -> Option<String> {
    for pref in MIME_PREFERENCE {
        if let Some(m) = mimes.iter().find(|m| m.as_str() == *pref) {
            return Some(m.clone());
        }
    }
    mimes.first().cloned()
}

fn sha256(data: &[u8]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().to_vec()
}

/// Shared state for one connection's clipboard sync, so the watch loop
/// (outbound: local changes -> offers) and the envelope handler (inbound:
/// offers/requests/chunks) can avoid re-broadcasting content that just
/// arrived from the peer (which would otherwise ping-pong forever), and so
/// an in-flight chunked transfer can be reassembled.
struct ClipboardSyncState {
    /// Hash of the content we most recently *observed locally* (either a
    /// genuine local copy, or the echo of content we just wrote after
    /// receiving it from the peer).
    last_local_hash: Mutex<Option<Vec<u8>>>,
    /// Hash most recently offered *by the peer* (or written locally from
    /// the peer) -- lets us ignore a duplicate/repeat Offer.
    last_remote_hash: Mutex<Option<Vec<u8>>>,
    /// Mime type of the ClipboardRequest we most recently sent, so we know
    /// what to label the chunks we receive in response (the wire protocol
    /// doesn't repeat the mime on every ClipboardChunk). Single active
    /// transfer at a time, matching how a KVM-style clipboard is actually
    /// used in practice.
    pending_request_mime: Mutex<Option<String>>,
    /// Accumulates chunk payloads for the in-flight incoming transfer.
    recv_buffer: Mutex<Vec<u8>>,
    /// Bytes we last offered. A file copy is not a mime the local clipboard
    /// can serve: the offer is `application/x-aetherflow-file`, the desktop
    /// still has a path. The peer's request must be answered from this cache.
    offered: Mutex<Option<(String, Vec<u8>)>>,
    /// Hash of the peer offer we are currently waiting on, so a transfer
    /// that never completes can be forgotten (see `arm_transfer_watchdog`).
    pending_hash: Mutex<Option<Vec<u8>>>,
    /// Bumped on every request and every chunk; a watchdog only fires if
    /// nothing has happened since it was armed.
    transfer_gen: AtomicU64,
}

/// How long an incoming transfer may go without a request being answered or
/// a chunk arriving before it is abandoned.
const TRANSFER_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// The offer's hash is recorded before its bytes arrive, so a transfer that
/// stalls (the peer's clipboard read hung or failed) would otherwise make
/// every later offer of the same content look like a duplicate. If nothing
/// moves for `TRANSFER_STALL_TIMEOUT`, drop the pending request and forget
/// the hash so the next offer is requested again.
fn arm_transfer_watchdog(state: &Arc<ClipboardSyncState>) {
    let generation = state.transfer_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(TRANSFER_STALL_TIMEOUT).await;
        if state.transfer_gen.load(Ordering::SeqCst) != generation {
            return;
        }
        if state.pending_request_mime.lock().unwrap().take().is_none() {
            return;
        }
        state.recv_buffer.lock().unwrap().clear();
        if let Some(hash) = state.pending_hash.lock().unwrap().take() {
            let mut last_remote = state.last_remote_hash.lock().unwrap();
            if last_remote.as_deref() == Some(hash.as_slice()) {
                *last_remote = None;
            }
        }
        warn!("clipboard transfer stalled; dropped it so the next offer is requested again");
    });
}

impl Default for ClipboardSyncState {
    fn default() -> Self {
        Self {
            last_local_hash: Mutex::new(None),
            last_remote_hash: Mutex::new(None),
            pending_request_mime: Mutex::new(None),
            recv_buffer: Mutex::new(Vec::new()),
            offered: Mutex::new(None),
            pending_hash: Mutex::new(None),
            transfer_gen: AtomicU64::new(0),
        }
    }
}

/// File-manager copies advertise a URI, not the file. The wire mime carries
/// the bytes so the other machine can paste a real file.
/// Payload: big-endian u16 name length, UTF-8 basename, then file bytes.
const FILE_WIRE_MIME: &str = "application/x-aetherflow-file";
const MAX_CLIP_FILE: u64 = 32 * 1024 * 1024;

fn is_file_list_mime(mime: &str) -> bool {
    mime == "text/uri-list" || mime == "x-special/gnome-copied-files"
}

fn expand_file_list(data: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(data).ok()?;
    let mut found = 0usize;
    let mut first: Option<PathBuf> = None;
    for line in text.lines() {
        let line = line.trim().trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') || line == "copy" || line == "cut" {
            continue;
        }
        let uri = line.split_whitespace().next().unwrap_or(line);
        if !uri.starts_with("file://") {
            continue;
        }
        found += 1;
        if first.is_none() {
            first = file_uri_to_path(uri);
        }
    }
    if found > 1 {
        warn!("clipboard file list has {found} files; sending the first only");
    }
    let path = first?;
    package_file(&path)
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_part = if let Some(p) = rest.strip_prefix("localhost") {
        p
    } else if rest.starts_with('/') {
        rest
    } else {
        return None;
    };
    let decoded = percent_decode(path_part)?;
    if decoded.contains('\0') {
        return None;
    }
    let path = PathBuf::from(&decoded);
    if !path.is_absolute() {
        return None;
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(path)
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

/// A file-manager copy sometimes arrives as plain text of the path, before
/// text/uri-list is advertised. One absolute path that is a regular file
/// is the file, not a sentence to paste.
fn file_from_text_path(data: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(data).ok()?;
    let mut lines = text.lines().map(|l| l.trim().trim_end_matches('\r')).filter(|l| !l.is_empty());
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let path = if line.starts_with("file://") {
        file_uri_to_path(line)?
    } else if line.starts_with('/') {
        let path = PathBuf::from(line);
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return None;
        }
        path
    } else {
        return None;
    };
    if path.is_dir() {
        warn!("clipboard path is a directory, not a file: {}", path.display());
        return None;
    }
    package_file(&path)
}

fn package_file(path: &Path) -> Option<Vec<u8>> {
    let name = path.file_name()?.to_str()?;
    if !safe_file_name(name) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CLIP_FILE {
        warn!(
            "clipboard file skipped (not a regular file, or larger than 32MB): {}",
            path.display()
        );
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let name_bytes = name.as_bytes();
    if name_bytes.len() > u16::MAX as usize {
        return None;
    }
    let mut out = Vec::with_capacity(2 + name_bytes.len() + bytes.len());
    out.extend_from_slice(&(name_bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(&bytes);
    info!(
        "clipboard file copy: {} ({} bytes)",
        name,
        bytes.len()
    );
    Some(out)
}

/// Watches the local clipboard for genuine changes and announces them to
/// the peer as `ClipboardOffer`s. Skips announcing content that we just
/// wrote ourselves in response to a peer's transfer (loop prevention).
async fn run_clipboard_watch_loop(
    clipboard: Arc<dyn Clipboard>,
    out: mpsc::UnboundedSender<Envelope>,
    state: Arc<ClipboardSyncState>,
) -> Result<()> {
    let mut changes = clipboard.watch().await?;
    while let Some(change) = changes.next().await {
        // The platform layer's ClipboardChange doesn't carry a real
        // content hash yet (Wayland driver sends hash: Vec::new()), so
        // compute one ourselves from the actual bytes -- that's also what
        // lets us tell a genuine new local copy apart from the echo of
        // content we just wrote after receiving it from the peer.
        let raw = match clipboard.read(&change.mime).await {
            Ok(d) => d,
            Err(e) => {
                debug!("clipboard watch: read after change failed: {e}");
                continue;
            }
        };
        let (mime, data) = if is_file_list_mime(&change.mime) {
            match expand_file_list(&raw) {
                Some(packed) => (FILE_WIRE_MIME.to_string(), packed),
                None => {
                    warn!("clipboard file list had no usable local file, skipping");
                    continue;
                }
            }
        } else if let Some(packed) = file_from_text_path(&raw) {
            info!("clipboard text was a local file path; sending the file");
            (FILE_WIRE_MIME.to_string(), packed)
        } else {
            (change.mime, raw)
        };
        let hash = sha256(&data);

        {
            let mut last_local = state.last_local_hash.lock().unwrap();
            if last_local.as_deref() == Some(hash.as_slice()) {
                debug!("clipboard watch: content unchanged from last known, skipping offer");
                continue;
            }
            *last_local = Some(hash.clone());
        }

        debug!(
            "clipboard changed locally: mime={} bytes={} hash={}",
            mime,
            data.len(),
            hex::encode(&hash)
        );
        *state.offered.lock().unwrap() = Some((mime.clone(), data.clone()));

        let envelope = Envelope {
            msg: Some(Msg::ClipOffer(ClipboardOffer {
                hash,
                mimes: vec![mime],
            })),
        };
        if out.send(envelope).is_err() {
            break;
        }
    }
    Ok(())
}

/// Handles one incoming clipboard-related envelope: advertising an offer
/// we should request, a request for our current content, or a chunk of an
/// in-flight incoming transfer.
async fn handle_clipboard_envelope(
    envelope: Envelope,
    clipboard: &Arc<dyn Clipboard>,
    out: &mpsc::UnboundedSender<Envelope>,
    state: &Arc<ClipboardSyncState>,
) {
    match envelope.msg {
        Some(Msg::ClipOffer(ClipboardOffer { hash, mimes })) => {
            {
                let mut last_remote = state.last_remote_hash.lock().unwrap();
                if last_remote.as_deref() == Some(hash.as_slice()) {
                    debug!("clipboard offer: already have this content, ignoring");
                    return;
                }
                *last_remote = Some(hash.clone());
            }
            let Some(mime) = pick_preferred_mime(&mimes) else {
                debug!("clipboard offer had no mime types, ignoring");
                return;
            };
            debug!("clipboard offer: requesting mime={mime} hash={}", hex::encode(&hash));
            *state.pending_request_mime.lock().unwrap() = Some(mime.clone());
            *state.pending_hash.lock().unwrap() = Some(hash.clone());
            state.recv_buffer.lock().unwrap().clear();
            arm_transfer_watchdog(state);
            let _ = out.send(Envelope {
                msg: Some(Msg::ClipRequest(ClipboardRequest { mime })),
            });
        }
        Some(Msg::ClipRequest(ClipboardRequest { mime })) => {
            info!("clipboard request: peer wants mime={mime}");
            let cached = {
                let offered = state.offered.lock().unwrap();
                offered.as_ref().and_then(|(offered_mime, bytes)| {
                    (offered_mime == &mime).then(|| bytes.clone())
                })
            };
            let data = if let Some(bytes) = cached {
                info!("clipboard request: serving {} cached bytes", bytes.len());
                bytes
            } else {
                match clipboard.read(&mime).await {
                    Ok(d) => d,
                    Err(e) => {
                        warn!("clipboard request: local read failed: {e}");
                        return;
                    }
                }
            };
            if data.is_empty() {
                let _ = out.send(Envelope {
                    msg: Some(Msg::ClipChunk(ClipboardChunk {
                        seq: 0,
                        data: Vec::new(),
                        last: true,
                    })),
                });
                return;
            }
            let chunks: Vec<&[u8]> = data.chunks(CLIPBOARD_CHUNK_SIZE).collect();
            let total = chunks.len();
            for (seq, chunk) in chunks.into_iter().enumerate() {
                let envelope = Envelope {
                    msg: Some(Msg::ClipChunk(ClipboardChunk {
                        seq: seq as u32,
                        data: chunk.to_vec(),
                        last: seq + 1 == total,
                    })),
                };
                if out.send(envelope).is_err() {
                    break;
                }
            }
            debug!("clipboard request: sent {} bytes in {total} chunk(s)", data.len());
            // Let the writer flush before this task parks in the next read.
            // Otherwise a chunk produced in the reader can sit behind the
            // read lock and never reach the peer.
            tokio::task::yield_now().await;
        }
        Some(Msg::ClipChunk(ClipboardChunk { data, last, .. })) => {
            state.recv_buffer.lock().unwrap().extend_from_slice(&data);
            if !last {
                arm_transfer_watchdog(state);
                return;
            }
            state.transfer_gen.fetch_add(1, Ordering::SeqCst);
            state.pending_hash.lock().unwrap().take();
            let full = std::mem::take(&mut *state.recv_buffer.lock().unwrap());
            let mime = state
                .pending_request_mime
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| "text/plain;charset=utf-8".to_string());
            let hash = sha256(&full);

            // Mark this content as already-known on both sides *before*
            // writing, so the write's own selection-change echo (picked
            // up by run_clipboard_watch_loop) gets deduped instead of
            // bouncing straight back to the peer we just received it from.
            *state.last_local_hash.lock().unwrap() = Some(hash.clone());
            *state.last_remote_hash.lock().unwrap() = Some(hash.clone());

            debug!(
                "clipboard chunk: reassembled {} bytes for mime={mime}, writing to local clipboard",
                full.len()
            );
            if let Err(e) = clipboard.write(&mime, &full).await {
                warn!("clipboard: failed to write incoming content locally: {e}");
            }
        }
        _ => {}
    }
}
