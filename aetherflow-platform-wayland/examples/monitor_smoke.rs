//! Smoke test for aether_wayland_get_monitors() -- prints whatever the
//! real compositor reports via wl_output + zxdg_output_v1, so it can be
//! diffed against `hyprctl monitors -j` (or the equivalent on other
//! compositors) as ground truth.
use aetherflow_platform_wayland::wayland_debug_get_monitors;

fn main() {
    tracing_subscriber::fmt::init();

    let monitors = wayland_debug_get_monitors();
    println!("detected {} monitor(s):", monitors.len());
    for (id, name, x, y, width, height, is_primary) in &monitors {
        println!(
            "  id={id} name={name:?} pos=({x}, {y}) size={width}x{height} primary={is_primary}"
        );
    }

    if monitors.is_empty() {
        eprintln!("no monitors detected -- failed to connect, or compositor reported zero outputs");
        std::process::exit(1);
    }
}
