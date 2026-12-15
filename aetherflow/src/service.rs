//! Run AetherFlow as a per-user background service: a LaunchAgent on
//! macOS, a systemd user unit on Linux. The service is the same program
//! as the window, started with `--service`; it reads `gui.toml`, runs the
//! session, and writes its state to `status.json` for the window to show.

use crate::SessionPhase;
use anyhow::{bail, Result};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use anyhow::Context;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;

/// Argument that starts the window's program as the headless service.
pub const SERVICE_ARG: &str = "--service";

#[cfg(target_os = "macos")]
const LABEL: &str = "com.aetherflow.agent";
#[cfg(target_os = "linux")]
const UNIT: &str = "aetherflow.service";

/// What the running service last reported.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Status {
    pub pid: u32,
    pub phase: SessionPhase,
    /// The connected computer's displays, for the arrangement view.
    #[serde(default)]
    pub peer_displays: Vec<crate::displays::Display>,
    /// On a client: the side the host says the other computer sits on.
    #[serde(default)]
    pub arrangement_edge: Option<String>,
}

pub fn status_path(data_dir: &Path) -> PathBuf {
    data_dir.join("status.json")
}

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("service.log")
}

pub fn write_status(
    data_dir: &Path,
    phase: &SessionPhase,
    peer_displays: &[crate::displays::Display],
    arrangement_edge: Option<&str>,
) -> Result<()> {
    let status = Status {
        pid: std::process::id(),
        phase: phase.clone(),
        peer_displays: peer_displays.to_vec(),
        arrangement_edge: arrangement_edge.map(String::from),
    };
    let tmp = data_dir.join("status.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&status)?)?;
    std::fs::rename(tmp, status_path(data_dir))?;
    Ok(())
}

pub fn read_status(data_dir: &Path) -> Option<Status> {
    serde_json::from_slice(&std::fs::read(status_path(data_dir)).ok()?).ok()
}

/// A desktop notification. Best effort; failures are ignored.
pub fn notify(title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            quote(body),
            quote(title)
        );
        let _ = Command::new("osascript").args(["-e", &script]).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let icon = notification_icon();
        let _ = Command::new("notify-send")
            .args(["-a", "AetherFlow", "-i", &icon, title, body])
            .spawn();
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (title, body);
}

/// Full path to the installed app icon. Some notification daemons (mako)
/// only search the system icon folders, so a bare name shows a blank.
#[cfg(target_os = "linux")]
fn notification_icon() -> String {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().ok().map(|h| h.join(".local/share")));
    data_home
        .into_iter()
        .chain([PathBuf::from("/usr/share"), PathBuf::from("/usr/local/share")])
        .map(|d| d.join("icons/hicolor/128x128/apps/aetherflow.png"))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "aetherflow".into())
}

/// A connection must stay up this long before it is announced, so a
/// peer that accepts and drops at once (e.g. missing permission) does not
/// post a notification every retry.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(3);

/// Decides when a phase change is worth a notification: once a connection
/// has held for [`SETTLE`], and when an announced connection is lost.
#[derive(Default)]
pub struct Notifier {
    up_since: Option<std::time::Instant>,
    announced: bool,
}

impl Notifier {
    /// Feed the current phase (call it regularly). Returns a notification
    /// to post, if any.
    pub fn update(&mut self, phase: &SessionPhase) -> Option<(String, String)> {
        self.update_at(phase, std::time::Instant::now())
    }

    fn update_at(&mut self, phase: &SessionPhase, now: std::time::Instant) -> Option<(String, String)> {
        match phase {
            SessionPhase::Relaying { peer } => {
                let since = *self.up_since.get_or_insert(now);
                if !self.announced && now.duration_since(since) >= SETTLE {
                    self.announced = true;
                    return Some(("Connected".into(), format!("Sharing keyboard and mouse with {peer}.")));
                }
                None
            }
            other => {
                self.up_since = None;
                if !std::mem::take(&mut self.announced) {
                    return None;
                }
                match other {
                    SessionPhase::Retrying { message, .. } | SessionPhase::Error { message } => {
                        Some(("Connection lost".into(), message.clone()))
                    }
                    _ => None,
                }
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn home() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home))
}

/// Where the service definition lives.
pub fn definition_path() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        Ok(home()?.join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    }
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(Ok)
            .unwrap_or_else(|| home().map(|h| h.join(".config")))?;
        Ok(base.join("systemd/user").join(UNIT))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        bail!("running as a service is not supported on this system yet")
    }
}

pub fn supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

