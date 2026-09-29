//! Paint the window from the Omarchy theme that is actually applied.
//!
//! The live palette is `~/.local/state/omarchy/current/theme/colors.toml`.
//! That file is rewritten when `omarchy theme set` runs. If it is missing
//! (not Omarchy, or not applied yet), leave egui on the system light/dark
//! preference.

use eframe::egui::{self, Color32, CornerRadius, Stroke};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

struct Cached {
    mtime: Option<SystemTime>,
    at: Instant,
    visuals: egui::Visuals,
    theme: egui::Theme,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
static ACCENTS: Mutex<Option<Accents>> = Mutex::new(None);
static STYLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Semantic colours the widgets do not carry themselves.
#[derive(Clone, Copy)]
pub struct Accents {
    pub accent: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub bad: Color32,
    pub muted: Color32,
}

pub fn accents(visuals: &egui::Visuals) -> Accents {
    ACCENTS.lock().unwrap().unwrap_or(Accents {
        accent: visuals.selection.stroke.color,
        ok: Color32::from_rgb(80, 180, 90),
        warn: visuals.warn_fg_color,
        bad: visuals.error_fg_color,
        muted: visuals.weak_text_color(),
    })
}

/// Readable text colour for a filled background.
pub fn on(bg: Color32) -> Color32 {
    if luminance(bg) > 380 {
        Color32::from_rgb(20, 20, 24)
    } else {
        Color32::WHITE
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn colors_path() -> PathBuf {
    home().join(".local/state/omarchy/current/theme/colors.toml")
}

fn kde_path() -> PathBuf {
    home().join(".config/kdeglobals")
}

/// The file whose mtime says the desktop theme changed.
fn source_path() -> Option<PathBuf> {
    [colors_path(), kde_path()].into_iter().find(|p| p.is_file())
}

pub fn apply(ctx: &egui::Context) {
    if !STYLED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        ctx.all_styles_mut(style);
    }
    let mtime = source_path()
        .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let mut cache = CACHE.lock().unwrap();
    let stale = match cache.as_ref() {
        None => true,
        Some(c) if mtime.is_some() => c.mtime != mtime,
        // No watchable file (macOS): poll sparingly.
        Some(c) => c.at.elapsed() > Duration::from_secs(3),
    };
    if stale {
        match load_machine() {
            Some((visuals, theme)) => {
                ctx.set_theme(theme);
                ctx.set_visuals_of(theme, visuals.clone());
                *cache = Some(Cached {
                    mtime,
                    at: Instant::now(),
                    visuals,
                    theme,
                });
            }
            None => ctx.set_theme(egui::ThemePreference::System),
        }
    } else if let Some(cached) = cache.as_ref() {
        // Keep our palette if egui's system follower would swap in stock visuals.
        ctx.set_theme(cached.theme);
        ctx.set_visuals_of(cached.theme, cached.visuals.clone());
    }
}

/// Spacing and type scale shared by every theme.
fn style(style: &mut egui::Style) {
    use egui::{FontId, TextStyle};
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.text_edit_width = 220.0;
    style.spacing.combo_width = 160.0;
    style.text_styles.insert(TextStyle::Heading, FontId::proportional(20.0));
    style.text_styles.insert(TextStyle::Body, FontId::proportional(13.0));
    style.text_styles.insert(TextStyle::Button, FontId::proportional(13.0));
    style.text_styles.insert(TextStyle::Small, FontId::proportional(11.0));
    style.text_styles.insert(TextStyle::Monospace, FontId::monospace(11.5));
}

fn load_machine() -> Option<(egui::Visuals, egui::Theme)> {
    if colors_path().is_file() {
        return load(&colors_path());
    }
    #[cfg(target_os = "macos")]
    {
        return load_macos();
    }
    #[cfg(not(target_os = "macos"))]
    load_kde()
}

fn load(path: &std::path::Path) -> Option<(egui::Visuals, egui::Theme)> {
    load_text(&std::fs::read_to_string(path).ok()?)
}

/// Plasma colour scheme (`kdeglobals`), translated to the Omarchy key names.
#[cfg(not(target_os = "macos"))]
fn load_kde() -> Option<(egui::Visuals, egui::Theme)> {
    let text = std::fs::read_to_string(kde_path()).ok()?;
    let mut ini = std::collections::HashMap::<(String, String), String>::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_string();
        } else if let Some((k, v)) = line.split_once('=') {
            ini.insert((section.clone(), k.trim().to_string()), v.trim().to_string());
        }
    }
    let hex = |sec: &str, key: &str| -> Option<String> {
        let v = ini.get(&(sec.to_string(), key.to_string()))?;
        let mut n = v.split(',').map(|p| p.trim().parse::<u8>());
        let (r, g, b) = (n.next()?.ok()?, n.next()?.ok()?, n.next()?.ok()?);
        Some(format!("#{r:02x}{g:02x}{b:02x}"))
    };
    let mut out = String::new();
    let mut put = |key: &str, value: Option<String>| {
        if let Some(v) = value {
            out.push_str(&format!("{key} = \"{v}\"\n"));
        }
    };
    let selection = hex("Colors:Selection", "BackgroundNormal");
    put("background", hex("Colors:Window", "BackgroundNormal"));
    put("foreground", hex("Colors:Window", "ForegroundNormal"));
    put("darker_background", hex("Colors:View", "BackgroundNormal"));
    put("lighter_background", hex("Colors:Button", "BackgroundNormal"));
    put("muted", hex("Colors:Window", "ForegroundInactive"));
    put("dark_foreground", hex("Colors:Window", "ForegroundInactive"));
    put("accent", hex("General", "AccentColor").or_else(|| selection.clone()));
    put("selection", selection);
    put("red", hex("Colors:Window", "ForegroundNegative"));
    put("yellow", hex("Colors:Window", "ForegroundNeutral"));
    put("green", hex("Colors:Window", "ForegroundPositive"));
    load_text(&out)
}

