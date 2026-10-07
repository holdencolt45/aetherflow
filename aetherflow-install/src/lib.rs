//! First slice of the installer.
//!
//! Detect the desktop. Install the Hyprland driver only on Hyprland.
//! On KDE Plasma, install the uinput driver for either role. On GNOME,
//! install the portal driver for either role. On COSMIC, stop. Do not
//! install the Hyprland driver and hope.

use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    Hyprland,
    KdePlasma,
    Gnome,
    Cosmic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleChoice {
    Host,
    Client,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detected {
    One(Desktop),
    /// Two known desktops in the session name. Do not pick one.
    Ambiguous(Vec<Desktop>),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Install {
        desktop: Desktop,
        /// Stable id of the driver that will be copied. Not a role.
        driver: &'static str,
        role: RoleChoice,
    },
    Refuse {
        detected: Detected,
        reason: String,
    },
}

/// Environment the detector is allowed to read. Tests pass this in.
/// The live process builds it from `std::env`.
#[derive(Debug, Clone, Default)]
pub struct DesktopEnv {
    pub xdg_current_desktop: Option<String>,
    pub xdg_session_desktop: Option<String>,
    pub desktop_session: Option<String>,
    pub hyprland_instance_signature: Option<String>,
    pub kde_full_session: Option<String>,
    pub gnome_desktop_session_id: Option<String>,
}

impl DesktopEnv {
    pub fn from_process() -> Self {
        Self {
            xdg_current_desktop: std::env::var("XDG_CURRENT_DESKTOP").ok(),
            xdg_session_desktop: std::env::var("XDG_SESSION_DESKTOP").ok(),
            desktop_session: std::env::var("DESKTOP_SESSION").ok(),
            hyprland_instance_signature: std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok(),
            kde_full_session: std::env::var("KDE_FULL_SESSION").ok(),
            gnome_desktop_session_id: std::env::var("GNOME_DESKTOP_SESSION_ID").ok(),
        }
    }
}

pub fn detect(env: &DesktopEnv) -> Detected {
    let mut named = Vec::new();
    for raw in [
        env.xdg_current_desktop.as_deref(),
        env.xdg_session_desktop.as_deref(),
        env.desktop_session.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        for desktop in desktops_in_name(raw) {
            if !named.contains(&desktop) {
                named.push(desktop);
            }
        }
    }
    match named.as_slice() {
        [one] => Detected::One(*one),
        [] => detect_from_signatures(env),
        many => Detected::Ambiguous(many.to_vec()),
    }
}

fn detect_from_signatures(env: &DesktopEnv) -> Detected {
    let mut found = Vec::new();
    if env
        .hyprland_instance_signature
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        found.push(Desktop::Hyprland);
    }
    if env
        .kde_full_session
        .as_deref()
        .is_some_and(|s| s == "true" || s == "1")
    {
        found.push(Desktop::KdePlasma);
    }
    if env
        .gnome_desktop_session_id
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        found.push(Desktop::Gnome);
    }
    match found.as_slice() {
        [one] => Detected::One(*one),
        [] => Detected::Unknown,
        many => Detected::Ambiguous(many.to_vec()),
    }
}

fn desktops_in_name(raw: &str) -> Vec<Desktop> {
    let mut found = Vec::new();
    for token in raw.split(|c: char| c == ':' || c == ';' || c.is_whitespace()) {
        let token = token.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        let desktop = match token.as_str() {
            "hyprland" => Some(Desktop::Hyprland),
            "kde" | "plasma" | "kwin" => Some(Desktop::KdePlasma),
            "gnome" | "gnome-classic" | "gnome-wayland" => Some(Desktop::Gnome),
            "cosmic" | "cosmic-session" => Some(Desktop::Cosmic),
            _ => None,
        };
        if let Some(desktop) = desktop {
            if !found.contains(&desktop) {
                found.push(desktop);
            }
        }
    }
    found
}

