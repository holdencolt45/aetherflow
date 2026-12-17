//! Panel settings. Missing file means defaults. A file that exists but
//! does not parse is an error — do not silently reset it.

use crate::{LinkMode, MachineRole};
use anyhow::{Context, Result};
use aetherflow_platform::Edge;
use std::path::Path;

/// Fields missing from the file take their defaults, so the installer can
/// write a file that holds only `screen_name`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GuiConfig {
    pub screen_name: String,
    pub mode: LinkMode,
    pub listen_addr: String,
    pub connect_host: String,
    pub connect_port: u16,
    pub peer_name: String,
    pub role: MachineRole,
    pub edge: String,
    pub clipboard: bool,
    /// Compensate Mac pointer acceleration when a Mac is the host. Missing
    /// from files written before this option existed, so default to on.
    #[serde(default = "default_true")]
    pub flatten_mac_accel: bool,
    /// How far a Mac client's pointer moves for one pixel of host motion.
    /// 1.0 is the same speed as the host. The old edge-length ratio made a
    /// 1080p Mac half speed against a 4K host. Linux and Windows clients
    /// still use that ratio. Missing from older files.
    #[serde(default = "default_scale")]
    pub pointer_scale: f64,
    /// Multiplies scroll pixels on a Mac client after the direction is
    /// corrected. 1.0 keeps the host's distance. Missing from older files.
    #[serde(default = "default_scale")]
    pub scroll_scale: f64,
    /// Flip the corrected scroll direction on a Mac client. Off when the
    /// file omits it.
    #[serde(default)]
    pub invert_scroll: bool,
    /// On a Mac client, swap Ctrl and Command. Off, Super/Win/Meta is
    /// Command and Ctrl stays Control. On, Ctrl is injected as Command and
    /// Super/Win is injected as Control. Missing from older files.
    #[serde(default)]
    pub ctrl_as_cmd: bool,
    /// Number pad. Missing file, and a file that omits the field, mean on.
    #[serde(default = "default_numpad")]
    pub numpad: bool,
    /// XKB layout used only when the host does not report one. Empty means us.
    #[serde(default)]
    pub keyboard_layout: String,
    /// Which keyboard profile the host uses: `auto`, `generic`, or a profile
    /// id from `aetherflow_platform::keyboards`. Files written before this
    /// option existed mean `auto`.
    #[serde(default = "default_keyboard_profile")]
    pub keyboard_profile: String,
    /// The window has asked whether to run as a background service.
    #[serde(default)]
    pub service_prompted: bool,
    /// The background service is restarted by launchd/systemd if it exits
    /// with an error.
    #[serde(default = "default_true")]
    pub restart_on_failure: bool,
}

fn default_true() -> bool {
    true
}

fn default_scale() -> f64 {
    1.0
}

/// A scale a hand can aim with. Not finite, or not positive, becomes 1.0.
/// Anything else is clamped into 0.05..=20.
fn sane_scale(value: f64) -> f64 {
    const MIN: f64 = 0.05;
    const MAX: f64 = 20.0;
    if !value.is_finite() || value <= 0.0 {
        1.0
    } else {
        value.clamp(MIN, MAX)
    }
}

/// This machine's hostname, cut at the first dot (`Studio.local` is
/// `Studio`). `this-machine` when the OS gives no name.
pub fn default_screen_name() -> String {
    let raw = gethostname::gethostname();
    let name = raw.to_string_lossy();
    let name = name.trim().split('.').next().unwrap_or("").trim();
    if name.is_empty() {
        "this-machine".into()
    } else {
        name.into()
    }
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self {
            screen_name: default_screen_name(),
            mode: LinkMode::Listen,
            listen_addr: "0.0.0.0:24801".into(),
            connect_host: String::new(),
            connect_port: 24801,
            peer_name: String::new(),
            role: MachineRole::Client,
            edge: "right".into(),
            clipboard: true,
            flatten_mac_accel: true,
            pointer_scale: default_scale(),
            scroll_scale: default_scale(),
            invert_scroll: false,
            ctrl_as_cmd: false,
            numpad: true,
            keyboard_layout: String::new(),
            keyboard_profile: default_keyboard_profile(),
            service_prompted: false,
            restart_on_failure: true,
        }
    }
}

fn default_numpad() -> bool {
    true
}

fn default_keyboard_profile() -> String {
    aetherflow_platform::keyboards::AUTO.into()
}

impl GuiConfig {
    pub fn edge(&self) -> Result<Edge> {
        match self.edge.as_str() {
            "right" => Ok(Edge::Right),
            "left" => Ok(Edge::Left),
            "top" => Ok(Edge::Top),
            "bottom" => Ok(Edge::Bottom),
            other => anyhow::bail!("edge must be right, left, top, or bottom (got {other})"),
        }
    }
}

impl GuiConfig {
    /// What a session run from these settings needs.
    pub fn session_config(&self) -> Result<crate::SessionConfig> {
        Ok(crate::SessionConfig {
            screen_name: self.screen_name.clone(),
            mode: self.mode,
            listen_addr: self.listen_addr.clone(),
            connect_host: self.connect_host.clone(),
            connect_port: self.connect_port,
            peer_name: self.peer_name.clone(),
            role: self.role,
            edge: self.edge()?,
            clipboard: self.clipboard,
            flatten_mac_accel: self.flatten_mac_accel,
            pointer_scale: sane_scale(self.pointer_scale),
            scroll_scale: sane_scale(self.scroll_scale),
            invert_scroll: self.invert_scroll,
            ctrl_as_cmd: self.ctrl_as_cmd,
            sync_dir: None,
            numpad: self.numpad,
            keyboard_profile: self.keyboard_profile.clone(),
        })
    }
}

