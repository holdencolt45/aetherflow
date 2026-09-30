//! AetherFlow control panel. The window starts and stops a session, or,
//! once AetherFlow runs as a background service, controls that service.
//! It does not capture or inject itself.
//!
//! `aetherflow-gui --service` runs the session headless from `gui.toml`;
//! that is what the LaunchAgent / systemd unit starts.

mod desktop_theme;
mod layout;
mod permissions;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(target_os = "macos")]
mod tray_mac;
#[cfg(target_os = "windows")]
mod tray_win;
mod widgets;

use aetherflow::config::GuiConfig;
use aetherflow::service::{self, SERVICE_ARG};
use aetherflow::{
    data_dir, list_peers, own_fingerprint, remove_peer, save_peer, spawn_session, LinkMode,
    MachineRole, SessionHandle, SessionPhase,
};
use eframe::egui;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use widgets::{Group, StatusKind};

const LOG_CAP: usize = 500;
/// How often the window asks launchd/systemd whether the service is up.
const SERVICE_POLL: Duration = Duration::from_secs(2);

/// The keyboard profile picker does something only where the host reports
/// its keyboards: macOS and Linux.
const KEYBOARD_PICKER: bool = cfg!(any(target_os = "macos", target_os = "linux"));

const ICON_PNG: &[u8] = if cfg!(target_os = "macos") {
    include_bytes!("../assets/icon-macos-256.png")
} else {
    include_bytes!("../assets/icon-256.png")
};

/// Held for as long as this process shows a window.
static WINDOW_LOCK: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

fn window_lock_path() -> PathBuf {
    data_dir().unwrap_or_else(|_| PathBuf::from(".")).join("window.lock")
}

/// Claim the right to show the window. False when another one is open.
fn claim_window() -> bool {
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(window_lock_path())
    else {
        // Cannot tell; better a second window than none.
        return true;
    };
    match file.try_lock() {
        Ok(()) => WINDOW_LOCK.set(file).is_ok(),
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(_) => true,
    }
}

/// Whether some process has the window open (asked from the service).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn window_is_open() -> bool {
    let Ok(file) = std::fs::OpenOptions::new().read(true).open(window_lock_path()) else {
        return false;
    };
    matches!(file.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock))
}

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

/// What the window knows about the background service.
#[derive(Default)]
struct ServiceView {
    installed: bool,
    running: bool,
    phase: Option<SessionPhase>,
    peer_displays: Vec<aetherflow::displays::Display>,
    arrangement_edge: Option<String>,
    checked: Option<Instant>,
}

struct PairDraft {
    name: String,
    fingerprint: String,
    error: Option<String>,
}

struct App {
    cfg: GuiConfig,
    /// Settings the running session was started with.
    running_cfg: Option<GuiConfig>,
    data_dir: PathBuf,
    rt: tokio::runtime::Handle,
    session: Option<SessionHandle>,
    notifier: service::Notifier,
    fingerprint: String,
    peers: Vec<(String, String)>,
    pair: Option<PairDraft>,
    ask_service: bool,
    last_error: Option<String>,
    show_log: bool,
    log: Arc<Mutex<VecDeque<String>>>,
    service_log: Vec<String>,
    service_log_read: Option<Instant>,
    layout_drag: Option<egui::Pos2>,
    logo: Option<egui::TextureHandle>,
    service: ServiceView,
    permissions: Option<permissions::Permissions>,
    permissions_checked: Option<Instant>,
    permissions_requested: bool,
    /// Keyboards attached now, refreshed every few seconds (macOS only).
    keyboards: Vec<aetherflow_platform::keyboards::Detected>,
    keyboards_checked: Option<Instant>,
    #[cfg(target_os = "windows")]
    tray: Option<tray_win::WinTray>,
}

impl App {
    fn uses_service(&self) -> bool {
        self.service.installed
    }

    /// The session's phase, from the service or from this window.
    fn phase(&self) -> Option<SessionPhase> {
        if self.uses_service() {
            if self.service.running {
                self.service.phase.clone().or(Some(SessionPhase::Idle))
            } else {
                None
            }
        } else {
            self.session.as_ref().map(|h| h.phase())
        }
    }

    /// The other computer's displays, from the service or from this window.
    fn peer_displays(&self) -> Vec<aetherflow::displays::Display> {
        if self.uses_service() {
            self.service.peer_displays.clone()
        } else {
            self.session.as_ref().map(|h| h.peer_displays()).unwrap_or_default()
        }
    }

    /// On a client: the side the host says the other computer sits on.
    fn arrangement_edge(&self) -> Option<String> {
        if self.uses_service() {
            self.service.arrangement_edge.clone()
        } else {
            self.session.as_ref().and_then(|h| h.arrangement_edge())
        }
    }

    fn running(&self) -> bool {
        if self.uses_service() {
            self.service.running
        } else {
            self.session.is_some()
        }
    }

