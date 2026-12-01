//! Layer 0: key transitions straight from keyboard devices, via `IOHIDManager`.
//!
//! This is the lowest point user space can observe. Events injected with
//! `CGEventPost` never reach it; only a device (or a virtual HID driver, which
//! shows up as its own device with its own transport) can produce a report.

use crate::clock;
use crate::keymap;
use crate::log::EventLog;
use crate::types::HidDevice;
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFRunLoop, CFString, CFType,
    kCFRunLoopDefaultMode,
};
use objc2_io_kit::{
    IOHIDDevice, IOHIDManager, IOHIDValue, IORegistryEntryGetRegistryEntryID, IOReturn,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::Arc;

const OPTIONS_NONE: u32 = 0; // kIOHIDOptionsTypeNone
const RETURN_NOT_PERMITTED: u32 = 0xE000_02E2; // kIOReturnNotPermitted
const RETURN_EXCLUSIVE_ACCESS: u32 = 0xE000_02C5; // kIOReturnExclusiveAccess

const PAGE_GENERIC_DESKTOP: i32 = 0x01;
const USAGE_KEYBOARD: i32 = 0x06;
const USAGE_KEYPAD: i32 = 0x07;

/// State shared with the C callbacks. Lives on the HID thread only.
struct Context {
    log: Arc<EventLog>,
    /// Keyed by `IOHIDDeviceRef` address; evicted when the device is removed
    /// so a reused address cannot inherit another device's identity.
    devices: RefCell<HashMap<usize, Arc<HidDevice>>>,
}

/// Owns the manager and its callback context. Dropped on the HID thread.
pub(crate) struct HidGuard {
    manager: CFRetained<IOHIDManager>,
    run_loop: CFRetained<CFRunLoop>,
    context: *mut Context,
}

impl Drop for HidGuard {
    fn drop(&mut self) {
        // SAFETY: unregistering callbacks before freeing their context; the
        // manager is unscheduled from the loop it was scheduled on, on that
        // loop's own thread.
        unsafe {
            self.manager
                .register_input_value_callback(None, std::ptr::null_mut());
            self.manager
                .register_device_removal_callback(None, std::ptr::null_mut());
            if let Some(mode) = kCFRunLoopDefaultMode {
                self.manager.unschedule_from_run_loop(&self.run_loop, mode);
            }
            self.manager.close(OPTIONS_NONE);
            drop(Box::from_raw(self.context));
        }
    }
}

/// Create the manager, schedule it on `run_loop` (the current thread's) and
/// open it. Requires Input Monitoring; without it `IOHIDManagerOpen` fails
/// with `kIOReturnNotPermitted`.
pub(crate) fn install(run_loop: &CFRunLoop, log: Arc<EventLog>) -> Result<HidGuard, String> {
    // SAFETY: reading an immutable CoreFoundation constant.
    let mode = unsafe { kCFRunLoopDefaultMode }.ok_or("kCFRunLoopDefaultMode unavailable")?;

    let manager = IOHIDManager::new(None, OPTIONS_NONE);
    let matching = CFArray::from_retained_objects(&[
        matching_dictionary(PAGE_GENERIC_DESKTOP, USAGE_KEYBOARD),
        matching_dictionary(PAGE_GENERIC_DESKTOP, USAGE_KEYPAD),
    ]);
    let context = Box::into_raw(Box::new(Context {
        log,
        devices: RefCell::new(HashMap::new()),
    }));

    // SAFETY: `matching` is an array of matching dictionaries as the API
    // requires; `context` outlives the registrations (freed in `HidGuard::drop`
    // after unregistering); the callbacks have the declared C signatures.
    unsafe {
        manager.set_device_matching_multiple(Some(matching.as_opaque()));
        manager.register_input_value_callback(Some(on_value), context.cast());
        manager.register_device_removal_callback(Some(on_device_removed), context.cast());
        manager.schedule_with_run_loop(run_loop, mode);
    }

    // From here on the guard cleans up on every exit path.
    let guard = HidGuard {
        manager,
        run_loop: retain_run_loop(run_loop),
        context,
    };
    let status = guard.manager.open(OPTIONS_NONE) as u32;
    if status != 0 {
        let hint = match status {
            RETURN_NOT_PERMITTED => " (not permitted: Input Monitoring is not granted)",
            RETURN_EXCLUSIVE_ACCESS => " (a keyboard is seized exclusively by another process)",
            _ => "",
        };
        return Err(format!("IOHIDManagerOpen failed: {status:#010x}{hint}"));
    }
    Ok(guard)
}

fn retain_run_loop(run_loop: &CFRunLoop) -> CFRetained<CFRunLoop> {
    // SAFETY: `run_loop` is a valid, live CFRunLoop reference.
    unsafe { CFRetained::retain(NonNull::from(run_loop)) }
}

fn matching_dictionary(
    usage_page: i32,
    usage: i32,
) -> CFRetained<CFDictionary<CFString, CFNumber>> {
    let page_key = CFString::from_static_str("DeviceUsagePage"); // kIOHIDDeviceUsagePageKey
    let usage_key = CFString::from_static_str("DeviceUsage"); // kIOHIDDeviceUsageKey
    let page = CFNumber::new_i32(usage_page);
    let usage = CFNumber::new_i32(usage);
    CFDictionary::from_slices(&[&*page_key, &*usage_key], &[&*page, &*usage])
}

unsafe extern "C-unwind" fn on_value(
    context: *mut c_void,
    _result: IOReturn,
    _sender: *mut c_void,
    value: NonNull<IOHIDValue>,
) {
    // A panic must not unwind into IOKit.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() {
            return;
        }
        // SAFETY: `context` is the `Context` registered in `install`, alive
        // until the callback is unregistered; `value` is valid for the call.
        let (context, value) = unsafe { (&*context.cast::<Context>(), value.as_ref()) };

        let element = value.element();
        let (usage_page, usage) = (element.usage_page(), element.usage());
        // Keyboards also report rollover/filler usages and, on some devices,
        // an array element with usage 0xFFFFFFFF; only real keys are kept.
        if !keymap::is_key_usage(usage_page, usage) {
            return;
        }
        let pressed = value.integer_value() != 0;
        // IOKit HID timestamps are raw `mach_absolute_time` ticks.
        let uptime_ns = clock::mach_ticks_to_ns(value.time_stamp());
        let device = context.device(&element.device());
        context
            .log
            .record_hid(uptime_ns, usage_page, usage, pressed, device);
    }));
}

