//! Where the pointer lands when control arrives on this machine, and when
//! a push back over that edge hands control back. Shared by injectors that
//! place the pointer themselves.
//!
//! Coordinates are the desktop's global logical space (origin top-left,
//! y down). Host edge codes are the wire's: 0=Right, 1=Left, 2=Top,
//! 3=Bottom on the *host*.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
}

/// The outermost display on the side facing the host. Host crossed its
/// right edge, so this machine sits to its right and enters on its
/// leftmost display. Same choice as the Wayland injector.
pub fn entry_display(displays: &[Rect], host_edge: i32) -> Option<Rect> {
    let cmp = |a: f64, b: f64| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
    let it = displays.iter().copied();
    match host_edge {
        1 => it.max_by(|a, b| cmp(a.right(), b.right())),
        2 => it.max_by(|a, b| cmp(a.bottom(), b.bottom())),
        3 => it.min_by(|a, b| cmp(a.y, b.y)),
        _ => it.min_by(|a, b| cmp(a.x, b.x)),
    }
}

/// Point just inside the entry edge, `along_bp` (0..=10000) of the way
/// along it.
pub fn entry_point(display: Rect, along_bp: i32, host_edge: i32) -> (f64, f64) {
    const INSET: f64 = 8.0;
    let frac = along_bp.clamp(0, 10_000) as f64 / 10_000.0;
    let along_x = display.x + frac * (display.w - 1.0).max(0.0);
    let along_y = display.y + frac * (display.h - 1.0).max(0.0);
    let (x, y) = match host_edge {
        1 => (display.right() - INSET, along_y),
        2 => (along_x, display.bottom() - INSET),
        3 => (along_x, display.y + INSET),
        _ => (display.x + INSET, along_y),
    };
    (
        x.clamp(display.x + 1.0, (display.right() - 2.0).max(display.x + 1.0)),
        y.clamp(display.y + 1.0, (display.bottom() - 2.0).max(display.y + 1.0)),
    )
}

/// Same fraction of the crossed edge should take the same hand
/// movement. One factor on both axes so a diagonal stays a diagonal.
pub fn motion_scale(display: Rect, host_edge: i32, host_w: i32, host_h: i32) -> f64 {
    let (host_span, client_span) = match host_edge {
        2 | 3 => (host_w as f64, display.w),
        _ => (host_h as f64, display.h),
    };
    if host_span <= 0.0 || client_span <= 0.0 {
        1.0
    } else {
        client_span / host_span
    }
}

/// Watches for the pointer being pushed back out the edge it came in on.
#[derive(Debug, Clone, Copy)]
pub struct EntryTrack {
    pub host_edge: i32,
    /// The display control arrived on.
    pub display: Rect,
    /// Bounding box of every display. Only its outer edge on the
    /// entry side counts, so moving onto another local display is not
    /// a return.
    pub bounds: Rect,
}

impl EntryTrack {
    /// `(x, y)` is the unclamped target of a move. Returns how far along
    /// the entry display's edge (0..=10000) it left, if it went back
    /// over the entry side.
    pub fn returned(&self, x: f64, y: f64) -> Option<i32> {
        let b = self.bounds;
        let over = match self.host_edge {
            1 => x >= b.right(),
            2 => y >= b.bottom(),
            3 => y < b.y,
            _ => x < b.x,
        };
        if !over {
            return None;
        }
        let d = self.display;
        // Inverse of `entry_point`, so a straight push back returns
        // to the host where it left.
        let frac = match self.host_edge {
            2 | 3 => (x - d.x) / (d.w - 1.0).max(1.0),
            _ => (y - d.y) / (d.h - 1.0).max(1.0),
        };
        Some((frac.clamp(0.0, 1.0) * 10_000.0).round() as i32)
    }
}

/// Where a pointer at `from` ends up when moved toward `(x, y)`: the
/// target if it is on some display, else clamped inside the display it
/// started on -- the compositor does the same with a real mouse, so a
/// tracked position stays where the real pointer is.
pub fn confine(displays: &[Rect], from: (f64, f64), x: f64, y: f64) -> (f64, f64) {
    if displays.iter().any(|d| d.contains(x, y)) {
        return (x, y);
    }
    let Some(d) = displays
        .iter()
        .find(|d| d.contains(from.0, from.1))
        .or(displays.first())
    else {
        return (x, y);
    };
    (
        x.clamp(d.x, (d.right() - 1.0).max(d.x)),
        y.clamp(d.y, (d.bottom() - 1.0).max(d.y)),
    )
}