    fn refresh_service(&mut self, force: bool) {
        let due = self
            .service
            .checked
            .is_none_or(|at| at.elapsed() >= SERVICE_POLL);
        if !force && !due {
            // Status file is cheap; re-read it every frame.
            if self.service.running {
                let status = service::read_status(&self.data_dir);
                self.service.phase = status.as_ref().map(|s| s.phase.clone());
                self.service.arrangement_edge = status.as_ref().and_then(|s| s.arrangement_edge.clone());
                self.service.peer_displays = status.map(|s| s.peer_displays).unwrap_or_default();
            }
            return;
        }
        self.service.installed = service::is_installed();
        self.service.running = self.service.installed && service::is_running();
        let status = if self.service.running {
            service::read_status(&self.data_dir)
        } else {
            None
        };
        self.service.phase = status.as_ref().map(|s| s.phase.clone());
        self.service.arrangement_edge = status.as_ref().and_then(|s| s.arrangement_edge.clone());
        self.service.peer_displays = status.map(|s| s.peer_displays).unwrap_or_default();
        self.service.checked = Some(Instant::now());
    }

    /// Word, detail line, and kind for the header.
    fn status(&self) -> (String, String, StatusKind) {
        let port = self
            .cfg
            .listen_addr
            .rsplit(':')
            .next()
            .unwrap_or("24801")
            .to_string();
        if self.uses_service() && self.service.running && self.service.phase.is_none() {
            return (
                "Starting".into(),
                "The background service is starting.".into(),
                StatusKind::Waiting,
            );
        }
        match self.phase() {
            None | Some(SessionPhase::Idle) => (
                "Off".into(),
                if self.uses_service() {
                    "The background service is stopped.".into()
                } else {
                    "Not sharing your keyboard and mouse.".into()
                },
                StatusKind::Off,
            ),
            Some(SessionPhase::Listening { .. }) => (
                "Waiting".into(),
                format!("Waiting for the other computer on port {port}."),
                StatusKind::Waiting,
            ),
            Some(SessionPhase::Connecting { peer }) => (
                "Connecting".into(),
                format!("Reaching {peer}…"),
                StatusKind::Waiting,
            ),
            Some(SessionPhase::Relaying { peer }) => (
                "Connected".into(),
                format!("Sharing keyboard and mouse with {peer}."),
                StatusKind::On,
            ),
            Some(SessionPhase::Retrying { message, secs }) => (
                "Reconnecting".into(),
                format!("{} Trying again in {secs}s.", sentence(&message)),
                StatusKind::Waiting,
            ),
            Some(SessionPhase::Error { message }) => {
                ("Stopped".into(), sentence(&message), StatusKind::Error)
            }
        }
    }

    fn start(&mut self) {
        self.last_error = None;
        if let Err(e) = aetherflow::config::save(&self.data_dir, &self.cfg) {
            self.last_error = Some(e.to_string());
            return;
        }
        if self.uses_service() {
            match service::start() {
                Ok(()) => self.running_cfg = Some(self.cfg.clone()),
                Err(e) => self.last_error = Some(format!("Could not start the service: {e:#}")),
            }
            self.refresh_service(true);
            return;
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_none() && cfg!(target_os = "linux") {
            self.last_error = Some(
                "Not in a Wayland session. Launch AetherFlow from your desktop, not from SSH."
                    .into(),
            );
            return;
        }
        match self.cfg.session_config() {
            Ok(cfg) => {
                self.session = Some(spawn_session(cfg, &self.rt));
                self.running_cfg = Some(self.cfg.clone());
            }
            Err(e) => self.last_error = Some(e.to_string()),
        }
    }

    fn stop(&mut self) {
        if self.uses_service() {
            if let Err(e) = service::stop() {
                self.last_error = Some(format!("Could not stop the service: {e:#}"));
            }
            self.refresh_service(true);
        } else if let Some(handle) = &self.session {
            handle.stop();
        }
        self.running_cfg = None;
    }

    /// Turn the background service on or off.
    fn set_service(&mut self, on: bool) {
        self.last_error = None;
        let result = if on {
            let was_running = self.session.is_some();
            if let Some(handle) = self.session.take() {
                handle.stop();
            }
            aetherflow::config::save(&self.data_dir, &self.cfg)
                .and_then(|()| {
                    let exe = std::env::current_exe()?;
                    service::install(&exe, &self.data_dir, self.cfg.restart_on_failure)
                })
                .and_then(|()| {
                    if was_running || self.cfg.service_prompted {
                        service::start()
                    } else {
                        Ok(())
                    }
                })
        } else {
            service::uninstall()
        };
        if let Err(e) = result {
            self.last_error = Some(format!("{e:#}"));
        }
        self.refresh_service(true);
        if self.service.running {
            self.running_cfg = Some(self.cfg.clone());
        }
    }

    /// Rewrite the service definition after the restart option changed.
    fn update_restart_policy(&mut self) {
        let _ = aetherflow::config::save(&self.data_dir, &self.cfg);
        if !self.uses_service() {
            return;
        }
        let was_running = self.service.running;
        let result = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| service::install(&exe, &self.data_dir, self.cfg.restart_on_failure))
            .and_then(|()| if was_running { service::start() } else { Ok(()) });
        if let Err(e) = result {
            self.last_error = Some(format!("{e:#}"));
        }
        self.refresh_service(true);
    }

