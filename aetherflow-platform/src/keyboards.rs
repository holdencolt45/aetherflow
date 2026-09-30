//! Keyboard profiles: which behaviour applies to the keyboard on the host.
//!
//! The operating system does not say which keyboard produced a key, so one
//! profile applies to the whole machine. It is either picked by name in
//! Settings or found automatically from the keyboards that are connected.
//! The profiles themselves are data, in `profiles/keyboards.toml`.

use serde::Deserialize;
use std::sync::OnceLock;

/// Setting value: pick from the connected keyboards.
pub const AUTO: &str = "auto";
/// Setting value and profile id: standard behaviour for any keyboard.
pub const GENERIC: &str = "generic";

/// A keyboard that is attached to this machine, as the OS reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub vendor: u16,
    pub product: u16,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub vendor: u16,
    #[serde(default)]
    pub products: Vec<u16>,
    #[serde(default)]
    pub name_contains: Vec<String>,
    /// Media keys (wire values) this keyboard leaves on the host.
    #[serde(default)]
    pub skip_media: Vec<u32>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    keyboard: Vec<Profile>,
}

impl Profile {
    fn generic() -> Self {
        Profile {
            id: GENERIC.into(),
            name: "Generic".into(),
            vendor: 0,
            products: Vec::new(),
            name_contains: Vec::new(),
            skip_media: Vec::new(),
            notes: "Standard behaviour for any keyboard.".into(),
        }
    }

    /// Whether a connected keyboard is this profile's keyboard. The generic
    /// profile (vendor 0) never matches on its own.
    pub fn matches(&self, kb: &Detected) -> bool {
        if self.vendor == 0 || self.vendor != kb.vendor {
            return false;
        }
        let name = kb.name.to_lowercase();
        self.products.contains(&kb.product)
            || self.name_contains.iter().any(|f| !f.is_empty() && name.contains(&f.to_lowercase()))
    }

    /// Whether the host forwards this media key (a wire value).
    pub fn forwards(&self, wire: u32) -> bool {
        !self.skip_media.contains(&wire)
    }
}

/// Parse a profile file. Errors name the problem, so a bad edit is caught by
/// the tests rather than at run time.
pub fn parse(text: &str) -> Result<Vec<Profile>, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut seen = std::collections::HashSet::new();
    for p in &file.keyboard {
        if p.id.is_empty() || p.id == GENERIC || p.id == AUTO {
            return Err(format!("profile id {:?} is reserved or empty", p.id));
        }
        if !seen.insert(p.id.clone()) {
            return Err(format!("duplicate profile id {:?}", p.id));
        }
        if p.vendor == 0 {
            return Err(format!("profile {:?} needs a vendor", p.id));
        }
    }
    Ok(file.keyboard)
}

/// Generic first, then every shipped keyboard profile.
pub fn profiles() -> &'static [Profile] {
    static ALL: OnceLock<Vec<Profile>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = vec![Profile::generic()];
        // The shipped file is checked by a test, so this only fails if that
        // test was skipped; fall back to generic rather than refuse to run.
        match parse(include_str!("../profiles/keyboards.toml")) {
            Ok(list) => all.extend(list),
            Err(e) => tracing::warn!("keyboard profiles did not load: {e}"),
        }
        all
    })
}

pub fn find(id: &str) -> Option<&'static Profile> {
    profiles().iter().find(|p| p.id == id)
}

/// The profile a setting (`auto`, `generic` or a profile id) means with these
/// keyboards connected. An unknown id falls back to generic.
pub fn resolve(setting: &str, connected: &[Detected]) -> &'static Profile {
    let generic = &profiles()[0];
    match setting.trim() {
        "" | AUTO => profiles()
            .iter()
            .find(|p| connected.iter().any(|kb| p.matches(kb)))
            .unwrap_or(generic),
        id => find(id).unwrap_or(generic),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mx() -> Detected {
        Detected { vendor: 0x046d, product: 0xb37c, name: "MX KEYS S MAC".into() }
    }

    #[test]
    fn shipped_profiles_parse() {
        let list = parse(include_str!("../profiles/keyboards.toml")).unwrap();
        assert!(!list.is_empty());
    }

    #[test]
    fn auto_finds_a_known_keyboard() {
        assert_eq!(resolve(AUTO, &[mx()]).id, "logitech-mx-keys-s-mac");
        assert_eq!(resolve("", &[mx()]).id, "logitech-mx-keys-s-mac");
    }

    #[test]
    fn auto_matches_by_name_when_the_product_id_differs() {
        let kb = Detected { vendor: 0x046d, product: 0x1234, name: "MX Keys S Mac".into() };
        assert_eq!(resolve(AUTO, &[kb]).id, "logitech-mx-keys-s-mac");
    }

    #[test]
    fn auto_ignores_other_vendors_and_falls_back_to_generic() {
        let other = Detected { vendor: 0x05ac, product: 0xb37c, name: "MX KEYS S MAC".into() };
        assert_eq!(resolve(AUTO, &[other]).id, GENERIC);
        assert_eq!(resolve(AUTO, &[]).id, GENERIC);
    }

    #[test]
    fn auto_picks_the_known_keyboard_among_several() {
        let builtin = Detected { vendor: 0x05ac, product: 0x0342, name: "Apple Internal Keyboard".into() };
        assert_eq!(resolve(AUTO, &[builtin, mx()]).id, "logitech-mx-keys-s-mac");
    }

    #[test]
    fn a_named_choice_wins_over_detection() {
        assert_eq!(resolve(GENERIC, &[mx()]).id, GENERIC);
        assert_eq!(resolve("logitech-mx-keys-s-mac", &[]).id, "logitech-mx-keys-s-mac");
    }

    #[test]
    fn an_unknown_id_is_generic() {
        assert_eq!(resolve("no-such-keyboard", &[mx()]).id, GENERIC);
    }

    #[test]
    fn skip_media_keeps_a_key_on_the_host() {
        let mut p = Profile::generic();
        assert!(p.forwards(crate::consumer::MUTE));
        p.skip_media.push(crate::consumer::MUTE);
        assert!(!p.forwards(crate::consumer::MUTE));
        assert!(p.forwards(crate::consumer::VOLUME_UP));
    }

    #[test]
    fn bad_files_are_rejected() {
        assert!(parse("[[keyboard]]\nid = \"generic\"\nname = \"x\"\nvendor = 1\n").is_err());
        assert!(parse("[[keyboard]]\nid = \"a\"\nname = \"x\"\n").is_err());
        let dup = "[[keyboard]]\nid=\"a\"\nname=\"x\"\nvendor=1\n[[keyboard]]\nid=\"a\"\nname=\"y\"\nvendor=2\n";
        assert!(parse(dup).is_err());
    }
}