pub fn bounding_box(displays: &[Rect]) -> Option<Rect> {
    let first = displays.first()?;
    let (mut l, mut t, mut r, mut b) = (first.x, first.y, first.right(), first.bottom());
    for d in &displays[1..] {
        l = l.min(d.x);
        t = t.min(d.y);
        r = r.max(d.right());
        b = b.max(d.bottom());
    }
    Some(Rect { x: l, y: t, w: r - l, h: b - t })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    // Laptop-style Mac: 1512x982 built-in, 2560x1440 external above-right.
    fn two() -> Vec<Rect> {
        vec![r(0.0, 0.0, 1512.0, 982.0), r(1512.0, -458.0, 2560.0, 1440.0)]
    }

    #[test]
    fn host_right_enters_leftmost_display() {
        let d = entry_display(&two(), 0).unwrap();
        assert_eq!(d, two()[0]);
        let (x, y) = entry_point(d, 5_000, 0);
        assert_eq!(x, 8.0);
        assert!((y - 490.5).abs() < 0.01);
    }

    #[test]
    fn host_left_enters_rightmost_display() {
        let d = entry_display(&two(), 1).unwrap();
        assert_eq!(d, two()[1]);
        let (x, y) = entry_point(d, 0, 1);
        assert_eq!(x, 1512.0 + 2560.0 - 8.0);
        assert_eq!(y, -457.0); // clamped 1px inside the top
    }

    #[test]
    fn top_and_bottom_pick_facing_display() {
        // External stacked above the built-in.
        let stacked = vec![r(0.0, 0.0, 1512.0, 982.0), r(0.0, -1440.0, 2560.0, 1440.0)];
        // Host crossed its top: we sit above it and enter on our bottom.
        assert_eq!(entry_display(&stacked, 2).unwrap(), stacked[0]);
        assert_eq!(entry_display(&stacked, 3).unwrap(), stacked[1]);
    }

    #[test]
    fn scale_matches_crossed_edge_length() {
        let d = r(0.0, 0.0, 1512.0, 982.0);
        assert!((motion_scale(d, 0, 3440, 1440) - 982.0 / 1440.0).abs() < 1e-9);
        assert!((motion_scale(d, 2, 3440, 1440) - 1512.0 / 3440.0).abs() < 1e-9);
        assert_eq!(motion_scale(d, 0, 0, 0), 1.0);
    }

    #[test]
    fn return_only_past_outer_entry_edge() {
        let displays = two();
        let t = EntryTrack {
            host_edge: 0,
            display: displays[0],
            bounds: bounding_box(&displays).unwrap(),
        };
        assert_eq!(t.returned(0.0, 100.0), None);
        assert_eq!(t.returned(5000.0, 100.0), None); // far right is not the entry side
        assert_eq!(t.returned(-1.0, 490.5), Some(5_000));
        assert_eq!(t.returned(-3.0, -200.0), Some(0));
    }

    #[test]
    fn confine_keeps_pointer_on_a_display() {
        let displays = two();
        // Onto the other display: allowed.
        assert_eq!(confine(&displays, (1500.0, 100.0), 1600.0, 100.0), (1600.0, 100.0));
        // Into the gap below the external's bottom-left: clamp to the start display.
        assert_eq!(confine(&displays, (1500.0, 900.0), 1520.0, 1000.0), (1511.0, 981.0));
        // Past the far right: clamp to the external.
        assert_eq!(confine(&displays, (4000.0, 0.0), 4100.0, 0.0), (4071.0, 0.0));
    }

    #[test]
    fn return_round_trips_entry_fraction() {
        for edge in 0..4 {
            let displays = two();
            let d = entry_display(&displays, edge).unwrap();
            let (x, y) = entry_point(d, 2_500, edge);
            let t = EntryTrack { host_edge: edge, display: d, bounds: bounding_box(&displays).unwrap() };
            let (ox, oy) = match edge {
                1 => (t.bounds.x + t.bounds.w, y),
                2 => (x, t.bounds.y + t.bounds.h),
                3 => (x, t.bounds.y - 1.0),
                _ => (t.bounds.x - 1.0, y),
            };
            let along = t.returned(ox, oy).unwrap();
            assert!((along - 2_500).abs() <= 1, "edge {edge}: {along}");
        }
    }
}