fn load_text(text: &str) -> Option<(egui::Visuals, egui::Theme)> {
    let mut map = std::collections::HashMap::<String, String>::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_matches('"').to_string();
        let value = quoted_or_word(value);
        if !key.is_empty() && !value.is_empty() {
            map.insert(key, value);
        }
    }
    let bg = color(map.get("background"))?;
    let fg = color(map.get("foreground")).unwrap_or(Color32::WHITE);
    let darker = color(map.get("darker_background")).unwrap_or(bg);
    let dark_bg = color(map.get("dark_background")).unwrap_or(darker);
    let lighter = color(map.get("lighter_background")).unwrap_or(bg);
    let accent = color(map.get("accent"))
        .or_else(|| color(map.get("blue")))
        .unwrap_or(fg);
    let selection = color(map.get("selection")).unwrap_or(lighter);
    let muted = color(map.get("muted")).unwrap_or(lighter);
    let weak = color(map.get("dark_foreground"))
        .or_else(|| color(map.get("light_foreground")))
        .unwrap_or(fg);
    let red = color(map.get("red")).unwrap_or(Color32::from_rgb(180, 40, 40));
    let yellow = color(map.get("yellow")).unwrap_or(red);
    let green = color(map.get("green")).unwrap_or(Color32::from_rgb(80, 180, 90));
    let dark = match map.get("mode").map(|s| s.as_str()) {
        Some("light") => false,
        Some("dark") => true,
        _ => luminance(bg) < 380,
    };
    *ACCENTS.lock().unwrap() = Some(Accents {
        accent,
        ok: green,
        warn: yellow,
        bad: red,
        muted: weak,
    });

    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.dark_mode = dark;
    visuals.override_text_color = Some(fg);
    visuals.window_fill = bg;
    visuals.panel_fill = bg;
    visuals.extreme_bg_color = darker;
    visuals.faint_bg_color = lighter;
    visuals.code_bg_color = dark_bg;
    visuals.hyperlink_color = accent;
    visuals.error_fg_color = red;
    visuals.warn_fg_color = yellow;
    visuals.window_stroke = Stroke::new(1.0_f32, muted);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.selection.bg_fill = mix(bg, accent, 0.45);
    visuals.selection.stroke = Stroke::new(1.0_f32, accent);
    let _ = selection;
    // Secondary text: clearly lighter than body text, still readable.
    visuals.weak_text_color = Some(mix(fg, bg, 0.35));

    let text = Stroke::new(1.0_f32, fg);
    let weak_stroke = Stroke::new(1.0_f32, weak);
    let muted_stroke = Stroke::new(1.0_f32, muted);
    let radius = CornerRadius::same(6);

    visuals.widgets.noninteractive.fg_stroke = weak_stroke;
    visuals.widgets.noninteractive.bg_stroke = muted_stroke;
    visuals.widgets.noninteractive.bg_fill = bg;

    visuals.widgets.inactive.fg_stroke = text;
    visuals.widgets.inactive.bg_fill = lighter;
    visuals.widgets.inactive.weak_bg_fill = lighter;
    visuals.widgets.inactive.bg_stroke = muted_stroke;

    visuals.widgets.hovered.fg_stroke = text;
    visuals.widgets.hovered.bg_fill = mix(lighter, accent, 0.35);
    visuals.widgets.hovered.weak_bg_fill = mix(lighter, accent, 0.25);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);

    // egui draws "strong" text in this colour, so it must read on the
    // window background, not only on the accent.
    visuals.widgets.active.fg_stroke = text;
    visuals.widgets.active.bg_fill = accent;
    visuals.widgets.active.weak_bg_fill = accent;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);

    visuals.widgets.open.fg_stroke = text;
    visuals.widgets.open.bg_fill = lighter;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, accent);

    for w in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        w.corner_radius = radius;
    }

    let theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    Some((visuals, theme))
}