/// Pick the driver for this desktop. The role is recorded and does not
/// change the driver.
pub fn decide(detected: Detected, role: RoleChoice) -> Decision {
    match detected {
        Detected::One(Desktop::Hyprland) => Decision::Install {
            desktop: Desktop::Hyprland,
            driver: "hyprland",
            role,
        },
        Detected::One(Desktop::KdePlasma) => Decision::Install {
            desktop: Desktop::KdePlasma,
            driver: "kde-uinput",
            role,
        },
        Detected::One(Desktop::Gnome) => Decision::Install {
            desktop: Desktop::Gnome,
            driver: "gnome-portal",
            role,
        },
        Detected::One(Desktop::Cosmic) => Decision::Refuse {
            detected,
            reason: "COSMIC needs its own driver. It has a layer shell, not the wlroots virtual-pointer protocol, and its portal does not capture input. The Hyprland driver was not installed.".into(),
        },
        Detected::Unknown => Decision::Refuse {
            detected,
            reason: "Could not tell which desktop this is. Not assuming Hyprland. Nothing was installed.".into(),
        },
        Detected::Ambiguous(_) => Decision::Refuse {
            detected,
            reason: "More than one desktop matched. Not guessing. Nothing was installed.".into(),
        },
    }
}

pub fn desktop_name(desktop: Desktop) -> &'static str {
    match desktop {
        Desktop::Hyprland => "hyprland",
        Desktop::KdePlasma => "kde-plasma",
        Desktop::Gnome => "gnome",
        Desktop::Cosmic => "cosmic",
    }
}

pub fn role_name(role: RoleChoice) -> &'static str {
    match role {
        RoleChoice::Host => "host",
        RoleChoice::Client => "client",
    }
}

#[derive(Debug, Clone)]
pub struct InstallLayout {
    pub bin_dir: PathBuf,
    pub applications_dir: PathBuf,
    pub record_path: PathBuf,
    /// The panel's `gui.toml`. The installer only sets `screen_name` in it.
    pub gui_config_path: PathBuf,
    /// `.../icons/hicolor`, where the app icon goes.
    pub icons_dir: PathBuf,
}

/// Name the kernel reports for this machine, cut at the first dot.
pub fn hostname() -> Result<String> {
    for file in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(raw) = fs::read_to_string(file) {
            if let Some(name) = short_hostname(&raw) {
                return Ok(name);
            }
        }
    }
    bail!("could not read this machine's hostname")
}

fn short_hostname(raw: &str) -> Option<String> {
    let name = raw.trim().split('.').next().unwrap_or("").trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenName {
    Set(String),
    /// The user already chose a name. Peers are paired by it, so keep it.
    Kept(String),
}

/// Put `name` in `gui.toml` as `screen_name`, unless the file already has
/// a name the user chose. Other settings in the file are left as they are.
pub fn set_screen_name(path: &Path, name: &str) -> Result<ScreenName> {
    let mut table = if path.exists() {
        let text = fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?;
        text.parse::<toml::Table>()
            .with_context(|| format!("{} exists but did not parse", path.display()))?
    } else {
        toml::Table::new()
    };
    if let Some(existing) = table.get("screen_name").and_then(|v| v.as_str()) {
        if !existing.is_empty() && existing != DEFAULT_SCREEN_NAME {
            return Ok(ScreenName::Kept(existing.to_string()));
        }
    }
    table.insert("screen_name".into(), toml::Value::String(name.into()));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, table.to_string())
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(ScreenName::Set(name.to_string()))
}

/// The panel's placeholder name. Not a choice the user made.
const DEFAULT_SCREEN_NAME: &str = "this-machine";

/// Copy the Hyprland build into `layout`. Does not start a process and
/// does not open a port. The caller must already have decided Hyprland.
pub fn install_hyprland(
    from: &Path,
    layout: &InstallLayout,
    role: RoleChoice,
) -> Result<()> {
    install_release(from, layout, Desktop::Hyprland, "hyprland", role)
}

/// Copy the same release binaries, and record that this machine uses
/// /dev/uinput: to inject as a client, and as a host for the click that
/// gives the edge strip keyboard focus (KWin grants the pointer lock only
/// then). Does not start a process and does not open a port.
pub fn install_kde(from: &Path, layout: &InstallLayout, role: RoleChoice) -> Result<()> {
    install_release(from, layout, Desktop::KdePlasma, "kde-uinput", role)
}

/// Copy the same release binaries, and record that this machine uses the
/// portals: InputCapture to capture as a host, and the Clipboard portal
/// in either role. A GNOME client still injects through /dev/uinput (see
/// `uinput_hint`). Does not start a process and does not open a port.
pub fn install_gnome(from: &Path, layout: &InstallLayout, role: RoleChoice) -> Result<()> {
    install_release(from, layout, Desktop::Gnome, "gnome-portal", role)
}

