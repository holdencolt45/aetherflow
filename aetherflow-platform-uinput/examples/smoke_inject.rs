//! Creates the uinput devices and sends a tiny, harmless burst of input:
//! the pointer moves 100px right then 100px back, one scroll notch down
//! and up, and Shift is tapped. Run on the machine being tested.

#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    use aetherflow_platform::{InputInject, KeyState, MouseButton, MouseButtonState};
    use aetherflow_platform_uinput::UinputInjector;
    use std::time::Duration;

    let inj = UinputInjector::new()?;
    // Give the compositor a moment to pick up the new devices.
    tokio::time::sleep(Duration::from_secs(2)).await;

    for _ in 0..20 {
        inj.move_rel(5, 0).await?;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for _ in 0..20 {
        inj.move_rel(-5, 0).await?;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    inj.scroll(0, 1).await?;
    inj.scroll(0, -1).await?;
    // HID 0xE1 = Left Shift
    inj.key(0xE1, KeyState::Pressed).await?;
    inj.key(0xE1, KeyState::Released).await?;
    // Leave a held button to prove release_all clears it.
    inj.mouse_button(MouseButton::Middle, MouseButtonState::Pressed).await?;
    inj.release_all().await?;
    println!("smoke_inject: done");
    tokio::time::sleep(Duration::from_millis(500)).await;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
