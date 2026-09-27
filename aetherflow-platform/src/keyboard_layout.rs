//! Host keyboard layout, as an XKB name the client can compile.
//!
//! The machine with the keyboard reports the layout. The controlled
//! machine uploads that keymap. Number lock is a separate switch: it is
//! not read from the host. A name this module cannot map is a failed
//! read, not a guess.

/// XKB layout from an Apple keyboard name or input-source id.
/// `Some("us")`, `Some("gb")`, or `Some("us:dvorak")`. `None` if unknown.
pub fn xkb_from_apple_name(name: &str) -> Option<String> {
    let mut id = name.trim().to_ascii_lowercase();
    if let Some(rest) = id.strip_prefix("com.apple.keylayout.") {
        id = rest.to_string();
    }
    let id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let wire = match id.as_str() {
        "us" | "abc" | "usinternational" | "usinternationalpc" => "us",
        "british" | "uk" => "gb",
        "german" => "de",
        "french" => "fr",
        "spanish" | "spanishiso" => "es",
        "italian" => "it",
        "portuguese" => "pt",
        "canadian" | "canadianenglish" => "ca",
        "swiss" | "swissgerman" => "ch",
        "swissfrench" => "ch:fr",
        "dvorak" => "us:dvorak",
        "colemak" => "us:colemak",
        "russian" => "ru",
        "japanese" => "jp",
        "dutch" => "nl",
        "swedish" => "se",
        "norwegian" => "no",
        "danish" => "dk",
        "finnish" => "fi",
        "polish" => "pl",
        _ => return None,
    };
    Some(wire.to_string())
}

/// `KeyboardLayout Name` from `defaults read ... AppleSelectedInputSources`.
/// Uses the dict whose kind is a keyboard layout, not an input method.
pub fn apple_layout_name_from_defaults(text: &str) -> Option<String> {
    for chunk in text.split("},") {
        if !chunk.contains("Keyboard Layout") {
            continue;
        }
        return quoted_value(chunk, "KeyboardLayout Name");
    }
    None
}

fn quoted_value(chunk: &str, key: &str) -> Option<String> {
    let at = chunk.find(key)?;
    let after = &chunk[at + key.len()..];
    let eq = after.find('=')?;
    let rest = after[eq + 1..].trim_start().strip_prefix('"')?;
    let close = rest.find('"')?;
    let name = rest[..close].trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// First layout from `hyprctl getoption input:kb_layout`.
pub fn parse_hyprctl_kb_layout(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("str:") else {
            continue;
        };
        return first_layout_token(rest);
    }
    None
}

/// First layout from KDE Plasma's per-user list
/// (`kreadconfig6 --file kxkbrc --group Layout --key LayoutList`, e.g.
/// `de,us`).
pub fn parse_kxkb_layout_list(text: &str) -> Option<String> {
    first_layout_token(text)
}

/// `X11 Layout` or `VC Keymap` from `localectl status`.
pub fn parse_localectl_layout(text: &str) -> Option<String> {
    for key in ["X11 Layout:", "VC Keymap:"] {
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix(key) {
                if let Some(layout) = first_layout_token(rest) {
                    return Some(layout);
                }
            }
        }
    }
    None
}

fn first_layout_token(text: &str) -> Option<String> {
    let token = text
        .trim()
        .split([',', ' '])
        .next()
        .unwrap_or("")
        .trim();
    sanitize_xkb(token)
}

/// Layout string safe to compile and to put on the wire.
/// `us`, `gb`, `us:dvorak`. Anything else is refused.
pub fn sanitize_xkb(layout: &str) -> Option<String> {
    let layout = layout.trim();
    if layout.is_empty() || layout.len() > 32 {
        return None;
    }
    if layout.chars().all(|c| {
        c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == ':'
    }) {
        Some(layout.to_string())
    } else {
        None
    }
}

/// Split `us:dvorak` into `("us", "dvorak")`. A bare `us` has an empty variant.
pub fn split_owned(layout: &str) -> Option<(String, String)> {
    let layout = sanitize_xkb(layout)?;
    if let Some((base, variant)) = layout.split_once(':') {
        if base.is_empty() || variant.is_empty() || variant.contains(':') {
            return None;
        }
        Some((base.to_string(), variant.to_string()))
    } else {
        Some((layout, String::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPLE_US: &str = r#"
(
        {
        InputSourceKind = "Keyboard Layout";
        "KeyboardLayout ID" = 0;
        "KeyboardLayout Name" = "U.S.";
    },
        {
        "Bundle ID" = "com.apple.PressAndHold";
        InputSourceKind = "Non Keyboard Input Method";
    }
)
"#;

    #[test]
    fn apple_us_plist_maps_to_xkb_us() {
        let name = apple_layout_name_from_defaults(APPLE_US).unwrap();
        assert_eq!(name, "U.S.");
        assert_eq!(xkb_from_apple_name(&name).as_deref(), Some("us"));
    }

    #[test]
    fn apple_names_map_without_guessing() {
        assert_eq!(xkb_from_apple_name("British").as_deref(), Some("gb"));
        assert_eq!(
            xkb_from_apple_name("com.apple.keylayout.German").as_deref(),
            Some("de")
        );
        assert_eq!(xkb_from_apple_name("Dvorak").as_deref(), Some("us:dvorak"));
        assert_eq!(xkb_from_apple_name("Klingon"), None);
    }

    #[test]
    fn ignores_an_input_method_dict() {
        let text = r#"
        {
        "Bundle ID" = "com.apple.PressAndHold";
        InputSourceKind = "Non Keyboard Input Method";
        "KeyboardLayout Name" = "Ignore";
    },
"#;
        assert_eq!(apple_layout_name_from_defaults(text), None);
    }

    #[test]
    fn hyprctl_and_localectl_take_the_first_layout() {
        assert_eq!(
            parse_hyprctl_kb_layout("str: us,de\nset: true\n").as_deref(),
            Some("us")
        );
        assert_eq!(
            parse_localectl_layout("X11 Layout: gb\nVC Keymap: us\n").as_deref(),
            Some("gb")
        );
        assert_eq!(parse_kxkb_layout_list("de,us\n").as_deref(), Some("de"));
        assert_eq!(parse_kxkb_layout_list("\n"), None);
    }

    #[test]
    fn refuses_a_layout_that_is_not_a_name() {
        assert_eq!(sanitize_xkb("us;rm"), None);
        assert_eq!(sanitize_xkb(""), None);
        assert_eq!(split_owned("us:dvorak"), Some(("us".into(), "dvorak".into())));
        assert_eq!(split_owned("us:"), None);
    }
}
