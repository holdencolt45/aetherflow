//! Compile the NSPasteboard helper (`clipboard.swift`) on macOS and put it
//! next to the binaries in `target/<profile>/`, where `clipboard_tool()`
//! looks for it. `install-app.sh` copies it from there into the app.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=clipboard.swift");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let built = out_dir.join("clipboard-tool");
    let status = Command::new("swiftc")
        .args(["-O", "-o"])
        .arg(&built)
        .arg(manifest.join("clipboard.swift"))
        .status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => panic!("swiftc clipboard.swift failed: {s}"),
        Err(e) => panic!("swiftc not found ({e}); install the Xcode command line tools"),
    }
    // OUT_DIR is target/<profile>/build/<pkg>-<hash>/out.
    let profile_dir = out_dir.ancestors().nth(3).map(Path::to_path_buf);
    if let Some(dir) = profile_dir {
        let dest = dir.join("clipboard-tool");
        std::fs::copy(&built, &dest)
            .unwrap_or_else(|e| panic!("copy clipboard-tool to {}: {e}", dest.display()));
    }
}