    /// Re-read the attached keyboards every few seconds, so the picker can
    /// say which one Auto found.
    fn refresh_keyboards(&mut self) {
        if !KEYBOARD_PICKER {
            return;
        }
        if self.keyboards_checked.is_some_and(|at| at.elapsed() < SERVICE_POLL) {
            return;
        }
        self.keyboards = aetherflow::detected_keyboards();
        self.keyboards_checked = Some(Instant::now());
    }

    /// Re-check macOS permissions every couple of seconds; the first time
    /// something is missing, ask macOS to prompt for it.
    fn refresh_permissions(&mut self) {
        let due = self
            .permissions_checked
            .is_none_or(|at| at.elapsed() >= SERVICE_POLL);
        if !due {
            return;
        }
        let before = self.permissions;
        self.permissions = permissions::check();
        self.permissions_checked = Some(Instant::now());
        if let Some(now) = self.permissions {
            if !now.all() && !self.permissions_requested {
                self.permissions_requested = true;
                permissions::request(now);
            }
            // Just granted while the service waits: restart it so it picks
            // the permission up now rather than on its next retry.
            let newly_granted = before.is_some_and(|b| !b.all()) && now.all();
            if newly_granted && self.uses_service() && self.service.running {
                let _ = service::start();
            }
        }
    }

    fn permissions_ui(&mut self, ui: &mut egui::Ui, ac: &desktop_theme::Accents) {
        let Some(p) = self.permissions else {
            return;
        };
        if p.all() {
            return;
        }
        widgets::banner(
            ui,
            ac.warn,
            "AetherFlow needs permission to use this Mac's keyboard and mouse. Turn it on for \
             both items below, then come back. It starts working as soon as both are on.",
        );
        widgets::section(ui, "Permissions", |g| {
            for (name, granted, open) in [
                ("Accessibility", p.accessibility, permissions::open_accessibility as fn()),
                ("Input Monitoring", p.input_monitoring, permissions::open_input_monitoring as fn()),
            ] {
                g.row(name, |ui| {
                    if granted {
                        ui.label(egui::RichText::new("Allowed").color(ac.ok));
                    } else {
                        if widgets::plain(ui, "Open Settings…").clicked() {
                            open();
                        }
                        ui.label(egui::RichText::new("Not allowed").color(ac.bad));
                    }
                });
            }
        });
    }

