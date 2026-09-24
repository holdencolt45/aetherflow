//! Smoke test: real SendInput mouse move + click + scroll + key sequence
//! on a live Windows session. Run interactively (not via a headless SSH
//! session with no desktop) so the effects are actually observable --
//! same lesson learned from the macOS driver's session-separation issue.

use aetherflow_platform::{InputInject, KeyState, MouseButton, MouseButtonState};
use aetherflow_platform_windows::WindowsInjector;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let injector = WindowsInjector::new();

    println!("[inject] moving mouse +50,+30...");
    injector.move_rel(50, 30).await?;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    println!("[inject] left click...");
    injector.mouse_button(MouseButton::Left, MouseButtonState::Pressed).await?;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    injector.mouse_button(MouseButton::Left, MouseButtonState::Released).await?;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    println!("[inject] scroll down 3 lines...");
    injector.scroll(0, -3).await?;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    println!("[inject] typing 'A' (VK_A = 0x41)...");
    injector.key(0x41, KeyState::Pressed).await?;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    injector.key(0x41, KeyState::Released).await?;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    println!("[inject] release_all (no-op, nothing held)...");
    injector.release_all().await?;

    println!("smoke_inject (windows) complete");
    Ok(())
}
