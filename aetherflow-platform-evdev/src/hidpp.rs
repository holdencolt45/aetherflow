//! Just enough of Logitech's HID++ 2.0 to switch on a keyboard's G-keys and
//! hear them. Checked against a G815 on 2026-09-30.
//!
//! Every message is a 20-byte "long" report: `0x11`, device index, feature
//! index, `function << 4 | software id`, then parameters. Feature indexes
//! differ between keyboards, so the root feature (index 0) is asked for each
//! feature's index first.
//!
//! With the G-keys in software mode the keyboard stops ignoring them and
//! sends a notification per change, byte 4 being a bitmask of the G-keys now
//! held (G1 = 0x01 ... G5 = 0x10).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const REPORT_LONG: u8 = 0x11;
pub const REPORT_LEN: usize = 20;
const DEVICE_INDEX: u8 = 0xFF;
/// Identifies our requests; notifications carry 0.
const SOFTWARE_ID: u8 = 0x07;

pub const FEATURE_GKEY: u16 = 0x8010;
pub const FEATURE_ONBOARD_PROFILES: u16 = 0x8100;
/// The keyboard applies its stored profile: G-keys type what it was set to.
pub const MODE_ONBOARD: u8 = 1;
/// The keyboard leaves its stored profile alone; software decides what keys do.
pub const MODE_HOST: u8 = 2;

/// A request to a feature's function.
pub fn request(feature_index: u8, function: u8, params: &[u8]) -> [u8; REPORT_LEN] {
    let mut m = [0u8; REPORT_LEN];
    m[0] = REPORT_LONG;
    m[1] = DEVICE_INDEX;
    m[2] = feature_index;
    m[3] = (function << 4) | SOFTWARE_ID;
    for (i, b) in params.iter().take(REPORT_LEN - 4).enumerate() {
        m[4 + i] = *b;
    }
    m
}

/// The root feature's "where is this feature" request.
pub fn feature_lookup(feature: u16) -> [u8; REPORT_LEN] {
    request(0, 0, &feature.to_be_bytes())
}

/// Whether a reply is an error (HID++ 2.0 uses index 0xFF, 1.0 uses 0x8F).
pub fn is_error(reply: &[u8]) -> bool {
    reply.len() > 2 && matches!(reply[2], 0xFF | 0x8F)
}

/// Whether `reply` answers the request `sent`.
pub fn answers(sent: &[u8; REPORT_LEN], reply: &[u8]) -> bool {
    reply.len() >= 4
        && reply[0] == REPORT_LONG
        && (reply[2] == sent[2] || is_error(reply))
        && reply[3] == sent[3]
}

/// The index from a reply to [`feature_lookup`]. `None` when the keyboard
/// does not have the feature (it answers index 0).
pub fn feature_index(reply: &[u8]) -> Option<u8> {
    if is_error(reply) || reply.len() < 5 || reply[4] == 0 {
        return None;
    }
    Some(reply[4])
}

/// The mask of held G-keys, if `msg` is a G-key notification from the
/// feature at `feature_index`.
pub fn gkey_mask(msg: &[u8], feature_index: u8) -> Option<u8> {
    if msg.len() < 5 || msg[0] != REPORT_LONG || msg[2] != feature_index || msg[3] >> 4 != 0 {
        return None;
    }
    Some(msg[4])
}

/// The presses and releases between two masks, as (zero-based key, pressed),
/// lowest key first, for at most `count` keys.
pub fn gkey_edges(before: u8, now: u8, count: u8) -> Vec<(u8, bool)> {
    (0..count.min(8))
        .filter_map(|i| {
            let (was, is) = (before >> i & 1 == 1, now >> i & 1 == 1);
            (was != is).then_some((i, is))
        })
        .collect()
}

/// Whether a HID report descriptor is the HID++ channel: a vendor page
/// 0xFF43 collection with usage 0x0602 (the long reports).
pub fn is_hidpp_descriptor(descriptor: &[u8]) -> bool {
    const LONG: [u8; 6] = [0x06, 0x43, 0xFF, 0x0A, 0x02, 0x06];
    descriptor.windows(LONG.len()).any(|w| w == LONG)
}