fn install_release(
    from: &Path,
    layout: &InstallLayout,
    desktop: Desktop,
    driver: &str,
    role: RoleChoice,
) -> Result<()> {
    let cli = from.join("aetherflow");
    let gui = from.join("aetherflow-gui");
    if !cli.is_file() {
        bail!(
            "missing {} — build the release binaries before installing",
            cli.display()
        );
    }
    if !gui.is_file() {
        bail!(
            "missing {} — build the release binaries before installing",
            gui.display()
        );
    }
    fs::create_dir_all(&layout.bin_dir)?;
    fs::create_dir_all(&layout.applications_dir)?;
    if let Some(parent) = layout.record_path.parent() {
        fs::create_dir_all(parent)?;
    }
    copy_exe(&cli, &layout.bin_dir.join("aetherflow"))?;
    copy_exe(&gui, &layout.bin_dir.join("aetherflow-gui"))?;
    fs::write(
        layout.applications_dir.join("aetherflow-gui.desktop"),
        DESKTOP_FILE,
    )?;
    install_icons(&layout.icons_dir)?;
    let record = format!(
        "desktop = \"{}\"\ndriver = \"{driver}\"\nrole = \"{}\"\n",
        desktop_name(desktop),
        role_name(role)
    );
    fs::write(&layout.record_path, record)?;
    Ok(())
}

/// Copy beside the target, then rename over it. Renaming replaces a
/// binary that is running (the background service); writing into it
/// fails with "text file busy".
fn copy_exe(from: &Path, to: &Path) -> Result<()> {
    let tmp = to.with_extension("new");
    fs::copy(from, &tmp).with_context(|| format!("copy {} to {}", from.display(), tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&tmp)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&tmp, perms)?;
    }
    fs::rename(&tmp, to).with_context(|| format!("replace {}", to.display()))?;
    Ok(())
}

const DESKTOP_FILE: &str = include_str!("../../packaging/linux/aetherflow-gui.desktop");

/// The app icon in every hicolor size, as (path under hicolor/, bytes).
const ICONS: &[(&str, &[u8])] = &[
    ("128x128/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/128x128/apps/aetherflow-mono.png")),
    ("128x128/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/128x128/apps/aetherflow.png")),
    ("16x16/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/16x16/apps/aetherflow-mono.png")),
    ("16x16/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/16x16/apps/aetherflow.png")),
    ("22x22/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/22x22/apps/aetherflow-mono.png")),
    ("22x22/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/22x22/apps/aetherflow.png")),
    ("24x24/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/24x24/apps/aetherflow-mono.png")),
    ("24x24/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/24x24/apps/aetherflow.png")),
    ("256x256/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/256x256/apps/aetherflow-mono.png")),
    ("256x256/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/256x256/apps/aetherflow.png")),
    ("32x32/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/32x32/apps/aetherflow-mono.png")),
    ("32x32/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/32x32/apps/aetherflow.png")),
    ("48x48/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/48x48/apps/aetherflow-mono.png")),
    ("48x48/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/48x48/apps/aetherflow.png")),
    ("512x512/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/512x512/apps/aetherflow-mono.png")),
    ("512x512/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/512x512/apps/aetherflow.png")),
    ("64x64/apps/aetherflow-mono.png", include_bytes!("../../packaging/icons/hicolor/64x64/apps/aetherflow-mono.png")),
    ("64x64/apps/aetherflow.png", include_bytes!("../../packaging/icons/hicolor/64x64/apps/aetherflow.png")),
    ("scalable/apps/aetherflow.svg", include_bytes!("../../packaging/icons/hicolor/scalable/apps/aetherflow.svg")),
    ("symbolic/apps/aetherflow-symbolic.svg", include_bytes!("../../packaging/icons/hicolor/symbolic/apps/aetherflow-symbolic.svg")),
];

fn install_icons(icons_dir: &Path) -> Result<()> {
    for (rel, bytes) in ICONS {
        let dest = icons_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, bytes).with_context(|| format!("write {}", dest.display()))?;
    }
    // Menus cache icon lookups; refresh if the tool is there.
    let _ = std::process::Command::new("gtk-update-icon-cache")
        .args(["-f", "-t", "-q"])
        .arg(icons_dir)
        .status();
    Ok(())
}

/// Port the app listens on by default (`aetherflow/src/config.rs`).
pub const DEFAULT_PORT: u16 = 24801;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Firewall {
    Ufw,
    Firewalld,
}

