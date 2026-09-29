//! Visual placement of the other computer against this machine's screens.
//!
//! The session still uses one edge (left/right/top/bottom). Dragging the
//! other computer snaps to the nearest side of this machine's real
//! displays. Local screens are drawn from the OS layout and are not
//! rearranged here — moving them in this window would not move the cursor.

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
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
/// `kscreen-doctor` on Linux), so it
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
    let found: Vec<Monitor> = aetherflow::displays::detect()
        .into_iter()
        .map(|d| Monitor { name: d.name, x: d.x, y: d.y, w: d.w, h: d.h })
        .collect();
    if found.is_empty() {
        vec![placeholder_monitor()]
    } else {
        found
    }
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

/// Drag the other computer onto a side of this machine's screens.
/// `edge` is `left`, `right`, `top`, or `bottom`. `drag` is the peer's
/// canvas position while the pointer is down.
/// `locked` on a client: the host owns the arrangement, so it is shown and
/// cannot be dragged here.
pub fn show(
    ui: &mut egui::Ui,
    edge: &mut String,
    drag: &mut Option<Pos2>,
    peer: &[aetherflow::displays::Display],
    locked: bool,
) {
    if peer.is_empty() {
        show_placeholder(ui, edge, drag, locked);
    } else {
        show_displays(ui, edge, drag, peer, locked);
    }
    if locked {
        ui.label(
            egui::RichText::new("The computer with the keyboard and mouse sets this.")
                .small()
                .weak(),
        );
    }
}