/// The `/dev/hidrawN` node of the HID++ channel of a USB device, if there is
/// one.
pub fn find_hidpp_node(vendor: u16, product: u16) -> Option<PathBuf> {
    let want = format!("HID_ID=0003:{vendor:08X}:{product:08X}");
    let mut dirs: Vec<_> = std::fs::read_dir("/sys/class/hidraw").ok()?.flatten().collect();
    dirs.sort_by_key(|d| d.file_name());
    for d in dirs {
        let dev = d.path().join("device");
        let uevent = std::fs::read_to_string(dev.join("uevent")).unwrap_or_default();
        if !uevent.lines().any(|l| l.eq_ignore_ascii_case(&want)) {
            continue;
        }
        let desc = std::fs::read(dev.join("report_descriptor")).unwrap_or_default();
        if is_hidpp_descriptor(&desc) {
            return Some(Path::new("/dev").join(d.file_name()));
        }
    }
    None
}

/// An open HID++ channel.
pub struct Hidpp {
    file: File,
}

impl Hidpp {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        Ok(Self { file })
    }

    pub fn raw_fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    /// Reads one report if one is waiting.
    pub fn read_report(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut buf = [0u8; 64];
        match self.file.read(&mut buf) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => Ok(Some(buf[..n].to_vec())),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Sends a request and waits (up to a second) for its reply, dropping
    /// any notifications that arrive first.
    pub fn transact(&mut self, sent: &[u8; REPORT_LEN]) -> io::Result<Vec<u8>> {
        self.file.write_all(sent)?;
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            wait_readable(self.raw_fd(), 100);
            while let Some(r) = self.read_report()? {
                if answers(sent, &r) {
                    return Ok(r);
                }
            }
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, "the keyboard did not answer over HID++"))
    }

    pub fn find_feature(&mut self, feature: u16) -> io::Result<Option<u8>> {
        let reply = self.transact(&feature_lookup(feature))?;
        Ok(feature_index(&reply))
    }

    /// Whether the keyboard is in [`MODE_ONBOARD`] or [`MODE_HOST`].
    pub fn onboard_mode(&mut self, feature_index: u8) -> io::Result<u8> {
        let reply = self.transact(&request(feature_index, 2, &[]))?;
        if is_error(&reply) || reply.len() < 5 {
            return Err(io::Error::other("the keyboard would not say which mode it is in"));
        }
        Ok(reply[4])
    }

    pub fn set_onboard_mode(&mut self, feature_index: u8, mode: u8) -> io::Result<()> {
        let reply = self.transact(&request(feature_index, 1, &[mode]))?;
        if is_error(&reply) {
            return Err(io::Error::other("the keyboard refused the mode change"));
        }
        Ok(())
    }

    /// Switch the G-keys between software mode (reported here, not silent)
    /// and the keyboard's own.
    pub fn set_gkey_software_mode(&mut self, feature_index: u8, on: bool) -> io::Result<()> {
        let reply = self.transact(&request(feature_index, 2, &[on as u8]))?;
        if is_error(&reply) {
            return Err(io::Error::other("the keyboard refused the G-key mode change"));
        }
        Ok(())
    }
}

