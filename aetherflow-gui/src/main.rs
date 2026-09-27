//! AetherFlow control panel. The window starts and stops a session.
//! It does not capture or inject.

mod desktop_theme;
mod layout;

use aetherflow::config::GuiConfig;
use aetherflow::{
    data_dir, own_fingerprint, save_peer, spawn_session, LinkMode, MachineRole, SessionConfig,
    SessionHandle, SessionPhase,
};
use eframe::egui;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const LOG_CAP: usize = 500;

struct LogBuf(Arc<Mutex<VecDeque<String>>>);

struct MsgVisitor(String);

impl tracing::field::Visit for MsgVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LogBuf {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut visitor = MsgVisitor(String::new());
        event.record(&mut visitor);
        let line = format!(
            "{} {}",
            event.metadata().target(),
            visitor.0.trim_matches('"')
        );
        let mut q = self.0.lock().unwrap();
        if q.len() >= LOG_CAP {
            q.pop_front();
        }
        q.push_back(line);
    }
}

struct App {
    cfg: GuiConfig,
    data_dir: std::path::PathBuf,
    rt: tokio::runtime::Handle,
    session: Option<SessionHandle>,
    fingerprint: String,
    pair_name: String,
    pair_fingerprint: String,
    last_error: Option<String>,
    show_log: bool,
    log: Arc<Mutex<VecDeque<String>>>,
    layout_drag: Option<egui::Pos2>,
}

impl App {
    /// Short status word, detail line, and the colour that goes with it.
    fn status(&self, ac: &desktop_theme::Accents) -> (&'static str, String, egui::Color32) {
        let phase = self.session.as_ref().map(|h| h.phase());
        match phase {
            None | Some(SessionPhase::Idle) => ("Stopped", "Not sharing input.".into(), ac.muted),
            Some(SessionPhase::Listening { addr }) => {
                ("Waiting", format!("Listening on {addr}"), ac.warn)
            }
            Some(SessionPhase::Connecting { peer }) => {
                ("Connecting", format!("Reaching {peer}…"), ac.warn)
            }
            Some(SessionPhase::Relaying { peer }) => {
                ("Connected", format!("Sharing input with {peer}"), ac.ok)
            }
            Some(SessionPhase::Error { message }) => ("Error", message, ac.bad),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ac: &desktop_theme::Accents) {
        let busy = self.session.is_some();
        let (word, detail, tint) = self.status(ac);

        // Header: title left, status pill right.
        ui.horizontal(|ui| {
            ui.heading("AetherFlow");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                pill(ui, word, tint);
            });
        });
        ui.label(egui::RichText::new("Share one keyboard and mouse between computers.").weak());
        ui.add_space(4.0);

        card(ui, "Session", |ui| {
            ui.label(detail);
            if let Some(err) = self.last_error.clone() {
                ui.colored_label(ac.bad, err);
            }
            ui.horizontal(|ui| {
                let (label, fill) = if busy { ("Stop", ac.bad) } else { ("Start", ac.accent) };
                let button = egui::Button::new(
                    egui::RichText::new(label).strong().color(desktop_theme::on(fill)),
                )
                .fill(fill)
                .min_size(egui::vec2(110.0, 32.0));
                if ui.add(button).clicked() {
                    if busy {
                        if let Some(handle) = &self.session {
                            handle.stop();
                        }
                    } else {
                        self.start();
                    }
                }
                ui.label(egui::RichText::new("Stop any command-line session first.").small().weak());
            });
        });