    fn reload_peers(&mut self) {
        self.peers = list_peers(&self.data_dir);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ac: &desktop_theme::Accents) {
        self.header(ui, ac);

        if let Some(err) = self.last_error.clone() {
            widgets::banner(ui, ac.bad, &err);
        }
        self.permissions_ui(ui, ac);
        if self.running()
            && self
                .running_cfg
                .as_ref()
                .is_some_and(|running| running != &self.cfg)
        {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Settings changed.").weak());
                if widgets::plain(ui, "Restart to Apply").clicked() {
                    self.stop();
                    if let Some(handle) = self.session.take() {
                        handle.stop();
                    }
                    self.start();
                }
            });
        }

        self.this_computer(ui);
        self.connection(ui);

        widgets::section(ui, "Arrangement", |g| {
            {
                let peer = self.peer_displays();
                // The host owns the arrangement. A client shows what the host
                // reported, or its saved setting until it has connected.
                let locked = self.cfg.role == MachineRole::Client;
                let mut edge = match (locked, self.arrangement_edge()) {
                    (true, Some(reported)) => reported,
                    _ => self.cfg.edge.clone(),
                };
                g.full(|ui| layout::show(ui, &mut edge, &mut self.layout_drag, &peer, locked));
                if !locked {
                    self.cfg.edge = edge;
                }
            }
        });

        self.options(ui);
        self.background(ui);
        self.paired(ui);
        self.activity(ui);
        ui.add_space(16.0);
    }

    fn header(&mut self, ui: &mut egui::Ui, ac: &desktop_theme::Accents) {
        let (word, detail, kind) = self.status();
        let running = self.running();
        let width = ui.available_width();
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                ui.add(egui::Image::new(logo).fit_to_exact_size(egui::vec2(56.0, 56.0)));
            }
            // Title and status take what the button leaves; long status
            // text wraps instead of widening the page.
            let text_width = (width - 56.0 - 120.0).max(120.0);
            ui.vertical(|ui| {
                ui.set_width(text_width);
                ui.add_space(4.0);
                ui.label(egui::RichText::new("AetherFlow").heading().strong());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    widgets::dot(ui, widgets::status_color(ac, kind));
                    ui.label(egui::RichText::new(word).strong());
                });
                ui.add(egui::Label::new(egui::RichText::new(detail).weak()).wrap());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (label, fill) = if running {
                    ("Stop", ac.bad)
                } else {
                    ("Start", ac.accent)
                };
                if widgets::prominent(ui, label, fill).clicked() {
                    if running {
                        self.stop();
                    } else {
                        self.start();
                    }
                }
            });
        });
    }

    fn this_computer(&mut self, ui: &mut egui::Ui) {
        let title = if cfg!(target_os = "macos") {
            "This Mac"
        } else {
            "This Computer"
        };
        let fingerprint = self.fingerprint.clone();
        widgets::section(ui, title, |g: &mut Group| {
            g.row("Name", |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.cfg.screen_name).desired_width(200.0))
            });
            g.row_with_detail(
                "Role",
                Some(match self.cfg.role {
                    MachineRole::Host => "Your keyboard and mouse control the other computer.",
                    MachineRole::Client => "The other computer's keyboard and mouse control this one.",
                }),
                |ui| {
                    widgets::segmented(
                        ui,
                        &mut self.cfg.role,
                        &[(MachineRole::Host, "Share Mine"), (MachineRole::Client, "Be Controlled")],
                    )
                },
            );
            g.row_with_detail("Security Key", Some("Enter this on the other computer to pair."), |ui| {
                if widgets::plain(ui, "Copy").clicked() {
                    ui.ctx().copy_text(fingerprint.clone());
                }
                ui.label(egui::RichText::new(short_key(&fingerprint)).monospace().weak())
                    .on_hover_text(&fingerprint);
            });
        });
    }

    fn connection(&mut self, ui: &mut egui::Ui) {
        let peers = self.peers.clone();
        widgets::section(ui, "Connection", |g| {
            g.row_with_detail(
                "How to Connect",
                Some(match self.cfg.mode {
                    LinkMode::Listen => "The other computer connects to this one.",
                    LinkMode::Connect => "This computer connects to the other one.",
                }),
                |ui| {
                    widgets::segmented(
                        ui,
                        &mut self.cfg.mode,
                        &[(LinkMode::Listen, "Wait"), (LinkMode::Connect, "Connect")],
                    )
                },
            );
            match self.cfg.mode {
                LinkMode::Listen => {
                    g.row("Port", |ui| {
                        let mut port = self
                            .cfg
                            .listen_addr
                            .rsplit(':')
                            .next()
                            .unwrap_or("24801")
                            .to_string();
                        let r = ui.add(egui::TextEdit::singleline(&mut port).desired_width(70.0));
                        if r.changed() {
                            if let Ok(n) = port.trim().parse::<u16>() {
                                self.cfg.listen_addr = format!("0.0.0.0:{n}");
                            }
                        }
                    });
                }
                LinkMode::Connect => {
                    g.row("Computer", |ui| {
                        let known = peers.iter().any(|(n, _)| n.eq_ignore_ascii_case(&self.cfg.peer_name));
                        let shown = if self.cfg.peer_name.is_empty() {
                            "Choose…".to_string()
                        } else if known {
                            self.cfg.peer_name.clone()
                        } else {
                            format!("{} (not paired)", self.cfg.peer_name)
                        };
                        egui::ComboBox::from_id_salt("peer")
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                for (name, _) in &peers {
                                    ui.selectable_value(&mut self.cfg.peer_name, name.clone(), name);
                                }
                                if peers.is_empty() {
                                    ui.label("No paired computers yet.");
                                }
                            });
                    });
                    g.row("Address", |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg.connect_host)
                                .hint_text("192.168.1.20 or name.local")
                                .desired_width(200.0),
                        )
                    });
                    g.row("Port", |ui| {
                        let mut port = self.cfg.connect_port.to_string();
                        if ui
                            .add(egui::TextEdit::singleline(&mut port).desired_width(70.0))
                            .changed()
                        {
                            if let Ok(n) = port.trim().parse() {
                                self.cfg.connect_port = n;
                            }
                        }
                    });
                }
            }
        });
    }

    /// Which keyboard profile the host uses. Auto reads the attached
    /// keyboards; naming one overrides it.
    fn keyboard_profile_row(&mut self, g: &mut widgets::Group<'_>) {
        use aetherflow_platform::keyboards::{self, AUTO};
        let host = self.cfg.role == MachineRole::Host;
        let detected = keyboards::resolve(AUTO, &self.keyboards);
        let auto_label = format!("Auto ({})", detected.name);
        let selected = match self.cfg.keyboard_profile.as_str() {
            "" | AUTO => auto_label.clone(),
            id => keyboards::find(id).map_or_else(|| auto_label.clone(), |p| p.name.clone()),
        };
        let detail = if host {
            "Which keyboard's keys to share. Auto picks from the keyboards plugged in."
        } else {
            "The computer with the keyboard and mouse sets this."
        };
        g.row_with_detail("Keyboard", Some(detail), |ui| {
            ui.add_enabled_ui(host, |ui| {
                egui::ComboBox::from_id_salt("keyboard_profile")
                    .selected_text(selected)
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.cfg.keyboard_profile, AUTO.to_string(), auto_label);
                        for p in keyboards::profiles() {
                            ui.selectable_value(&mut self.cfg.keyboard_profile, p.id.clone(), p.name.clone());
                        }
                    });
            });
        });
    }

    fn options(&mut self, ui: &mut egui::Ui) {
        self.refresh_keyboards();
        let client = self.cfg.role == MachineRole::Client;
        widgets::section(ui, "Options", |g| {
            g.row("Share Clipboard", |ui| widgets::switch(ui, &mut self.cfg.clipboard));
            g.row_with_detail(
                "Smooth Mac Pointer Acceleration",
                Some("When a Mac controls this computer. Off moves the pointer 1:1."),
                |ui| widgets::switch_enabled(ui, &mut self.cfg.flatten_mac_accel, client),
            );
            g.row_with_detail(
                "Number Pad Types Digits",
                Some("Keeps Num Lock on for the computer being controlled."),
                |ui| widgets::switch(ui, &mut self.cfg.numpad),
            );
            if KEYBOARD_PICKER {
                self.keyboard_profile_row(g);
            }
            g.row_with_detail(
                "Keyboard Layout",
                Some("Used when the other computer doesn't report one."),
                |ui| {
                    egui::ComboBox::from_id_salt("layout_fallback")
                        .selected_text(if self.cfg.keyboard_layout.is_empty() {
                            "us".to_string()
                        } else {
                            self.cfg.keyboard_layout.clone()
                        })
                        .width(90.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.cfg.keyboard_layout, String::new(), "us");
                            for name in [
                                "gb", "de", "fr", "es", "it", "pt", "ca", "ch", "nl", "se", "no",
                                "dk", "fi", "pl", "ru", "jp",
                            ] {
                                ui.selectable_value(&mut self.cfg.keyboard_layout, name.to_string(), name);
                            }
                        });
                },
            );
        });
    }

    fn background(&mut self, ui: &mut egui::Ui) {
        if !service::supported() {
            return;
        }
        let mut on = self.service.installed;
        let mut restart = self.cfg.restart_on_failure;
        let state = match (self.service.installed, self.service.running) {
            (false, _) => "Off",
            (true, true) => "Running",
            (true, false) => "Stopped",
        };
        widgets::section(ui, "Background", |g| {
            g.row_with_detail(
                "Run in Background",
                Some("Starts when you log in and keeps sharing after this window closes."),
                |ui| {
                    if widgets::switch(ui, &mut on).changed() {
                        self.set_service(on);
                    }
                },
            );
            g.row_with_detail(
                "Restart If It Stops",
                Some("Starts the service again if it quits with an error."),
                |ui| {
                    if widgets::switch_enabled(ui, &mut restart, self.service.installed).changed() {
                        self.cfg.restart_on_failure = restart;
                        self.update_restart_policy();
                    }
                },
            );
            g.row("Service", |ui| ui.label(egui::RichText::new(state).weak()));
        });
    }

    fn paired(&mut self, ui: &mut egui::Ui) {
        let peers = self.peers.clone();
        let mut forget: Option<String> = None;
        let mut open_pair = false;
        widgets::section(ui, "Paired Computers", |g| {
            for (name, fp) in &peers {
                g.row_with_detail(name, Some(&short_key(fp)), |ui| {
                    if widgets::plain(ui, "Remove").clicked() {
                        forget = Some(name.clone());
                    }
                });
            }
            if peers.is_empty() {
                g.row("No paired computers", |_| {});
            }
            g.row("", |ui| {
                if widgets::plain(ui, "Pair a Computer…").clicked() {
                    open_pair = true;
                }
            });
        });
        if let Some(name) = forget {
            if let Err(e) = remove_peer(&self.data_dir, &name) {
                self.last_error = Some(e.to_string());
            }
            self.reload_peers();
        }
        if open_pair {
            self.pair = Some(PairDraft {
                name: String::new(),
                fingerprint: String::new(),
                error: None,
            });
        }
    }

    fn activity(&mut self, ui: &mut egui::Ui) {
        if self.show_log && self.uses_service() {
            let due = self
                .service_log_read
                .is_none_or(|at| at.elapsed() > Duration::from_secs(1));
            if due {
                self.service_log = tail(&service::log_path(&self.data_dir), LOG_CAP);
                self.service_log_read = Some(Instant::now());
            }
        }
        let lines: Vec<String> = if self.uses_service() {
            self.service_log.clone()
        } else {
            self.log.lock().unwrap().iter().cloned().collect()
        };
        let mut show = self.show_log;
        let mut clear = false;
        widgets::section(ui, "Activity", |g| {
            g.row("Show Activity Log", |ui| widgets::switch(ui, &mut show));
            if show {
                g.full(|ui| {
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .corner_radius(6.0)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    for line in &lines {
                                        ui.label(egui::RichText::new(line).monospace().small());
                                    }
                                });
                        });
                    if !self.uses_service() && widgets::plain(ui, "Clear").clicked() {
                        clear = true;
                    }
                });
            }
        });
        self.show_log = show;
        if clear {
            self.log.lock().unwrap().clear();
        }
    }

    fn pair_sheet(&mut self, ctx: &egui::Context, ac: &desktop_theme::Accents) {
        let Some(draft) = self.pair.as_mut() else {
            return;
        };
        let mut close = false;
        let mut save = false;
        let fingerprint = self.fingerprint.clone();
        egui::Modal::new(egui::Id::new("pair")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(egui::RichText::new("Pair a Computer").strong().size(15.0));
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Open AetherFlow on the other computer and copy its Security Key here. \
                     Then enter this computer's key there.",
                )
                .weak(),
            );
            ui.add_space(8.0);
            ui.label("Name");
            ui.add(
                egui::TextEdit::singleline(&mut draft.name)
                    .hint_text("e.g. Studio")
                    .desired_width(f32::INFINITY),
            );
            ui.label("Security Key");
            ui.add(
                egui::TextEdit::singleline(&mut draft.fingerprint)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("64 characters")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("This computer's key:").small().weak());
                ui.label(egui::RichText::new(short_key(&fingerprint)).small().monospace().weak());
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(fingerprint.clone());
                }
            });
            if let Some(err) = &draft.error {
                ui.colored_label(ac.bad, err);
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::prominent(ui, "Pair", ac.accent).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    save = true;
                }
                if widgets::plain(ui, "Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        });
        if save {
            let fp: String = draft.fingerprint.chars().filter(|c| !c.is_whitespace()).collect();
            match save_peer(&self.data_dir, &draft.name, &fp) {
                Ok(()) => {
                    self.cfg.peer_name = draft.name.trim().to_string();
                    close = true;
                    self.reload_peers();
                }
                Err(e) => draft.error = Some(sentence(&e.to_string())),
            }
        }
        if close {
            self.pair = None;
        }
    }

    fn service_prompt(&mut self, ctx: &egui::Context, ac: &desktop_theme::Accents) {
        if !self.ask_service {
            return;
        }
        let mut answer: Option<bool> = None;
        egui::Modal::new(egui::Id::new("service-prompt")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.vertical_centered(|ui| {
                if let Some(logo) = &self.logo {
                    ui.add(egui::Image::new(logo).fit_to_exact_size(egui::vec2(64.0, 64.0)));
                }
                ui.label(egui::RichText::new("Run AetherFlow in the background?").strong().size(15.0));
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "AetherFlow can start when you log in and keep sharing your keyboard \
                         and mouse after this window is closed.",
                    )
                    .weak(),
                );
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                widgets::switch(ui, &mut self.cfg.restart_on_failure);
                ui.label("Restart automatically if it stops");
            });
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::prominent(ui, "Run in Background", ac.accent).clicked() {
                    answer = Some(true);
                }
                if widgets::plain(ui, "Not Now").clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(yes) = answer {
            self.ask_service = false;
            self.cfg.service_prompted = true;
            let _ = aetherflow::config::save(&self.data_dir, &self.cfg);
            if yes {
                self.set_service(true);
            }
        }
    }

    /// Post a notification when this window's own session connects or drops.
    fn notify_own_session(&mut self) {
        if self.uses_service() {
            return;
        }
        if let Some(phase) = self.session.as_ref().map(|h| h.phase()) {
            if let Some((title, body)) = self.notifier.update(&phase) {
                service::notify(&title, &body);
            }
        } else {
            self.notifier = service::Notifier::default();
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(250));
        desktop_theme::apply(ctx);
        self.refresh_service(false);
        self.refresh_permissions();
        self.notify_own_session();

        let finished = self.session.as_ref().map(|handle| handle.phase());
        match finished {
            Some(SessionPhase::Error { message }) => {
                self.last_error = Some(sentence(&message));
                self.session = None;
                self.running_cfg = None;
            }
            Some(SessionPhase::Idle) => {
                self.session = None;
                self.running_cfg = None;
            }
            _ => {}
        }

        // On Windows the window hides to the notification-area icon instead
        // of closing; the session keeps running. Quit is in the icon's menu.
        #[cfg(target_os = "windows")]
        {
            let (word, _, _) = self.status();
            if let Some(tray) = self.tray.as_mut() {
                tray.set_status(&word);
                if ctx.input(|i| i.viewport().close_requested()) && !tray.quit_requested() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    tray.hide_window();
                }
            }
        }

        // ⌘W closes the window, ⌘Q quits (Ctrl on Linux and Windows).
        let close_window = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::W))
        });
        let quit = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Q))
        });
        #[cfg(target_os = "windows")]
        if quit {
            if let Some(tray) = &self.tray {
                tray.request_quit();
            }
        }
        if close_window || quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let ac = desktop_theme::accents(&ctx.style().visuals);
        // The Mac title bar is transparent; leave room for its buttons.
        let top = if cfg!(target_os = "macos") { 30 } else { 16 };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ctx.style().visuals.panel_fill)
                    .inner_margin(egui::Margin { left: 20, right: 20, top, bottom: 0 }),
            )
            .show(ctx, |ui| {
                // Column width follows the window only, never the content,
                // so changing text cannot make the page jump sideways.
                let avail = ui.available_width() - 12.0;
                let width = avail.min(640.0);
                let pad = ((avail - width) / 2.0).max(0.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.add_space(pad);
                        ui.vertical(|ui| {
                            ui.set_width(width);
                            ui.set_max_width(width);
                            self.ui(ui, &ac);
                        });
                    });
                });
            });
        self.pair_sheet(ctx, &ac);
        self.service_prompt(ctx, &ac);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(handle) = &self.session {
            handle.stop();
        }
        let _ = aetherflow::config::save(&self.data_dir, &self.cfg);
    }
}

