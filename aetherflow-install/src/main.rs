//! Install the driver this desktop can run.
//!
//! Does not start AetherFlow. Does not open a port. Host is a flag the
//! user passes. It is not inferred from the desktop.

use aetherflow_install::{
    decide, desktop_name, detect, install_hyprland, install_kde_client, role_name, Decision,
    DesktopEnv, InstallLayout, RoleChoice,
};
use anyhow::{bail, Result};
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "aetherflow-install")]
struct Args {
    /// This computer has the keyboard (host) or is controlled (client).
    /// Required. The desktop does not decide this.
    #[arg(long, value_enum)]
    role: RoleArg,

    /// Copy files. Without this, print the plan and install nothing.
    #[arg(long)]
    apply: bool,

    /// Directory that contains the release `aetherflow` and `aetherflow-gui` binaries.
    #[arg(long, default_value = "target/release")]
    from: PathBuf,

    /// Install under this prefix instead of the user data dirs.
    /// Used by tests and by a dry layout. Ignored unless `--apply`.
    #[arg(long)]
    prefix: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum RoleArg {
    Host,
    Client,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let role = match args.role {
        RoleArg::Host => RoleChoice::Host,
        RoleArg::Client => RoleChoice::Client,
    };
    let detected = detect(&DesktopEnv::from_process());
    match decide(detected, role) {
        Decision::Refuse { reason, .. } => {
            eprintln!("{reason}");
            std::process::exit(2);
        }
        Decision::Install {
            desktop,
            driver,
            role,
        } => {
            println!(
                "desktop={}\ndriver={driver}\nrole={}\n",
                desktop_name(desktop),
                role_name(role)
            );
            if !args.apply {
                println!("Dry run. Nothing copied. Pass --apply to install the {driver} driver.");
                println!("This does not start AetherFlow and does not open a port.");
                return Ok(());
            }
            let layout = layout_for(&args.prefix)?;
            match driver {
                "hyprland" => install_hyprland(&args.from, &layout, role)?,
                "kde-uinput" => install_kde_client(&args.from, &layout, role)?,
                other => bail!("no installer for driver {other}"),
            }
            println!("Installed the {driver} driver.");
            println!("Record: {}", layout.record_path.display());
            println!("The window is on the app menu. It is not running. Nothing is listening.");
            Ok(())
        }
    }
}

fn layout_for(prefix: &Option<PathBuf>) -> Result<InstallLayout> {
    if let Some(prefix) = prefix {
        return Ok(InstallLayout {
            bin_dir: prefix.join("bin"),
            applications_dir: prefix.join("share").join("applications"),
            record_path: prefix.join("config").join("install.toml"),
        });
    }
    let home = std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
    let home = PathBuf::from(home);
    if home.as_os_str().is_empty() {
        bail!("HOME is empty");
    }
    Ok(InstallLayout {
        bin_dir: home.join(".local").join("bin"),
        applications_dir: home
            .join(".local")
            .join("share")
            .join("applications"),
        record_path: home
            .join(".config")
            .join("aetherflow")
            .join("install.toml"),
    })
}
