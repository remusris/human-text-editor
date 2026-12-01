//! Layer 2: the `NSEvent`s AppKit hands to this application.
//!
//! A local event monitor sees every key event just before `-[NSApplication
//! sendEvent:]` dispatches it. It needs no permission, and the `CGEvent`
//! behind each `NSEvent` still carries the window server's provenance fields.
//!
//! The monitor also marks the event as *being dispatched*. AppKit handles a
//! key event synchronously inside `sendEvent:`, so anything the application
//! does while that mark is set was caused by that key press. The mark is
//! cleared by a run-loop observer the moment the main run loop turns again,
//! which is before any timer, source or queued block can run. Text that
//! arrives later (dictation, the emoji picker, a system service) therefore
//! never inherits the last key press, even though `NSApp.currentEvent` still
//! returns it.

use super::cg;
use crate::clock;
use crate::log::EventLog;
use crate::types::{AppKeyEvent, KeyPhase};
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSApplication, NSEvent, NSEventMask, NSEventType};
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, kCFRunLoopCommonModes,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::Arc;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    /// The application object, or null before one has been created. Read
    /// directly so that asking "what is the current event" can never be the
    /// thing that instantiates `NSApplication` (the UI toolkit may register
    /// its own subclass).
    static NSApp: *mut NSApplication;
}

/// What makes a key event the same event: (phase, keycode, uptime_ns).
type Identity = (KeyPhase, u16, u64);

thread_local! {
    /// The key event AppKit is dispatching on this (the main) thread right now.
    static DISPATCHING: Cell<Option<Identity>> = const { Cell::new(None) };
}

fn set_dispatching(identity: Option<Identity>) {
    // `try_with`: a callback during thread teardown must not panic.
    let _ = DISPATCHING.try_with(|cell| cell.set(identity));
}

/// Run-loop observer callout: the run loop is turning, so `sendEvent:` for
/// whatever event was being dispatched has returned.
unsafe extern "C-unwind" fn dispatch_is_over(
    _observer: *mut CFRunLoopObserver,
    _activity: CFRunLoopActivity,
    _info: *mut c_void,
) {
    set_dispatching(None);
}

/// The installed monitor and dispatch observer; both removed on drop.
pub(crate) struct AppMonitor {
    token: Retained<AnyObject>,
    observer: CFRetained<CFRunLoopObserver>,
}

impl Drop for AppMonitor {
    fn drop(&mut self) {
        // SAFETY: `token` is the object `addLocalMonitor...` returned and has
        // not been removed before.
        unsafe { NSEvent::removeMonitor(&self.token) };
        self.observer.invalidate();
        set_dispatching(None);
    }
}

pub(crate) fn install(log: Arc<EventLog>) -> Result<AppMonitor, String> {
    if MainThreadMarker::new().is_none() {
        return Err("the AppKit monitor must be installed on the main thread".into());
    }
    // Every activity that precedes the run loop doing any work: entering a
    // run, and the start of each pass through it.
    let activities = CFRunLoopActivity::Entry
        | CFRunLoopActivity::BeforeTimers
        | CFRunLoopActivity::BeforeSources
        | CFRunLoopActivity::AfterWaiting;
    // SAFETY: the callout is a plain function that uses no context pointer.
    let observer = unsafe {
        CFRunLoopObserver::new(
            None,
            activities.0,
            true,
            0,
            Some(dispatch_is_over),
            std::ptr::null_mut(),
        )
    }
    .ok_or("CFRunLoopObserverCreate returned null")?;
    let main_loop = CFRunLoop::main().ok_or("no main run loop")?;
    // SAFETY: reading an immutable CoreFoundation constant.
    main_loop.add_observer(Some(&observer), unsafe { kCFRunLoopCommonModes });

    let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // A panic must not unwind into AppKit.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: AppKit passes a valid event that outlives the call.
            match app_key_event(unsafe { event.as_ref() }) {
                Some(key_event) => {
                    set_dispatching(Some(identity(&key_event)));
                    log.record_app(key_event);
                }
                None => set_dispatching(None),
            }
        }));
        // Observe only: hand the event on unchanged.
        event.as_ptr()
    });
    let mask = NSEventMask::KeyDown | NSEventMask::KeyUp | NSEventMask::FlagsChanged;
    // SAFETY: the block has the signature the API expects and AppKit copies
    // it, so it outlives this function.
    let token = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
    match token {
        Some(token) => Ok(AppMonitor { token, observer }),
        None => {
            observer.invalidate();
            Err("addLocalMonitorForEventsMatchingMask returned nil".into())
        }
    }
}

