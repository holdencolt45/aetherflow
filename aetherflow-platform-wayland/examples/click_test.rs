//! Deliberate click test: move cursor to known screen coords and click,
//! to visually/functionally confirm virtual-pointer injection actually
//! changes window focus (not just reports success in logs).
use aetherflow_platform::{InputInject, MouseButton, MouseButtonState};
use aetherflow_platform_wayland::WaylandInjector;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let injector = WaylandInjector::connect()?;

    // First drive cursor to a known corner (top-left-ish) via large
    // negative deltas, so our subsequent relative move lands somewhere
    // predictable regardless of where the cursor started.
    for _ in 0..30 {
        injector.move_rel(-200, -200).await?;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    println!("parked cursor at top-left corner");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // Now move into the Chromium window's region (window at x=1727..2568,
    // y=38..1428) -- target roughly its center.
    let target_dx = 1727 + 400;
    let target_dy = 38 + 700;
    let steps = 20;
    for _ in 0..steps {
        injector.move_rel(target_dx / steps, target_dy / steps).await?;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    println!("moved toward chromium window center");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    injector.mouse_button(MouseButton::Left, MouseButtonState::Pressed).await?;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    injector.mouse_button(MouseButton::Left, MouseButtonState::Released).await?;
    println!("clicked");

    Ok(())
}