fn quoted_or_word(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(start) = raw.find('"') {
        let rest = &raw[start + 1..];
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    raw.split_whitespace().next().unwrap_or("").to_string()
}

fn color(value: Option<&String>) -> Option<Color32> {
    let raw = value?.trim().trim_start_matches('#');
    if raw.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

fn luminance(c: Color32) -> u16 {
    u16::from(c.r()) + u16::from(c.g()) + u16::from(c.b())
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (f32::from(x) * (1.0 - t) + f32::from(y) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

#[cfg(target_os = "macos")]
fn macos_is_dark() -> bool {
    std::process::Command::new("defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).to_lowercase().contains("dark"))
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn load_macos() -> Option<(egui::Visuals, egui::Theme)> {
    let dark = macos_is_dark();
    let accent = macos_accent().unwrap_or(Color32::from_rgb(10, 132, 255));
    // System Settings: grouped rows on a slightly darker window.
    let (bg, group, well, separator, fg, secondary) = if dark {
        ("#1e1e1e", "#2c2c2e", "#161616", "#3d3d40", "#ececec", "#98989d")
    } else {
        ("#ececec", "#fbfbfb", "#e1e1e1", "#d5d5d7", "#1d1d1f", "#6e6e73")
    };
    let (red, yellow, green) = if dark {
        ("#ff453a", "#ff9f0a", "#32d74b")
    } else {
        ("#ff3b30", "#ff9500", "#28cd41")
    };
    let text = format!(
        "mode = \"{}\"\nbackground = \"{bg}\"\nforeground = \"{fg}\"\n\
         lighter_background = \"{group}\"\ndarker_background = \"{well}\"\n\
         muted = \"{separator}\"\ndark_foreground = \"{secondary}\"\n\
         red = \"{red}\"\nyellow = \"{yellow}\"\ngreen = \"{green}\"\n\
         accent = \"#{:02x}{:02x}{:02x}\"\n",
        if dark { "dark" } else { "light" },
        accent.r(),
        accent.g(),
        accent.b()
    );
    let (mut visuals, theme) = load_text(&text)?;
    // Controls are grey on grey, not accent-outlined.
    let control = if dark {
        Color32::from_rgb(0x48, 0x48, 0x4a)
    } else {
        Color32::from_rgb(0xe3, 0xe3, 0xe6)
    };
    for w in [&mut visuals.widgets.inactive, &mut visuals.widgets.open] {
        w.bg_fill = control;
        w.weak_bg_fill = control;
        w.bg_stroke = Stroke::NONE;
    }
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.bg_fill = mix(control, accent, 0.12);
    visuals.widgets.hovered.weak_bg_fill = mix(control, accent, 0.12);
    visuals.extreme_bg_color = if dark {
        Color32::from_rgb(0x1c, 0x1c, 0x1e)
    } else {
        Color32::WHITE
    };
    Some((visuals, theme))
}

/// Use San Francisco, the macOS system font, when the system has it.
pub fn install_fonts(ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    {
        let mut fonts = egui::FontDefinitions::default();
        let mut add = |name: &str, path: &str, family: egui::FontFamily| {
            if let Ok(bytes) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert(name.into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
                fonts.families.entry(family).or_default().insert(0, name.into());
            }
        };
        add("sf", "/System/Library/Fonts/SFNS.ttf", egui::FontFamily::Proportional);
        add("sf-mono", "/System/Library/Fonts/SFNSMono.ttf", egui::FontFamily::Monospace);
        ctx.set_fonts(fonts);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = ctx;
}

#[cfg(target_os = "macos")]
fn macos_accent() -> Option<Color32> {
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleAccentColor"])
        .output()
        .ok()?;
    let n: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(match n {
        0 => Color32::from_rgb(255, 59, 48),
        1 => Color32::from_rgb(255, 149, 0),
        2 => Color32::from_rgb(255, 204, 0),
        3 => Color32::from_rgb(52, 199, 89),
        5 => Color32::from_rgb(175, 82, 222),
        6 => Color32::from_rgb(255, 45, 85),
        _ => Color32::from_rgb(10, 132, 255),
    })
}
