//! macOS implementation of the three capture layers.
//!
//! * [`appkit`] (L2) runs on the main thread and needs no permission.
//! * [`hid`] (L0) and [`tap`] (L1) each run on their own run-loop thread and
//!   need Input Monitoring. They are only ever started once that permission is
//!   already granted, so nothing here can raise a prompt except
//!   [`Platform::request_access`].

mod appkit;
mod cg;
mod hid;
mod runloop;
mod tap;

use crate::log::EventLog;
use crate::types::*;
use objc2_io_kit::{IOHIDAccessType, IOHIDCheckAccess, IOHIDRequestAccess, IOHIDRequestType};
use runloop::RunLoopThread;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent";

/// After a low-level layer fails to start, wait this long before trying
/// again, so `ensure_started` stays cheap however often it is called.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

enum Slot {
    NotStarted,
    Running(#[allow(dead_code)] RunLoopThread),
    Failed { reason: String, at: Instant },
}

impl Slot {
    fn wants_start(&self) -> bool {
        match self {
            Slot::NotStarted => true,
            Slot::Running(_) => false,
            Slot::Failed { at, .. } => at.elapsed() >= RETRY_INTERVAL,
        }
    }

    fn state(&self, access: Access) -> LayerState {
        match self {
            Slot::Running(_) => LayerState::Active,
            Slot::Failed { reason, .. } => LayerState::Inactive(reason.clone()),
            Slot::NotStarted => LayerState::Inactive(
                match access {
                    Access::Granted => "not started",
                    Access::Denied => "Input Monitoring not granted",
                    Access::Unknown => "Input Monitoring not requested yet",
                }
                .into(),
            ),
        }
    }
}

struct LowLevel {
    hid: Slot,
    tap: Slot,
}

pub(crate) struct Platform {
    log: Arc<EventLog>,
    /// Holds the NSEvent monitor token, which ties `Platform` to the main thread.
    app: Result<appkit::AppMonitor, String>,
    low: Mutex<LowLevel>,
}

impl Platform {
    /// Main thread. Installs the NSEvent local monitor (L2) and, only if
    /// Input Monitoring is already granted, starts HID (L0) and the event tap
    /// (L1) on background run-loop threads. Never prompts.
    pub(crate) fn start(log: Arc<EventLog>) -> Self {
        let app = appkit::install(log.clone());
        let platform = Self {
            log,
            app,
            low: Mutex::new(LowLevel {
                hid: Slot::NotStarted,
                tap: Slot::NotStarted,
            }),
        };
        platform.ensure_started();
        platform
    }

    fn low(&self) -> MutexGuard<'_, LowLevel> {
        self.low.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `IOHIDCheckAccess(kIOHIDRequestTypeListenEvent)`. Never prompts.
    pub(crate) fn access(&self) -> Access {
        match IOHIDCheckAccess(IOHIDRequestType::ListenEvent) {
            IOHIDAccessType::Granted => Access::Granted,
            IOHIDAccessType::Denied => Access::Denied,
            _ => Access::Unknown,
        }
    }

    /// `IOHIDRequestAccess(kIOHIDRequestTypeListenEvent)` (prompts the first
    /// time it is ever called for this app), then starts L0/L1 if granted.
    pub(crate) fn request_access(&self) -> Access {
        IOHIDRequestAccess(IOHIDRequestType::ListenEvent);
        self.ensure_started();
        self.access()
    }

    /// Start L0/L1 if permission is granted and they are not running yet.
    /// Idempotent; a layer that failed is retried at most every
    /// [`RETRY_INTERVAL`].
    pub(crate) fn ensure_started(&self) {
        if self.access() != Access::Granted {
            return;
        }
        let mut low = self.low();
        if low.hid.wants_start() {
            let log = self.log.clone();
            low.hid = slot(RunLoopThread::spawn("hte-hid", move |run_loop| {
                hid::install(run_loop, log)
            }));
        }
        if low.tap.wants_start() {
            let log = self.log.clone();
            low.tap = slot(RunLoopThread::spawn("hte-event-tap", move |run_loop| {
                tap::install(run_loop, log)
            }));
        }
    }

    pub(crate) fn status(&self) -> CaptureStatus {
        let access = self.access();
        let low = self.low();
        CaptureStatus {
            access,
            hid: low.hid.state(access),
            tap: low.tap.state(access),
            app: match &self.app {
                Ok(_) => LayerState::Active,
                Err(reason) => LayerState::Inactive(reason.clone()),
            },
        }
    }

    /// Open System Settings at Privacy & Security -> Input Monitoring.
    pub(crate) fn open_privacy_settings(&self) {
        // Off the main thread so the UI never waits on Launch Services; the
        // thread reaps the child. A failure here has no useful recovery.
        std::thread::spawn(|| {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg(PRIVACY_URL)
                .status();
        });
    }

    /// Access is requested with a system prompt; there is nothing to explain.
    pub(crate) fn access_instructions(&self) -> Option<String> {
        None
    }

    /// AppKit is observed directly, so the toolkit has nothing to add.
    pub(crate) fn toolkit_key(
        &self,
        _phase: KeyPhase,
        _key: &str,
        _characters: Option<&str>,
    ) -> bool {
        false
    }

    /// The run-loop observer in [`appkit`] already knows.
    pub(crate) fn toolkit_dispatch_finished(&self) {}

    /// `NSApp.currentEvent`, if it is a key down / key up / flags changed
    /// event, converted to an [`AppKeyEvent`] with `seq == 0` (unrecorded).
    /// Main thread only (returns `None` elsewhere).
    pub(crate) fn current_key_event(&self) -> Option<AppKeyEvent> {
        appkit::current_key_event()
    }
}

fn slot(result: Result<RunLoopThread, String>) -> Slot {
    match result {
        Ok(thread) => Slot::Running(thread),
        Err(reason) => Slot::Failed {
            reason,
            at: Instant::now(),
        },
    }
}
