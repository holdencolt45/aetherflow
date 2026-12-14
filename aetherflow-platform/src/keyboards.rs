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

/// G-keys are sent as F13 onward; eight fit before the table runs out.
pub const G_KEY_LIMIT: u32 = 8;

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
    /// The host reads this keyboard's own device nodes (Linux only) instead
    /// of relying on what the desktop hands an application. That is how its
    /// media keys get past desktop shortcuts, and how keys the desktop never
    /// sees, such as G-keys, reach the client.
    #[serde(default)]
    pub direct: bool,
    /// USB interface that carries this keyboard's media keys when `direct`.
    #[serde(default = "default_media_interface")]
    pub media_interface: u8,
    /// Number of programmable G-keys, switched on over HID++ when `direct`.
    /// G1 is sent as F13, G2 as F14, and so on.
    #[serde(default)]
    pub gkeys: u8,
    #[serde(default)]
    pub notes: String,
}

fn default_media_interface() -> u8 {
    1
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
            direct: false,
            media_interface: default_media_interface(),
            gkeys: 0,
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
        if p.gkeys as u32 > G_KEY_LIMIT {
            return Err(format!("profile {:?} has more G-keys than F13 to F20 can carry", p.id));
        }
        if p.gkeys > 0 && !p.direct {
            return Err(format!("profile {:?} has G-keys but is not direct", p.id));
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
    fn the_g815_is_found_by_auto_and_reads_its_own_device() {
        let kb = Detected {
            vendor: 0x046d,
            product: 0xc33f,
            name: "Logitech G815 RGB MECHANICAL GAMING KEYBOARD".into(),
        };
        let p = resolve(AUTO, &[kb]);
        assert_eq!(p.id, "logitech-g815");
        assert!(p.direct);
        // The G-keys and the lighting are left to the keyboard.
        assert_eq!(p.gkeys, 0);
        assert_eq!(p.media_interface, 1);
    }

    #[test]
    fn direct_reading_is_off_unless_a_profile_asks() {
        assert!(!profiles()[0].direct);
        assert!(!find("logitech-mx-keys-s-mac").unwrap().direct);
    }

    #[test]
    fn g_keys_need_direct_reading() {
        let text = "[[keyboard]]\nid=\"a\"\nname=\"x\"\nvendor=1\ngkeys=3\n";
        assert!(parse(text).is_err());
        let ok = "[[keyboard]]\nid=\"a\"\nname=\"x\"\nvendor=1\ngkeys=3\ndirect=true\n";
        assert_eq!(parse(ok).unwrap()[0].gkeys, 3);
        let many = "[[keyboard]]\nid=\"a\"\nname=\"x\"\nvendor=1\ngkeys=9\ndirect=true\n";
        assert!(parse(many).is_err());
    }

    #[test]
    fn bad_files_are_rejected() {
        assert!(parse("[[keyboard]]\nid = \"generic\"\nname = \"x\"\nvendor = 1\n").is_err());
        assert!(parse("[[keyboard]]\nid = \"a\"\nname = \"x\"\n").is_err());
        let dup = "[[keyboard]]\nid=\"a\"\nname=\"x\"\nvendor=1\n[[keyboard]]\nid=\"a\"\nname=\"y\"\nvendor=2\n";
        assert!(parse(dup).is_err());
    }
}
