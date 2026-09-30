//! A passive look at what the attached keyboards send, one level below the
//! event tap: raw HID usages (page + usage) straight from the device, plus
//! which keyboard sent them. The tap only sees what macOS has already turned
//! into key or system events, so media, brightness and Mission Control keys
//! do not show up there; here they show up as their real usages.
//!
//! Nothing is changed or suppressed. To keep what you type out of the log,
//! ordinary letters, digits and punctuation on the keyboard page are skipped.

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop, CFRunLoopRef};
use core_foundation::string::{CFString, CFStringRef};
use std::ffi::c_void;
use std::sync::Once;
use tracing::{info, warn};

type IOHIDManagerRef = *mut c_void;
type IOHIDDeviceRef = *mut c_void;
type IOHIDElementRef = *mut c_void;
type IOHIDValueRef = *mut c_void;

type ValueCallback = extern "C" fn(*mut c_void, i32, *mut c_void, IOHIDValueRef);
type DeviceCallback = extern "C" fn(*mut c_void, i32, *mut c_void, IOHIDDeviceRef);

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOHIDManagerCreate(allocator: *const c_void, options: u32) -> IOHIDManagerRef;
    fn IOHIDManagerSetDeviceMatchingMultiple(manager: IOHIDManagerRef, multiple: CFArrayRef);
    fn IOHIDManagerRegisterInputValueCallback(manager: IOHIDManagerRef, callback: ValueCallback, context: *mut c_void);
    fn IOHIDManagerRegisterDeviceMatchingCallback(manager: IOHIDManagerRef, callback: DeviceCallback, context: *mut c_void);
    fn IOHIDManagerScheduleWithRunLoop(manager: IOHIDManagerRef, run_loop: CFRunLoopRef, mode: CFStringRef);
    fn IOHIDManagerOpen(manager: IOHIDManagerRef, options: u32) -> i32;
    fn IOHIDValueGetElement(value: IOHIDValueRef) -> IOHIDElementRef;
    fn IOHIDValueGetIntegerValue(value: IOHIDValueRef) -> isize;
    fn IOHIDElementGetUsagePage(element: IOHIDElementRef) -> u32;
    fn IOHIDElementGetUsage(element: IOHIDElementRef) -> u32;
    fn IOHIDElementGetDevice(element: IOHIDElementRef) -> IOHIDDeviceRef;
    fn IOHIDDeviceGetProperty(device: IOHIDDeviceRef, key: CFStringRef) -> CFTypeRef;
    fn IOHIDManagerCopyDevices(manager: IOHIDManagerRef) -> *const c_void;
    fn IOHIDManagerClose(manager: IOHIDManagerRef, options: u32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFSetGetCount(set: *const c_void) -> isize;
    fn CFSetGetValues(set: *const c_void, values: *mut *const c_void);
    fn CFRelease(cf: *const c_void);
}

fn property(device: IOHIDDeviceRef, key: &str) -> Option<CFType> {
    let key = CFString::new(key);
    // SAFETY: `device` comes from IOKit's own callback and the key outlives the call.
    let value = unsafe { IOHIDDeviceGetProperty(device, key.as_concrete_TypeRef()) };
    if value.is_null() {
        None
    } else {
        // SAFETY: a "Get" result, retained by wrapping under the get rule.
        Some(unsafe { CFType::wrap_under_get_rule(value) })
    }
}