/// First 16 hex digits in groups of four, for display.
fn short_key(fp: &str) -> String {
    let groups: Vec<String> = fp
        .as_bytes()
        .chunks(4)
        .take(4)
        .map(|c| String::from_utf8_lossy(c).to_string())
        .collect();
    if fp.len() > 16 {
        format!("{} …", groups.join(" "))
    } else {
        groups.join(" ")
    }
}

/// Capitalised, with a full stop.
fn sentence(s: &str) -> String {
    let s = s.trim();
    let mut out: String = s
        .chars()
        .take(1)
        .flat_map(char::to_uppercase)
        .chain(s.chars().skip(1))
        .collect();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// Last `n` lines of a file, without reading more than the end of it.
fn tail(path: &Path, n: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return vec!["The service has not written a log yet.".into()];
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(64 * 1024)));
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    let lines: Vec<String> = text.lines().map(strip_ansi).collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

/// Told about every change of the service's status, for the menu-bar icon.
type PhaseSink = Box<dyn Fn(&SessionPhase) + Send>;

/// One line saying what the service is doing, for the status-bar icon.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn status_text(phase: &SessionPhase) -> String {
    match phase {
        SessionPhase::Idle => "Stopped".into(),
        SessionPhase::Listening { .. } => "Waiting for the other computer".into(),
        SessionPhase::Connecting { peer } => format!("Connecting to {peer}"),
        SessionPhase::Relaying { peer } => format!("Connected to {peer}"),
        SessionPhase::Retrying { .. } => "Reconnecting".into(),
        SessionPhase::Error { message } => format!("Stopped: {message}"),
    }
}

