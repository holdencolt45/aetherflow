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

mod clipboard;
pub use clipboard::PortalClipboard;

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

/// One portal zone (a monitor), in portal zone coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Zone {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// The zones that sit on the outer `edge` of the combined desktop -- the
/// only places a barrier is allowed (the spec rejects barriers that are
/// not on a zone edge, e.g. a right barrier spanning a taller left monitor).
fn edge_zones(edge: Edge, zones: &[Zone]) -> Vec<Zone> {
    let extreme = match edge {
        Edge::Right => zones.iter().map(|z| z.x + z.w).max(),
        Edge::Left => zones.iter().map(|z| z.x).min(),
        Edge::Top => zones.iter().map(|z| z.y).min(),
        Edge::Bottom => zones.iter().map(|z| z.y + z.h).max(),
    };
    let Some(extreme) = extreme else { return Vec::new() };
    zones
        .iter()
        .copied()
        .filter(|z| match edge {
            Edge::Right => z.x + z.w == extreme,
            Edge::Left => z.x == extreme,
            Edge::Top => z.y == extreme,
            Edge::Bottom => z.y + z.h == extreme,
        })
        .collect()
}

/// Barrier on `zone`'s `edge`. Per the InputCapture spec a right/bottom
/// barrier sits one past the last pixel (x + width, y + height): for a
/// 1920x1080 zone at 0,0 the right edge is `1920, 0, 1920, 1079`.
fn barrier_position(edge: Edge, zone: Zone) -> (i32, i32, i32, i32) {
    let Zone { x, y, w, h } = zone;
    match edge {
        Edge::Right => (x + w, y, x + w, y + h - 1),
        Edge::Left => (x, y, x, y + h - 1),
        Edge::Top => (x, y, x + w - 1, y),
        Edge::Bottom => (x, y + h, x + w - 1, y + h),
    }
}

fn edge_barrier(edge: Edge, zone: Zone, id: u32) -> Barrier {
    Barrier::new(NonZero::new(id).expect("barrier ids start at 1"), barrier_position(edge, zone))
}

