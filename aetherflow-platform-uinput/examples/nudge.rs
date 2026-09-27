//! `nudge DX DY STEPS`: emits STEPS relative motions of (DX, DY) via uinput,
//! 5ms apart. Handy for pushing the pointer to a screen edge in tests.

#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    use aetherflow_platform::InputInject;
    use aetherflow_platform_uinput::UinputInjector;
    use std::time::Duration;

    let args: Vec<i32> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let [dx, dy, steps] = args[..] else {
        anyhow::bail!("usage: nudge DX DY STEPS");
    };
    let inj = UinputInjector::new()?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    for _ in 0..steps {
        inj.move_rel(dx, dy).await?;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
