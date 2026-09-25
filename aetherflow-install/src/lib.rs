//! First slice of the installer.
//!
//! Detect the desktop. Install the Hyprland driver only on Hyprland.
//! On KDE Plasma, install the uinput client driver only when the user
//! said this computer is the client. KDE cannot be the host. On GNOME
//! and COSMIC, stop. Do not install the Hyprland driver and hope.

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

/// Pick the driver for this desktop. On Hyprland the role is recorded
/// and does not change the driver. On KDE the role decides whether a
/// client driver can be installed. KDE cannot be the host.
pub fn decide(detected: Detected, role: RoleChoice) -> Decision {
    match detected {
        Detected::One(Desktop::Hyprland) => Decision::Install {
            desktop: Desktop::Hyprland,
            driver: "hyprland",
            role,
        },
        Detected::One(Desktop::KdePlasma) => match role {
            RoleChoice::Client => Decision::Install {
                desktop: Desktop::KdePlasma,
                driver: "kde-uinput",
                role,
            },
            RoleChoice::Host => Decision::Refuse {
                detected,
                reason: "KDE Plasma has no capture driver. It cannot be the computer with the keyboard. /dev/uinput injects only when this computer is the client. The Hyprland driver was not installed.".into(),
            },
        },
        Detected::One(Desktop::Gnome) => Decision::Refuse {
            detected,
            reason: "GNOME needs the Remote Desktop and Input Capture portals. That driver is not written. The Hyprland driver was not installed.".into(),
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
}

/// Copy the Hyprland build into `layout`. Does not start a process and
/// does not open a port. The caller must already have decided Hyprland.
pub fn install_hyprland(
    from: &Path,
    layout: &InstallLayout,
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
    let record = format!(
        "desktop = \"hyprland\"\ndriver = \"hyprland\"\nrole = \"{}\"\n",
        role_name(role)
    );
    fs::write(&layout.record_path, record)?;
    Ok(())
}

/// Copy the same release binaries, and record that this machine injects
/// with uinput. Does not start a process and does not open a port.
/// The caller must already have decided a KDE client.
pub fn install_kde_client(
    from: &Path,
    layout: &InstallLayout,
    role: RoleChoice,
) -> Result<()> {
    if role != RoleChoice::Client {
        bail!("KDE Plasma cannot be the host");
    }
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
    let record = "desktop = \"kde-plasma\"\ndriver = \"kde-uinput\"\nrole = \"client\"\n";
    fs::write(&layout.record_path, record)?;
    Ok(())
}

fn copy_exe(from: &Path, to: &Path) -> Result<()> {
    fs::copy(from, to).with_context(|| format!("copy {} to {}", from.display(), to.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(to)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(to, perms)?;
    }
    Ok(())
}

const DESKTOP_FILE: &str = include_str!("../../packaging/linux/aetherflow-gui.desktop");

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
                Decision::Install { .. } => panic!("{name} must not install"),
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
        };
        install_hyprland(&from, &layout, RoleChoice::Host).unwrap();
        let record = fs::read_to_string(&layout.record_path).unwrap();
        assert!(record.contains("driver = \"hyprland\""));
        assert!(record.contains("role = \"host\""));
        assert!(layout.bin_dir.join("aetherflow").is_file());
        assert!(layout.applications_dir.join("aetherflow-gui.desktop").is_file());
        assert!(!root.join("24801").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn kde_client_gets_uinput_and_kde_host_does_not() {
        let client = decide(detect(&env_named("KDE")), RoleChoice::Client);
        assert_eq!(
            client,
            Decision::Install {
                desktop: Desktop::KdePlasma,
                driver: "kde-uinput",
                role: RoleChoice::Client,
            }
        );
        let host = decide(detect(&env_named("KDE")), RoleChoice::Host);
        match host {
            Decision::Refuse { reason, .. } => {
                assert!(reason.contains("cannot be the computer with the keyboard"));
                assert!(reason.contains("was not installed"));
            }
            Decision::Install { .. } => panic!("KDE must not be installed as host"),
        }
        for name in ["GNOME", "COSMIC"] {
            let decision = decide(detect(&env_named(name)), RoleChoice::Client);
            assert!(
                matches!(decision, Decision::Refuse { .. }),
                "{name} client must not install"
            );
        }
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
        };
        install_kde_client(&from, &layout, RoleChoice::Client).unwrap();
        let record = fs::read_to_string(&layout.record_path).unwrap();
        assert!(record.contains("driver = \"kde-uinput\""));
        assert!(record.contains("role = \"client\""));
        assert!(!record.contains("hyprland"));
        assert!(layout.bin_dir.join("aetherflow").is_file());
        assert!(!root.join("24801").exists());
        assert!(install_kde_client(&from, &layout, RoleChoice::Host).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
