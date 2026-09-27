//! Panel settings. Missing file means defaults. A file that exists but
//! does not parse is an error — do not silently reset it.

use crate::{LinkMode, MachineRole};
use anyhow::{Context, Result};
use aetherflow_platform::Edge;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    /// Number pad. Missing file, and a file that omits the field, mean on.
    #[serde(default = "default_numpad")]
    pub numpad: bool,
    /// XKB layout used only when the host does not report one. Empty means us.
    #[serde(default)]
    pub keyboard_layout: String,
}

fn default_true() -> bool {
    true
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self {
            screen_name: "this-machine".into(),
            mode: LinkMode::Listen,
            listen_addr: "0.0.0.0:24801".into(),
            connect_host: String::new(),
            connect_port: 24801,
            peer_name: String::new(),
            role: MachineRole::Client,
            edge: "right".into(),
            clipboard: true,
            flatten_mac_accel: true,
            numpad: true,
            keyboard_layout: String::new(),
        }
    }
}

fn default_numpad() -> bool {
    true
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
    toml::from_str(&text).with_context(|| format!("{} exists but did not parse", file.display()))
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
        assert!(load(&dir).unwrap().flatten_mac_accel);
        let _ = std::fs::remove_dir_all(&dir);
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
