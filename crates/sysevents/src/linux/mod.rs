//! Linux implementation of the capture layers.
//!
//! * [`evdev`] (L0) reads the keyboards in `/dev/input` on its own thread. It
//!   needs read access to their device nodes; it never asks for it, it just
//!   reads what it may and picks up the rest when they become readable.
//! * L1 does not exist. An X server would let any client watch every key;
//!   a Wayland compositor lets none, and nothing below it is any different
//!   from L0.
//! * L2 cannot be observed from outside the UI toolkit: the connection to
//!   the compositor is the toolkit's own. The toolkit therefore reports each
//!   key event as it dispatches it ([`Platform::toolkit_key`]), and says when
//!   it is done ([`Platform::toolkit_dispatch_finished`]).

mod evdev;

use crate::clock;
use crate::keymap;
use crate::log::EventLog;
use crate::types::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, ThreadId};

const MS: u64 = 1_000_000;

/// A key event stops being "the one being dispatched" after this long even
/// if the toolkit never says it is done. Dispatch is synchronous and takes
/// microseconds; text that shows up this much later has another cause.
const DISPATCH_MAX_NS: u64 = 250 * MS;

/// A second key-down for a key that was not released in between is an
/// auto-repeat, unless the first one is this old: a held key repeats many
/// times a second, so by then the release was simply never reported.
const REPEAT_MAX_GAP_NS: u64 = 3_000 * MS;

const NO_TAP: &str = "Linux has no system-wide event tap";

/// The key-down the toolkit is dispatching.
struct Dispatching {
    event: AppKeyEvent,
    thread: ThreadId,
}

#[derive(Default)]
struct AppLayer {
    dispatching: Option<Dispatching>,
    /// Keys reported down and not yet up, by toolkit name, with the time of
    /// the latest key-down.
    down: HashMap<String, u64>,
}

pub(crate) struct Platform {
    log: Arc<EventLog>,
    evdev: Result<evdev::Reader, String>,
    app: Mutex<AppLayer>,
}

impl Platform {
    /// Opens the keyboards this user may read and starts reading them.
    pub(crate) fn start(log: Arc<EventLog>) -> Self {
        Self {
            evdev: evdev::Reader::spawn(log.clone()),
            log,
            app: Mutex::default(),
        }
    }

    fn app(&self) -> MutexGuard<'_, AppLayer> {
        self.app.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn keyboards(&self) -> Result<evdev::Snapshot, &str> {
        match &self.evdev {
            Ok(reader) => Ok(reader.snapshot()),
            Err(reason) => Err(reason),
        }
    }

    /// Denied while there is a keyboard this user may not read.
    pub(crate) fn access(&self) -> Access {
        match self.keyboards() {
            Ok(snapshot) if snapshot.unreadable > 0 => Access::Denied,
            _ => Access::Granted,
        }
    }

    /// There is no prompt to show; this only looks again.
    pub(crate) fn request_access(&self) -> Access {
        self.ensure_started();
        self.access()
    }

    /// Have the reader look for keyboards that have become readable.
    pub(crate) fn ensure_started(&self) {
        if let Ok(reader) = &self.evdev {
            reader.rescan();
        }
    }

    pub(crate) fn status(&self) -> CaptureStatus {
        CaptureStatus {
            access: self.access(),
            hid: match self.keyboards() {
                Err(reason) => LayerState::Inactive(reason.into()),
                Ok(snapshot) => hid_state(&snapshot),
            },
            tap: LayerState::Unsupported(NO_TAP.into()),
            app: LayerState::Active,
        }
    }

    /// Nothing to open: access is a matter of file permissions.
    pub(crate) fn open_privacy_settings(&self) {}

    pub(crate) fn access_instructions(&self) -> Option<String> {
        (self.access() != Access::Granted).then(|| {
            "Hardware verification needs read access to the keyboards in /dev/input. \
             Run `sudo usermod -aG input $USER`, then log out and back in."
                .to_string()
        })
    }