pub fn path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("gui.toml")
}

pub fn load(data_dir: &Path) -> Result<GuiConfig> {
    let file = path(data_dir);
    if !file.exists() {
        return Ok(GuiConfig::default());
    }
    let text = std::fs::read_to_string(&file)
        .with_context(|| format!("could not read {}", file.display()))?;
    let mut cfg: GuiConfig = toml::from_str(&text)
        .with_context(|| format!("{} exists but did not parse", file.display()))?;
    cfg.pointer_scale = sane_scale(cfg.pointer_scale);
    cfg.scroll_scale = sane_scale(cfg.scroll_scale);
    Ok(cfg)
}

pub fn save(data_dir: &Path, cfg: &GuiConfig) -> Result<()> {
    cfg.edge()?;
    if let Some(parent) = path(data_dir).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(cfg).context("could not serialize gui.toml")?;
    std::fs::write(path(data_dir), text).context("could not write gui.toml")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_config_without_flatten_option_still_loads() {
        let dir = std::env::temp_dir().join(format!("aetherflow-cfg-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = r#"
screen_name = "x"
mode = "Listen"
listen_addr = "0.0.0.0:24801"
connect_host = ""
connect_port = 24801
peer_name = ""
role = "Client"
edge = "right"
clipboard = true
"#;
        std::fs::write(path(&dir), old).unwrap();
        let cfg = load(&dir).unwrap();
        assert!(cfg.flatten_mac_accel);
        assert_eq!(cfg.pointer_scale, 1.0);
        assert_eq!(cfg.scroll_scale, 1.0);
        assert!(!cfg.invert_scroll);
        assert!(!cfg.ctrl_as_cmd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pointer_scale_defaults_parses_and_clamps() {
        let missing: GuiConfig = toml::from_str("screen_name = \"desk\"\n").unwrap();
        assert_eq!(missing.pointer_scale, 1.0);
        let set: GuiConfig = toml::from_str("pointer_scale = 1.5\n").unwrap();
        assert_eq!(set.pointer_scale, 1.5);
        assert_eq!(sane_scale(0.0), 1.0);
        assert_eq!(sane_scale(-2.0), 1.0);
        assert_eq!(sane_scale(f64::NAN), 1.0);
        assert_eq!(sane_scale(f64::INFINITY), 1.0);
        assert_eq!(sane_scale(100.0), 20.0);
        assert_eq!(sane_scale(0.01), 0.05);
        let mut cfg = GuiConfig::default();
        cfg.pointer_scale = 1000.0;
        assert_eq!(cfg.session_config().unwrap().pointer_scale, 20.0);
    }

    #[test]
    fn scroll_settings_default_parse_and_clamp() {
        let missing: GuiConfig = toml::from_str("screen_name = \"desk\"\n").unwrap();
        assert_eq!(missing.scroll_scale, 1.0);
        assert!(!missing.invert_scroll);
        let set: GuiConfig = toml::from_str("scroll_scale = 0.5\ninvert_scroll = true\n").unwrap();
        assert_eq!(set.scroll_scale, 0.5);
        assert!(set.invert_scroll);
        let mut cfg = GuiConfig::default();
        cfg.scroll_scale = -4.0;
        cfg.invert_scroll = true;
        let session = cfg.session_config().unwrap();
        assert_eq!(session.scroll_scale, 1.0);
        assert!(session.invert_scroll);
    }

    #[test]
    fn ctrl_as_cmd_defaults_off_and_parses() {
        let missing: GuiConfig = toml::from_str("screen_name = \"desk\"\n").unwrap();
        assert!(!missing.ctrl_as_cmd);
        let set: GuiConfig = toml::from_str("ctrl_as_cmd = true\n").unwrap();
        assert!(set.ctrl_as_cmd);
        assert!(set.session_config().unwrap().ctrl_as_cmd);
    }

    #[test]
    fn old_config_without_keyboard_profile_means_auto() {
        let cfg: GuiConfig = toml::from_str("screen_name = \"desk\"\n").unwrap();
        assert_eq!(cfg.keyboard_profile, "auto");
    }

    #[test]
    fn file_with_only_screen_name_loads() {
        let cfg: GuiConfig = toml::from_str("screen_name = \"desk\"\n").unwrap();
        assert_eq!(cfg.screen_name, "desk");
        assert_eq!(cfg.edge, GuiConfig::default().edge);
    }

    #[test]
    fn default_screen_name_is_a_short_hostname() {
        let name = default_screen_name();
        assert!(!name.is_empty());
        assert!(!name.contains('.'));
    }

    #[test]
    fn round_trip_defaults() {
        let dir = std::env::temp_dir().join(format!("aetherflow-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = GuiConfig::default();
        save(&dir, &cfg).unwrap();
        assert_eq!(load(&dir).unwrap(), cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
