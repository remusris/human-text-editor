//! Keystroke capture at every layer of the input stack, on macOS and Linux.
//!
//! macOS:
//!
//! ```text
//!   L0  IOKit HID        the keyboard device reports a key transition      (needs Input Monitoring)
//!   L1  CGEventTap       the window server turns it into a Quartz event    (needs Input Monitoring)
//!   L2  NSEvent          AppKit delivers it to this application            (always available)
//!   L3+ the application  the UI toolkit and editor consume it              (caller's business)
//! ```
//!
//! Linux:
//!
//! ```text
//!   L0  evdev            the keyboard device reports a key transition      (needs read access to /dev/input/event*)
//!   L1  (none)           no compositor lets a client watch other clients' keys
//!   L2  the UI toolkit   reports the key event it is dispatching           (see `Capture::toolkit_key_down`)
//!   L3+ the application  the UI toolkit and editor consume it              (caller's business)
//! ```
//!
//! Each layer writes into one shared [`EventLog`]. [`correlate`] then links an
//! application-level key event back down to the tap event and device report
//! that caused it, and says whether the chain is consistent with a physical
//! key press.
//!
//! Nothing here depends on a UI toolkit. On Linux the toolkit has to feed
//! L2, because only it holds the connection the key events arrive on; the
//! calls that do so are no-ops on macOS, so a caller makes them
//! unconditionally.

pub mod clock;
pub mod correlate;
pub mod keymap;
pub mod log;
pub mod types;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("hte-sysevents only implements the macOS and Linux input stacks");

pub use log::{EventLog, LogView, Totals};
pub use types::*;

use std::sync::{Arc, Mutex};

/// Owns the capture machinery for all layers.
///
/// Create it once, on the main thread, after the application object exists.
pub struct Capture {
    log: Arc<EventLog>,
    platform: Option<platform::Platform>,
    /// Stands in for "the event being dispatched right now" when there is no
    /// real platform (tests).
    test_current: Mutex<Option<AppKeyEvent>>,
    /// Stands in for "which low-level layers are running" when there is no
    /// real platform (tests): (hid, tap).
    test_layers: Mutex<(bool, bool)>,
}

impl Capture {
    /// Start capturing.
    ///
    /// macOS: always installs the AppKit (L2) monitor. Starts the HID (L0)
    /// and event-tap (L1) listeners only if Input Monitoring has **already**
    /// been granted: this never shows a permission prompt. Use
    /// [`Capture::request_access`] for that.
    ///
    /// Linux: starts reading the keyboards in `/dev/input` that this user
    /// may read (L0), and keeps watching for more.
    ///
    /// Must be called on the main thread.
    pub fn start() -> Self {
        let log = EventLog::new();
        let platform = platform::Platform::start(log.clone());
        Self {
            log,
            platform: Some(platform),
            test_current: Mutex::new(None),
            test_layers: Mutex::new((false, false)),
        }
    }

    /// A capture that observes nothing. Events can still be fed to
    /// [`Capture::log`] by hand, which is how tests exercise correlation.
    pub fn disabled() -> Self {
        Self {
            log: EventLog::new(),
            platform: None,
            test_current: Mutex::new(None),
            test_layers: Mutex::new((false, false)),
        }
    }

    pub fn log(&self) -> &Arc<EventLog> {
        &self.log
    }

    /// Keep or drop the system-wide (device and event-tap) events from now on.
    ///
    /// Those layers observe every key pressed on the machine. Call this with
    /// `false` whenever your window stops being the one that is typed into,
    /// and `true` when it is again: keystrokes meant for other applications
    /// are then never held, not even in memory.
    pub fn set_listening(&self, listening: bool) {
        self.log.set_listening(listening);
    }

    pub fn is_listening(&self) -> bool {
        self.log.is_listening()
    }

    /// Whether the layers below the application may be observed: Input
    /// Monitoring on macOS, read access to the keyboards in `/dev/input` on
    /// Linux. Never prompts.
    pub fn access(&self) -> Access {
        self.platform
            .as_ref()
            .map_or(Access::Denied, |p| p.access())
    }

    /// Ask for Input Monitoring (shows the system prompt the first time) and,
    /// if it is granted, start the HID and event-tap layers. Returns the
    /// resulting access state.
    ///
    /// Linux has nothing to prompt with: this re-checks, and
    /// [`Capture::access_instructions`] says what the user has to do.
    pub fn request_access(&self) -> Access {
        self.platform
            .as_ref()
            .map_or(Access::Denied, |p| p.request_access())
    }

    /// What the user has to do to grant access, where the system cannot be
    /// asked to prompt for it and it is not granted. `None` on macOS, where
    /// [`Capture::request_access`] and [`Capture::open_privacy_settings`]
    /// cover it.
    pub fn access_instructions(&self) -> Option<String> {
        self.platform.as_ref()?.access_instructions()
    }