    /// The key-down being dispatched on this thread, as recorded in the log.
    pub(crate) fn current_key_event(&self) -> Option<AppKeyEvent> {
        let mut app = self.app();
        let dispatching = app.dispatching.as_ref()?;
        if clock::uptime_ns().saturating_sub(dispatching.event.uptime_ns) > DISPATCH_MAX_NS {
            app.dispatching = None;
            return None;
        }
        (dispatching.thread == thread::current().id()).then(|| dispatching.event.clone())
    }

    /// Record a key event the toolkit is dispatching. A key-down becomes the
    /// current key event until the next key event or
    /// [`Platform::toolkit_dispatch_finished`]. Always true: the caller is
    /// expected to report when the dispatch is over.
    pub(crate) fn toolkit_key(&self, phase: KeyPhase, key: &str, characters: Option<&str>) -> bool {
        let now = clock::uptime_ns();
        let mut app = self.app();
        // Whatever was being dispatched, it no longer is.
        app.dispatching = None;

        let is_repeat = match phase {
            KeyPhase::Down => app
                .down
                .insert(key.to_owned(), now)
                .is_some_and(|before| now.saturating_sub(before) <= REPEAT_MAX_GAP_NS),
            KeyPhase::Up => {
                app.down.remove(key);
                false
            }
            KeyPhase::FlagsChanged => false,
        };
        let mut event = AppKeyEvent {
            seq: 0,
            phase,
            keycode: keymap::keycode_for_key_name(key).unwrap_or(keymap::KEYCODE_UNKNOWN),
            uptime_ns: now,
            modifier_flags: 0,
            characters: characters.map(str::to_owned),
            characters_ignoring_modifiers: Some(key.to_owned()),
            is_repeat,
            window_number: 0,
            cg: None,
        };
        event.seq = self.log.record_app(event.clone());
        if phase == KeyPhase::Down {
            app.dispatching = Some(Dispatching {
                event,
                thread: thread::current().id(),
            });
        }
        true
    }

    pub(crate) fn toolkit_dispatch_finished(&self) {
        self.app().dispatching = None;
    }
}

