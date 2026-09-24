//! Smoke test: connect to the live compositor via the C driver and send a
//! small pointer + keyboard event sequence. Mirrors the checks already done
//! in ~/Documents/kbm (both the raw C `smoke` binary and the Rust FFI
//! example there pass on this machine's Hyprland session).

use aetherflow_platform::{
    Clipboard, InputCapture, InputInject, KeyState, MouseButton, MouseButtonState,
};
use aetherflow_platform_wayland::{WaylandCapture, WaylandClipboard, WaylandInjector};
use futures::StreamExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let injector = WaylandInjector::connect()?;
    println!("protocols: {:?}", injector.protocols);

    if injector.protocols.virtual_pointer {
        injector.move_rel(25, 10).await?;
        injector.mouse_button(MouseButton::Left, MouseButtonState::Pressed).await?;
        injector.mouse_button(MouseButton::Left, MouseButtonState::Released).await?;
        injector.scroll(0, 5).await?;
        println!("[pointer] motion + click + scroll sent");
    } else {
        println!("[pointer] skipped -- virtual_pointer not advertised");
    }

    if injector.protocols.virtual_keyboard {
        injector.key(30, KeyState::Pressed).await?;   // evdev KEY_A
        injector.key(30, KeyState::Released).await?;
        println!("[keyboard] key sent");
    } else {
        println!("[keyboard] skipped -- virtual_keyboard not advertised");
    }

    if injector.protocols.layer_shell {
        println!("[capture] starting edge capture (bottom edge)...");
        let capture = WaylandCapture::new();
        capture.start().await?;
        let mut stream = capture.event_stream();
        // Give the capture thread a moment to connect + bind the layer
        // surface before we drive the real cursor toward it.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        println!("[capture] driving real cursor to a known start position...");
        if injector.protocols.virtual_pointer {
            // Hyprland (and likely other compositors) appears to coalesce
            // virtual-pointer motion events that land on the same
            // millisecond timestamp -- back-to-back awaited calls with no
            // real delay between them can get mostly dropped. Pace with a
            // short sleep so each motion gets its own timestamp and is
            // actually applied (matches what the raw C driver tests needed
            // too: they used a 50ms dispatch wait between injected moves).
            for _ in 0..20 {
                injector.move_rel(0, -100).await?; // clamp to y=0 first
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            println!("[capture] now driving down toward the bottom edge...");
            for _ in 0..30 {
                injector.move_rel(0, 100).await?; // walk down to y=screen_height
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
        let mut entered = false;
        let enter_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < enter_deadline {
            tokio::select! {
                ev = stream.next() => {
                    println!("[capture] got event: {:?}", ev);
                    if matches!(ev, Some(aetherflow_platform::CaptureEvent::Enter { .. })) {
                        entered = true;
                        break;
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
            }
        }
        if !entered {
            println!("[capture] no Enter event within 5s");
        }

        if entered && injector.protocols.virtual_pointer {
            // Once captured, the real cursor is locked in place and relative
            // motion should stream as Motion events instead of moving the
            // OS cursor further. Drive a few more synthetic motions and
            // confirm we see them come back as CaptureEvent::Motion.
            println!("[capture] driving motion while locked, expecting Motion events...");
            for _ in 0..5 {
                injector.move_rel(10, 5).await?;
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let mut motion_count = 0;
            let mut total = (0.0f64, 0.0f64);
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while tokio::time::Instant::now() < deadline {
                tokio::select! {
                    ev = stream.next() => {
                        if let Some(aetherflow_platform::CaptureEvent::Motion { dx, dy }) = ev {
                            motion_count += 1;
                            total.0 += dx;
                            total.1 += dy;
                        }
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
                }
            }
            println!(
                "[capture] motion events while locked: {motion_count}, total=({:.2}, {:.2})",
                total.0, total.1
            );

            println!("[capture] now waiting up to 15s for a real mouse click and/or");
            println!("[capture] keypress while still captured -- click/type now...");
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
            while tokio::time::Instant::now() < deadline {
                tokio::select! {
                    ev = stream.next() => {
                        println!("[capture] event: {ev:?}");
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
                }
            }
        }

        capture.stop().await?;
        println!("[capture] stopped");
    } else {
        println!("[capture] skipped -- layer_shell not advertised");
    }

    println!("[clipboard] testing write + read round-trip...");
    let clipboard = WaylandClipboard::new();
    clipboard.write("text/plain", b"aetherflow smoke_inject clipboard test").await?;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    match clipboard.read("text/plain").await {
        Ok(data) => println!("[clipboard] read back: {:?}", String::from_utf8_lossy(&data)),
        Err(e) => println!("[clipboard] read failed: {e}"),
    }

    println!("smoke_inject complete");
    Ok(())
}
