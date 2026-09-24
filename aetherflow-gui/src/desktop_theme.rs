//! Paint the window from the Omarchy theme that is actually applied.
//!
//! The live palette is `~/.local/state/omarchy/current/theme/colors.toml`.
//! That file is rewritten when `omarchy theme set` runs. If it is missing
//! (not Omarchy, or not applied yet), leave egui on the system light/dark
//! preference.

use eframe::egui::{self, Color32, Stroke};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

struct Cached {
    mtime: Option<SystemTime>,
    visuals: egui::Visuals,
    theme: egui::Theme,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

fn colors_path() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home).join(".local/state/omarchy/current/theme/colors.toml")
}

pub fn apply(ctx: &egui::Context) {
    let path = colors_path();
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut cache = CACHE.lock().unwrap();
    let fresh = match cache.as_ref() {
        Some(cached) if cached.mtime == mtime && mtime.is_some() => None,
        _ => load_machine(),
    };
    if let Some((visuals, theme)) = fresh {
        ctx.set_theme(theme);
        ctx.set_visuals_of(theme, visuals.clone());
        *cache = Some(Cached {
            mtime,
            visuals,
            theme,
        });
    } else if cache.is_none() {
        ctx.set_theme(egui::ThemePreference::System);
    } else if let Some(cached) = cache.as_ref() {
        // Keep our palette if egui's system follower would swap in stock visuals.
        ctx.set_theme(cached.theme);
        ctx.set_visuals_of(cached.theme, cached.visuals.clone());
    }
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
    None
}

fn load(path: &std::path::Path) -> Option<(egui::Visuals, egui::Theme)> {
    let text = std::fs::read_to_string(path).ok()?;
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
    let dark = match map.get("mode").map(|s| s.as_str()) {
        Some("light") => false,
        Some("dark") => true,
        _ => luminance(bg) < 140,
    };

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
    visuals.selection.bg_fill = selection;
    visuals.selection.stroke = Stroke::new(1.0_f32, accent);

    let text = Stroke::new(1.0_f32, fg);
    let weak_stroke = Stroke::new(1.0_f32, weak);
    let muted_stroke = Stroke::new(1.0_f32, muted);
    let on_accent = Stroke::new(1.0_f32, contrast(accent, fg, darker));

    visuals.widgets.noninteractive.fg_stroke = weak_stroke;
    visuals.widgets.noninteractive.bg_stroke = muted_stroke;
    visuals.widgets.noninteractive.bg_fill = bg;

    visuals.widgets.inactive.fg_stroke = text;
    visuals.widgets.inactive.bg_fill = lighter;
    visuals.widgets.inactive.weak_bg_fill = bg;
    visuals.widgets.inactive.bg_stroke = muted_stroke;

    visuals.widgets.hovered.fg_stroke = text;
    visuals.widgets.hovered.bg_fill = mix(lighter, accent, 0.35);
    visuals.widgets.hovered.weak_bg_fill = lighter;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);

    visuals.widgets.active.fg_stroke = on_accent;
    visuals.widgets.active.bg_fill = accent;
    visuals.widgets.active.weak_bg_fill = selection;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);

    visuals.widgets.open.fg_stroke = text;
    visuals.widgets.open.bg_fill = lighter;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, accent);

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

fn contrast(bg: Color32, light: Color32, dark: Color32) -> Color32 {
    if luminance(bg) > 380 {
        dark
    } else {
        light
    }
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
    let mut text = String::new();
    text.push_str(&format!("mode = \"{}\"\n", if dark { "dark" } else { "light" }));
    text.push_str(&format!(
        "background = \"#{:02x}{:02x}{:02x}\"\n",
        if dark { 28 } else { 246 },
        if dark { 28 } else { 246 },
        if dark { 30 } else { 246 }
    ));
    text.push_str(&format!(
        "foreground = \"#{:02x}{:02x}{:02x}\"\n",
        if dark { 236 } else { 28 },
        if dark { 236 } else { 28 },
        if dark { 236 } else { 30 }
    ));
    text.push_str(&format!(
        "accent = \"#{:02x}{:02x}{:02x}\"\n",
        accent.r(),
        accent.g(),
        accent.b()
    ));
    let path = std::env::temp_dir().join("aetherflow-macos-theme.toml");
    std::fs::write(&path, text).ok()?;
    load(&path)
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
