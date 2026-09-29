//! Menu-bar icon for the background service (macOS).
//!
//! AppKit wants its event loop on the main thread, so the service's own work
//! runs on a second thread and reports each status change here. Like the
//! Linux icon, it lives in the service: closing the window leaves sharing
//! running, and "Open AetherFlow" starts a new window.

use aetherflow::SessionPhase;
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};

/// Template image: macOS tints it for light and dark menu bars.
const MENU_BAR_ICON: &[u8] = include_bytes!("../../packaging/icons/macos/MenuBar/AetherflowTemplate@2x.png");

enum UserEvent {
    Phase(SessionPhase),
    Menu(tray_icon::menu::MenuId),
    Done(u8),
}

/// Start the settings window, or leave the open one alone.
fn open_window() {
    if crate::window_is_open() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    // `open -n` always starts a new process, so this never just activates one
    // that is already running.
    // The outermost .app: this process may be the helper nested in the main app.
    let bundle = exe.ancestors().filter(|p| p.extension().is_some_and(|e| e == "app")).last();
    let result = match bundle {
        Some(app) => std::process::Command::new("open").arg("-n").arg(app).spawn(),
        None => std::process::Command::new(&exe).spawn(),
    };
    if let Err(e) = result {
        tracing::warn!("could not open the window: {e}");
    }
}

/// Run `service` on its own thread and the menu-bar icon on this one.
/// `service` gets a function to call with each new status.
pub fn run<F>(service: F) -> std::process::ExitCode
where
    F: FnOnce(Box<dyn Fn(&SessionPhase) + Send>) -> u8 + Send + 'static,
{
    // The service is its own background-only app, and macOS lists it apart
    // from the window, so it must ask for its own privacy permissions.
    if let Some(current) = crate::permissions::check() {
        if !current.all() {
            crate::permissions::request(current);
        }
    }
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    // No Dock icon or app menu: this is a background service.
    event_loop.set_activation_policy(ActivationPolicy::Accessory);
    let proxy = event_loop.create_proxy();

    let menu_proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event.id));
    }));

    let phase_proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        let code = service(Box::new(move |phase| {
            let _ = phase_proxy.send_event(UserEvent::Phase(phase.clone()));
        }));
        let _ = proxy.send_event(UserEvent::Done(code));
    });

    let status = MenuItem::new("Starting", false, None);
    let open = MenuItem::new("Open AetherFlow", true, None);
    let stop = MenuItem::new("Stop sharing", true, None);
    let (open_id, stop_id) = (open.id().clone(), stop.id().clone());
    let mut tray = None;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                let menu = Menu::new();
                let _ = menu.append_items(&[&status, &PredefinedMenuItem::separator(), &open, &stop]);
                let icon = eframe::icon_data::from_png_bytes(MENU_BAR_ICON)
                    .ok()
                    .and_then(|i| Icon::from_rgba(i.rgba, i.width, i.height).ok());
                let mut icon_builder = TrayIconBuilder::new()
                    .with_menu(Box::new(menu))
                    .with_tooltip("AetherFlow")
                    .with_icon_as_template(true);
                if let Some(icon) = icon {
                    icon_builder = icon_builder.with_icon(icon);
                }
                match icon_builder.build() {
                    Ok(t) => tray = Some(t),
                    Err(e) => tracing::warn!("no menu-bar icon: {e}"),
                }
            }
            Event::UserEvent(UserEvent::Phase(phase)) => {
                let text = crate::status_text(&phase);
                status.set_text(&text);
                if let Some(tray) = &tray {
                    let _ = tray.set_tooltip(Some(format!("AetherFlow: {text}")));
                }
            }
            Event::UserEvent(UserEvent::Menu(id)) if id == open_id => open_window(),
            Event::UserEvent(UserEvent::Menu(id)) if id == stop_id => {
                // SIGTERM to ourselves: the service's own shutdown path.
                let _ = std::process::Command::new("kill").arg(std::process::id().to_string()).status();
            }
            Event::UserEvent(UserEvent::Done(code)) => {
                drop(tray.take());
                *control_flow = ControlFlow::Exit;
                std::process::exit(i32::from(code));
            }
            _ => {}
        }
    })
}
