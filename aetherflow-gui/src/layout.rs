//! Visual placement of the other computer against this machine's screens.
//!
//! The session still uses one edge (left/right/top/bottom). Dragging the
//! other computer snaps to the nearest side of this machine's real
//! displays. Local screens are drawn from the OS layout and are not
//! rearranged here — moving them in this window would not move the cursor.

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Monitor {
    name: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

struct Cache {
    at: Option<Instant>,
    monitors: Vec<Monitor>,
    refreshing: bool,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    at: None,
    monitors: Vec::new(),
    refreshing: false,
});

const REFRESH_EVERY: Duration = Duration::from_secs(2);

/// The last detected layout. Detection shells out (`hyprctl`,
/// `kscreen-doctor`, `swift` on a Mac -- the last takes seconds), so it
/// runs on a background thread and repaints when done instead of stalling
/// the UI thread every refresh.
fn monitors(ctx: &egui::Context) -> Vec<Monitor> {
    let mut cache = CACHE.lock().unwrap();
    let stale = cache.at.is_none_or(|at| at.elapsed() >= REFRESH_EVERY);
    if stale && !cache.refreshing {
        cache.refreshing = true;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let found = detect_monitors();
            {
                let mut cache = CACHE.lock().unwrap();
                cache.monitors = found;
                cache.at = Some(Instant::now());
                cache.refreshing = false;
            }
            ctx.request_repaint();
        });
    }
    if cache.monitors.is_empty() {
        vec![placeholder_monitor()]
    } else {
        cache.monitors.clone()
    }
}

fn detect_monitors() -> Vec<Monitor> {
    hyprctl_monitors()
        .or_else(kscreen_monitors)
        .or_else(macos_monitors)
        .unwrap_or_else(|| vec![placeholder_monitor()])
}

fn placeholder_monitor() -> Monitor {
    Monitor {
        name: "This screen".into(),
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    }
}

/// Mode sizes are physical pixels while positions are logical, so a
/// scaled monitor has to be shrunk by its scale to line up with the
/// positions of its neighbours.
fn logical(px: i64, scale: f64) -> i32 {
    if scale > 0.0 {
        (px as f64 / scale).round() as i32
    } else {
        px as i32
    }
}

