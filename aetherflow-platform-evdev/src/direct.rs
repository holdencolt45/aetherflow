//! Reads a keyboard's own device nodes while the host controls another
//! computer, and adds what it sees to the host's capture.
//!
//! Only while the host has handed control to the peer (between `Leave` and
//! `Enter`) is anything forwarded, and only then is the media node grabbed,
//! so the volume wheel changes the client's volume and not also the host's.
//! The rest of the time the keyboard behaves exactly as it always does.

use aetherflow_platform::keyboards::{Detected, Profile};
use aetherflow_platform::{keycodes, CaptureEvent, EventStream, InputCapture, KeyState};
use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tracing::{debug, info, warn};

use crate::devices::{read_nodes, InputNode};
use crate::hidpp::{self, Hidpp};

/// How often a keyboard that is unplugged or unreadable is looked for again.
const RESCAN: Duration = Duration::from_secs(3);
/// How long the reader waits for input before checking the capture state.
const POLL_MS: i32 = 50;
/// HID usage of F13; G1 is sent as this, G2 as the next, and so on.
const F13: u32 = 0x68;

/// Wraps the host's own capture and adds the keyboard's direct keys.
pub struct DirectCapture {
    inner: Arc<dyn InputCapture>,
    profile: Profile,
    captured: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    extras: Mutex<Option<UnboundedReceiver<CaptureEvent>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl DirectCapture {
    pub fn new(inner: Arc<dyn InputCapture>, profile: Profile) -> Self {
        Self {
            inner,
            profile,
            captured: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            extras: Mutex::new(None),
            worker: Mutex::new(None),
        }
    }

    fn stop_worker(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker.lock().unwrap().take() {
            let _ = h.join();
        }
    }
}

#[async_trait]
impl InputCapture for DirectCapture {
    async fn start(&self) -> Result<()> {
        self.inner.start().await?;
        let mut worker = self.worker.lock().unwrap();
        if worker.is_none() {
            let (tx, rx) = unbounded_channel();
            *self.extras.lock().unwrap() = Some(rx);
            self.stop.store(false, Ordering::SeqCst);
            let (profile, captured, stop) = (self.profile.clone(), self.captured.clone(), self.stop.clone());
            *worker = Some(std::thread::spawn(move || run(profile, tx, captured, stop)));
        }
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        self.captured.store(false, Ordering::SeqCst);
        let result = self.inner.stop().await;
        self.stop_worker();
        result
    }

    fn event_stream(&self) -> EventStream<CaptureEvent> {
        let captured = self.captured.clone();
        let inner = self.inner.event_stream().map(move |ev| {
            track_capture(&ev, &captured);
            ev
        });
        match self.extras.lock().unwrap().take() {
            Some(rx) => Box::pin(futures::stream::select(inner, UnboundedReceiverStream::new(rx))),
            None => Box::pin(inner),
        }
    }

