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
    fn phase_label(&self) -> String {
        match &self.session {
            None => "Idle".into(),
            Some(handle) => match handle.phase() {
                SessionPhase::Idle => "Idle".into(),
                SessionPhase::Listening { addr } => format!("Listening on {addr}"),
                SessionPhase::Connecting { peer } => format!("Connecting to {peer}"),
                SessionPhase::Relaying { peer } => format!("Relaying with {peer}"),
                SessionPhase::Error { message } => format!("Error: {message}"),
            },
        }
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

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("AetherFlow");
            ui.label(self.phase_label());
            if let Some(err) = &self.last_error {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
            ui.label("If a command-line session is already running, stop it before Start.");

            ui.horizontal(|ui| {
                let busy = self.session.is_some();
                if ui.add_enabled(!busy, egui::Button::new("Start")).clicked() {
                    self.start();
                }
                if ui.add_enabled(busy, egui::Button::new("Stop")).clicked() {
                    if let Some(handle) = &self.session {
                        handle.stop();
                    }
                }
            });

            ui.separator();
            ui.label("This machine");
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.cfg.screen_name);
            });
            ui.horizontal(|ui| {
                ui.monospace(&self.fingerprint);
                if ui.button("Copy fingerprint").clicked() {
                    ui.ctx().copy_text(self.fingerprint.clone());
                }
            });

            ui.separator();
            ui.label("Link");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.cfg.mode, LinkMode::Listen, "Listen");
                ui.radio_value(&mut self.cfg.mode, LinkMode::Connect, "Connect");
            });
            match self.cfg.mode {
                LinkMode::Listen => {
                    ui.horizontal(|ui| {
                        ui.label("Address");
                        ui.text_edit_singleline(&mut self.cfg.listen_addr);
                    });
                }
                LinkMode::Connect => {
                    ui.horizontal(|ui| {
                        ui.label("Host");
                        ui.text_edit_singleline(&mut self.cfg.connect_host);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Port");
                        let mut port = self.cfg.connect_port.to_string();
                        if ui.text_edit_singleline(&mut port).changed() {
                            if let Ok(n) = port.parse() {
                                self.cfg.connect_port = n;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Peer name");
                        ui.text_edit_singleline(&mut self.cfg.peer_name);
                    });
                }
            }

            ui.separator();
            ui.label("Role");
            ui.radio_value(
                &mut self.cfg.role,
                MachineRole::Host,
                "Host — This computer has the keyboard",
            );
            ui.radio_value(
                &mut self.cfg.role,
                MachineRole::Client,
                "Client — Control this computer",
            );

            ui.separator();
            layout::show(ui, &mut self.cfg.edge, &mut self.layout_drag);
            ui.checkbox(&mut self.cfg.clipboard, "Clipboard");
            ui.checkbox(
                &mut self.cfg.numpad,
                "Number pad — digits from a keyboard that has one",
            );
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
                        ui.selectable_value(
                            &mut self.cfg.keyboard_layout,
                            name.to_string(),
                            name,
                        );
                    }
                });

            ui.separator();
            ui.checkbox(&mut self.show_log, "Log view");
            if self.show_log {
                ui.horizontal(|ui| {
                    if ui.button("Clear").clicked() {
                        self.log.lock().unwrap().clear();
                    }
                    ui.label("Session lines only. Clear does not delete a log file.");
                });
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let lines = self.log.lock().unwrap();
                        for line in lines.iter() {
                            ui.monospace(line);
                        }
                    });
            }

            ui.separator();
            ui.label("Pair");
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.pair_name);
            });
            ui.horizontal(|ui| {
                ui.label("Fingerprint");
                ui.text_edit_singleline(&mut self.pair_fingerprint);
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
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(handle) = &self.session {
            handle.stop();
        }
        let _ = aetherflow::config::save(&self.data_dir, &self.cfg);
    }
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
            .with_inner_size([520.0, 640.0])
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