pub fn is_installed() -> bool {
    definition_path().map(|p| p.is_file()).unwrap_or(false)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The program the LaunchAgent should run for the app at `exe`.
///
/// This is the main app binary, not the nested "AetherFlow Service" helper.
/// Local Network privacy is granted per bundle id. A launchd agent whose
/// bundle id was `com.aetherflow.aetherflow.service` was denied every LAN
/// connect ("No route to host") while `com.aetherflow.aetherflow` was
/// allowed, and a background agent does not get a reliable prompt of its
/// own. `aetherflow-gui --service` sets an accessory activation policy,
/// which launch services report as UIElement, so the main binary does not
/// keep a Dock tile. That tile is why the helper existed.
pub fn service_executable(exe: &Path) -> PathBuf {
    exe.to_path_buf()
}

/// The LaunchAgent for `exe`. With `restart`, launchd starts it again
/// when it exits with an error (not when it is stopped on purpose).
pub fn launch_agent(exe: &Path, log: &Path, restart: bool) -> String {
    let keep_alive = if restart {
        "<dict>\n        <key>SuccessfulExit</key>\n        <false/>\n    </dict>"
    } else {
        "<false/>"
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.aetherflow.agent</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>{arg}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    {keep_alive}
    <key>ThrottleInterval</key>
    <integer>5</integer>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        exe = xml_escape(&exe.to_string_lossy()),
        arg = SERVICE_ARG,
        log = xml_escape(&log.to_string_lossy()),
    )
}

/// The systemd user unit for `exe`. It runs inside the graphical session
/// so it can reach Wayland.
pub fn systemd_unit(exe: &Path, restart: bool) -> String {
    let exe = exe.to_string_lossy();
    let exe = if exe.contains(' ') {
        format!("\"{exe}\"")
    } else {
        exe.to_string()
    };
    format!(
        "[Unit]\n\
         Description=AetherFlow keyboard and mouse sharing\n\
         PartOf=graphical-session.target\n\
         After=graphical-session.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exe} {SERVICE_ARG}\n\
         Restart={}\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=graphical-session.target\n",
        if restart { "on-failure" } else { "no" }
    )
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run(cmd: &mut Command) -> Result<String> {
    let out = cmd
        .output()
        .with_context(|| format!("could not run {:?}", cmd.get_program()))?;
    if !out.status.success() {
        bail!(
            "{:?} failed: {}",
            cmd.get_program(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(target_os = "macos")]
fn domain() -> String {
    // SAFETY: getuid has no preconditions.
    format!("gui/{}", unsafe { libc_getuid() })
}

#[cfg(target_os = "macos")]
extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

/// Write the service definition for `exe` and turn it on at login.
/// Does not start it.
pub fn install(exe: &Path, data_dir: &Path, restart: bool) -> Result<()> {
    let path = definition_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(data_dir)?;
    #[cfg(target_os = "macos")]
    {
        let was_loaded = is_running();
        if was_loaded {
            let _ = stop();
        }
        std::fs::write(&path, launch_agent(&service_executable(exe), &log_path(data_dir), restart))?;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = data_dir;
        std::fs::write(&path, systemd_unit(exe, restart))?;
        run(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
        run(Command::new("systemctl").args(["--user", "enable", UNIT]))?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (exe, data_dir, restart, &path);
    }
    Ok(())
}

/// Stop the service and remove its definition.
pub fn uninstall() -> Result<()> {
    let _ = stop();
    #[cfg(target_os = "linux")]
    {
        let _ = run(Command::new("systemctl").args(["--user", "disable", UNIT]));
    }
    let path = definition_path()?;
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = run(Command::new("systemctl").args(["--user", "daemon-reload"]));
    }
    Ok(())
}

/// Append a line to the service log from another process. `start` restarts
/// a running service, which shows in its log only as "stopping", so say who
/// asked for it.
fn note_in_service_log(message: &str) {
    use std::io::Write;
    let Ok(dir) = crate::data_dir() else { return };
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(log_path(&dir)) {
        let _ = writeln!(file, "{} INFO aetherflow::service: {message}", chrono_like_now());
    }
}

/// RFC 3339 UTC timestamp, matching the service log's own format.
fn chrono_like_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (secs, micros) = (now.as_secs() as i64, now.subsec_micros());
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{micros:06}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

#[track_caller]
pub fn start() -> Result<()> {
    let caller = std::panic::Location::caller();
    note_in_service_log(&format!(
        "start requested by pid {} ({}:{})",
        std::process::id(),
        caller.file(),
        caller.line()
    ));
    #[cfg(target_os = "macos")]
    {
        let path = definition_path()?;
        if is_loaded() {
            run(Command::new("launchctl").args(["kickstart", "-k", &format!("{}/{LABEL}", domain())]))?;
        } else {
            run(Command::new("launchctl")
                .args(["bootstrap", &domain()])
                .arg(&path))?;
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        run(Command::new("systemctl").args(["--user", "restart", UNIT]))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    bail!("running as a service is not supported on this system yet")
}

pub fn stop() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        if is_loaded() {
            run(Command::new("launchctl").args(["bootout", &format!("{}/{LABEL}", domain())]))?;
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        run(Command::new("systemctl").args(["--user", "stop", UNIT]))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_loaded() -> bool {
    Command::new("launchctl")
        .args(["print", &format!("{}/{LABEL}", domain())])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// The service process is up (it may still be waiting for a peer).
pub fn is_running() -> bool {
    #[cfg(target_os = "macos")]
    {
        Command::new("launchctl")
            .args(["print", &format!("{}/{LABEL}", domain())])
            .output()
            .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("state = running"))
            .unwrap_or(false)
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", UNIT])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_agent_runs_the_main_binary_not_the_nested_helper() {
        let root = std::env::temp_dir().join(format!("aetherflow-bundle-{}", std::process::id()));
        let exe = root.join("AetherFlow.app/Contents/MacOS/aetherflow-gui");
        let helper = root.join(
            "AetherFlow.app/Contents/Library/LoginItems/AetherFlow Service.app/Contents/MacOS/aetherflow-gui",
        );
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"main").unwrap();
        std::fs::write(&helper, b"helper").unwrap();
        assert_eq!(service_executable(&exe), exe);
        let agent = launch_agent(&service_executable(&exe), Path::new("/tmp/a.log"), true);
        assert!(agent.contains(exe.to_str().unwrap()));
        assert!(!agent.contains("AetherFlow Service.app"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn launch_agent_restarts_only_on_failure_when_asked() {
        let exe = Path::new("/Applications/AetherFlow.app/Contents/MacOS/aetherflow-gui");
        let log = Path::new("/tmp/a&b.log");
        let on = launch_agent(exe, log, true);
        assert!(on.contains("<key>SuccessfulExit</key>\n        <false/>"));
        assert!(on.contains("<string>--service</string>"));
        assert!(on.contains("/tmp/a&amp;b.log"));
        let off = launch_agent(exe, log, false);
        assert!(off.contains("<key>KeepAlive</key>\n    <false/>"));
    }

    #[test]
    fn systemd_unit_restart_policy() {
        let exe = Path::new("/home/u/.local/bin/aetherflow-gui");
        assert!(systemd_unit(exe, true).contains("Restart=on-failure"));
        assert!(systemd_unit(exe, false).contains("Restart=no"));
        assert!(systemd_unit(exe, true).contains("ExecStart=/home/u/.local/bin/aetherflow-gui --service"));
        assert!(systemd_unit(Path::new("/a b/x"), true).contains("ExecStart=\"/a b/x\" --service"));
    }

    #[test]
    fn notifies_only_for_connections_that_hold() {
        use std::time::{Duration, Instant};
        let up = SessionPhase::Relaying { peer: "Apple".into() };
        let retry = SessionPhase::Retrying { message: "Disconnected".into(), secs: 1 };
        let t = Instant::now();
        let mut n = Notifier::default();
        // Connects and drops at once: nothing either way.
        assert!(n.update_at(&up, t).is_none());
        assert!(n.update_at(&retry, t + Duration::from_millis(200)).is_none());
        // Holds: one "Connected", then one "Connection lost".
        assert!(n.update_at(&up, t + Duration::from_secs(1)).is_none());
        assert_eq!(n.update_at(&up, t + Duration::from_secs(5)).unwrap().0, "Connected");
        assert!(n.update_at(&up, t + Duration::from_secs(9)).is_none());
        assert_eq!(n.update_at(&retry, t + Duration::from_secs(10)).unwrap().0, "Connection lost");
        assert!(n.update_at(&retry, t + Duration::from_secs(11)).is_none());
    }

    #[test]
    fn status_round_trips() {
        let dir = std::env::temp_dir().join(format!("aetherflow-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let phase = SessionPhase::Retrying { message: "refused".into(), secs: 2 };
        write_status(&dir, &phase, &[], None).unwrap();
        assert_eq!(read_status(&dir).unwrap().phase, phase);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
