//! Linux keyboard support.
//!
//! The desktop tells an application what was typed, not which keyboard typed
//! it, and it keeps some keys (volume, media) for itself. A keyboard profile
//! marked `direct` asks this crate to read that keyboard's own device nodes
//! instead: its media keys are taken while the host controls another
//! computer, and keys the desktop never sees (Logitech G-keys, which are
//! silent until switched on over HID++) are forwarded too.
//!
//! Reading a keyboard's device nodes needs permission; see
//! `packaging/linux/70-aetherflow-g815.rules` and `docs/keyboards.md`.

#![cfg(target_os = "linux")]

mod devices;
mod direct;
pub mod hidpp;

pub use devices::{detected_keyboards, parse_devices, InputNode};
pub use direct::DirectCapture;