fn hyprctl_monitors() -> Option<Vec<Monitor>> {
    let out = Command::new("hyprctl").args(["monitors", "-j"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let list = value.as_array()?;
    let monitors: Vec<Monitor> = list
        .iter()
        .filter(|m| m.get("disabled").and_then(|d| d.as_bool()) != Some(true))
        .filter_map(|m| {
            let scale = m.get("scale").and_then(|s| s.as_f64()).unwrap_or(1.0);
            Some(Monitor {
                name: m.get("name")?.as_str()?.to_string(),
                x: m.get("x")?.as_i64()? as i32,
                y: m.get("y")?.as_i64()? as i32,
                w: logical(m.get("width")?.as_i64()?, scale),
                h: logical(m.get("height")?.as_i64()?, scale),
            })
        })
        .filter(|m| m.w > 0 && m.h > 0)
        .collect();
    if monitors.is_empty() {
        None
    } else {
        Some(monitors)
    }
}

fn kscreen_monitors() -> Option<Vec<Monitor>> {
    let out = Command::new("kscreen-doctor").arg("-j").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let outputs = value.get("outputs")?.as_array()?;
    let monitors: Vec<Monitor> = outputs
        .iter()
        .filter(|o| o.get("connected").and_then(|c| c.as_bool()) == Some(true))
        .filter(|o| o.get("enabled").and_then(|e| e.as_bool()) == Some(true))
        .filter_map(|o| {
            let name = o.get("name")?.as_str()?.to_string();
            let pos = o.get("pos")?;
            let x = pos.get("x")?.as_i64()? as i32;
            let y = pos.get("y")?.as_i64()? as i32;
            let current_mode_id = o.get("currentModeId")?.as_str()?;
            let modes = o.get("modes")?.as_array()?;
            let mode = modes.iter().find(|m| m.get("id").and_then(|i| i.as_str()) == Some(current_mode_id))?;
            let size = mode.get("size")?;
            let scale = o.get("scale").and_then(|s| s.as_f64()).unwrap_or(1.0);
            let w = logical(size.get("width")?.as_i64()?, scale);
            let h = logical(size.get("height")?.as_i64()?, scale);
            Some(Monitor { name, x, y, w, h })
        })
        .filter(|m| m.w > 0 && m.h > 0)
        .collect();
    if monitors.is_empty() {
        None
    } else {
        Some(monitors)
    }
}

fn macos_monitors() -> Option<Vec<Monitor>> {
    let script = r#"import CoreGraphics
let max: UInt32 = 16
var ids = [CGDirectDisplayID](repeating: 0, count: Int(max))
var count: UInt32 = 0
if CGGetActiveDisplayList(max, &ids, &count) != .success { exit(1) }
for i in 0..<Int(count) {
  let b = CGDisplayBounds(ids[i])
  let main = CGDisplayIsMain(ids[i]) != 0
  print("\(ids[i]) \(Int(b.origin.x)) \(Int(b.origin.y)) \(Int(b.size.width)) \(Int(b.size.height)) \(main ? 1 : 0)")
}
"#;
    let out = Command::new("swift").args(["-e", script]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let monitors: Vec<Monitor> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let id = parts.next()?;
            let x: i32 = parts.next()?.parse().ok()?;
            let y: i32 = parts.next()?.parse().ok()?;
            let w: i32 = parts.next()?.parse().ok()?;
            let h: i32 = parts.next()?.parse().ok()?;
            Some(Monitor {
                name: format!("Display {id}"),
                x,
                y,
                w,
                h,
            })
        })
        .filter(|m| m.w > 0 && m.h > 0)
        .collect();
    if monitors.is_empty() {
        None
    } else {
        Some(monitors)
    }
}

/// Drag the other computer onto a side of this machine's screens.
/// `edge` is `left`, `right`, `top`, or `bottom`. `drag` is the peer's
/// canvas position while the pointer is down.
pub fn show(ui: &mut egui::Ui, edge: &mut String, drag: &mut Option<Pos2>) {
    ui.label(egui::RichText::new("Drag the other computer to the side it sits on.").small().weak());
    let monitors = monitors(ui.ctx());
    let (canvas, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 210.0), Sense::click_and_drag());
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, 6.0, ui.visuals().extreme_bg_color);

    let (min_x, min_y, max_x, max_y) = bounds(&monitors);
    let local_w = (max_x - min_x).max(1) as f32;
    let local_h = (max_y - min_y).max(1) as f32;
    // `peer` is a fixed on-screen icon size (its 56..90px clamp only makes
    // sense as screen pixels) -- give it its own reserved strip along
    // whichever edge it actually parks on, then fit+center the real
    // monitors in what's left, rather than shrinking a shared "local vs.
    // peer" budget that has no idea which side the peer lands on.
    let peer = peer_size(local_w, local_h);
    let margin = 28.0;
    let gap = 10.0;
    let content = canvas.shrink(margin);
    let (local_area, peer_area) = split_for_edge(content, peer, edge, gap);

    let scale = (local_area.width() / local_w)
        .min(local_area.height() / local_h)
        .max(0.01);
    let origin = Pos2::new(
        local_area.center().x - local_w * scale * 0.5,
        local_area.center().y - local_h * scale * 0.5,
    );

    let local_rects: Vec<Rect> = monitors
        .iter()
        .map(|m| {
            let x = origin.x + (m.x - min_x) as f32 * scale;
            let y = origin.y + (m.y - min_y) as f32 * scale;
            Rect::from_min_size(Pos2::new(x, y), Vec2::new(m.w as f32 * scale, m.h as f32 * scale))
        })
        .collect();
    let local_union = union(&local_rects).unwrap_or(canvas);

    let mut peer_rect = if let Some(pos) = *drag {
        Rect::from_min_size(pos, peer)
    } else {
        Rect::from_center_size(peer_area.center(), peer)
    };

    let pointer = response.interact_pointer_pos();
    if response.drag_started() {
        if let Some(pos) = pointer {
            if peer_rect.contains(pos) {
                *drag = Some(peer_rect.min);
            }
        }
    }
    if let Some(origin_pos) = drag.as_mut() {
        if response.dragged() {
            *origin_pos += response.drag_delta();
            peer_rect = Rect::from_min_size(*origin_pos, peer);
        }
    }
    if response.drag_stopped() && drag.is_some() {
        *edge = nearest_edge(local_union, peer_rect.center()).to_string();
        *drag = None;
        let (_, settled_area) = split_for_edge(content, peer, edge, gap);
        peer_rect = Rect::from_center_size(settled_area.center(), peer);
    }

    for (monitor, rect) in monitors.iter().zip(local_rects.iter()) {
        painter.rect(
            *rect,
            3.0,
            ui.visuals().faint_bg_color,
            Stroke::new(1.0_f32, ui.visuals().widgets.inactive.bg_stroke.color),
            egui::StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            format!("{}\n{}×{}", monitor.name, monitor.w, monitor.h),
            egui::FontId::proportional(12.0),
            ui.visuals().text_color(),
        );
    }

    painter.rect(
        peer_rect,
        3.0,
        ui.visuals().selection.bg_fill,
        Stroke::new(1.5_f32, ui.visuals().selection.stroke.color),
        egui::StrokeKind::Inside,
    );
    painter.text(
        peer_rect.center(),
        egui::Align2::CENTER_CENTER,
        "Other\ncomputer",
        egui::FontId::proportional(12.0),
        contrast_text(ui.visuals().selection.bg_fill, ui.visuals().text_color()),
    );

    ui.label(format!("Other computer sits on the {} of this machine.", edge_word(edge)));
}