fn text(device: IOHIDDeviceRef, key: &str) -> String {
    property(device, key)
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn number(device: IOHIDDeviceRef, key: &str) -> i64 {
    property(device, key)
        .and_then(|v| v.downcast::<CFNumber>())
        .and_then(|n| n.to_i64())
        .unwrap_or(0)
}

/// Keyboard-page usages worth logging. Letters, digits, punctuation, Enter,
/// Backspace, Tab and Space are skipped so typing is not recorded, and so are
/// the rollover/error usages (0x01 to 0x03), whose timing would show typing
/// rhythm and say nothing about which key it was.
fn keyboard_page_is_interesting(usage: u32) -> bool {
    !matches!(usage, 0x00..=0x03 | 0x04..=0x28 | 0x2A..=0x38)
}

extern "C" fn on_device(_ctx: *mut c_void, _result: i32, _sender: *mut c_void, device: IOHIDDeviceRef) {
    info!(
        product = %text(device, "Product"),
        maker = %text(device, "Manufacturer"),
        vendor = %format!("{:#06x}", number(device, "VendorID")),
        product_id = %format!("{:#06x}", number(device, "ProductID")),
        transport = %text(device, "Transport"),
        usage_page = %format!("{:#06x}", number(device, "PrimaryUsagePage")),
        usage = %format!("{:#06x}", number(device, "PrimaryUsage")),
        "key survey: input device attached"
    );
}

extern "C" fn on_value(_ctx: *mut c_void, _result: i32, _sender: *mut c_void, value: IOHIDValueRef) {
    // SAFETY: `value` is valid for the duration of the callback.
    let (page, usage, int, device) = unsafe {
        let element = IOHIDValueGetElement(value);
        (
            IOHIDElementGetUsagePage(element),
            IOHIDElementGetUsage(element),
            IOHIDValueGetIntegerValue(value),
            IOHIDElementGetDevice(element),
        )
    };
    // Array-style elements (how keyboards report pressed keys) carry the
    // pressed usage in the value, not in the element.
    let array_style = usage == 0xFFFF_FFFF || usage == 0;
    let effective = if array_style { int as u32 } else { usage };
    // Held keys on the keyboard page arrive packed together in one array
    // value, which would spell out what is being typed. The single-key
    // events (modifiers, Esc, function keys) are enough, so skip the arrays.
    if page == 0x07 && (array_style || !keyboard_page_is_interesting(effective)) {
        return;
    }
    info!(
        product = %text(device, "Product"),
        page = %format!("{:#06x}", page),
        usage = %format!("{:#06x}", usage),
        value = int,
        "key survey: input"
    );
}

fn matching(page: i32, usage: i32) -> CFType {
    CFDictionary::from_CFType_pairs(&[
        (CFString::new("DeviceUsagePage"), CFNumber::from(page)),
        (CFString::new("DeviceUsage"), CFNumber::from(usage)),
    ])
    .as_CFType()
}

/// Start logging raw keyboard input at `info` level, when the environment
/// variable `AETHERFLOW_KEY_SURVEY` is set. It is how a new keyboard's keys
/// are identified. Safe to call more than once; only the first call does
/// anything.
pub fn start_key_survey() {
    static START: Once = Once::new();
    if std::env::var_os("AETHERFLOW_KEY_SURVEY").is_none() {
        return;
    }
    START.call_once(|| {
        let spawned = std::thread::Builder::new().name("key-survey".into()).spawn(|| {
            // Keyboards, keypads and consumer-control (media key) devices.
            let devices = CFArray::from_CFTypes(&[matching(0x01, 0x06), matching(0x01, 0x07), matching(0x0C, 0x01)]);
            // SAFETY: plain IOKit setup; the manager lives for the whole process.
            unsafe {
                let manager = IOHIDManagerCreate(std::ptr::null(), 0);
                if manager.is_null() {
                    warn!("key survey: could not create an IOHIDManager");
                    return;
                }
                IOHIDManagerSetDeviceMatchingMultiple(manager, devices.as_concrete_TypeRef());
                IOHIDManagerRegisterDeviceMatchingCallback(manager, on_device, std::ptr::null_mut());
                IOHIDManagerRegisterInputValueCallback(manager, on_value, std::ptr::null_mut());
                IOHIDManagerScheduleWithRunLoop(manager, CFRunLoop::get_current().as_concrete_TypeRef(), kCFRunLoopDefaultMode);
                let result = IOHIDManagerOpen(manager, 0);
                if result != 0 {
                    warn!("key survey: could not open the HID manager (IOReturn {result:#x}); is Input Monitoring granted?");
                    return;
                }
                info!("key survey: listening for keyboard input");
                CFRunLoop::run_current();
            }
        });
        if let Err(e) = spawned {
            warn!("key survey: could not start its thread: {e}");
        }
    });
}

/// The keyboards attached now, one entry per vendor, product and name (a
/// keyboard shows up once per HID interface). Empty if macOS will not list
/// them, for example before Input Monitoring is granted.
pub fn detected_keyboards() -> Vec<aetherflow_platform::keyboards::Detected> {
    use aetherflow_platform::keyboards::Detected;
    let mut found: Vec<Detected> = Vec::new();
    let devices = CFArray::from_CFTypes(&[matching(0x01, 0x06)]);
    // SAFETY: plain IOKit calls; the manager is released before returning and
    // the device set is only read while it is alive.
    unsafe {
        let manager = IOHIDManagerCreate(std::ptr::null(), 0);
        if manager.is_null() {
            return found;
        }
        IOHIDManagerSetDeviceMatchingMultiple(manager, devices.as_concrete_TypeRef());
        if IOHIDManagerOpen(manager, 0) == 0 {
            let set = IOHIDManagerCopyDevices(manager);
            if !set.is_null() {
                let count = CFSetGetCount(set).max(0) as usize;
                let mut values = vec![std::ptr::null(); count];
                CFSetGetValues(set, values.as_mut_ptr());
                for device in values {
                    if device.is_null() {
                        continue;
                    }
                    let device = device as IOHIDDeviceRef;
                    let kb = Detected {
                        vendor: number(device, "VendorID") as u16,
                        product: number(device, "ProductID") as u16,
                        name: text(device, "Product"),
                    };
                    if !found.contains(&kb) {
                        found.push(kb);
                    }
                }
                CFRelease(set);
            }
            IOHIDManagerClose(manager, 0);
        }
        CFRelease(manager as *const c_void);
    }
    found
}