fn hid_state(snapshot: &evdev::Snapshot) -> LayerState {
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    if snapshot.unreadable > 0 {
        // Reading only some of the keyboards is not observing the layer: a
        // key typed on one of the others would look like it came from nowhere.
        let total = snapshot.keyboards + snapshot.unreadable;
        LayerState::Inactive(format!(
            "{} of {total} keyboard{} in /dev/input cannot be read by this user",
            snapshot.unreadable,
            plural(total),
        ))
    } else if snapshot.keyboards > 0 {
        LayerState::Active
    } else if let Some(error) = &snapshot.error {
        LayerState::Inactive(error.clone())
    } else {
        LayerState::Inactive("no keyboard found in /dev/input".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform() -> (Arc<EventLog>, Platform) {
        let log = EventLog::new();
        let platform = Platform {
            log: log.clone(),
            evdev: Err("not started in this test".into()),
            app: Mutex::default(),
        };
        (log, platform)
    }

    #[test]
    fn a_reported_key_down_is_current_until_the_dispatch_is_over() {
        let (log, platform) = platform();
        assert_eq!(platform.current_key_event(), None);

        assert!(platform.toolkit_key(KeyPhase::Down, "a", Some("a")));
        let current = platform.current_key_event().expect("being dispatched");
        assert_eq!(current.phase, KeyPhase::Down);
        assert_eq!(keymap::keycode_name(current.keycode), Some("A"));
        assert_eq!(current.characters.as_deref(), Some("a"));
        assert_eq!(current.cg, None);
        assert!(!current.is_repeat);
        // It is the event in the log, findable by the identity `Capture` uses.
        assert_ne!(current.seq, 0);
        assert_eq!(
            log.find_app(current.phase, current.keycode, current.uptime_ns),
            Some(current.clone())
        );
        // Asking again does not change the answer.
        assert_eq!(platform.current_key_event(), Some(current));

        platform.toolkit_dispatch_finished();
        assert_eq!(platform.current_key_event(), None);
        assert_eq!(log.totals().app, 1);
    }

    #[test]
    fn a_key_up_or_another_thread_never_sees_a_current_key_event() {
        let (log, platform) = platform();
        platform.toolkit_key(KeyPhase::Down, "enter", None);
        thread::scope(|scope| {
            scope.spawn(|| assert_eq!(platform.current_key_event(), None));
        });
        assert!(platform.current_key_event().is_some());

        // The release ends the dispatch of the press, and is itself never
        // something text is attributed to.
        platform.toolkit_key(KeyPhase::Up, "enter", None);
        assert_eq!(platform.current_key_event(), None);
        let phases: Vec<KeyPhase> = log.read(|view| view.app.iter().map(|e| e.phase).collect());
        assert_eq!(phases, [KeyPhase::Down, KeyPhase::Up]);
    }

    #[test]
    fn a_stale_dispatch_expires_on_its_own() {
        let (_, platform) = platform();
        platform.toolkit_key(KeyPhase::Down, "a", Some("a"));
        // As if the toolkit never reported the end of the dispatch.
        platform.app().dispatching.as_mut().unwrap().event.uptime_ns -= DISPATCH_MAX_NS + MS;
        assert_eq!(platform.current_key_event(), None);
    }

    #[test]
    fn key_downs_without_a_release_between_them_are_auto_repeats() {
        let (_, platform) = platform();
        let down = |key: &str| {
            platform.toolkit_key(KeyPhase::Down, key, None);
            platform.current_key_event().unwrap().is_repeat
        };
        assert!(!down("a"));
        assert!(down("a"));
        assert!(down("a"));
        // Another key going down in the meantime is its own press.
        assert!(!down("b"));
        assert!(down("a"));

        platform.toolkit_key(KeyPhase::Up, "a", None);
        assert!(!down("a"));

        // A release that was never reported does not make every later press
        // of that key a repeat.
        *platform.app().down.get_mut("b").unwrap() -= REPEAT_MAX_GAP_NS + MS;
        assert!(!down("b"));
    }

    #[test]
    fn keys_the_table_does_not_know_are_still_recorded() {
        let (log, platform) = platform();
        platform.toolkit_key(KeyPhase::Down, "ș", Some("ș"));
        let current = platform.current_key_event().unwrap();
        assert_eq!(current.keycode, keymap::KEYCODE_UNKNOWN);
        assert_eq!(current.characters_ignoring_modifiers.as_deref(), Some("ș"));
        assert_eq!(log.totals().app, 1);
    }

    #[test]
    fn status_says_what_is_and_is_not_observed() {
        let (_, platform) = platform();
        let status = platform.status();
        assert_eq!(
            status.hid,
            LayerState::Inactive("not started in this test".into())
        );
        assert!(matches!(status.tap, LayerState::Unsupported(_)));
        assert_eq!(status.app, LayerState::Active);

        let state = |keyboards, unreadable, error: Option<&str>| {
            hid_state(&evdev::Snapshot {
                keyboards,
                unreadable,
                error: error.map(str::to_owned),
            })
        };
        assert_eq!(state(2, 0, None), LayerState::Active);
        assert_eq!(
            state(0, 0, None),
            LayerState::Inactive("no keyboard found in /dev/input".into())
        );
        assert_eq!(
            state(0, 1, None),
            LayerState::Inactive(
                "1 of 1 keyboard in /dev/input cannot be read by this user".into()
            )
        );
        // Reading one of two keyboards is not observing the layer.
        assert_eq!(
            state(1, 1, None),
            LayerState::Inactive(
                "1 of 2 keyboards in /dev/input cannot be read by this user".into()
            )
        );
        assert_eq!(
            state(0, 0, Some("cannot read /dev/input: gone")),
            LayerState::Inactive("cannot read /dev/input: gone".into())
        );
    }

    #[test]
    fn the_real_devices_are_read_or_reported_unreadable() {
        // Whatever this machine allows, starting must not fail or block, and
        // the answer must be self-consistent.
        let platform = Platform::start(EventLog::new());
        let status = platform.status();
        match platform.access() {
            Access::Denied => {
                assert!(!status.hid.is_active());
                assert!(platform.access_instructions().unwrap().contains("input"));
            }
            _ => assert_eq!(platform.access_instructions(), None),
        }
        assert_eq!(platform.request_access(), platform.access());
        platform.open_privacy_settings();
        drop(platform); // joins the reader thread
    }
}
