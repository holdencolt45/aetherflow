//! Smoke test: real Win32 clipboard read/write/watch round-trip.

use aetherflow_platform::Clipboard;
use aetherflow_platform_windows::WindowsClipboard;
use futures::StreamExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let clipboard = WindowsClipboard::new();

    println!("[clipboard] testing write + read round-trip...");
    let test_text = b"aetherflow windows smoke_clipboard test".to_vec();
    clipboard.write("text/plain;charset=utf-8", &test_text).await?;
    let read_back = clipboard.read("text/plain;charset=utf-8").await?;
    let matches = read_back == test_text;
    println!(
        "[clipboard] read back: {:?} (matches: {matches})",
        String::from_utf8_lossy(&read_back)
    );

    println!("[clipboard] watching for external changes for 10s -- copy something else now...");
    let mut changes = clipboard.watch().await?;
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(10));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            change = changes.next() => {
                match change {
                    Some(c) => println!("[clipboard] change detected: {c:?}"),
                    None => break,
                }
            }
            _ = &mut deadline => {
                println!("[clipboard] 10s elapsed, stopping watch");
                break;
            }
        }
    }

    println!("smoke_clipboard (windows) complete");
    Ok(())
}
