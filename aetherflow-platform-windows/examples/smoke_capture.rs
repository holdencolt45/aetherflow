//! Smoke test: real `WH_MOUSE_LL`+`WH_KEYBOARD_LL` edge-capture on a live
//! Windows session, covering mouse motion, mouse buttons, and keyboard.
//! Run interactively (own desktop session, not headless SSH) and move the
//! real cursor to the bottom edge of the screen, then click and type a
//! key within the test window -- same interactive-session requirement the
//! inject smoke test has.

use aetherflow_platform::InputCapture;
use aetherflow_platform_windows::WindowsCapture;
use futures::StreamExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let capture = WindowsCapture::new();
    let mut events = capture.event_stream();
    capture.start().await?;

    println!("[capture] WH_MOUSE_LL + WH_KEYBOARD_LL hooks installed -- move the real");
    println!("[capture] cursor to the bottom screen edge, then click and type a key,");
    println!("[capture] all within 15s");

    let deadline = tokio::time::sleep(std::time::Duration::from_secs(15));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            event = events.next() => {
                match event {
                    Some(e) => println!("[capture] event: {e:?}"),
                    None => break,
                }
            }
            _ = &mut deadline => {
                println!("[capture] 15s elapsed, stopping");
                break;
            }
        }
    }

    capture.stop().await?;
    println!("smoke_capture (windows) complete");
    Ok(())
}