/// Firewalls that systemd reports as active. Needs no privileges. A
/// missing `systemctl` or unit counts as inactive.
pub fn active_firewalls() -> Vec<Firewall> {
    let active = |unit: &str| {
        std::process::Command::new("systemctl")
            .args(["is-active", "--quiet", unit])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    let mut found = Vec::new();
    if active("ufw") {
        found.push(Firewall::Ufw);
    }
    if active("firewalld") {
        found.push(Firewall::Firewalld);
    }
    found
}

/// What to tell a host about its firewall. A client dials out and needs
/// nothing. The installer only prints this: opening a port needs root and
/// this installer never opens one.
pub fn firewall_hint(role: RoleChoice, active: &[Firewall], port: u16) -> Option<String> {
    if role != RoleChoice::Host || active.is_empty() {
        return None;
    }
    let mut lines = vec![format!(
        "A firewall is active. A host listens on port {port}, and a firewall that drops it makes the other computer hang while connecting. Run this yourself, replacing <client-ip> with the other computer's address:"
    )];
    for firewall in active {
        lines.push(match firewall {
            Firewall::Ufw => format!(
                "  sudo ufw allow from <client-ip> to any port {port} proto tcp"
            ),
            Firewall::Firewalld => format!(
                "  sudo firewall-cmd --permanent --add-rich-rule='rule family=ipv4 source address=<client-ip> port port={port} protocol=tcp accept' && sudo firewall-cmd --reload"
            ),
        });
    }
    Some(lines.join("\n"))
}

/// The udev rule that lets the user at the local seat open /dev/uinput.
pub const UINPUT_RULE: &str = include_str!("../../packaging/linux/70-aetherflow-uinput.rules");

/// Where the rule goes. It must sort before 73-seat-late.rules.
pub const UINPUT_RULE_PATH: &str = "/etc/udev/rules.d/70-aetherflow-uinput.rules";

/// Whether this desktop and role inject through /dev/uinput. KDE does as a
/// client, and as a host for the click that focuses its edge strip. GNOME
/// does as a client only; its host captures through the portal.
pub fn uses_uinput(desktop: Desktop, role: RoleChoice) -> bool {
    match desktop {
        Desktop::KdePlasma => true,
        Desktop::Gnome => role == RoleChoice::Client,
        Desktop::Hyprland | Desktop::Cosmic => false,
    }
}

/// Whether this user can open /dev/uinput for writing right now.
pub fn can_open_uinput() -> bool {
    fs::OpenOptions::new().write(true).open("/dev/uinput").is_ok()
}

/// What to tell a machine that needs /dev/uinput and cannot open it. The
/// installer only prints this: writing a udev rule needs root and this
/// installer never asks for it.
pub fn uinput_hint(desktop: Desktop, role: RoleChoice, can_open: bool) -> Option<String> {
    if !uses_uinput(desktop, role) || can_open {
        return None;
    }
    let rule = UINPUT_RULE
        .lines()
        .find(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .unwrap_or_default();
    Some(format!(
        "This user cannot open /dev/uinput, which this desktop needs to move the pointer and type. Without it the session fails to start. Run this yourself:\n  echo '{rule}' | sudo tee {UINPUT_RULE_PATH}\n  sudo udevadm control --reload && sudo udevadm trigger /dev/uinput"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_named(current: &str) -> DesktopEnv {
        DesktopEnv {
            xdg_current_desktop: Some(current.into()),
            ..DesktopEnv::default()
        }
    }

    #[test]
    fn hyprland_gets_the_current_driver() {
        let detected = detect(&env_named("Hyprland"));
        let decision = decide(detected, RoleChoice::Host);
        assert_eq!(
            decision,
            Decision::Install {
                desktop: Desktop::Hyprland,
                driver: "hyprland",
                role: RoleChoice::Host,
            }
        );
    }

    #[test]
    fn role_does_not_change_the_driver() {
        let host = decide(detect(&env_named("Hyprland")), RoleChoice::Host);
        let client = decide(detect(&env_named("Hyprland")), RoleChoice::Client);
        match (host, client) {
            (
                Decision::Install { driver: a, .. },
                Decision::Install { driver: b, role, .. },
            ) => {
                assert_eq!(a, b);
                assert_eq!(a, "hyprland");
                assert_eq!(role, RoleChoice::Client);
            }
            other => panic!("expected two installs, got {other:?}"),
        }
    }

    #[test]
    fn kde_gnome_and_cosmic_do_not_get_the_hyprland_driver() {
        for name in ["KDE", "plasma", "GNOME", "ubuntu:GNOME", "COSMIC"] {
            let decision = decide(detect(&env_named(name)), RoleChoice::Host);
            match decision {
                Decision::Refuse { reason, .. } => {
                    assert!(
                        reason.contains("not installed") || reason.contains("was not installed"),
                        "{name}: {reason}"
                    );
                    assert!(!reason.to_ascii_lowercase().contains("installed the hyprland driver"));
                }
                Decision::Install { driver, .. } => {
                    assert_ne!(driver, "hyprland", "{name} must not get the Hyprland driver")
                }
            }
        }
    }

    #[test]
    fn empty_env_does_not_assume_hyprland() {
        let decision = decide(detect(&DesktopEnv::default()), RoleChoice::Client);
        match decision {
            Decision::Refuse { detected, reason } => {
                assert_eq!(detected, Detected::Unknown);
                assert!(reason.contains("Not assuming Hyprland"));
            }
            Decision::Install { .. } => panic!("empty env must not install"),
        }
    }

    #[test]
    fn two_desktop_names_are_not_a_guess() {
        let detected = detect(&env_named("Hyprland:KDE"));
        assert!(matches!(detected, Detected::Ambiguous(_)));
        assert!(matches!(
            decide(detected, RoleChoice::Host),
            Decision::Refuse { .. }
        ));
    }

    #[test]
    fn signature_is_used_only_when_the_name_is_missing() {
        let mut env = DesktopEnv::default();
        env.hyprland_instance_signature = Some("sig".into());
        assert_eq!(detect(&env), Detected::One(Desktop::Hyprland));

        env.xdg_current_desktop = Some("KDE".into());
        assert_eq!(detect(&env), Detected::One(Desktop::KdePlasma));
    }

    #[test]
    fn install_copies_binaries_and_does_not_listen() {
        let root = std::env::temp_dir().join(format!(
            "aetherflow-install-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("from");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("aetherflow"), b"cli").unwrap();
        fs::write(from.join("aetherflow-gui"), b"gui").unwrap();
        let layout = InstallLayout {
            bin_dir: root.join("bin"),
            applications_dir: root.join("applications"),
            record_path: root.join("config").join("install.toml"),
            gui_config_path: root.join("data").join("gui.toml"),
            icons_dir: root.join("icons"),
        };
        install_hyprland(&from, &layout, RoleChoice::Host).unwrap();
        // Installing again over the same files (a running copy) works.
        install_hyprland(&from, &layout, RoleChoice::Host).unwrap();
        assert!(!layout.bin_dir.join("aetherflow.new").exists());
        let record = fs::read_to_string(&layout.record_path).unwrap();
        assert!(record.contains("driver = \"hyprland\""));
        assert!(record.contains("role = \"host\""));
        assert!(layout.bin_dir.join("aetherflow").is_file());
        assert!(layout.applications_dir.join("aetherflow-gui.desktop").is_file());
        assert!(layout.icons_dir.join("scalable/apps/aetherflow.svg").is_file());
        assert!(layout.icons_dir.join("48x48/apps/aetherflow.png").is_file());
        assert!(!root.join("24801").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kde_gets_uinput_as_client_and_as_host() {
        for role in [RoleChoice::Client, RoleChoice::Host] {
            assert_eq!(
                decide(detect(&env_named("KDE")), role),
                Decision::Install {
                    desktop: Desktop::KdePlasma,
                    driver: "kde-uinput",
                    role,
                }
            );
        }
        let decision = decide(detect(&env_named("COSMIC")), RoleChoice::Client);
        assert!(
            matches!(decision, Decision::Refuse { .. }),
            "COSMIC client must not install"
        );
    }

    #[test]
    fn gnome_gets_the_portal_driver_as_client_and_as_host() {
        for name in ["GNOME", "ubuntu:GNOME"] {
            for role in [RoleChoice::Client, RoleChoice::Host] {
                assert_eq!(
                    decide(detect(&env_named(name)), role),
                    Decision::Install {
                        desktop: Desktop::Gnome,
                        driver: "gnome-portal",
                        role,
                    }
                );
            }
        }
    }

    #[test]
    fn a_uinput_desktop_that_cannot_open_it_is_told_the_rule() {
        let hint = uinput_hint(Desktop::Gnome, RoleChoice::Client, false).unwrap();
        assert!(hint.contains("TAG+=\"uaccess\""));
        assert!(hint.contains("/etc/udev/rules.d/70-aetherflow-uinput.rules"));
        assert!(hint.contains("udevadm trigger"));
        assert!(uinput_hint(Desktop::KdePlasma, RoleChoice::Host, false).is_some());
    }

    #[test]
    fn no_uinput_hint_when_it_opens_or_is_not_used() {
        assert!(uinput_hint(Desktop::Gnome, RoleChoice::Client, true).is_none());
        // A GNOME host captures through the portal and injects nothing.
        assert!(uinput_hint(Desktop::Gnome, RoleChoice::Host, false).is_none());
        assert!(uinput_hint(Desktop::Hyprland, RoleChoice::Client, false).is_none());
    }

    #[test]
    fn kde_install_records_uinput_and_does_not_listen() {
        let root = std::env::temp_dir().join(format!(
            "aetherflow-install-kde-{}"
            , std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("from");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("aetherflow"), b"cli").unwrap();
        fs::write(from.join("aetherflow-gui"), b"gui").unwrap();
        let layout = InstallLayout {
            bin_dir: root.join("bin"),
            applications_dir: root.join("applications"),
            record_path: root.join("config").join("install.toml"),
            gui_config_path: root.join("data").join("gui.toml"),
            icons_dir: root.join("icons"),
        };
        install_kde(&from, &layout, RoleChoice::Client).unwrap();
        let record = fs::read_to_string(&layout.record_path).unwrap();
        assert!(record.contains("desktop = \"kde-plasma\""));
        assert!(record.contains("driver = \"kde-uinput\""));
        assert!(record.contains("role = \"client\""));
        assert!(!record.contains("hyprland"));
        assert!(layout.bin_dir.join("aetherflow").is_file());
        assert!(!root.join("24801").exists());
        install_kde(&from, &layout, RoleChoice::Host).unwrap();
        let record = fs::read_to_string(&layout.record_path).unwrap();
        assert!(record.contains("role = \"host\""));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hostname_is_cut_at_the_first_dot() {
        assert_eq!(short_hostname("desk.lan\n").as_deref(), Some("desk"));
        assert_eq!(short_hostname("desk\n").as_deref(), Some("desk"));
        assert_eq!(short_hostname("  \n"), None);
    }

    #[test]
    fn screen_name_is_set_when_missing_or_default_and_kept_when_chosen() {
        let root = std::env::temp_dir().join(format!(
            "aetherflow-install-name-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let path = root.join("gui.toml");

        assert_eq!(
            set_screen_name(&path, "desk").unwrap(),
            ScreenName::Set("desk".into())
        );
        assert!(fs::read_to_string(&path).unwrap().contains("screen_name = \"desk\""));

        fs::write(&path, "screen_name = \"this-machine\"\nedge = \"left\"\n").unwrap();
        assert_eq!(
            set_screen_name(&path, "desk").unwrap(),
            ScreenName::Set("desk".into())
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("screen_name = \"desk\""));
        assert!(text.contains("edge = \"left\""));

        fs::write(&path, "screen_name = \"Linux\"\n").unwrap();
        assert_eq!(
            set_screen_name(&path, "desk").unwrap(),
            ScreenName::Kept("Linux".into())
        );
        assert!(fs::read_to_string(&path).unwrap().contains("\"Linux\""));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn host_with_ufw_is_told_the_command() {
        let hint = firewall_hint(RoleChoice::Host, &[Firewall::Ufw], 24801).unwrap();
        assert!(hint.contains("sudo ufw allow from <client-ip> to any port 24801 proto tcp"));
    }

    #[test]
    fn host_with_firewalld_is_told_the_command() {
        let hint = firewall_hint(RoleChoice::Host, &[Firewall::Firewalld], 24801).unwrap();
        assert!(hint.contains("firewall-cmd"));
        assert!(hint.contains("port=24801"));
    }

    #[test]
    fn client_or_no_firewall_gets_no_hint() {
        assert!(firewall_hint(RoleChoice::Client, &[Firewall::Ufw], 24801).is_none());
        assert!(firewall_hint(RoleChoice::Host, &[], 24801).is_none());
    }
}
