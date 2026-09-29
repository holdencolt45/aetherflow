//! Controls in the style of macOS System Settings: inset grouped
//! sections, label-left/control-right rows, switches, segmented controls,
//! and capsule buttons. Colours come from the active theme.

use crate::desktop_theme::{self, Accents};
use eframe::egui::{self, Color32, CornerRadius, Response, Sense, Stroke, Ui, Vec2};

const GROUP_RADIUS: u8 = 10;
const ROW_HEIGHT: f32 = 36.0;
const ROW_PAD_X: f32 = 14.0;

/// A section title above a rounded group of rows.
pub fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Group)) {
    ui.add_space(14.0);
    if !title.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(ROW_PAD_X);
            ui.label(egui::RichText::new(title).strong().size(13.0));
        });
        ui.add_space(2.0);
    }
    let fill = ui.visuals().faint_bg_color;
    let stroke = Stroke::new(0.5_f32, ui.visuals().widgets.noninteractive.bg_stroke.color);
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(GROUP_RADIUS))
        .inner_margin(egui::Margin::symmetric(0, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut group = Group { ui, rows: 0 };
            add(&mut group);
        });
}

pub struct Group<'a> {
    pub ui: &'a mut Ui,
    rows: usize,
}

impl Group<'_> {
    fn separator(&mut self) {
        if self.rows > 0 {
            let ui = &mut *self.ui;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
            let color = ui.visuals().widgets.noninteractive.bg_stroke.color;
            ui.painter().hline(
                (rect.left() + ROW_PAD_X)..=rect.right(),
                rect.center().y,
                Stroke::new(0.5_f32, color),
            );
        }
        self.rows += 1;
    }

    /// Label on the left, `control` right-aligned.
    pub fn row<R>(&mut self, label: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
        self.row_with_detail(label, None, control)
    }

    /// Label with an optional grey second line, `control` right-aligned.
    pub fn row_with_detail<R>(
        &mut self,
        label: &str,
        detail: Option<&str>,
        control: impl FnOnce(&mut Ui) -> R,
    ) -> R {
        self.separator();
        let height = if detail.is_some() { ROW_HEIGHT + 14.0 } else { ROW_HEIGHT };
        let width = self.ui.available_width();
        self.ui
            .allocate_ui_with_layout(
                Vec2::new(width, height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_height(height);
                    ui.add_space(ROW_PAD_X);
                    // Centre the text block; a vertical child starts at the top.
                    let text_h = if detail.is_some() { 31.0 } else { 16.0 };
                    ui.vertical(|ui| {
                        ui.add_space(((height - text_h) / 2.0).max(0.0));
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(label);
                        if let Some(detail) = detail {
                            ui.label(egui::RichText::new(detail).size(11.5).weak());
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(ROW_PAD_X);
                        control(ui)
                    })
                    .inner
                },
            )
            .inner
    }

    /// A row that owns its whole width (a canvas, a log, a list).
    pub fn full(&mut self, add: impl FnOnce(&mut Ui)) {
        self.separator();
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(ROW_PAD_X as i8, 10))
            .show(self.ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                add(ui);
            });
    }
}

/// An on/off switch. Returns the response; `on` flips on click.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    switch_enabled(ui, on, true)
}

pub fn switch_enabled(ui: &mut Ui, on: &mut bool, enabled: bool) -> Response {
    let size = Vec2::new(38.0, 22.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut response) = ui.allocate_exact_size(size, sense);
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *on, ""));
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(response.id, *on);
        let ac = desktop_theme::accents(ui.visuals());
        let off = track_color(ui.visuals());
        let mut track = lerp(off, ac.accent, t);
        let mut knob = Color32::WHITE;
        if !enabled {
            track = track.gamma_multiply(0.45);
            knob = knob.gamma_multiply(0.7);
        }
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(11), track);
        let r = rect.height() / 2.0 - 2.0;
        let x = egui::lerp((rect.left() + r + 2.0)..=(rect.right() - r - 2.0), t);
        let center = egui::pos2(x, rect.center().y);
        painter.circle_filled(center + Vec2::new(0.0, 0.5), r + 0.5, Color32::from_black_alpha(40));
        painter.circle_filled(center, r, knob);
    }
    response
}

/// A row of mutually exclusive choices drawn as one rounded control.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> Response {
    let font = egui::FontId::proportional(12.5);
    let pad = 12.0;
    let height = 24.0;
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE)
                .size()
                .x
                + pad * 2.0
        })
        .collect();
    let total = widths.iter().sum::<f32>() + 4.0;
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(total, height), Sense::hover());
    let visuals = ui.visuals().clone();
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(7), track_color(&visuals));
    let mut x = rect.left() + 2.0;
    for ((option, label), w) in options.iter().zip(widths) {
        let seg = egui::Rect::from_min_size(egui::pos2(x, rect.top() + 2.0), Vec2::new(w, height - 4.0));
        let id = response.id.with(label);
        let seg_response = ui.interact(seg, id, Sense::click());
        if seg_response.clicked() && *value != *option {
            *value = *option;
            response.mark_changed();
        }
        let selected = *value == *option;
        if selected {
            let fill = if visuals.dark_mode {
                Color32::from_gray(99)
            } else {
                Color32::WHITE
            };
            painter.rect_filled(seg.translate(Vec2::new(0.0, 0.5)), CornerRadius::same(5), Color32::from_black_alpha(25));
            painter.rect_filled(seg, CornerRadius::same(5), fill);
        } else if seg_response.hovered() {
            painter.rect_filled(seg, CornerRadius::same(5), visuals.widgets.hovered.weak_bg_fill.gamma_multiply(0.5));
        }
        let color = if selected {
            if visuals.dark_mode { Color32::WHITE } else { Color32::from_gray(20) }
        } else {
            visuals.text_color()
        };
        painter.text(seg.center(), egui::Align2::CENTER_CENTER, *label, font.clone(), color);
        x += w;
    }
    response
}

/// Filled capsule button in the accent colour (the default action).
pub fn prominent(ui: &mut Ui, label: &str, fill: Color32) -> Response {
    let text = egui::RichText::new(label).strong().color(desktop_theme::on(fill));
    ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(84.0, 28.0)),
    )
}

/// Grey rounded button (secondary action).
pub fn plain(ui: &mut Ui, label: &str) -> Response {
    ui.add(
        egui::Button::new(label)
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 24.0)),
    )
}

/// Coloured status dot.
pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

/// A coloured, rounded message box (errors and notices).
pub fn banner(ui: &mut Ui, tint: Color32, text: &str) {
    ui.add_space(10.0);
    egui::Frame::new()
        .fill(tint.gamma_multiply(0.14))
        .stroke(Stroke::new(0.5_f32, tint.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(GROUP_RADIUS))
        .inner_margin(egui::Margin::symmetric(ROW_PAD_X as i8, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                dot(ui, tint);
                ui.label(text);
            });
        });
}

/// Semantic colours for a status.
pub fn status_color(ac: &Accents, kind: StatusKind) -> Color32 {
    match kind {
        StatusKind::Off => ac.muted,
        StatusKind::Waiting => ac.warn,
        StatusKind::On => ac.ok,
        StatusKind::Error => ac.bad,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Off,
    Waiting,
    On,
    Error,
}

/// Background of an off switch or a segmented control: a step away from
/// the group fill toward the text colour, so it shows on any theme.
fn track_color(visuals: &egui::Visuals) -> Color32 {
    lerp(visuals.faint_bg_color, visuals.text_color(), 0.16)
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()))
}