unsafe extern "C-unwind" fn on_device_removed(
    context: *mut c_void,
    _result: IOReturn,
    _sender: *mut c_void,
    device: NonNull<IOHIDDevice>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() {
            return;
        }
        // SAFETY: as in `on_value`.
        let context = unsafe { &*context.cast::<Context>() };
        context
            .devices
            .borrow_mut()
            .remove(&(device.as_ptr() as usize));
    }));
}

impl Context {
    fn device(&self, device: &IOHIDDevice) -> Arc<HidDevice> {
        let key = std::ptr::from_ref(device) as usize;
        if let Some(found) = self.devices.borrow().get(&key) {
            return found.clone();
        }
        let described = Arc::new(describe(device));
        self.devices.borrow_mut().insert(key, described.clone());
        described
    }
}

fn describe(device: &IOHIDDevice) -> HidDevice {
    let mut registry_id = 0u64;
    let service = device.service();
    if service != 0 {
        // SAFETY: `registry_id` is a valid out-pointer; `service` is the
        // device's own registry entry. On failure the id stays 0.
        unsafe { IORegistryEntryGetRegistryEntryID(service, &mut registry_id) };
    }
    HidDevice {
        registry_id,
        vendor_id: number(device, "VendorID") as u32,
        product_id: number(device, "ProductID") as u32,
        product: string(device, "Product"),
        manufacturer: string(device, "Manufacturer"),
        transport: string(device, "Transport"),
        location_id: number(device, "LocationID") as u32,
        built_in: boolean(device, "Built-In"),
        // A virtual HID driver looks like any other device from here.
        virtual_device: false,
    }
}

fn property(device: &IOHIDDevice, key: &'static str) -> Option<CFRetained<CFType>> {
    device.property(&CFString::from_static_str(key))
}

fn number(device: &IOHIDDevice, key: &'static str) -> i64 {
    property(device, key)
        .and_then(|value| value.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64))
        .unwrap_or(0)
}

fn string(device: &IOHIDDevice, key: &'static str) -> String {
    property(device, key)
        .and_then(|value| value.downcast_ref::<CFString>().map(|s| s.to_string()))
        .unwrap_or_default()
}

/// `Built-In` is a CFBoolean on current systems and has been a CFNumber.
fn boolean(device: &IOHIDDevice, key: &'static str) -> bool {
    let Some(value) = property(device, key) else {
        return false;
    };
    if let Some(flag) = value.downcast_ref::<CFBoolean>() {
        return flag.as_bool();
    }
    value
        .downcast_ref::<CFNumber>()
        .and_then(CFNumber::as_i64)
        .is_some_and(|n| n != 0)
}