fn identity(event: &AppKeyEvent) -> Identity {
    (event.phase, event.keycode, event.uptime_ns)
}

/// The keyboard event AppKit is dispatching right now, as an (unrecorded,
/// `seq == 0`) [`AppKeyEvent`]. `None` when no key event is mid-dispatch,
/// off the main thread, or before the application object exists.
///
/// Both conditions must hold: `NSApp.currentEvent` is that key event, and
/// the monitor marked it as in dispatch during this turn of the run loop.
pub(crate) fn current_key_event() -> Option<AppKeyEvent> {
    MainThreadMarker::new()?;
    let dispatching = DISPATCHING.try_with(Cell::get).ok().flatten()?;
    // SAFETY: `NSApp` is a plain pointer global, only read here, on the main
    // thread; when non-null it points at the live shared application.
    let app = unsafe { NSApp.as_ref() }?;
    let current = app.currentEvent()?;
    let event = app_key_event(&current)?;
    (identity(&event) == dispatching).then_some(event)
}

/// Convert a keyboard `NSEvent`. Both the monitor and `current_key_event` go
/// through here, so the same event always yields the same identity
/// (`phase`, `keycode`, `uptime_ns`).
pub(crate) fn app_key_event(event: &NSEvent) -> Option<AppKeyEvent> {
    let phase = match event.r#type() {
        NSEventType::KeyDown => KeyPhase::Down,
        NSEventType::KeyUp => KeyPhase::Up,
        NSEventType::FlagsChanged => KeyPhase::FlagsChanged,
        _ => return None,
    };
    // `characters`, `charactersIgnoringModifiers` and `isARepeat` raise an
    // Objective-C exception for anything but key down / key up.
    let is_key = phase != KeyPhase::FlagsChanged;
    Some(AppKeyEvent {
        seq: 0,
        phase,
        keycode: event.keyCode(),
        // AppKit reports seconds of uptime; normalising guards against the
        // tick-valued timestamps Quartz uses for hardware events (see
        // `cg::normalize_timestamp`) ever leaking through unconverted.
        uptime_ns: cg::normalize_timestamp(seconds_to_ns(event.timestamp()), clock::uptime_ns()),
        modifier_flags: event.modifierFlags().0 as u64,
        characters: if is_key {
            event.characters().map(|s| s.to_string())
        } else {
            None
        },
        characters_ignoring_modifiers: if is_key {
            event.charactersIgnoringModifiers().map(|s| s.to_string())
        } else {
            None
        },
        is_repeat: is_key && event.isARepeat(),
        window_number: event.windowNumber() as i64,
        cg: event.CGEvent().map(|cg_event| cg::key_fields(&cg_event)),
    })
}

/// `NSEvent.timestamp` is seconds of uptime as a double, which AppKit derives
/// from the event's nanosecond timestamp. Rounding (rather than truncating)
/// recovers that nanosecond value exactly while a double still resolves half
/// a nanosecond, i.e. for the first ~24 days of uptime; past that it can be a
/// few nanoseconds off. Either way the result is a pure function of the
/// event, which is all the identity lookup in `Capture` needs.
fn seconds_to_ns(seconds: f64) -> u64 {
    if seconds.is_finite() && seconds > 0.0 {
        (seconds * 1e9).round() as u64
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::seconds_to_ns;

    #[test]
    fn seconds_round_trip_to_the_nanosecond() {
        // What AppKit does: ns / 1e9 as a double. Within ~24 days of uptime
        // we must get the very same nanosecond back.
        for ns in [1u64, 999_999_999, 20_379_798_167_041, 1_999_999_999_999_999] {
            let seconds = ns as f64 / 1e9;
            assert_eq!(seconds_to_ns(seconds), ns, "uptime {ns} ns");
        }
        // Beyond that the double runs out of precision, but only just.
        for ns in [3_600_000_000_000_123u64, 8_999_999_999_999_999] {
            let seconds = ns as f64 / 1e9;
            assert!(seconds_to_ns(seconds).abs_diff(ns) <= 4, "uptime {ns} ns");
        }
        assert_eq!(seconds_to_ns(0.0), 0);
        assert_eq!(seconds_to_ns(-1.0), 0);
        assert_eq!(seconds_to_ns(f64::NAN), 0);
    }
}