/// The peer did not say what displays it has (an older version, or not
/// connected): one generic box.
fn show_placeholder(ui: &mut egui::Ui, edge: &mut String, drag: &mut Option<Pos2>, locked: bool) {
    if !locked {
        ui.label(egui::RichText::new("Drag the other computer to the side it sits on.").small().weak());
    }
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
    if response.drag_started() && !locked {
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

/// Where the two machines' displays sit on the canvas for one edge.
struct Arrangement {
    scale: f32,
    local_min: Pos2,
    peer_min: Pos2,
    peer_size: Vec2,
}

/// One scale for both machines (so their sizes compare truthfully), with the
/// peer's block on `edge` of ours and the pair centred in `content`.
fn arrange(edge: &str, content: Rect, local: Vec2, peer: Vec2, gap: f32) -> Arrangement {
    let sideways = !matches!(edge, "top" | "bottom");
    let scale = if sideways {
        ((content.width() - gap) / (local.x + peer.x)).min(content.height() / local.y.max(peer.y))
    } else {
        (content.width() / local.x.max(peer.x)).min((content.height() - gap) / (local.y + peer.y))
    }
    .max(0.01);
    let (l, p) = (local * scale, peer * scale);
    let c = content.center();
    let (local_min, peer_min) = match edge {
        "left" => {
            let x0 = c.x - (p.x + gap + l.x) / 2.0;
            (Pos2::new(x0 + p.x + gap, c.y - l.y / 2.0), Pos2::new(x0, c.y - p.y / 2.0))
        }
        "top" => {
            let y0 = c.y - (p.y + gap + l.y) / 2.0;
            (Pos2::new(c.x - l.x / 2.0, y0 + p.y + gap), Pos2::new(c.x - p.x / 2.0, y0))
        }
        "bottom" => {
            let y0 = c.y - (l.y + gap + p.y) / 2.0;
            (Pos2::new(c.x - l.x / 2.0, y0), Pos2::new(c.x - p.x / 2.0, y0 + l.y + gap))
        }
        _ => {
            let x0 = c.x - (l.x + gap + p.x) / 2.0;
            (Pos2::new(x0, c.y - l.y / 2.0), Pos2::new(x0 + l.x + gap, c.y - p.y / 2.0))
        }
    };
    Arrangement { scale, local_min, peer_min, peer_size: p }
}

fn peer_bounds(peer: &[aetherflow::displays::Display]) -> (i32, i32, i32, i32) {
    let mut b = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for d in peer {
        b = (b.0.min(d.x), b.1.min(d.y), b.2.max(d.x + d.w), b.3.max(d.y + d.h));
    }
    b
}

fn draw_display(ui: &egui::Ui, painter: &egui::Painter, rect: Rect, label: &str, fill: Color32, stroke: Stroke, text: Color32) {
    painter.rect(rect, 3.0, fill, stroke, egui::StrokeKind::Inside);
    if rect.width() > 60.0 && rect.height() > 28.0 {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(12.0), text);
    }
    let _ = ui;
}

/// The peer told us its displays: draw them, at the same scale as ours, on
/// the side it sits. Dragging moves them all together to another side.
fn show_displays(
    ui: &mut egui::Ui,
    edge: &mut String,
    drag: &mut Option<Pos2>,
    peer: &[aetherflow::displays::Display],
    locked: bool,
) {
    if !locked {
        ui.label(egui::RichText::new("Drag the other computer to the side it sits on.").small().weak());
    }
    let monitors = monitors(ui.ctx());
    let (canvas, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 210.0), Sense::click_and_drag());
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, 6.0, ui.visuals().extreme_bg_color);

    let (lx0, ly0, lx1, ly1) = bounds(&monitors);
    let local = Vec2::new((lx1 - lx0).max(1) as f32, (ly1 - ly0).max(1) as f32);
    let (px0, py0, px1, py1) = peer_bounds(peer);
    let peer_world = Vec2::new((px1 - px0).max(1) as f32, (py1 - py0).max(1) as f32);
    let content = canvas.shrink(28.0);
    let gap = 14.0;

    let mut arr = arrange(edge, content, local, peer_world, gap);
    let local_rects = |a: &Arrangement| -> Vec<Rect> {
        monitors
            .iter()
            .map(|m| {
                let at = a.local_min + Vec2::new((m.x - lx0) as f32, (m.y - ly0) as f32) * a.scale;
                Rect::from_min_size(at, Vec2::new(m.w as f32, m.h as f32) * a.scale)
            })
            .collect()
    };
    let mut rects = local_rects(&arr);
    let mut block = match *drag {
        Some(pos) => Rect::from_min_size(pos, arr.peer_size),
        None => Rect::from_min_size(arr.peer_min, arr.peer_size),
    };

    let pointer = response.interact_pointer_pos();
    if response.drag_started() && !locked && pointer.is_some_and(|pos| block.contains(pos)) {
        *drag = Some(block.min);
    }
    if let Some(at) = drag.as_mut() {
        if response.dragged() {
            *at += response.drag_delta();
            block = Rect::from_min_size(*at, arr.peer_size);
        }
    }
    if response.drag_stopped() && drag.is_some() {
        let union = union(&rects).unwrap_or(canvas);
        *edge = nearest_edge(union, block.center()).to_string();
        *drag = None;
        arr = arrange(edge, content, local, peer_world, gap);
        rects = local_rects(&arr);
        block = Rect::from_min_size(arr.peer_min, arr.peer_size);
    }

    let plain = ui.visuals().widgets.inactive.bg_stroke.color;
    for (monitor, rect) in monitors.iter().zip(rects.iter()) {
        draw_display(
            ui,
            &painter,
            *rect,
            &format!("{}\n{}×{}", monitor.name, monitor.w, monitor.h),
            ui.visuals().faint_bg_color,
            Stroke::new(1.0_f32, plain),
            ui.visuals().text_color(),
        );
    }
    let selected = ui.visuals().selection.bg_fill;
    let text = contrast_text(selected, ui.visuals().text_color());
    for d in peer {
        let at = block.min + Vec2::new((d.x - px0) as f32, (d.y - py0) as f32) * arr.scale;
        let rect = Rect::from_min_size(at, Vec2::new(d.w as f32, d.h as f32) * arr.scale);
        draw_display(
            ui,
            &painter,
            rect,
            &format!("{}\n{}×{}", d.name, d.w, d.h),
            selected,
            Stroke::new(1.5_f32, ui.visuals().selection.stroke.color),
            text,
        );
    }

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
    fn the_peer_is_placed_on_the_chosen_side_at_the_same_scale() {
        let content = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(600.0, 150.0));
        let local = Vec2::new(3440.0, 1440.0);
        let peer = Vec2::new(6000.0, 1440.0);
        for edge in ["left", "right", "top", "bottom"] {
            let a = arrange(edge, content, local, peer, 10.0);
            let l = local * a.scale;
            // Both blocks fit inside the canvas.
            assert!(a.local_min.x >= -0.5 && a.local_min.x + l.x <= content.max.x + 0.5, "{edge}");
            assert!(a.peer_min.x >= -0.5 && a.peer_min.x + a.peer_size.x <= content.max.x + 0.5, "{edge}");
            assert!(a.local_min.y >= -0.5 && a.local_min.y + l.y <= content.max.y + 0.5, "{edge}");
            assert!(a.peer_min.y >= -0.5 && a.peer_min.y + a.peer_size.y <= content.max.y + 0.5, "{edge}");
            // Same scale: sizes keep their real proportions.
            assert!((a.peer_size.x / l.x - peer.x / local.x).abs() < 0.001, "{edge}");
            // And the peer is on the side asked for.
            match edge {
                "left" => assert!(a.peer_min.x + a.peer_size.x <= a.local_min.x),
                "right" => assert!(a.peer_min.x >= a.local_min.x + l.x),
                "top" => assert!(a.peer_min.y + a.peer_size.y <= a.local_min.y),
                _ => assert!(a.peer_min.y >= a.local_min.y + l.y),
            }
        }
    }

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

}
