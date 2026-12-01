//! Layer 1: keyboard events as the window server receives them, via a
//! listen-only `CGEventTap` at the HID tap point (before any application).
//!
//! Unlike L0 this layer *does* see injected events, which is the point: an
//! event that shows up here with no matching HID report was not typed.

use super::cg;
use crate::log::EventLog;
use crate::types::KeyPhase;
use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{CGEvent, CGEventType};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::Arc;

const TAP_LOCATION_HID: u32 = 0; // kCGHIDEventTap
const TAP_PLACEMENT_HEAD: u32 = 0; // kCGHeadInsertEventTap
const TAP_OPTION_LISTEN_ONLY: u32 = 1; // kCGEventTapOptionListenOnly

/// The binding types the callback's event as `NonNull`, but the tap-disabled
/// notifications are delivered with a null event, so declare it ourselves.
type TapCallback = unsafe extern "C-unwind" fn(
    proxy: *mut c_void,
    event_type: u32,
    event: *mut CGEvent,
    user_info: *mut c_void,
) -> *mut CGEvent;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C-unwind" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: TapCallback,
        user_info: *mut c_void,
    ) -> Option<NonNull<CFMachPort>>;
}

struct Context {
    log: Arc<EventLog>,
    /// Set right after creation; used to re-enable the tap from its callback.
    port: std::cell::Cell<Option<NonNull<CFMachPort>>>,
}

/// Owns the tap, its run-loop source and the callback context. Dropped on
/// the tap thread.
pub(crate) struct TapGuard {
    port: CFRetained<CFMachPort>,
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
    context: *mut Context,
}

impl Drop for TapGuard {
    fn drop(&mut self) {
        CGEvent::tap_enable(&self.port, false);
        // SAFETY: reading an immutable CoreFoundation constant.
        self.run_loop
            .remove_source(Some(&self.source), unsafe { kCFRunLoopDefaultMode });
        self.port.invalidate();
        // SAFETY: the tap is disabled, off the run loop and invalidated, so
        // the callback can no longer run with this context.
        unsafe { drop(Box::from_raw(self.context)) };
    }
}

/// Create the tap and add it to `run_loop` (the current thread's). Requires
/// Input Monitoring; without it `CGEventTapCreate` returns null.
pub(crate) fn install(run_loop: &CFRunLoop, log: Arc<EventLog>) -> Result<TapGuard, String> {
    let mask = (1u64 << CGEventType::KeyDown.0)
        | (1u64 << CGEventType::KeyUp.0)
        | (1u64 << CGEventType::FlagsChanged.0);
    let context = Box::into_raw(Box::new(Context {
        log,
        port: std::cell::Cell::new(None),
    }));

    // SAFETY: valid constants; `on_event` has the C signature the API expects;
    // `context` stays alive until `TapGuard::drop` has torn the tap down.
    let port = unsafe {
        CGEventTapCreate(
            TAP_LOCATION_HID,
            TAP_PLACEMENT_HEAD,
            TAP_OPTION_LISTEN_ONLY,
            mask,
            on_event,
            context.cast(),
        )
    };
    let Some(port) = port else {
        // SAFETY: no tap was created, so nothing else refers to `context`.
        unsafe { drop(Box::from_raw(context)) };
        return Err("CGEventTapCreate returned null (Input Monitoring not granted?)".into());
    };
    // SAFETY: `CGEventTapCreate` follows the Create rule: we own one reference.
    let port = unsafe { CFRetained::from_raw(port) };
    // SAFETY: `context` is live and only touched on this thread from here on.
    unsafe { (*context).port.set(Some(CFRetained::as_ptr(&port))) };

    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&port), 0) else {
        port.invalidate();
        // SAFETY: the port is invalidated; the callback will not run.
        unsafe { drop(Box::from_raw(context)) };
        return Err("CFMachPortCreateRunLoopSource returned null".into());
    };
    // SAFETY: reading an immutable CoreFoundation constant.
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
    CGEvent::tap_enable(&port, true);

    // SAFETY: `run_loop` is a valid, live CFRunLoop reference.
    let run_loop = unsafe { CFRetained::retain(NonNull::from(run_loop)) };
    Ok(TapGuard {
        port,
        source,
        run_loop,
        context,
    })
}

unsafe extern "C-unwind" fn on_event(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut CGEvent,
    user_info: *mut c_void,
) -> *mut CGEvent {
    // A panic must not unwind into CoreGraphics.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if user_info.is_null() {
            return;
        }
        // SAFETY: `user_info` is the `Context` passed to `CGEventTapCreate`,
        // alive until the tap is torn down.
        let context = unsafe { &*user_info.cast::<Context>() };

        let phase = match CGEventType(event_type) {
            CGEventType::KeyDown => KeyPhase::Down,
            CGEventType::KeyUp => KeyPhase::Up,
            CGEventType::FlagsChanged => KeyPhase::FlagsChanged,
            CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
                // The window server switched the tap off; switch it back on.
                if let Some(port) = context.port.get() {
                    // SAFETY: the port outlives the callback (see `TapGuard`).
                    CGEvent::tap_enable(unsafe { port.as_ref() }, true);
                }
                return;
            }
            _ => return,
        };
        // SAFETY: for key events the window server passes a valid event that
        // lives for the duration of the callback.
        let Some(event) = (unsafe { event.as_ref() }) else {
            return;
        };
        context
            .log
            .record_tap(phase, cg::keycode(event), cg::key_fields(event));
    }));
    // Listen-only: the return value is ignored, but pass the event through.
    event
}
