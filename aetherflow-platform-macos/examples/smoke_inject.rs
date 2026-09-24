//! Smoke test for the macOS driver: real CGEventPost injection, a real
//! clipboard round-trip via pbcopy/pbpaste, and (if Accessibility/Input
//! Monitoring permission has been granted to this binary) a real
//! CGEventTapCreate capture check.

use aetherflow_platform::{Clipboard, InputCapture, InputInject, KeyState, MouseButton, MouseButtonState};
use aetherflow_platform_macos::{MacOSCapture, MacOSClipboard, MacOSInjector};
use futures::StreamExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    println!("[inject] sending a small pointer + keyboard event sequence...");
    let injector = MacOSInjector::new();
    injector.move_rel(25, 10).await?;
    injector.mouse_button(MouseButton::Left, MouseButtonState::Pressed).await?;
    injector.mouse_button(MouseButton::Left, MouseButtonState::Released).await?;
    injector.scroll(0, 3).await?;
    // HID usage 0x04 = 'A' key.
    injector.key(0x04, KeyState::Pressed).await?;
    injector.key(0x04, KeyState::Released).await?;
    // Give the injector's background task time to actually post these
    // (it's an async channel, not synchronous) before we move on.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    println!("[inject] sequence sent (check console.app / a text field for the 'a')");

    println!("[clipboard] testing write + read round-trip via pbcopy/pbpaste...");
    let clipboard = MacOSClipboard::new();
    let test_payload = b"aetherflow macos smoke_inject clipboard test";
    clipboard.write("text/plain;charset=utf-8", test_payload).await?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    match clipboard.read("text/plain;charset=utf-8").await {
        Ok(data) => {
            let matched = data == test_payload;
            println!(
                "[clipboard] read back: {:?} (matches: {matched})",
                String::from_utf8_lossy(&data)
            );
        }
        Err(e) => println!("[clipboard] read failed: {e}"),
    }

    println!("[capture] attempting CGEventTapCreate (needs Accessibility + Input Monitoring)...");
    let capture = MacOSCapture::new();
    match capture.start().await {
        Ok(()) => {
            let mut stream = capture.event_stream();
            println!("[capture] tap created OK -- move the real cursor to the bottom screen edge within 8s to test");
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
            let mut saw_event = false;
            while tokio::time::Instant::now() < deadline {
                tokio::select! {
                    ev = stream.next() => {
                        println!("[capture] event: {:?}", ev);
                        saw_event = true;
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
                }
            }
            if !saw_event {
                println!("[capture] no edge event observed in 8s (either permission not granted, or cursor never reached the bottom edge)");
            }
            capture.stop().await?;
        }
        Err(e) => println!("[capture] start() failed: {e}"),
    }

    println!("smoke_inject (macOS) complete");
    Ok(())
}
