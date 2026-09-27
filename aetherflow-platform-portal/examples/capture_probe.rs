//! Smoke test for `PortalCapture` against a real portal-backed compositor
//! (KDE Plasma/KWin, GNOME/mutter). Starts capture on the given edge and
//! prints every `CaptureEvent` as it arrives. Move the cursor to that edge
//! to trigger `Enter`, then move/click/type while captured, then push the
//! cursor back over the same edge to trigger the return path.

use aetherflow_platform::{Edge, InputCapture};
use aetherflow_platform_portal::PortalCapture;
use futures::StreamExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();

    let edge = std::env::args().nth(1).unwrap_or_else(|| "left".to_string());
    let edge = match edge.as_str() {
        "left" => Edge::Left,
        "right" => Edge::Right,
        "top" => Edge::Top,
        "bottom" => Edge::Bottom,
        other => anyhow::bail!("unknown edge {other}; use left/right/top/bottom"),
    };

    let capture = PortalCapture::with_edge(edge);
    capture.start().await?;
    println!("Capture started on the {edge:?} edge. Move the cursor there to trigger it.");
    println!("Press Ctrl+C to exit.");

    let mut events = capture.event_stream();
    while let Some(event) = events.next().await {
        println!("{event:?}");
    }
    Ok(())
}
