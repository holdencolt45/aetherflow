//! Live capture smoke test: starts the real WaylandCapture edge-capture
//! path and prints every event it emits, so you can move your physical
//! mouse to a screen edge and see (a) "detected monitor" log lines match
//! `hyprctl monitors -j`, (b) Enter fires with the picked target, (c)
//! subsequent Motion/Button/Key events stream while captured, (d) Leave
//! fires and forwarding stops. Ctrl+C to exit.
use aetherflow_platform::InputCapture;
use aetherflow_platform_wayland::WaylandCapture;
use futures::StreamExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();

    let capture = WaylandCapture::new();
    capture.start().await?;
    println!("capture started -- move the mouse to a screen edge (top/bottom/left/right)");
    println!("watch for 'detected monitor' and 'registered edge barrier' log lines above,");
    println!("then Enter/Motion/Button/Key/Leave events below as you interact. Ctrl+C to quit.");

    let mut events = capture.event_stream();
    while let Some(event) = events.next().await {
        println!("{event:?}");
    }

    Ok(())
}