fn bounds(monitors: &[Monitor]) -> (i32, i32, i32, i32) {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for m in monitors {
        min_x = min_x.min(m.x);
        min_y = min_y.min(m.y);
        max_x = max_x.max(m.x + m.w);
        max_y = max_y.max(m.y + m.h);
    }
    if monitors.is_empty() {
        (0, 0, 1920, 1080)
    } else {
        (min_x, min_y, max_x, max_y)
    }
}

fn peer_size(local_w: f32, local_h: f32) -> Vec2 {
    let h = (local_h * 0.42).clamp(56.0, 90.0);
    let w = (h * 1.7).min(local_w * 0.55).max(72.0);
    Vec2::new(w, h)
}

/// Splits `content` into (local monitors' area, peer icon's reserved strip)
/// along whichever edge the peer sits on, so the two never have to share a
/// single fudge-factor budget: the peer's strip is exactly `peer`'s size
/// (plus `gap`) on the relevant axis, full-`content`-sized on the other,
/// and the local area gets everything left over.
fn split_for_edge(content: Rect, peer: Vec2, edge: &str, gap: f32) -> (Rect, Rect) {
    match edge {
        "left" => {
            let peer_area = Rect::from_min_size(content.min, Vec2::new(peer.x, content.height()));
            let local_area = Rect::from_min_size(
                Pos2::new(content.min.x + peer.x + gap, content.min.y),
                Vec2::new((content.width() - peer.x - gap).max(1.0), content.height()),
            );
            (local_area, peer_area)
        }
        "top" => {
            let peer_area = Rect::from_min_size(content.min, Vec2::new(content.width(), peer.y));
            let local_area = Rect::from_min_size(
                Pos2::new(content.min.x, content.min.y + peer.y + gap),
                Vec2::new(content.width(), (content.height() - peer.y - gap).max(1.0)),
            );
            (local_area, peer_area)
        }
        "bottom" => {
            let local_area = Rect::from_min_size(
                content.min,
                Vec2::new(content.width(), (content.height() - peer.y - gap).max(1.0)),
            );
            let peer_area = Rect::from_min_size(
                Pos2::new(content.min.x, content.max.y - peer.y),
                Vec2::new(content.width(), peer.y),
            );
            (local_area, peer_area)
        }
        _ => {
            // right (default)
            let local_area = Rect::from_min_size(
                content.min,
                Vec2::new((content.width() - peer.x - gap).max(1.0), content.height()),
            );
            let peer_area = Rect::from_min_size(
                Pos2::new(content.max.x - peer.x, content.min.y),
                Vec2::new(peer.x, content.height()),
            );
            (local_area, peer_area)
        }
    }
}

fn nearest_edge(local: Rect, peer_center: Pos2) -> &'static str {
    let left = (peer_center.x - local.min.x).abs();
    let right = (peer_center.x - local.max.x).abs();
    let top = (peer_center.y - local.min.y).abs();
    let bottom = (peer_center.y - local.max.y).abs();
    let outside_x = peer_center.x < local.min.x || peer_center.x > local.max.x;
    let outside_y = peer_center.y < local.min.y || peer_center.y > local.max.y;
    if outside_x && !outside_y {
        return if peer_center.x < local.center().x {
            "left"
        } else {
            "right"
        };
    }
    if outside_y && !outside_x {
        return if peer_center.y < local.center().y {
            "top"
        } else {
            "bottom"
        };
    }
    let best = left.min(right).min(top).min(bottom);
    if best == left {
        "left"
    } else if best == right {
        "right"
    } else if best == top {
        "top"
    } else {
        "bottom"
    }
}

fn union(rects: &[Rect]) -> Option<Rect> {
    let mut out = *rects.first()?;
    for rect in rects.iter().skip(1) {
        out = out.union(*rect);
    }
    Some(out)
}

fn edge_word(edge: &str) -> &str {
    match edge {
        "left" => "left",
        "top" => "top",
        "bottom" => "bottom",
        _ => "right",
    }
}

fn contrast_text(bg: Color32, fallback: Color32) -> Color32 {
    let lum = u16::from(bg.r()) + u16::from(bg.g()) + u16::from(bg.b());
    if lum > 380 {
        Color32::from_rgb(20, 20, 24)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_does_not_block_the_caller() {
        let ctx = egui::Context::default();
        // Nothing detected yet: the first call must hand back the
        // placeholder at once rather than wait for hyprctl/kscreen-doctor.
        let first = monitors(&ctx);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name, "This screen");

        let deadline = Instant::now() + Duration::from_secs(10);
        while CACHE.lock().unwrap().at.is_none() {
            assert!(Instant::now() < deadline, "background detection never finished");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!monitors(&ctx).is_empty());
    }

    #[test]
    fn scaled_modes_become_logical_sizes() {
        assert_eq!(logical(2880, 1.5), 1920);
        assert_eq!(logical(3440, 1.0), 3440);
        assert_eq!(logical(1920, 0.0), 1920);
    }
}
