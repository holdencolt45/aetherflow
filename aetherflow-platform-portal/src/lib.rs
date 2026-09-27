//! Input capture via the freedesktop `org.freedesktop.portal.InputCapture`
//! portal + libei, for compositors that don't expose the wlroots
//! virtual-pointer/layer-shell protocols `aetherflow-platform-wayland`
//! uses directly -- KDE Plasma/KWin today, and (per the portal's own
//! design) GNOME/mutter with no further changes needed here.
//!
//! Live-verified against a real KDE Plasma 6.7.5 session: session
//! creation, dual-monitor zone detection, a single edge barrier, and a
//! real edge-triggered `Activated` event with correct cursor position all
//! confirmed working end-to-end before this driver was written.
//!
//! Unlike the Wayland driver, this portal has no cursor-warp primitive on
//! its own -- `release()` uses `ReleaseOptions::set_cursor_position` to
//! ask the compositor to place the pointer, which is the portal's only
//! lever for that; there is no guarantee it is honored on every
//! implementation, unlike the Wayland driver's direct compositor warp.

use aetherflow_platform::{
    CaptureEvent, Edge, EventStream, InputCapture, KeyState, MouseButton, MouseButtonState,
};
use anyhow::{Context, Result};
use ashpd::desktop::input_capture::{
    Barrier, Capabilities, ConnectToEISOptions, CreateSession2Options, CreateSessionOptions,
    DisableOptions, EnableOptions, GetZonesOptions, InputCapture as PortalProxy, ReleaseOptions,
    SetPointerBarriersOptions, StartOptions,
};
use async_trait::async_trait;
use futures::{stream, StreamExt};
use reis::event::{DeviceCapability, EiEvent};
use std::num::NonZero;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tracing::{debug, info, warn};

/// A single barrier ID; portal barrier IDs must be non-zero.
const EDGE_BARRIER_ID: u32 = 1;