fn run_service() -> std::process::ExitCode {
    // AppKit needs the main thread for the menu-bar icon, so the service
    // itself runs on another one.
    #[cfg(target_os = "macos")]
    return tray_mac::run(serve);
    #[cfg(not(target_os = "macos"))]
    std::process::ExitCode::from(serve(Box::new(|_| {})))
}

/// Headless mode for launchd/systemd: run the saved settings until told
/// to stop. Exits non-zero on an error so "restart if it stops" applies.
fn serve(on_phase: PhaseSink) -> u8 {
    let dir = match data_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("aetherflow service: {e:#}");
            return 1;
        }
    };
    let _ = std::fs::create_dir_all(&dir);
    let log = service::log_path(&dir);
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > 2 * 1024 * 1024) {
        let _ = std::fs::write(&log, "");
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&log);
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::new("info");
    match file {
        Ok(file) => tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(Mutex::new(file))
                    .with_filter(filter),
            )
            .init(),
        Err(_) => tracing_subscriber::registry()
            .with(tracing_subscriber::fmt::layer().with_filter(filter))
            .init(),
    }
    aetherflow::install_panic_hook();

    let cfg = match aetherflow::config::load(&dir).and_then(|c| c.session_config()) {
        Ok(cfg) => cfg,
        Err(e) => {
            tracing::error!("cannot start: {e:#}");
            let _ = service::write_status(&dir, &SessionPhase::Error { message: format!("{e:#}") }, &[], None);
            return 1;
        }
    };
    tracing::info!("AetherFlow service started as '{}'", cfg.screen_name);
    let rt = runtime();
    let handle = spawn_session(cfg, rt.handle());
    let status_dir = dir.clone();
    let code = rt.block_on(async move {
        let dir = status_dir;
        #[cfg(unix)]
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        let mut last: Option<SessionPhase> = None;
        let mut last_displays: Vec<aetherflow::displays::Display> = Vec::new();
        let mut last_arrangement: Option<String> = None;
        #[cfg(target_os = "linux")]
        let tray = tray::spawn(ICON_PNG, handle.phase()).await;
        let mut notifier = service::Notifier::default();
        let mut waiting_for_permission: Option<Instant> = None;
        loop {
            let phase = handle.phase();
            // macOS can keep telling a running process it lacks a permission
            // after the user grants it. Start over as a fresh process.
            let permission = matches!(&phase, SessionPhase::Retrying { message, .. }
                if aetherflow::is_permission_message(message));
            if !permission {
                waiting_for_permission = None;
            } else if waiting_for_permission.get_or_insert_with(Instant::now).elapsed() > PERMISSION_RECHECK {
                tracing::info!("restarting to pick up permission changes");
                handle.stop();
                restart_self();
            }
            let peer_displays = handle.peer_displays();
            let arrangement = handle.arrangement_edge();
            if peer_displays != last_displays || arrangement != last_arrangement {
                let _ = service::write_status(&dir, &phase, &peer_displays, arrangement.as_deref());
                last_displays = peer_displays.clone();
                last_arrangement = arrangement.clone();
            }
            if Some(&phase) != last.as_ref() {
                on_phase(&phase);
                #[cfg(target_os = "linux")]
                if let Some(tray) = &tray {
                    tray::set_phase(tray, phase.clone()).await;
                }
                let _ = service::write_status(&dir, &phase, &peer_displays, arrangement.as_deref());
                last = Some(phase.clone());
            }
            if let Some((title, body)) = notifier.update(&phase) {
                service::notify(&title, &body);
            }
            match phase {
                SessionPhase::Idle => {
                    tracing::info!("stopped");
                    return 0;
                }
                SessionPhase::Error { message } => {
                    tracing::error!("stopped: {message}");
                    return 1;
                }
                _ => {}
            }
            #[cfg(unix)]
            tokio::select! {
                _ = term.recv() => {
                    tracing::info!("stopping");
                    handle.stop();
                }
                _ = tokio::signal::ctrl_c() => handle.stop(),
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
            #[cfg(not(unix))]
            tokio::select! {
                _ = tokio::signal::ctrl_c() => handle.stop(),
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
        }
    });
    code
}

/// How long the service waits on a missing permission before restarting.
const PERMISSION_RECHECK: Duration = Duration::from_secs(15);

/// Replace this process with a fresh copy of itself (same arguments).
fn restart_self() {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if let Ok(exe) = std::env::current_exe() {
            let err = std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .exec();
            tracing::error!("could not restart: {err}");
        }
    }
    std::process::exit(1);
}

