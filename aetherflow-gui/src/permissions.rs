//! macOS privacy permissions AetherFlow needs: Accessibility (to take
//! over the keyboard and mouse) and Input Monitoring (to read them). The
//! window checks them, asks macOS to prompt, and opens the right pane.

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Permissions {
    pub accessibility: bool,
    pub input_monitoring: bool,
}

impl Permissions {
    pub fn all(&self) -> bool {
        self.accessibility && self.input_monitoring
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::{CFString, CFStringRef};

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: core_foundation::dictionary::CFDictionaryRef) -> bool;
        static kAXTrustedCheckOptionPrompt: CFStringRef;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightListenEventAccess() -> bool;
        fn CGRequestListenEventAccess() -> bool;
    }

    pub fn check() -> super::Permissions {
        // SAFETY: plain queries with no arguments.
        unsafe {
            super::Permissions {
                accessibility: AXIsProcessTrusted(),
                input_monitoring: CGPreflightListenEventAccess(),
            }
        }
    }

    /// Show macOS's own prompts for whatever is missing. That also adds
    /// AetherFlow to both lists in System Settings.
    pub fn request(current: super::Permissions) {
        // SAFETY: the dictionary outlives the call; the key is a static
        // CFString owned by the framework.
        unsafe {
            if !current.accessibility {
                let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
                let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
                AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
            }
            if !current.input_monitoring {
                CGRequestListenEventAccess();
            }
        }
    }

    pub fn open_settings(pane: &str) {
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
}

/// `None` where the OS has no such permissions.
pub fn check() -> Option<Permissions> {
    #[cfg(target_os = "macos")]
    {
        Some(mac::check())
    }
    #[cfg(not(target_os = "macos"))]
    None
}

pub fn request(current: Permissions) {
    #[cfg(target_os = "macos")]
    mac::request(current);
    #[cfg(not(target_os = "macos"))]
    let _ = current;
}

pub fn open_accessibility() {
    #[cfg(target_os = "macos")]
    mac::open_settings("Privacy_Accessibility");
}

pub fn open_input_monitoring() {
    #[cfg(target_os = "macos")]
    mac::open_settings("Privacy_ListenEvent");
}