        card(ui, "This computer", |ui| {
            egui::Grid::new("me").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.cfg.screen_name);
                ui.end_row();
                ui.label("Fingerprint");
                ui.horizontal(|ui| {
                    ui.monospace(&self.fingerprint);
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(self.fingerprint.clone());
                    }
                });
                ui.end_row();
            });
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.cfg.role, MachineRole::Host, "Host");
                ui.selectable_value(&mut self.cfg.role, MachineRole::Client, "Client");
            });
            ui.label(
                egui::RichText::new(match self.cfg.role {
                    MachineRole::Host => "This computer has the keyboard and mouse.",
                    MachineRole::Client => "Another computer controls this one.",
                })
                .small()
                .weak(),
            );
        });

        card(ui, "Connection", |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.cfg.mode, LinkMode::Listen, "Listen");
                ui.selectable_value(&mut self.cfg.mode, LinkMode::Connect, "Connect");
            });
            egui::Grid::new("link").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                match self.cfg.mode {
                    LinkMode::Listen => {
                        ui.label("Address");
                        ui.text_edit_singleline(&mut self.cfg.listen_addr);
                        ui.end_row();
                    }
                    LinkMode::Connect => {
                        ui.label("Host");
                        ui.text_edit_singleline(&mut self.cfg.connect_host);
                        ui.end_row();
                        ui.label("Port");
                        let mut port = self.cfg.connect_port.to_string();
                        if ui
                            .add(egui::TextEdit::singleline(&mut port).desired_width(80.0))
                            .changed()
                        {
                            if let Ok(n) = port.parse() {
                                self.cfg.connect_port = n;
                            }
                        }
                        ui.end_row();
                        ui.label("Peer name");
                        ui.text_edit_singleline(&mut self.cfg.peer_name);
                        ui.end_row();
                    }
                }
            });
        });

        card(ui, "Screen layout", |ui| {
            layout::show(ui, &mut self.cfg.edge, &mut self.layout_drag);
        });

        card(ui, "Options", |ui| {
            ui.checkbox(&mut self.cfg.clipboard, "Share clipboard");
            ui.add_enabled(
                self.cfg.role == MachineRole::Client,
                egui::Checkbox::new(&mut self.cfg.flatten_mac_accel, "Flatten Mac pointer acceleration"),
            )
            .on_hover_text(
                "For a computer being controlled. Softens fast mouse flicks that come from a Mac's \
                 acceleration curve. It only applies when the host is a Mac; a Linux or Windows \
                 host is always moved 1:1. Turn off for plain 1:1 motion from every host.",
            );
            ui.checkbox(&mut self.cfg.numpad, "Number pad — digits from a keyboard that has one");
            ui.horizontal(|ui| {
                ui.label("Layout if the other computer doesn't report one");
                egui::ComboBox::from_id_salt("layout_fallback")
                    .selected_text(if self.cfg.keyboard_layout.is_empty() {
                        "us".to_string()
                    } else {
                        self.cfg.keyboard_layout.clone()
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.cfg.keyboard_layout, String::new(), "us");
                        for name in [
                            "gb", "de", "fr", "es", "it", "pt", "ca", "ch", "nl", "se", "no", "dk",
                            "fi", "pl", "ru", "jp",
                        ] {
                            ui.selectable_value(&mut self.cfg.keyboard_layout, name.to_string(), name);
                        }
                    });
            });
        });

        card(ui, "Pair a computer", |ui| {
            egui::Grid::new("pair").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.pair_name);
                ui.end_row();
                ui.label("Fingerprint");
                ui.text_edit_singleline(&mut self.pair_fingerprint);
                ui.end_row();
            });
            if ui.button("Save peer").clicked() {
                match save_peer(&self.data_dir, &self.pair_name, &self.pair_fingerprint) {
                    Ok(()) => {
                        self.cfg.peer_name = self.pair_name.trim().to_string();
                        self.last_error = None;
                    }
                    Err(e) => self.last_error = Some(e.to_string()),
                }
            }
        });

        card(ui, "Log", |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.show_log, "Show");
                if self.show_log && ui.button("Clear").clicked() {
                    self.log.lock().unwrap().clear();
                }
            });
            if self.show_log {
                egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .corner_radius(6.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(200.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in self.log.lock().unwrap().iter() {
                                    ui.label(egui::RichText::new(line).monospace().small());
                                }
                            });
                    });
            }
        });
    }

    fn start(&mut self) {
        self.last_error = None;
        if std::env::var_os("WAYLAND_DISPLAY").is_none() && cfg!(target_os = "linux") {
            self.last_error = Some(
                "Not in a Wayland session. Launch AetherFlow from Hyprland, not from SSH or a system service."
                    .into(),
            );
            return;
        }
        if let Err(e) = aetherflow::config::save(&self.data_dir, &self.cfg) {
            self.last_error = Some(e.to_string());
            return;
        }
        let edge = match self.cfg.edge() {
            Ok(edge) => edge,
            Err(e) => {
                self.last_error = Some(e.to_string());
                return;
            }
        };
        let cfg = SessionConfig {
            screen_name: self.cfg.screen_name.clone(),
            mode: self.cfg.mode,
            listen_addr: self.cfg.listen_addr.clone(),
            connect_host: self.cfg.connect_host.clone(),
            connect_port: self.cfg.connect_port,
            peer_name: self.cfg.peer_name.clone(),
            role: self.cfg.role,
            edge,
            clipboard: self.cfg.clipboard,
            flatten_mac_accel: self.cfg.flatten_mac_accel,
            sync_dir: None,
            numpad: self.cfg.numpad,
        };
        self.session = Some(spawn_session(cfg, &self.rt));
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        desktop_theme::apply(ctx);
        let finished = self.session.as_ref().map(|handle| handle.phase());
        match finished {
            Some(SessionPhase::Error { message }) => {
                self.last_error = Some(message);
                self.session = None;
            }
            Some(SessionPhase::Idle) => self.session = None,
            _ => {}
        }

        let ac = desktop_theme::accents(&ctx.style().visuals);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(ctx.style().visuals.panel_fill).inner_margin(16.0))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    self.ui(ui, &ac);
                });
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(handle) = &self.session {
            handle.stop();
        }
        let _ = aetherflow::config::save(&self.data_dir, &self.cfg);
    }
}