fn main() -> std::process::ExitCode {
    if std::env::args().any(|a| a == SERVICE_ARG) {
        return run_service();
    }
    match run_window() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run_window() -> eframe::Result<()> {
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
    aetherflow::install_panic_hook();
    if !claim_window() {
        tracing::info!("the window is already open");
        // It may be hidden in the notification area.
        #[cfg(target_os = "windows")]
        tray_win::show_existing_window();
        return Ok(());
    }

    let rt = runtime();
    let handle = rt.handle().clone();
    // Process lifetime. Dropping the runtime on the UI thread is wrong.
    let _rt = Box::leak(Box::new(rt));

    let dir = data_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (cfg, load_error) = match aetherflow::config::load(&dir) {
        Ok(cfg) => (cfg, None),
        Err(e) => (GuiConfig::default(), Some(e.to_string())),
    };
    let fingerprint = own_fingerprint(&dir).unwrap_or_else(|e| format!("unavailable: {e}"));
    let icon = eframe::icon_data::from_png_bytes(ICON_PNG).ok();

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([620.0, 820.0])
        .with_min_inner_size([520.0, 480.0])
        .with_title("AetherFlow")
        .with_app_id("aetherflow-gui");
    if let Some(icon) = icon.clone() {
        viewport = viewport.with_icon(icon);
    }
    if cfg!(target_os = "macos") {
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        // With vsync, Mesa's Wayland EGL blocks eglSwapBuffers until the
        // compositor sends a frame callback, which it never does for a window
        // on a hidden workspace. The UI thread then stops answering pings and
        // the compositor reports the app as not responding.
        vsync: !cfg!(target_os = "linux"),
        ..Default::default()
    };
    eframe::run_native(
        "AetherFlow",
        options,
        Box::new(move |cc| {
            desktop_theme::install_fonts(&cc.egui_ctx);
            let logo = icon.map(|icon| {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                );
                cc.egui_ctx.load_texture("logo", image, egui::TextureOptions::LINEAR)
            });
            let mut app = App {
                ask_service: !cfg.service_prompted && service::supported() && !service::is_installed(),
                cfg,
                running_cfg: None,
                data_dir: dir,
                rt: handle,
                session: None,
                notifier: service::Notifier::default(),
                fingerprint,
                peers: Vec::new(),
                pair: None,
                last_error: load_error,
                show_log: false,
                log,
                service_log: Vec::new(),
                service_log_read: None,
                layout_drag: None,
                logo,
                service: ServiceView::default(),
                permissions: None,
                permissions_checked: None,
                permissions_requested: false,
                keyboards: Vec::new(),
                keyboards_checked: None,
                #[cfg(target_os = "windows")]
                tray: tray_win::WinTray::new(cc),
            };
            app.reload_peers();
            app.refresh_service(true);
            if app.service.running {
                app.running_cfg = Some(app.cfg.clone());
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_key_groups_the_start() {
        assert_eq!(
            short_key("993034813ace18d91ce8883bbcf499295bb3a36468df92977834b291f7522c73"),
            "9930 3481 3ace 18d9 …"
        );
    }

    #[test]
    fn sentences_are_capitalised_and_stopped() {
        assert_eq!(sentence("connection refused"), "Connection refused.");
        assert_eq!(sentence("Done."), "Done.");
    }

    #[test]
    fn ansi_colour_codes_are_removed() {
        assert_eq!(strip_ansi("\u{1b}[2mtime\u{1b}[0m INFO"), "time INFO");
    }
}