/// The edge zone the cursor crossed out of: the one whose extent along the
/// edge contains the cursor, else the nearest.
fn crossed_zone(edge: Edge, zones: &[Zone], cx: f32, cy: f32) -> Zone {
    let distance = |z: &Zone| {
        let (lo, hi, c) = match edge {
            Edge::Right | Edge::Left => (z.y as f32, (z.y + z.h) as f32, cy),
            Edge::Top | Edge::Bottom => (z.x as f32, (z.x + z.w) as f32, cx),
        };
        if c < lo { lo - c } else if c >= hi { c - hi + 1.0 } else { 0.0 }
    };
    zones
        .iter()
        .copied()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .expect("edge_zones is never empty once start() succeeds")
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

/// How far along `zone`'s edge the cursor crossed, 0..=10000.
fn fraction_along(edge: Edge, x: f32, y: f32, zone: Zone) -> i32 {
    let (origin, coord, span) = match edge {
        Edge::Right | Edge::Left => (zone.y as f32, y, zone.h),
        Edge::Top | Edge::Bottom => (zone.x as f32, x, zone.w),
    };
    if span <= 0 {
        return 0;
    }
    (((coord - origin) / span as f32) * 10_000.0).round().clamp(0.0, 10_000.0) as i32
}

/// How far inside the barrier the cursor comes back. On the barrier
/// itself, the next motion event crossed it again: live on Hyprland, 77 of
/// 82 returns bounced straight back to the peer within 0.1s.
const RELEASE_INSET: f64 = 10.0;

/// The position `release()` should ask the compositor to restore the
/// cursor to, given `along_bp` (0..=10000) reported by the peer.
fn cursor_position_for(edge: Edge, along_bp: i32, zone: Zone) -> (f64, f64) {
    let bp = along_bp.clamp(0, 10_000) as f64 / 10_000.0;
    let Zone { x, y, w, h } = zone;
    let (x, y, w, h) = (x as f64, y as f64, w as f64, h as f64);
    let inset_x = RELEASE_INSET.min((w - 1.0).max(0.0));
    let inset_y = RELEASE_INSET.min((h - 1.0).max(0.0));
    let along_x = x + bp * (w - 1.0).max(0.0);
    let along_y = y + bp * (h - 1.0).max(0.0);
    match edge {
        Edge::Right => (x + w - 1.0 - inset_x, along_y),
        Edge::Left => (x + inset_x, along_y),
        Edge::Top => (along_x, y + inset_y),
        Edge::Bottom => (along_x, y + h - 1.0 - inset_y),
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
/// pixel-precise `scroll` deltas. Matches what Wayland compositors report
/// per notch, and what the uinput injector turns back into one notch.
const PIXELS_PER_DISCRETE_NOTCH: f32 = 15.0;

enum Control {
    Release { along_bp: i32 },
    Stop,
}

/// Clears the flag when dropped, unless `disarm()`ed first.
struct ClearOnDrop<'a>(Option<&'a AtomicBool>);

impl ClearOnDrop<'_> {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ClearOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(flag) = self.0 {
            flag.store(false, Ordering::SeqCst);
        }
    }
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
        // Any `?` below would otherwise leave `running` set, and every later
        // start() would return Ok without doing anything.
        let mut started = ClearOnDrop(Some(&self.running));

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
        let all_zones: Vec<Zone> = zones
            .regions()
            .iter()
            .map(|r| Zone { x: r.x_offset(), y: r.y_offset(), w: r.width() as i32, h: r.height() as i32 })
            .collect();
        let edge_zones = edge_zones(self.edge, &all_zones);
        info!(zones = ?all_zones, edge_zones = ?edge_zones, edge = ?self.edge, "portal capture: zones");

        let barriers: Vec<Barrier> = edge_zones
            .iter()
            .zip(1u32..)
            .map(|(zone, id)| edge_barrier(self.edge, *zone, id))
            .collect();
        let barriers_response = input_capture
            .set_pointer_barriers(&session, &barriers, zones.zone_set(), SetPointerBarriersOptions::default())
            .await
            .context("InputCapture.SetPointerBarriers failed")?;
        let result = barriers_response.response().context("InputCapture.SetPointerBarriers was not approved")?;
        if !result.failed_barriers().is_empty() {
            anyhow::bail!(
                "compositor rejected {:?} edge barrier(s) {:?}",
                self.edge,
                result.failed_barriers()
            );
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
            let mut active_zone = edge_zones[0];
            let mut unmapped_keys_logged = std::collections::HashSet::new();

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
                                    let pressed = matches!(k.state, reis::ei::keyboard::KeyState::Press);
                                    if let Some(hid_usage) = aetherflow_platform::keycodes::evdev_to_hid(k.key) {
                                        let state = if pressed { KeyState::Pressed } else { KeyState::Released };
                                        let _ = tx.send(CaptureEvent::Key { hid_usage, state });
                                    } else if pressed && unmapped_keys_logged.insert(k.key) {
                                        warn!(
                                            evdev_key = k.key,
                                            "key has no HID mapping in aetherflow_platform::keycodes; not forwarded"
                                        );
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
                            active_zone = crossed_zone(edge, &edge_zones, x, y);
                            let frac = fraction_along(edge, x, y, active_zone);
                            debug!(frac, zone = ?active_zone, "portal capture: Activated");
                            // host_w/h is the crossed monitor, not the whole
                            // desktop: the client scales motion by it.
                            let _ = tx.send(CaptureEvent::Enter {
                                x: frac,
                                y: wire_edge(edge),
                                host_w: active_zone.w,
                                host_h: active_zone.h,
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
                                    let pos = cursor_position_for(edge, along_bp, active_zone);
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
        started.disarm();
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

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Zone = Zone { x: 0, y: 0, w: 1920, h: 1080 };
    const RIGHT: Zone = Zone { x: 1920, y: 0, w: 1920, h: 1080 };

    #[test]
    fn barriers_match_the_spec_example() {
        // org.freedesktop.portal.InputCapture.SetPointerBarriers, two
        // 1920x1080 screens side by side.
        assert_eq!(barrier_position(Edge::Right, RIGHT), (3840, 0, 3840, 1079));
        assert_eq!(barrier_position(Edge::Left, LEFT), (0, 0, 0, 1079));
        assert_eq!(barrier_position(Edge::Top, RIGHT), (1920, 0, 3839, 0));
        assert_eq!(barrier_position(Edge::Bottom, LEFT), (0, 1080, 1919, 1080));
    }

    #[test]
    fn only_zones_on_the_outer_edge_get_barriers() {
        let tall_left = Zone { x: 0, y: 0, w: 2560, h: 1600 };
        let short_right = Zone { x: 2560, y: 0, w: 1920, h: 1080 };
        let zones = [tall_left, short_right];
        assert_eq!(edge_zones(Edge::Right, &zones), vec![short_right]);
        assert_eq!(edge_zones(Edge::Left, &zones), vec![tall_left]);
        assert_eq!(edge_zones(Edge::Top, &zones), vec![tall_left, short_right]);
        assert_eq!(edge_zones(Edge::Bottom, &zones), vec![tall_left]);
    }

    #[test]
    fn enter_and_release_use_the_crossed_zone() {
        let upper = Zone { x: 1920, y: 0, w: 1920, h: 1080 };
        let lower = Zone { x: 1920, y: 1080, w: 1920, h: 1080 };
        let zones = [upper, lower];
        let crossed = crossed_zone(Edge::Right, &zones, 3839.0, 1620.0);
        assert_eq!(crossed, lower);
        assert_eq!(fraction_along(Edge::Right, 3839.0, 1620.0, crossed), 5000);
        assert_eq!(cursor_position_for(Edge::Right, 5000, crossed), (3829.0, 1619.5));
    }

    #[test]
    fn release_lands_off_the_barrier() {
        let zone = Zone { x: 0, y: 0, w: 1920, h: 1080 };
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            let (bx0, by0, bx1, by1) = barrier_position(edge, zone);
            let (x, y) = cursor_position_for(edge, 5000, zone);
            let off = match edge {
                Edge::Left | Edge::Right => (x - bx0 as f64).abs().min((x - bx1 as f64).abs()),
                Edge::Top | Edge::Bottom => (y - by0 as f64).abs().min((y - by1 as f64).abs()),
            };
            assert!(off >= RELEASE_INSET, "{edge:?}: ({x}, {y}) is {off}px from the barrier");
        }
    }
}