    /// Re-check permission and start any low-level layer that is not running
    /// yet. Cheap; call it when the app regains focus so a grant made in
    /// System Settings (or a keyboard that became readable) is picked up.
    pub fn ensure_started(&self) {
        if let Some(p) = &self.platform {
            p.ensure_started();
        }
    }

    pub fn status(&self) -> CaptureStatus {
        match &self.platform {
            Some(p) => p.status(),
            None => {
                let (hid, tap) = *self.test_layers.lock().unwrap();
                let layer = |on: bool| {
                    if on {
                        LayerState::Active
                    } else {
                        LayerState::Inactive("capture disabled".into())
                    }
                };
                CaptureStatus {
                    access: if hid || tap {
                        Access::Granted
                    } else {
                        Access::Denied
                    },
                    hid: layer(hid),
                    tap: layer(tap),
                    app: layer(false),
                }
            }
        }
    }

    /// Open System Settings at Privacy & Security -> Input Monitoring.
    /// Does nothing on Linux.
    pub fn open_privacy_settings(&self) {
        if let Some(p) = &self.platform {
            p.open_privacy_settings();
        }
    }

    /// Layer 2 on Linux: the UI toolkit is about to dispatch a key-down to
    /// the application. `key` is the toolkit's name for the key (see
    /// [`keymap::keycode_for_key_name`]), `characters` the text it will
    /// insert, if any.
    ///
    /// The event is recorded and becomes [`Capture::current_key_event`]
    /// until the next key event is reported or
    /// [`Capture::toolkit_dispatch_finished`] is called. Returns true if the
    /// caller must make that second call once the toolkit has finished
    /// dispatching the event, i.e. after any text it inserts has arrived
    /// and before anything else can run.
    ///
    /// Does nothing and returns false on macOS, where AppKit is observed
    /// directly, and on a [`Capture::disabled`] capture.
    pub fn toolkit_key_down(&self, key: &str, characters: Option<&str>) -> bool {
        self.platform
            .as_ref()
            .is_some_and(|p| p.toolkit_key(KeyPhase::Down, key, characters))
    }

    /// Layer 2 on Linux: the UI toolkit is dispatching a key-up. See
    /// [`Capture::toolkit_key_down`].
    pub fn toolkit_key_up(&self, key: &str) {
        if let Some(p) = &self.platform {
            p.toolkit_key(KeyPhase::Up, key, None);
        }
    }

    /// The toolkit has finished dispatching the key event last reported with
    /// [`Capture::toolkit_key_down`]: nothing that happens from here on was
    /// caused by it.
    pub fn toolkit_dispatch_finished(&self) {
        if let Some(p) = &self.platform {
            p.toolkit_dispatch_finished();
        }
    }

    /// The key event being dispatched to the application **right now** on
    /// this thread, as recorded in the log.
    ///
    /// This is the anchor of the whole chain. A text insertion that happens
    /// while this returns `Some(key down)` was caused by that event, by
    /// construction: key events are dispatched synchronously. A text
    /// insertion that happens while this returns `None` was not caused by a
    /// key press (paste from a menu, dictation, emoji picker, text
    /// replacement, an input method committing text, ...).
    ///
    /// On macOS this is the event AppKit is dispatching; on Linux the one
    /// the toolkit reported with [`Capture::toolkit_key_down`].
    ///
    /// Main thread only.
    pub fn current_key_event(&self) -> Option<AppKeyEvent> {
        let Some(platform) = &self.platform else {
            return self.test_current.lock().unwrap().clone();
        };
        let current = platform.current_key_event()?;
        // The monitor has normally recorded this event already; find it by
        // identity. If the monitor missed it, record it now so the chain is
        // never lost.
        if let Some(found) = self
            .log
            .find_app(current.phase, current.keycode, current.uptime_ns)
        {
            return Some(found);
        }
        let seq = self.log.record_app(current);
        self.log.app_by_seq(seq)
    }

    /// Tests: make a [`Capture::disabled`] capture report its low-level layers
    /// as running, so hand-fed HID and tap events are judged as observed.
    pub fn set_layers_for_test(&self, hid: bool, tap: bool) {
        *self.test_layers.lock().unwrap() = (hid, tap);
    }

    /// Tests: record `event` at the application layer and make it "the event
    /// being dispatched" until cleared with `None`. Returns the recorded event.
    pub fn set_current_for_test(&self, event: Option<AppKeyEvent>) -> Option<AppKeyEvent> {
        let recorded = event.map(|e| {
            let seq = self.log.record_app(e);
            self.log.app_by_seq(seq).expect("just recorded")
        });
        *self.test_current.lock().unwrap() = recorded.clone();
        recorded
    }
}