/// The one edge (in the combined virtual-desktop bounding box across every
/// zone the portal reports) that hands off to the peer -- same semantics
/// as `aetherflow_platform::Edge` everywhere else in the project.
fn edge_barrier(edge: Edge, min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Barrier {
    let pos = match edge {
        Edge::Right => (max_x - 1, min_y, max_x - 1, max_y - 1),
        Edge::Left => (min_x, min_y, min_x, max_y - 1),
        Edge::Top => (min_x, min_y, max_x - 1, min_y),
        Edge::Bottom => (min_x, max_y - 1, max_x - 1, max_y - 1),
    };
    Barrier::new(NonZero::new(EDGE_BARRIER_ID).unwrap(), pos)
}

/// Wire edge code matching what the Wayland driver and the client's
/// `enter_at` already use: 0=Right, 1=Left, 2=Top, 3=Bottom.
fn wire_edge(edge: Edge) -> i32 {
    match edge {
        Edge::Right => 0,
        Edge::Left => 1,
        Edge::Top => 2,
        Edge::Bottom => 3,
    }
}

/// Length of the crossed edge, in the axis that varies along it -- used to
/// turn a cursor position into a 0..=10000 fraction (and back).
fn edge_span(edge: Edge, min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> i32 {
    match edge {
        Edge::Right | Edge::Left => max_y - min_y,
        Edge::Top | Edge::Bottom => max_x - min_x,
    }
}

fn fraction_along(edge: Edge, x: f32, y: f32, min_x: i32, min_y: i32, span: i32) -> i32 {
    let (origin, coord) = match edge {
        Edge::Right | Edge::Left => (min_y as f32, y),
        Edge::Top | Edge::Bottom => (min_x as f32, x),
    };
    if span <= 0 {
        return 0;
    }
    (((coord - origin) / span as f32) * 10_000.0).round().clamp(0.0, 10_000.0) as i32
}

/// The position `release()` should ask the compositor to restore the
/// cursor to, given `along_bp` (0..=10000) reported by the peer.
fn cursor_position_for(edge: Edge, along_bp: i32, min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> (f64, f64) {
    let bp = along_bp.clamp(0, 10_000) as f64 / 10_000.0;
    match edge {
        Edge::Right => (max_x as f64 - 1.0, min_y as f64 + bp * (max_y - min_y) as f64),
        Edge::Left => (min_x as f64, min_y as f64 + bp * (max_y - min_y) as f64),
        Edge::Top => (min_x as f64 + bp * (max_x - min_x) as f64, min_y as f64),
        Edge::Bottom => (min_x as f64 + bp * (max_x - min_x) as f64, max_y as f64 - 1.0),
    }
}

/// evdev button code (Linux `input-event-codes.h`), matching the same
/// convention `aetherflow-platform-wayland` and `aetherflow-core::session`
/// already use on the wire.
fn evdev_button_to_platform(code: u32) -> MouseButton {
    match code {
        0x110 => MouseButton::Left,
        0x111 => MouseButton::Right,
        0x112 => MouseButton::Middle,
        other => MouseButton::Extra(other),
    }
}

/// Approximate pixels per discrete wheel notch, for devices that only
/// report `scroll_discrete` (a plain, non-hi-res mouse wheel) rather than
/// pixel-precise `scroll` deltas. No universally-correct value exists --
/// this matches common libinput/GNOME line-scroll conventions.
const PIXELS_PER_DISCRETE_NOTCH: f32 = 20.0;

enum Control {
    Release { along_bp: i32 },
    Stop,
}

/// Bounding box (in portal zone coordinates) of every zone the compositor
/// reported, plus the length of the configured edge within it.
#[derive(Clone, Copy)]
struct Bounds {
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
    span: i32,
}

pub struct PortalCapture {
    edge: Edge,
    running: AtomicBool,
    rx: Mutex<Option<mpsc::UnboundedReceiver<CaptureEvent>>>,
    control_tx: Mutex<Option<mpsc::UnboundedSender<Control>>>,
    /// A plain OS thread, not a tokio task: the EIS event stream holds
    /// non-`Send` callback closures internally, so it can only run inside
    /// a dedicated current-thread runtime (see `start()`).
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl PortalCapture {
    pub fn new() -> Self {
        Self::with_edge(Edge::default())
    }

    pub fn with_edge(edge: Edge) -> Self {
        Self {
            edge,
            running: AtomicBool::new(false),
            rx: Mutex::new(None),
            control_tx: Mutex::new(None),
            thread: Mutex::new(None),
        }
    }
}

impl Default for PortalCapture {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl InputCapture for PortalCapture {
    async fn start(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        let input_capture = PortalProxy::new().await.context("connecting to the InputCapture portal")?;
        let capabilities = Capabilities::Keyboard | Capabilities::Pointer;
        let session = match input_capture.create_session2(CreateSession2Options::default()).await {
            Ok(session) => {
                let start_request = input_capture
                    .start(&session, None, StartOptions::default().set_capabilities(capabilities))
                    .await
                    .context("InputCapture.Start failed")?;
                start_request.response().context("InputCapture.Start was not approved")?;
                session
            }
            Err(ashpd::Error::RequiresVersion(_want, _have)) => {
                input_capture
                    .create_session(None, CreateSessionOptions::default().set_capabilities(capabilities))
                    .await
                    .context("InputCapture.CreateSession failed")?
                    .0
            }
            Err(err) => return Err(err).context("InputCapture.CreateSession2 failed"),
        };

        let zones_response = input_capture
            .zones(&session, GetZonesOptions::default())
            .await
            .context("InputCapture.GetZones failed")?;
        let zones = zones_response.response().context("InputCapture.GetZones was not approved")?;
        if zones.regions().is_empty() {
            anyhow::bail!("InputCapture portal reported no zones");
        }
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for region in zones.regions() {
            min_x = min_x.min(region.x_offset());
            min_y = min_y.min(region.y_offset());
            max_x = max_x.max(region.x_offset() + region.width() as i32);
            max_y = max_y.max(region.y_offset() + region.height() as i32);
        }
        let bounds = Bounds { min_x, min_y, max_x, max_y, span: edge_span(self.edge, min_x, min_y, max_x, max_y) };
        info!(min_x, min_y, max_x, max_y, edge = ?self.edge, "portal capture: combined virtual desktop bounds");

        let barrier = edge_barrier(self.edge, min_x, min_y, max_x, max_y);
        let barriers_response = input_capture
            .set_pointer_barriers(&session, &[barrier], zones.zone_set(), SetPointerBarriersOptions::default())
            .await
            .context("InputCapture.SetPointerBarriers failed")?;
        let result = barriers_response.response().context("InputCapture.SetPointerBarriers was not approved")?;
        if !result.failed_barriers().is_empty() {
            anyhow::bail!("compositor rejected the {:?} edge barrier", self.edge);
        }

        let eis_fd = input_capture
            .connect_to_eis(&session, ConnectToEISOptions::default())
            .await
            .context("InputCapture.ConnectToEIS failed")?;
        let eis_stream = UnixStream::from(eis_fd);

        input_capture.enable(&session, EnableOptions::default()).await.context("InputCapture.Enable failed")?;

        let (tx, rx) = mpsc::unbounded_channel::<CaptureEvent>();
        let (control_tx, control_rx) = mpsc::unbounded_channel::<Control>();
        *self.rx.lock().unwrap() = Some(rx);
        *self.control_tx.lock().unwrap() = Some(control_tx);

        let edge = self.edge;
        let Bounds { min_x, min_y, max_x, max_y, span } = bounds;
        // reis's EIS event stream holds `Box<dyn FnOnce>` callbacks that
        // aren't `Send`, so it can't live in a `tokio::spawn`ed task on a
        // multi-threaded runtime. Give it its own thread with a
        // current-thread runtime instead -- `block_on`'s top-level future
        // has no Send requirement, unlike `spawn`'s.
        let thread = std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    warn!("portal capture: failed to start dedicated runtime: {e}");
                    return;
                }
            };
            let mut control_rx = control_rx;
            let mut captured = false;
            let mut activation_id: Option<u32> = None;

            rt.block_on(async move {
                // Built here, not passed in: reis's EIS event stream holds
                // non-`Send` callback closures internally, so it (and, to
                // avoid an unrelated lifetime capturing the same value,
                // the Activated/Deactivated signal streams too) can only
                // be built on the thread that reads them.
                let eis_context = match reis::ei::Context::new(eis_stream) {
                    Ok(ctx) => ctx,
                    Err(e) => { warn!("portal capture: building EIS context failed: {e}"); return; }
                };
                let (_eis_connection, mut ei_events) = match eis_context
                    .handshake_tokio("aetherflow", reis::ei::handshake::ContextType::Receiver)
                    .await
                {
                    Ok(v) => v,
                    Err(e) => { warn!("portal capture: EIS handshake failed: {e}"); return; }
                };
                let mut activated = match input_capture.receive_activated().await {
                    Ok(s) => s,
                    Err(e) => { warn!("portal capture: subscribing to Activated failed: {e}"); return; }
                };
                let mut deactivated = match input_capture.receive_deactivated().await {
                    Ok(s) => s,
                    Err(e) => { warn!("portal capture: subscribing to Deactivated failed: {e}"); return; }
                };

                loop {
                    tokio::select! {
                        ev = ei_events.next() => {
                            let Some(ev) = ev else { break };
                            let ev = match ev {
                                Ok(ev) => ev,
                                Err(e) => { warn!("portal capture: EIS event error: {e}"); continue; }
                            };
                            match ev {
                                EiEvent::SeatAdded(evt) => {
                                    evt.seat.bind_capabilities(
                                        DeviceCapability::Pointer
                                            | DeviceCapability::Keyboard
                                            | DeviceCapability::Scroll
                                            | DeviceCapability::Button,
                                    );
                                    // bind_capabilities only queues the
                                    // request -- without a flush the
                                    // compositor never learns we want
                                    // these interfaces and silently sends
                                    // no Pointer/Keyboard/Button events.
                                    let _ = eis_context.flush();
                                }
                                EiEvent::PointerMotion(m) if captured => {
                                    let _ = tx.send(CaptureEvent::Motion { dx: m.dx as f64, dy: m.dy as f64 });
                                }
                                EiEvent::Button(b) if captured => {
                                    let state = if matches!(b.state, reis::ei::button::ButtonState::Press) {
                                        MouseButtonState::Pressed
                                    } else {
                                        MouseButtonState::Released
                                    };
                                    let _ = tx.send(CaptureEvent::Button {
                                        button: evdev_button_to_platform(b.button),
                                        state,
                                    });
                                }
                                EiEvent::KeyboardKey(k) if captured => {
                                    if let Some(hid_usage) = aetherflow_platform::keycodes::evdev_to_hid(k.key) {
                                        let state = if matches!(k.state, reis::ei::keyboard::KeyState::Press) {
                                            KeyState::Pressed
                                        } else {
                                            KeyState::Released
                                        };
                                        let _ = tx.send(CaptureEvent::Key { hid_usage, state });
                                    }
                                }
                                EiEvent::ScrollDelta(s) if captured => {
                                    let _ = tx.send(CaptureEvent::Scroll { dx: s.dx.round() as i32, dy: s.dy.round() as i32 });
                                }
                                EiEvent::ScrollDiscrete(s) if captured => {
                                    let _ = tx.send(CaptureEvent::Scroll {
                                        dx: (s.discrete_dx as f32 * PIXELS_PER_DISCRETE_NOTCH).round() as i32,
                                        dy: (s.discrete_dy as f32 * PIXELS_PER_DISCRETE_NOTCH).round() as i32,
                                    });
                                }
                                EiEvent::Disconnected(_) => break,
                                _ => {}
                            }
                        }
                        Some(a) = activated.next() => {
                            activation_id = a.activation_id();
                            captured = true;
                            let (x, y) = a.cursor_position().unwrap_or((0.0, 0.0));
                            let frac = fraction_along(edge, x, y, min_x, min_y, span);
                            debug!(frac, "portal capture: Activated");
                            let _ = tx.send(CaptureEvent::Enter {
                                x: frac,
                                y: wire_edge(edge),
                                host_w: max_x - min_x,
                                host_h: max_y - min_y,
                            });
                        }
                        Some(_) = deactivated.next() => {
                            captured = false;
                            activation_id = None;
                            let _ = tx.send(CaptureEvent::Leave);
                        }
                        ctrl = control_rx.recv() => {
                            match ctrl {
                                Some(Control::Release { along_bp }) => {
                                    let pos = cursor_position_for(edge, along_bp, min_x, min_y, max_x, max_y);
                                    let opts = ReleaseOptions::default()
                                        .set_activation_id(activation_id)
                                        .set_cursor_position(pos);
                                    if let Err(e) = input_capture.release(&session, opts).await {
                                        warn!("portal capture: Release failed: {e}");
                                    }
                                    captured = false;
                                    activation_id = None;
                                    let _ = tx.send(CaptureEvent::Leave);
                                    if let Err(e) = input_capture.enable(&session, EnableOptions::default()).await {
                                        warn!("portal capture: re-Enable after release failed: {e}");
                                    }
                                }
                                Some(Control::Stop) | None => break,
                            }
                        }
                    }
                }

                let _ = input_capture.disable(&session, DisableOptions::default()).await;
            });
        });

        *self.thread.lock().unwrap() = Some(thread);
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        if !self.running.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(tx) = self.control_tx.lock().unwrap().take() {
            let _ = tx.send(Control::Stop);
        }
        // Don't join: the thread's own cleanup (Disable) runs to
        // completion on its dedicated runtime regardless, and joining a
        // std thread from an async fn would block the caller's executor.
        self.thread.lock().unwrap().take();
        Ok(())
    }

    fn event_stream(&self) -> EventStream<CaptureEvent> {
        match self.rx.lock().unwrap().take() {
            Some(rx) => Box::pin(UnboundedReceiverStream::new(rx)),
            None => Box::pin(stream::empty()),
        }
    }

    async fn release(&self, along_bp: i32) -> Result<()> {
        if let Some(tx) = self.control_tx.lock().unwrap().as_ref() {
            let _ = tx.send(Control::Release { along_bp });
        }
        Ok(())
    }
}