    async fn release(&self, along_bp: i32) -> Result<()> {
        self.captured.store(false, Ordering::SeqCst);
        self.inner.release(along_bp).await
    }
}

impl Drop for DirectCapture {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

/// Updates whether the peer has control from a capture event. The names are
/// from the peer's side: `Enter` is sent to it when the pointer reaches the
/// edge and control goes across, `Leave` when control comes back.
fn track_capture(ev: &CaptureEvent, captured: &AtomicBool) {
    match ev {
        CaptureEvent::Enter { .. } => captured.store(true, Ordering::SeqCst),
        CaptureEvent::Leave => captured.store(false, Ordering::SeqCst),
        _ => {}
    }
}

/// Nodes of one attached keyboard that this profile reads.
struct Found {
    media: Option<PathBuf>,
    hidpp: Option<PathBuf>,
    kb: Detected,
}

fn find(profile: &Profile, nodes: &[InputNode]) -> Option<Found> {
    let kb = nodes.iter().map(InputNode::detected).find(|d| profile.matches(d))?;
    let media = nodes
        .iter()
        .filter(|n| (n.vendor, n.product) == (kb.vendor, kb.product))
        .filter(|n| n.is_keyboard() && n.interface() == Some(profile.media_interface))
        .find_map(InputNode::event_path);
    let hidpp = if profile.gkeys > 0 { hidpp::find_hidpp_node(kb.vendor, kb.product) } else { None };
    Some(Found { media, hidpp, kb })
}

fn run(profile: Profile, tx: UnboundedSender<CaptureEvent>, captured: Arc<AtomicBool>, stop: Arc<AtomicBool>) {
    let mut last_problem = String::new();
    while !stop.load(Ordering::SeqCst) {
        let problem = match find(&profile, &read_nodes()) {
            None => format!("no {} is connected", profile.name),
            Some(found) => match pump(&profile, &found, &tx, &captured, &stop) {
                Ok(()) => String::new(),
                Err(e) => format!("{e:#}"),
            },
        };
        if !problem.is_empty() && problem != last_problem {
            warn!("keyboard {}: {problem}", profile.id);
        } else if !problem.is_empty() {
            debug!("keyboard {}: {problem}", profile.id);
        }
        last_problem = problem;
        for _ in 0..(RESCAN.as_millis() / 100) {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Reads the keyboard until it goes away or `stop` is set.
fn pump(
    profile: &Profile,
    found: &Found,
    tx: &UnboundedSender<CaptureEvent>,
    captured: &AtomicBool,
    stop: &AtomicBool,
) -> Result<()> {
    let mut media = match &found.media {
        Some(path) => {
            let dev = evdev::Device::open(path).map_err(|e| denied(path, e))?;
            set_nonblocking(dev.as_raw_fd())?;
            Some(dev)
        }
        None => None,
    };
    let mut pad = match &found.hidpp {
        Some(path) => Some(Hidpp::open(path).map_err(|e| denied(path, e))?),
        None => None,
    };
    // G-keys: find the feature and switch it on.
    let mut gkey_feature = None;
    if let Some(p) = pad.as_mut() {
        match p.find_feature(hidpp::FEATURE_GKEY)? {
            Some(index) => {
                p.set_gkey_software_mode(index, true)?;
                gkey_feature = Some(index);
            }
            None => warn!("keyboard {}: it has no G-keys to switch on", profile.id),
        }
    }
    // While the peer has control the keyboard must stop typing what its own
    // profile says for the G-keys (the G815 types 1 to 5), or the peer gets
    // both the digit and the F-key. Its own mode is restored on the way out.
    let mut onboard = None; // (feature index, the mode it was in)
    if gkey_feature.is_some() {
        if let Some(p) = pad.as_mut() {
            onboard = match p.find_feature(hidpp::FEATURE_ONBOARD_PROFILES) {
                Ok(Some(index)) => p.onboard_mode(index).ok().map(|mode| (index, mode)),
                _ => None,
            };
            if onboard.is_none() {
                warn!("keyboard {}: cannot read its mode; the G-keys may also type digits", profile.id);
            }
        }
    }
    let mut in_host_mode = false;
    info!(
        "reading {} directly: media={} g-keys={}",
        found.kb.name,
        found.media.is_some(),
        gkey_feature.is_some()
    );

    let mut grabbed = false;
    let mut held_mask = 0u8;
    let result = (|| -> Result<()> {
        while !stop.load(Ordering::SeqCst) {
            let want = captured.load(Ordering::SeqCst);
            if let (Some(p), Some((index, original))) = (pad.as_mut(), onboard) {
                if want != in_host_mode {
                    let mode = if want { hidpp::MODE_HOST } else { original };
                    match p.set_onboard_mode(index, mode) {
                        Ok(()) => in_host_mode = want,
                        Err(e) => {
                            warn!("keyboard {}: could not change its mode: {e}", profile.id);
                            in_host_mode = want; // do not retry every poll
                        }
                    }
                }
            }
            if let Some(dev) = media.as_mut() {
                if want != grabbed {
                    let r = if want { dev.grab() } else { dev.ungrab() };
                    match r {
                        Ok(()) => grabbed = want,
                        Err(e) => {
                            warn!("keyboard {}: could not {} the media keys: {e}", profile.id, if want { "take" } else { "give back" });
                            grabbed = want; // do not retry every poll
                        }
                    }
                }
            }
            let mut fds = Vec::new();
            if let Some(dev) = media.as_ref() {
                fds.push(libc::pollfd { fd: dev.as_raw_fd(), events: libc::POLLIN, revents: 0 });
            }
            if let Some(p) = pad.as_ref() {
                fds.push(libc::pollfd { fd: p.raw_fd(), events: libc::POLLIN, revents: 0 });
            }
            // SAFETY: `fds` holds valid pollfds and outlives the call.
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, POLL_MS) };
            if n <= 0 {
                continue;
            }
            if fds.iter().any(|f| f.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0) {
                anyhow::bail!("the keyboard was unplugged");
            }
            // Only the descriptors that woke the poll are read: a read on a
            // device with nothing waiting must never be allowed to stall.
            if let Some(dev) = media.as_mut() {
                match dev.fetch_events() {
                    Ok(events) => {
                        for ev in events {
                            if ev.event_type() != evdev::EventType::KEY || ev.value() > 1 {
                                continue; // not a key, or autorepeat (the client repeats a held key)
                            }
                            if let Some(hid) = keycodes::evdev_to_hid(ev.code() as u32) {
                                send(tx, captured, hid, ev.value() == 1);
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e.into()),
                }
            }
            if let (Some(p), Some(index)) = (pad.as_mut(), gkey_feature) {
                while let Some(report) = p.read_report()? {
                    if let Some(mask) = hidpp::gkey_mask(&report, index) {
                        for (key, pressed) in hidpp::gkey_edges(held_mask, mask, profile.gkeys) {
                            send(tx, captured, F13 + key as u32, pressed);
                        }
                        held_mask = mask;
                    }
                }
            }
        }
        Ok(())
    })();

    // Hand the G-keys back to the keyboard, and the media keys to the host.
    if let (Some(p), Some((index, original))) = (pad.as_mut(), onboard) {
        if in_host_mode {
            let _ = p.set_onboard_mode(index, original);
        }
    }
    if let (Some(p), Some(index)) = (pad.as_mut(), gkey_feature) {
        let _ = p.set_gkey_software_mode(index, false);
    }
    if grabbed {
        if let Some(dev) = media.as_mut() {
            let _ = dev.ungrab();
        }
    }
    result
}

fn set_nonblocking(fd: i32) -> Result<()> {
    // SAFETY: fcntl on a descriptor this process owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}

fn send(tx: &UnboundedSender<CaptureEvent>, captured: &AtomicBool, hid_usage: u32, pressed: bool) {
    // Outside a session the host handles these keys itself.
    if !captured.load(Ordering::SeqCst) {
        return;
    }
    let state = if pressed { KeyState::Pressed } else { KeyState::Released };
    info!(hid_usage = format_args!("{hid_usage:#x}"), pressed, "direct key forwarded");
    let _ = tx.send(CaptureEvent::Key { hid_usage, state });
}

fn denied(path: &std::path::Path, e: std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        anyhow::anyhow!(
            "no permission to read {} -- install a udev rule that gives your login access \
             (see docs/keyboards.md)",
            path.display()
        )
    } else {
        anyhow::anyhow!("cannot open {}: {e}", path.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_peer_has_control_from_enter_until_leave() {
        let captured = AtomicBool::new(false);
        track_capture(&CaptureEvent::Enter { x: 0, y: 0, host_w: 1, host_h: 1 }, &captured);
        assert!(captured.load(Ordering::SeqCst));
        track_capture(&CaptureEvent::Motion { dx: 1.0, dy: 0.0 }, &captured);
        assert!(captured.load(Ordering::SeqCst));
        track_capture(&CaptureEvent::Leave, &captured);
        assert!(!captured.load(Ordering::SeqCst));
    }

    #[test]
    fn keys_are_only_sent_while_the_peer_has_control() {
        let (tx, mut rx) = unbounded_channel();
        let captured = AtomicBool::new(false);
        send(&tx, &captured, 0x68, true);
        assert!(rx.try_recv().is_err());
        captured.store(true, Ordering::SeqCst);
        send(&tx, &captured, 0x68, true);
        assert!(matches!(rx.try_recv(), Ok(CaptureEvent::Key { hid_usage: 0x68, state: KeyState::Pressed })));
    }
}
