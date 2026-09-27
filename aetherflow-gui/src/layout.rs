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
    at: Instant,
    monitors: Vec<Monitor>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn monitors() -> Vec<Monitor> {
    let mut cache = CACHE.lock().unwrap();
    if let Some(hit) = cache.as_ref() {
        if hit.at.elapsed() < Duration::from_secs(2) && !hit.monitors.is_empty() {
            return hit.monitors.clone();
        }
    }
    let found = hyprctl_monitors()
        .or_else(kscreen_monitors)
        .or_else(macos_monitors)
        .unwrap_or_else(|| {
            vec![Monitor {
                name: "This screen".into(),
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            }]
        });
    *cache = Some(Cache {
        at: Instant::now(),
        monitors: found.clone(),
    });
    found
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
            Some(Monitor {
                name: m.get("name")?.as_str()?.to_string(),
                x: m.get("x")?.as_i64()? as i32,
                y: m.get("y")?.as_i64()? as i32,
                w: m.get("width")?.as_i64()? as i32,
                h: m.get("height")?.as_i64()? as i32,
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
            let w = size.get("width")?.as_i64()? as i32;
            let h = size.get("height")?.as_i64()? as i32;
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
    let monitors = monitors();
    let (canvas, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 210.0), Sense::click_and_drag());
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, 6.0, ui.visuals().extreme_bg_color);

    let (min_x, min_y, max_x, max_y) = bounds(&monitors);
    let local_w = (max_x - min_x).max(1) as f32;
    let local_h = (max_y - min_y).max(1) as f32;
    let peer = peer_size(local_w, local_h);
    let margin = 28.0;
    let scale = ((canvas.width() - margin * 2.0) / (local_w + peer.x * 2.0))
        .min((canvas.height() - margin * 2.0) / (local_h + peer.y * 2.0))
        .max(0.01);
    let origin = Pos2::new(
        canvas.center().x - local_w * scale * 0.5,
        canvas.center().y - local_h * scale * 0.5,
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

    // `peer` is in the same raw monitor-pixel units as `local_w`/`local_h`
    // (that's what lets the scale calc above reserve room for it alongside
    // the real monitors) -- it must go through the same `* scale` as
    // `local_rects` before it's used as an on-screen size, or it's drawn
    // at its raw size while the monitors next to it are scaled down,
    // spilling past the canvas/window edge at anything but a huge window.
    let peer_screen = peer * scale;

    let mut peer_rect = if let Some(pos) = *drag {
        Rect::from_min_size(pos, peer_screen)
    } else {
        parked(local_union, peer_screen, edge)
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
            peer_rect = Rect::from_min_size(*origin_pos, peer_screen);
        }
    }
    if response.drag_stopped() && drag.is_some() {
        *edge = nearest_edge(local_union, peer_rect.center()).to_string();
        *drag = None;
        peer_rect = parked(local_union, peer_screen, edge);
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

fn parked(local: Rect, peer: Vec2, edge: &str) -> Rect {
    let gap = 10.0;
    let center = local.center();
    let min = match edge {
        "left" => Pos2::new(local.min.x - gap - peer.x, center.y - peer.y * 0.5),
        "top" => Pos2::new(center.x - peer.x * 0.5, local.min.y - gap - peer.y),
        "bottom" => Pos2::new(center.x - peer.x * 0.5, local.max.y + gap),
        _ => Pos2::new(local.max.x + gap, center.y - peer.y * 0.5),
    };
    Rect::from_min_size(min, peer)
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
