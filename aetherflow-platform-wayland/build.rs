//! Build script: generates Wayland protocol client code via `wayland-scanner`
//! and compiles the AetherWayland C driver into a static library, linked
//! directly into this crate. This replaces the old approach of using
//! generated Rust `wayland-protocols`/`wayland-protocols-wlr` bindings,
//! which repeatedly broke across upstream releases.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn pkg_config_var(pkg: &str, var: &str) -> String {
    let out = Command::new("pkg-config")
        .args(["--variable", var, pkg])
        .output()
        .unwrap_or_else(|e| panic!("failed to run pkg-config for {pkg}: {e}"));
    if !out.status.success() {
        panic!("pkg-config --variable={var} {pkg} failed");
    }
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn generate_protocol(scanner: &str, xml: &Path, out_dir: &Path, name: &str) -> (PathBuf, PathBuf) {
    let header = out_dir.join(format!("protocol-{name}-client.h"));
    let code = out_dir.join(format!("protocol-{name}-client-protocol.c"));

    let status = Command::new(scanner)
        .args(["client-header", xml.to_str().unwrap(), header.to_str().unwrap()])
        .status()
        .expect("failed to run wayland-scanner client-header");
    assert!(status.success(), "wayland-scanner client-header failed for {name}");

    let status = Command::new(scanner)
        .args(["private-code", xml.to_str().unwrap(), code.to_str().unwrap()])
        .status()
        .expect("failed to run wayland-scanner private-code");
    assert!(status.success(), "wayland-scanner private-code failed for {name}");

    (header, code)
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let c_dir = manifest_dir.join("c");
    let protocol_dir = c_dir.join("protocol");

    let scanner = "wayland-scanner";
    let wayland_protocols_dir = pkg_config_var("wayland-protocols", "pkgdatadir");

    let (_vp_h, vp_c) = generate_protocol(scanner, &protocol_dir.join("virtual-pointer.xml"), &out_dir, "vp");
    let (_vk_h, vk_c) = generate_protocol(scanner, &protocol_dir.join("virtual-keyboard.xml"), &out_dir, "vk");
    let (_ls_h, ls_c) = generate_protocol(scanner, &protocol_dir.join("layer-shell.xml"), &out_dir, "ls");
    let (_pc_h, pc_c) = generate_protocol(scanner, &protocol_dir.join("pointer-constraints.xml"), &out_dir, "pc");
    let (_dc_h, dc_c) = generate_protocol(scanner, &protocol_dir.join("data-control.xml"), &out_dir, "dc");
    // ext-data-control-v1: the standardized, wire-identical successor to
    // wlr's data-control (KWin implements this one, never the wlr_
    // version -- see clipboard.c's AETHER_DC_EXT half). Vendored rather
    // than read from the system wayland-protocols package: it only ships
    // there from 1.39 on, and older distros (e.g. Ubuntu 24.04) are older.
    let (_edc_h, edc_c) = generate_protocol(scanner, &protocol_dir.join("ext-data-control-v1.xml"), &out_dir, "edc");
    let (_rp_h, rp_c) = generate_protocol(scanner, &protocol_dir.join("relative-pointer.xml"), &out_dir, "rp");
    let (_xo_h, xo_c) = generate_protocol(scanner, &protocol_dir.join("xdg-output.xml"), &out_dir, "xo");
    // keyboard-shortcuts-inhibit-unstable-v1. Vendored, same as the other
    // extension XMLs: while the pointer is captured, the host asks the
    // compositor not to eat Meta (KWin's launcher) on the capture surface.
    let (_ksi_h, ksi_c) = generate_protocol(scanner, &protocol_dir.join("keyboard-shortcuts-inhibit-unstable-v1.xml"), &out_dir, "ksi");
    let xdg_xml = PathBuf::from(&wayland_protocols_dir).join("stable/xdg-shell/xdg-shell.xml");
    let (_xdg_h, xdg_c) = generate_protocol(scanner, &xdg_xml, &out_dir, "xdg");

    // wayland-client headers via pkg-config -- collected once, applied to
    // every cc::Build below (each Build's flags/defines are global to all
    // of its files, so the AETHER_DC_EXT variant of clipboard.c needs its
    // own separate Build instance, not just an extra .file() on this one).
    let wayland_client_cflags = Command::new("pkg-config")
        .args(["--cflags", "wayland-client"])
        .output()
        .expect("pkg-config failed for wayland-client");
    let wayland_client_includes: Vec<String> =
        String::from_utf8(wayland_client_cflags.stdout)
            .unwrap()
            .split_whitespace()
            .filter_map(|f| f.strip_prefix("-I").map(str::to_string))
            .collect();

    // xkbcommon headers via pkg-config (used to build the default keymap
    // uploaded by aether_keyboard_create() -- required by the
    // zwp_virtual_keyboard_v1 protocol before any key() event is valid).
    let xkbcommon_cflags = Command::new("pkg-config")
        .args(["--cflags", "xkbcommon"])
        .output()
        .expect("pkg-config failed for xkbcommon");
    let xkbcommon_includes: Vec<String> = String::from_utf8(xkbcommon_cflags.stdout)
        .unwrap()
        .split_whitespace()
        .filter_map(|f| f.strip_prefix("-I").map(str::to_string))
        .collect();

    let mut build = cc::Build::new();
    build
        .include(&c_dir)
        .include(&out_dir)
        .flag_if_supported("-std=c11")
        .file(c_dir.join("connection.c"))
        .file(c_dir.join("virtual_pointer.c"))
        .file(c_dir.join("virtual_keyboard.c"))
        .file(c_dir.join("edge_capture.c"))
        .file(c_dir.join("clipboard.c"))
        .file(c_dir.join("clipboard_dispatch.c"))
        .file(&vp_c)
        .file(&vk_c)
        .file(&ls_c)
        .file(&pc_c)
        .file(&dc_c)
        .file(&edc_c)
        .file(&rp_c)
        .file(&xo_c)
        .file(&ksi_c)
        .file(&xdg_c);
    for path in &wayland_client_includes {
        build.include(path);
    }
    for path in &xkbcommon_includes {
        build.include(path);
    }
    build.compile("aether_wayland_c");

    // clipboard.c compiled a *second* time, with AETHER_DC_EXT defined, in
    // its own static lib -- produces the ext-data-control-v1 variant
    // (aether_clipboard_create_ext etc., see the file's own top-of-file
    // comment) as distinct symbols. connection.c picks whichever manager
    // the compositor actually advertised at runtime.
    let mut ext_build = cc::Build::new();
    ext_build
        .include(&c_dir)
        .include(&out_dir)
        .flag_if_supported("-std=c11")
        .define("AETHER_DC_EXT", None)
        .file(c_dir.join("clipboard.c"));
    for path in &wayland_client_includes {
        ext_build.include(path);
    }
    ext_build.compile("aether_wayland_c_ext");

    println!("cargo:rustc-link-lib=dylib=wayland-client");
    println!("cargo:rustc-link-lib=dylib=xkbcommon");
    println!("cargo:rerun-if-changed=c/connection.c");
    println!("cargo:rerun-if-changed=c/virtual_pointer.c");
    println!("cargo:rerun-if-changed=c/virtual_keyboard.c");
    println!("cargo:rerun-if-changed=c/edge_capture.c");
    println!("cargo:rerun-if-changed=c/clipboard.c");
    println!("cargo:rerun-if-changed=c/clipboard_dispatch.c");
    println!("cargo:rerun-if-changed=c/clipboard_impl.h");
    println!("cargo:rerun-if-changed=c/aether_wayland.h");
    println!("cargo:rerun-if-changed=c/protocol/virtual-pointer.xml");
    println!("cargo:rerun-if-changed=c/protocol/virtual-keyboard.xml");
    println!("cargo:rerun-if-changed=c/protocol/layer-shell.xml");
    println!("cargo:rerun-if-changed=c/protocol/pointer-constraints.xml");
    println!("cargo:rerun-if-changed=c/protocol/data-control.xml");
    println!("cargo:rerun-if-changed=c/protocol/ext-data-control-v1.xml");
    println!("cargo:rerun-if-changed=c/protocol/relative-pointer.xml");
    println!("cargo:rerun-if-changed=c/protocol/xdg-output.xml");
    println!("cargo:rerun-if-changed=c/protocol/keyboard-shortcuts-inhibit-unstable-v1.xml");
}