/// Waits until `fd` has data or `timeout_ms` passes.
pub(crate) fn wait_readable(fd: i32, timeout_ms: i32) -> bool {
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd that lives for the call.
    unsafe { libc::poll(&mut p, 1, timeout_ms) > 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lookup_is_the_root_feature_asking_for_the_id() {
        let m = feature_lookup(0x8010);
        assert_eq!(&m[..6], &[0x11, 0xFF, 0x00, 0x07, 0x80, 0x10]);
        assert_eq!(m.len(), 20);
    }

    #[test]
    fn a_mode_change_is_function_one_of_the_onboard_feature() {
        let m = request(17, 1, &[MODE_HOST]);
        assert_eq!(&m[..5], &[0x11, 0xFF, 0x11, 0x17, 0x02]);
        // Reading the mode is function two, no parameters.
        assert_eq!(request(17, 2, &[])[3], 0x27);
    }

    #[test]
    fn a_request_puts_the_function_above_the_software_id() {
        let m = request(10, 2, &[1]);
        assert_eq!(&m[..5], &[0x11, 0xFF, 0x0A, 0x27, 0x01]);
    }

    #[test]
    fn reads_a_feature_index_and_absence() {
        let mut reply = [0u8; 20];
        reply[..5].copy_from_slice(&[0x11, 0xFF, 0x00, 0x07, 0x0A]);
        assert_eq!(feature_index(&reply), Some(10));
        reply[4] = 0;
        assert_eq!(feature_index(&reply), None);
        reply[2] = 0xFF;
        reply[4] = 0x0A;
        assert_eq!(feature_index(&reply), None);
    }

    #[test]
    fn replies_are_matched_to_their_request() {
        let sent = request(10, 2, &[1]);
        let mut ok = [0u8; 20];
        ok[..5].copy_from_slice(&[0x11, 0xFF, 0x0A, 0x27, 0x01]);
        assert!(answers(&sent, &ok));
        // A notification from the same feature carries software id 0.
        let mut note = [0u8; 20];
        note[..5].copy_from_slice(&[0x11, 0xFF, 0x0A, 0x00, 0x01]);
        assert!(!answers(&sent, &note));
        // An error answers it too.
        let mut err = [0u8; 20];
        err[..4].copy_from_slice(&[0x11, 0xFF, 0xFF, 0x27]);
        assert!(answers(&sent, &err));
    }

    #[test]
    fn gkey_notifications_carry_a_mask() {
        let mut m = [0u8; 20];
        m[..5].copy_from_slice(&[0x11, 0xFF, 0x0A, 0x00, 0x04]);
        assert_eq!(gkey_mask(&m, 10), Some(0x04));
        assert_eq!(gkey_mask(&m, 11), None);
        m[3] = 0x27; // a reply, not a notification
        assert_eq!(gkey_mask(&m, 10), None);
    }

    #[test]
    fn a_mask_change_is_presses_and_releases() {
        assert_eq!(gkey_edges(0, 0x01, 5), vec![(0, true)]);
        assert_eq!(gkey_edges(0x01, 0, 5), vec![(0, false)]);
        assert_eq!(gkey_edges(0x01, 0x03, 5), vec![(1, true)]);
        assert_eq!(gkey_edges(0x03, 0x02, 5), vec![(0, false)]);
        assert_eq!(gkey_edges(0, 0x10, 5), vec![(4, true)]);
        // Keys beyond the profile's count are ignored.
        assert_eq!(gkey_edges(0, 0x20, 5), vec![]);
    }

    #[test]
    fn finds_the_hidpp_channel_in_a_g815_descriptor() {
        // Interface 1 of the G815, from its report descriptor.
        let g815_if1 = hex(concat!(
            "05010906a1010507190029e7150026e7007508951485018100c005010902a10185020901a1",
            "0005091901291015002501951075018102050116018026ff7f751095020930093181061581",
            "257f7508950109388106050c0a380295018106c0c0050c0901a1018503150025017501950709",
            "b509b609b709cd09e909ea09e2810295018101c00643ff0a0206a1018511750895131500",
            "26ff000902810009029100c00643ff0a0406a10185127508953f150026ff00090481000904",
            "9100c0"
        ));
        assert!(is_hidpp_descriptor(&g815_if1));
        // Interface 0 is a plain keyboard.
        let g815_if0 = hex(concat!(
            "05010906a101050719e029e71500250175019508810295017508810195037501050819",
            "012903910295057501910195067508150026ff00050719002aff008100c0"
        ));
        assert!(!is_hidpp_descriptor(&g815_if0));
    }

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    }
}