/// A titled, rounded section.
fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    let tint = desktop_theme::accents(ui.visuals()).muted;
    ui.label(egui::RichText::new(title.to_uppercase()).small().strong().color(tint));
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(8.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// Coloured dot plus label in a rounded capsule.
fn pill(ui: &mut egui::Ui, text: &str, tint: egui::Color32) {
    egui::Frame::new()
        .fill(tint.gamma_multiply(0.18))
        .stroke(egui::Stroke::new(1.0_f32, tint.gamma_multiply(0.6)))
        .corner_radius(99.0)
        .inner_margin(egui::Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, tint);
                ui.label(egui::RichText::new(text).strong().color(ui.visuals().text_color()));
            });
        });
}

fn main() -> eframe::Result<()> {
    let log: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let layer = LogBuf(log.clone());
    use tracing_subscriber::prelude::*;
    tracing_subscriber::registry()
        .with(layer)
        .with(
            tracing_subscriber::fmt::layer()
                .with_filter(tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    // Process lifetime. Dropping the runtime on the UI thread is wrong.
    let _rt = Box::leak(Box::new(rt));

    let dir = data_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let (cfg, load_error) = match aetherflow::config::load(&dir) {
        Ok(cfg) => (cfg, None),
        Err(e) => (GuiConfig::default(), Some(e.to_string())),
    };
    let fingerprint = own_fingerprint(&dir).unwrap_or_else(|e| format!("unavailable: {e}"));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([700.0, 780.0])
            .with_min_inner_size([620.0, 480.0])
            .with_title("AetherFlow"),
        ..Default::default()
    };
    let log_for_app = log;
    eframe::run_native(
        "AetherFlow",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(App {
                cfg,
                data_dir: dir,
                rt: handle,
                session: None,
                fingerprint,
                pair_name: String::new(),
                pair_fingerprint: String::new(),
                last_error: load_error,
                show_log: false,
                log: log_for_app,
                layout_drag: None,
            }))
        }),
    )
}
