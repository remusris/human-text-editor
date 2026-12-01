//! Linking one key press across the layers of the stack.
//!
//! The starting point is always an application-level key-down that the
//! application knows it consumed (see [`crate::Capture::current_key_event`]).
//! From there:
//!
//! * **L2 -> L1** is by key, order and uniqueness: the tap sees the event for
//!   that key a millisecond or so before the application does, and each tap
//!   event answers for one key-down only.
//! * **L1 -> L0** is by key and time: the HID report for that key, from a
//!   keyboard device, immediately before the Quartz event. Each HID report can
//!   be claimed by only one key-down, so a second press of the same key can
//!   never borrow the first one's report.
//!
//! Where there is no L1 (Linux), L2 is linked to L0 directly, by the same
//! rule. The application's event then carries no timestamp of its own making
//! (`cg` is `None`): it is stamped when the application got it, which is the
//! report's time plus however long delivery took. The windows that compare
//! the two allow for that.
//!
//! The lower layers are written by other threads and can land in the log a
//! few milliseconds after the application has already handled the key, so a
//! chain is resolved repeatedly until it is [`Resolution::complete`].

use crate::keymap;
use crate::log::LogView;
use crate::types::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const MS: u64 = 1_000_000;

/// The tap sees a key event before the application does. Measured on real
/// hardware the application's copy is stamped 0.6-1.7 ms later; allow far
/// more than that for a loaded machine. The other bound only absorbs
/// rounding: a tap event after the application's cannot be its cause.
const TAP_BEFORE_NS: u64 = 60 * MS;
const TAP_AFTER_NS: u64 = MS / 2;
/// A HID report precedes its Quartz event (on real hardware the tap event
/// carries the report's timestamp unchanged). Look back generously for a
/// loaded machine; the usage must still match. Looking forward only absorbs
/// rounding: a report made after the event cannot be its cause.
const HID_BEFORE_NS: u64 = 150 * MS;
const HID_AFTER_NS: u64 = MS / 2;
/// With no usage match (remapped key) only a report hugging the event counts.
const REMAP_BEFORE_NS: u64 = 15 * MS;
const REMAP_AFTER_NS: u64 = MS / 2;
/// The same, when the application's event is stamped at delivery rather than
/// by the system (see the module docs): the report is further back by the
/// time it took to reach the application.
const REMAP_BEFORE_DELIVERED_NS: u64 = 50 * MS;
/// An auto-repeat stamped at delivery can be handled a moment after the key
/// was let go, when the toolkit does the repeating itself and has not yet
/// been told of the release. A release this recent does not disown it.
const REPEAT_AFTER_RELEASE_DELIVERED_NS: u64 = 50 * MS;
/// A report and the application key-down it produced sit this close
/// together (the report's own timestamp travels with the event, plus the
/// window server's delivery stamp).
const SAME_PRESS_NS: u64 = 20 * MS;
/// How long to wait for a lower layer to show up before concluding it won't.
const LOW_LAYER_WAIT_NS: u64 = 400 * MS;
/// How long to keep waiting for the key to be released.
const KEY_UP_WAIT_NS: u64 = 10_000 * MS;

/// How a HID report was tied to the key-down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HidLink {
    /// Same key (HID usage maps to the event's keycode) at the right time.
    Exact,
    /// A different physical key at exactly the right time: the user has
    /// remapped keys between the device and the window server.
    Remapped,
    /// This key-down is an auto-repeat of a key that is still held; the
    /// report is the original press.
    Autorepeat,
}

/// One key press, seen at every layer that observed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyChain {
    pub app_down: AppKeyEvent,
    pub tap_down: Option<TapKeyEvent>,
    pub hid_down: Option<HidKeyEvent>,
    pub hid_link: Option<HidLink>,
    pub app_up: Option<AppKeyEvent>,
    pub tap_up: Option<TapKeyEvent>,
    pub hid_up: Option<HidKeyEvent>,
}

impl KeyChain {
    /// The earliest moment this key press is known to have existed.
    pub fn origin_ns(&self) -> u64 {
        if let (Some(hid), Some(HidLink::Exact | HidLink::Remapped)) =
            (&self.hid_down, self.hid_link)
        {
            return hid.uptime_ns;
        }
        match &self.tap_down {
            Some(tap) => tap.uptime_ns(),
            None => self.app_down.match_ns(),
        }
    }

    /// How long the key was held, from the lowest layer that saw both edges.
    pub fn dwell_ns(&self) -> Option<u64> {
        if let (Some(down), Some(up), Some(HidLink::Exact | HidLink::Remapped)) =
            (&self.hid_down, &self.hid_up, self.hid_link)
        {
            return Some(up.uptime_ns.saturating_sub(down.uptime_ns));
        }
        if let (Some(down), Some(up)) = (&self.tap_down, &self.tap_up) {
            return Some(up.uptime_ns().saturating_sub(down.uptime_ns()));
        }
        self.app_up
            .as_ref()
            .map(|up| up.match_ns().saturating_sub(self.app_down.match_ns()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Verdict {
    /// Lower layers may still report; ask again.
    Pending,
    /// A keyboard device reported this key press and nothing marks the event
    /// as injected.
    Hardware,
    /// Nothing marks the event as injected, but a physical key press cannot
    /// be confirmed: the hardware layer was not being observed (no access to
    /// it), or the only device that reported the key is a software one.
    Unverified,
    /// The event carries injection markers, or the hardware layer was being
    /// observed and no keyboard reported this key press.
    Synthetic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    pub chain: KeyChain,
    pub verdict: Verdict,
    /// Human-readable grounds for the verdict.
    pub reasons: Vec<String>,
    /// Nothing further is expected; stop polling.
    pub complete: bool,
}

/// Why the hardware layer was not observed, when it was not.
const NOT_OBSERVED: &str = if cfg!(target_os = "macos") {
    "The hardware layer was not being observed (Input Monitoring is not granted)"
} else {
    "The hardware layer was not being observed (the keyboards in /dev/input are not all readable)"
};

/// Which low-level layers are currently running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layers {
    pub hid: bool,
    pub tap: bool,
}

impl From<&CaptureStatus> for Layers {
    fn from(status: &CaptureStatus) -> Self {
        Self {
            hid: status.hid.is_active(),
            tap: status.tap.is_active(),
        }
    }
}

/// Stateful matcher. Keep one for the lifetime of the [`crate::EventLog`] it
/// is used with, and resolve key-downs in the order they happened.
#[derive(Default)]
pub struct Correlator {
    /// HID key-down seq -> the AppKit key-down seq that owns it.
    claims: HashMap<Seq, Seq>,
    /// Tap key-down seq -> the AppKit key-down seq that owns it.
    tap_claims: HashMap<Seq, Seq>,
    /// keycode -> HID key-down seq of the press currently (or last) held,
    /// for attributing auto-repeats.
    held: HashMap<u16, Seq>,
    /// When each low-level layer was first seen running. Key presses older
    /// than that were not observed, which is different from "not reported".
    hid_since_ns: Option<u64>,
    tap_since_ns: Option<u64>,
}

impl Correlator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolve the chain for the AppKit key-down `app_seq`.
    ///
    /// Returns `None` if that event is no longer in the log (it was evicted,
    /// or never was a key-down).
    pub fn resolve(
        &mut self,
        view: &LogView,
        app_seq: Seq,
        layers: Layers,
        now_ns: u64,
    ) -> Option<Resolution> {
        self.note_layers(layers, now_ns);
        self.prune(view);

        let app_down = view
            .app
            .iter()
            .rev()
            .find(|e| e.seq == app_seq && e.phase == KeyPhase::Down)?
            .clone();
        let keycode = app_down.keycode;
        let t_app = app_down.match_ns();
        let is_repeat = app_down.is_repeat || app_down.cg.as_ref().is_some_and(|c| c.autorepeat);

        // L1: the same Quartz event, as the tap saw it.
        let tap_down = self.tap_event(view, app_seq, keycode, t_app);

        // Marks the window server leaves on events that were posted by a
        // process instead of coming up from the keyboard driver.
        // Either copy of the event showing them is enough.
        let mut reasons = Vec::new();
        for cg in [app_down.cg.as_ref(), tap_down.as_ref().map(|t| &t.cg)]
            .into_iter()
            .flatten()
        {
            if cg.source_pid != 0 {
                reasons.push(format!(
                    "The event was posted by process {} rather than by the keyboard driver",
                    cg.source_pid
                ));
            }
            if cg.source_state_id != 1 {
                reasons.push(format!(
                    "The event source state is {} (hardware events use 1, the HID system state)",
                    cg.source_state_id
                ));
            }
        }
        reasons.dedup();
        let injected = !reasons.is_empty();

        // L0: the device report behind it. An event already known to be
        // injected gets none: it must not use up a report that belongs to a
        // real key press.
        let t_ref = tap_down.as_ref().map_or(t_app, |t| t.uptime_ns());
        // With neither a tap event nor a system timestamp, `t_ref` is when
        // the application got the event, not when it happened.
        let delivered_stamp = tap_down.is_none() && app_down.cg.is_none();
        let (hid_down, hid_link) = if injected {
            (None, None)
        } else if is_repeat {
            match self.held_report(view, keycode, t_ref, delivered_stamp) {
                // Called a repeat, but the key is not being held. If a
                // keyboard has just reported a press of it that nothing else
                // accounts for, this is that press.
                (None, _) => self.fresh_report(view, app_seq, keycode, t_ref, delivered_stamp),
                held => held,
            }
        } else {
            self.fresh_report(view, app_seq, keycode, t_ref, delivered_stamp)
        };

        // Release edges.
        let app_up = first_release(
            view.app
                .iter()
                .filter(|e| e.seq > app_seq && e.keycode == keycode),
            |e| e.phase == KeyPhase::Up,
            |e| e.phase == KeyPhase::Down && !e.is_repeat,
        );
        let tap_up = tap_down.as_ref().and_then(|down| {
            first_release(
                view.tap
                    .iter()
                    .filter(|e| e.seq > down.seq && e.keycode == keycode),
                |e| e.phase == KeyPhase::Up,
                |e| e.phase == KeyPhase::Down && !e.cg.autorepeat,
            )
        });
        let hid_up = hid_down.as_ref().and_then(|down| {
            first_release(
                view.hid.iter().filter(|e| {
                    e.seq > down.seq
                        && e.usage == down.usage
                        && e.device.registry_id == down.device.registry_id
                }),
                |e| !e.pressed,
                |e| e.pressed,
            )
        });

        // Verdict.
        let age_ns = now_ns.saturating_sub(t_app);
        let hid_observed = self.hid_since_ns.is_some_and(|since| t_ref >= since);
        let tap_observed = self.tap_since_ns.is_some_and(|since| t_ref >= since);
        let waited = age_ns > LOW_LAYER_WAIT_NS;

        let verdict = if injected {
            Verdict::Synthetic
        } else if let Some(hid) = &hid_down {
            let device = &hid.device;
            let name = if device.product.is_empty() {
                "keyboard"
            } else {
                device.product.as_str()
            };
            reasons.push(match hid_link {
                Some(HidLink::Autorepeat) => {
                    format!("Auto-repeat of a key still held down on {name}")
                }
                Some(HidLink::Remapped) => format!(
                    "{name} reported a physical key press at the same instant (the key is remapped)"
                ),
                _ => format!("{name} reported this key press"),
            });
            if device.virtual_device {
                reasons.push(format!(
                    "{name} is a virtual device created by a program (a key remapper or an \
                     injector), so its report does not show that a key was physically pressed"
                ));
                Verdict::Unverified
            } else {
                Verdict::Hardware
            }
        } else if !hid_observed {
            reasons.push(NOT_OBSERVED.to_string());
            Verdict::Unverified
        } else if !waited {
            Verdict::Pending
        } else {
            reasons
                .push("No keyboard attached to this computer reported this key press".to_string());
            Verdict::Synthetic
        };

        let gave_up_on_release = age_ns > KEY_UP_WAIT_NS;
        let tap_settled = tap_down.is_some() || !tap_observed || waited;
        let releases_settled = gave_up_on_release
            || (app_up.is_some()
                && (tap_down.is_none() || tap_up.is_some())
                && (hid_down.is_none() || hid_up.is_some()));
        let complete = verdict != Verdict::Pending && tap_settled && releases_settled;

        Some(Resolution {
            chain: KeyChain {
                app_down,
                tap_down,
                hid_down,
                hid_link,
                app_up,
                tap_up,
                hid_up,
            },
            verdict,
            reasons,
            complete,
        })
    }

    /// Tell the correlator which low-level layers are running as of `now_ns`.
    ///
    /// Call this as soon as the layers' state is known and whenever it is
    /// re-checked, not only when resolving: a key pressed before a layer was
    /// first seen running counts as "not observed" at that layer.
    pub fn note_layers(&mut self, layers: Layers, now_ns: u64) {
        match (layers.hid, self.hid_since_ns) {
            (true, None) => self.hid_since_ns = Some(now_ns),
            (false, Some(_)) => self.hid_since_ns = None,
            _ => {}
        }
        match (layers.tap, self.tap_since_ns) {
            (true, None) => self.tap_since_ns = Some(now_ns),
            (false, Some(_)) => self.tap_since_ns = None,
            _ => {}
        }
    }

    /// Forget bookkeeping for HID events that have left the ring.
    fn prune(&mut self, view: &LogView) {
        if self.claims.len() + self.tap_claims.len() < 8192 {
            return;
        }
        let oldest = view.hid.front().map_or(Seq::MAX, |e| e.seq);
        self.claims.retain(|hid_seq, _| *hid_seq >= oldest);
        self.held.retain(|_, hid_seq| *hid_seq >= oldest);
        let oldest_tap = view.tap.front().map_or(Seq::MAX, |e| e.seq);
        self.tap_claims.retain(|tap_seq, _| *tap_seq >= oldest_tap);
    }

    /// The tap's view of the key-down `app_seq`, claimed for it.
    ///
    /// The window server stamps the event it hands the application a
    /// millisecond or two after the one the tap saw, so the two timestamps
    /// are close but not equal. What pins the pair down is causality and
    /// uniqueness: the tap event comes first, for the same key, and each tap
    /// event answers for one key-down only.
    fn tap_event(
        &mut self,
        view: &LogView,
        app_seq: Seq,
        keycode: u16,
        t_app: u64,
    ) -> Option<TapKeyEvent> {
        let found = view
            .tap
            .iter()
            .rev()
            .filter(|e| e.phase == KeyPhase::Down && e.keycode == keycode)
            .filter(|e| {
                e.uptime_ns() + TAP_BEFORE_NS >= t_app && e.uptime_ns() <= t_app + TAP_AFTER_NS
            })
            .filter(|e| {
                self.tap_claims
                    .get(&e.seq)
                    .is_none_or(|owner| *owner == app_seq)
            })
            .min_by_key(|e| e.uptime_ns().abs_diff(t_app))?
            .clone();
        self.tap_claims.insert(found.seq, app_seq);
        Some(found)
    }

    /// The report for a fresh (non-repeat) key-down, claimed for `app_seq`.
    /// `delivered_stamp`: `t_ref` is when the application got the event.
    fn fresh_report(
        &mut self,
        view: &LogView,
        app_seq: Seq,
        keycode: u16,
        t_ref: u64,
        delivered_stamp: bool,
    ) -> (Option<HidKeyEvent>, Option<HidLink>) {
        let available = |e: &&HidKeyEvent| {
            e.pressed
                && self
                    .claims
                    .get(&e.seq)
                    .is_none_or(|owner| *owner == app_seq)
        };
        let within = |e: &HidKeyEvent, before: u64, after: u64| {
            e.uptime_ns + before >= t_ref && e.uptime_ns <= t_ref + after
        };
        // A keyboard before a software device repeating what it typed, then
        // whichever is closest in time.
        let nearest = |e: &&HidKeyEvent| (e.device.virtual_device, e.uptime_ns.abs_diff(t_ref));
        let remap_before = if delivered_stamp {
            REMAP_BEFORE_DELIVERED_NS
        } else {
            REMAP_BEFORE_NS
        };

        // A report that another key-down accounts for exactly (same key, same
        // instant) is that key-down's, however close in time this one is.
        let spoken_for = |e: &&HidKeyEvent| {
            let Some(own_keycode) = keymap::keycode_for_usage(e.usage) else {
                return false;
            };
            view.app.iter().any(|other| {
                other.seq != app_seq
                    && other.phase == KeyPhase::Down
                    && !other.is_repeat
                    && other.keycode == own_keycode
                    && other.match_ns().abs_diff(e.uptime_ns) <= SAME_PRESS_NS
            })
        };

        let usage = keymap::usage_for_keycode(keycode);
        let exact = view
            .hid
            .iter()
            .filter(available)
            .filter(|e| Some(e.usage) == usage && within(e, HID_BEFORE_NS, HID_AFTER_NS))
            .min_by_key(nearest);
        let found = match exact {
            Some(e) => Some((e.clone(), HidLink::Exact)),
            None => view
                .hid
                .iter()
                .filter(available)
                // Modifiers are held while other keys are typed; they cannot
                // stand in for the key itself.
                .filter(|e| e.usage < 0xE0 && within(e, remap_before, REMAP_AFTER_NS))
                .filter(|e| !spoken_for(e))
                .min_by_key(nearest)
                .map(|e| (e.clone(), HidLink::Remapped)),
        };

        match found {
            Some((event, link)) => {
                self.claims.insert(event.seq, app_seq);
                self.held.insert(keycode, event.seq);
                (Some(event), Some(link))
            }
            None => (None, None),
        }
    }

    /// The original press an auto-repeat key-down belongs to, if that key is
    /// still physically held at `t_ref`.
    /// `delivered_stamp`: `t_ref` is when the application got the event.
    fn held_report(
        &self,
        view: &LogView,
        keycode: u16,
        t_ref: u64,
        delivered_stamp: bool,
    ) -> (Option<HidKeyEvent>, Option<HidLink>) {
        let slack = if delivered_stamp {
            REPEAT_AFTER_RELEASE_DELIVERED_NS
        } else {
            0
        };
        let still_held = |down: &HidKeyEvent| {
            !view.hid.iter().any(|e| {
                e.seq > down.seq
                    && !e.pressed
                    && e.usage == down.usage
                    && e.device.registry_id == down.device.registry_id
                    && e.uptime_ns + slack <= t_ref
            })
        };
        let by_claim = self
            .held
            .get(&keycode)
            .and_then(|seq| view.hid.iter().rev().find(|e| e.seq == *seq));
        let by_usage = || {
            let usage = keymap::usage_for_keycode(keycode)?;
            view.hid
                .iter()
                .rev()
                .find(|e| e.pressed && e.usage == usage && e.uptime_ns <= t_ref + HID_AFTER_NS)
        };
        match by_claim.or_else(by_usage) {
            Some(down) if down.uptime_ns <= t_ref + HID_AFTER_NS && still_held(down) => {
                (Some(down.clone()), Some(HidLink::Autorepeat))
            }
            _ => (None, None),
        }
    }
}

/// The first event satisfying `is_release`, unless one satisfying
/// `is_next_press` comes first (the release was never observed).
fn first_release<'a, T: Clone + 'a>(
    events: impl Iterator<Item = &'a T>,
    is_release: impl Fn(&T) -> bool,
    is_next_press: impl Fn(&T) -> bool,
) -> Option<T> {
    for event in events {
        if is_release(event) {
            return Some(event.clone());
        }
        if is_next_press(event) {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::EventLog;
    use std::sync::Arc;

    const KEY_L: u16 = 0x25;
    const USAGE_L: u32 = 0x0F;
    const KEY_A: u16 = 0x00;
    const USAGE_A: u32 = 0x04;
    const ON: Layers = Layers {
        hid: true,
        tap: true,
    };
    const OFF: Layers = Layers {
        hid: false,
        tap: false,
    };

    fn keyboard() -> Arc<HidDevice> {
        Arc::new(HidDevice {
            registry_id: 42,
            vendor_id: 0x05AC,
            product_id: 0x0343,
            product: "Apple Internal Keyboard / Trackpad".into(),
            manufacturer: "Apple".into(),
            transport: "SPI".into(),
            location_id: 0,
            built_in: true,
            virtual_device: false,
        })
    }

    /// A device made through `/dev/uinput`, claiming to be a USB keyboard.
    fn uinput_device() -> Arc<HidDevice> {
        Arc::new(HidDevice {
            registry_id: 77,
            vendor_id: 0x2333,
            product_id: 0x6666,
            product: "ydotoold virtual device".into(),
            manufacturer: String::new(),
            transport: "Virtual (uinput)".into(),
            location_id: 0,
            built_in: false,
            virtual_device: true,
        })
    }

    /// Only the device layer is running, as on Linux.
    const HID_ONLY: Layers = Layers {
        hid: true,
        tap: false,
    };

    /// How long after a device's report the application gets the key where
    /// the compositor is in between and nothing stamps the event on the way.
    const DELIVERED: u64 = 4 * MS;

    /// A key-down as the toolkit reports it on Linux: stamped on arrival,
    /// with no system fields.
    fn toolkit_down(keycode: u16, t: u64, is_repeat: bool) -> AppKeyEvent {
        AppKeyEvent {
            seq: 0,
            phase: KeyPhase::Down,
            keycode,
            uptime_ns: t,
            modifier_flags: 0,
            characters: Some("x".into()),
            characters_ignoring_modifiers: Some("x".into()),
            is_repeat,
            window_number: 0,
            cg: None,
        }
    }

    fn toolkit_up(keycode: u16, t: u64) -> AppKeyEvent {
        AppKeyEvent {
            phase: KeyPhase::Up,
            ..toolkit_down(keycode, t, false)
        }
    }

    fn hardware_cg(t: u64, autorepeat: bool) -> CgKeyFields {
        CgKeyFields {
            uptime_ns: t,
            flags: 0x100,
            autorepeat,
            keyboard_type: 91,
            source_state_id: 1,
            source_pid: 0,
            source_uid: 0,
            source_user_data: 0,
        }
    }

    fn app_event(phase: KeyPhase, keycode: u16, cg: CgKeyFields) -> AppKeyEvent {
        AppKeyEvent {
            seq: 0,
            phase,
            keycode,
            uptime_ns: cg.uptime_ns + 3, // float rounding of NSEvent.timestamp
            modifier_flags: 0x100,
            characters: Some("x".into()),
            characters_ignoring_modifiers: Some("x".into()),
            is_repeat: cg.autorepeat,
            window_number: 1,
            cg: Some(cg),
        }
    }

    /// How much later than the tap's copy the application's copy of a
    /// hardware event is stamped (measured: 0.6-1.7 ms).
    const DELIVERY: u64 = 1_100_000;

    /// A full physical key press as real hardware produces it: the HID
    /// report and the tap event share a timestamp, the application's copy
    /// follows. Returns the app seq.
    fn press(log: &EventLog, usage: u32, keycode: u16, t: u64) -> Seq {
        log.record_hid(t, 7, usage, true, keyboard());
        log.record_tap(KeyPhase::Down, keycode, hardware_cg(t, false));
        log.record_app(app_event(
            KeyPhase::Down,
            keycode,
            hardware_cg(t + DELIVERY, false),
        ))
    }

    fn release(log: &EventLog, usage: u32, keycode: u16, t: u64) {
        log.record_hid(t, 7, usage, false, keyboard());
        log.record_tap(KeyPhase::Up, keycode, hardware_cg(t, false));
        log.record_app(app_event(
            KeyPhase::Up,
            keycode,
            hardware_cg(t + DELIVERY, false),
        ));
    }

    /// Start a correlator whose layers have been running since t=0.
    fn correlator(layers: Layers) -> Correlator {
        let mut c = Correlator::new();
        c.note_layers(layers, 0);
        c
    }

    #[test]
    fn physical_key_press_resolves_through_every_layer() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        let seq = press(&log, USAGE_A, KEY_A, t);
        let mut c = correlator(ON);

        // Key still down: verdict is in, but the chain is not complete.
        let r = log.read(|v| c.resolve(v, seq, ON, t + 5 * MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Hardware);
        assert!(!r.complete);
        assert_eq!(r.chain.hid_link, Some(HidLink::Exact));
        assert_eq!(r.chain.hid_down.as_ref().unwrap().uptime_ns, t);
        assert_eq!(r.chain.tap_down.as_ref().unwrap().uptime_ns(), t);
        assert_eq!(r.chain.app_down.match_ns(), t + DELIVERY);
        assert_eq!(r.chain.origin_ns(), t);
        assert_eq!(r.chain.dwell_ns(), None);

        release(&log, USAGE_A, KEY_A, t + 90 * MS);
        let r = log.read(|v| c.resolve(v, seq, ON, t + 100 * MS)).unwrap();
        assert!(r.complete);
        assert_eq!(r.chain.dwell_ns(), Some(90 * MS));
        assert!(r.reasons[0].contains("Apple Internal Keyboard"));
    }

    #[test]
    fn lower_layers_arriving_late_turn_pending_into_hardware() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        // The app thread handled the key before the HID/tap threads logged it.
        let seq = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(t, false)));
        let mut c = correlator(ON);
        let r = log.read(|v| c.resolve(v, seq, ON, t + MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Pending);
        assert!(!r.complete);

        log.record_hid(t - 300_000, 7, USAGE_A, true, keyboard());
        log.record_tap(KeyPhase::Down, KEY_A, hardware_cg(t, false));
        let r = log.read(|v| c.resolve(v, seq, ON, t + 20 * MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Hardware);
        assert!(r.chain.tap_down.is_some());
    }

    #[test]
    fn injected_event_is_synthetic_even_without_permission() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        let mut cg = hardware_cg(t, false);
        cg.source_pid = 4242;
        cg.source_state_id = 0;
        let seq = log.record_app(app_event(KeyPhase::Down, KEY_A, cg));
        let mut c = correlator(OFF);
        let r = log.read(|v| c.resolve(v, seq, OFF, t + MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Synthetic);
        assert_eq!(r.reasons.len(), 2);
        assert!(r.reasons[0].contains("4242"));
    }

    #[test]
    fn spoofed_source_fields_are_caught_by_the_missing_hid_report() {
        // An injector that fakes pid 0 / state 1 still has no device report.
        let log = EventLog::new();
        let t = 1_000 * MS;
        log.record_tap(KeyPhase::Down, KEY_A, hardware_cg(t, false));
        let seq = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(t, false)));
        let mut c = correlator(ON);
        let early = log.read(|v| c.resolve(v, seq, ON, t + 50 * MS)).unwrap();
        assert_eq!(early.verdict, Verdict::Pending);
        let late = log.read(|v| c.resolve(v, seq, ON, t + 500 * MS)).unwrap();
        assert_eq!(late.verdict, Verdict::Synthetic);
        assert!(late.reasons[0].contains("No keyboard"));
    }

    #[test]
    fn without_input_monitoring_a_clean_event_is_only_unverified() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        let seq = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(t, false)));
        let mut c = correlator(OFF);
        let r = log.read(|v| c.resolve(v, seq, OFF, t + MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Unverified);
        assert!(r.chain.hid_down.is_none() && r.chain.tap_down.is_none());
    }

    #[test]
    fn keys_pressed_before_the_hid_layer_started_are_unverified_not_synthetic() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        let seq = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(t, false)));
        let mut c = Correlator::new();
        // Permission granted (layers start) two seconds after the key press.
        let r = log.read(|v| c.resolve(v, seq, ON, t + 2_000 * MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Unverified);
    }

    #[test]
    fn double_letter_claims_two_distinct_reports() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        let first = press(&log, USAGE_L, KEY_L, t);
        release(&log, USAGE_L, KEY_L, t + 40 * MS);
        let second = press(&log, USAGE_L, KEY_L, t + 70 * MS);
        release(&log, USAGE_L, KEY_L, t + 110 * MS);

        let mut c = correlator(ON);
        let now = t + 200 * MS;
        let a = log.read(|v| c.resolve(v, first, ON, now)).unwrap();
        let b = log.read(|v| c.resolve(v, second, ON, now)).unwrap();
        let (ha, hb) = (
            a.chain.hid_down.clone().unwrap(),
            b.chain.hid_down.clone().unwrap(),
        );
        assert_ne!(ha.seq, hb.seq);
        assert_eq!(ha.uptime_ns, t);
        assert_eq!(hb.uptime_ns, t + 70 * MS);
        assert_eq!(a.chain.dwell_ns(), Some(40 * MS));
        assert_eq!(b.chain.dwell_ns(), Some(40 * MS));
        // Resolving again is stable: a chain keeps its own claim.
        let a2 = log.read(|v| c.resolve(v, first, ON, now)).unwrap();
        assert_eq!(a2.chain.hid_down.unwrap().seq, ha.seq);
    }

    #[test]
    fn one_report_cannot_vouch_for_two_key_downs() {
        // A real press of A, then an injected A 20 ms later with spoofed
        // source fields. The injected one must not borrow the real report.
        let log = EventLog::new();
        let t = 1_000 * MS;
        let real = press(&log, USAGE_A, KEY_A, t);
        let fake_t = t + 20 * MS;
        log.record_tap(KeyPhase::Down, KEY_A, hardware_cg(fake_t, false));
        let fake = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(fake_t, false)));

        let mut c = correlator(ON);
        let now = t + 600 * MS;
        assert_eq!(
            log.read(|v| c.resolve(v, real, ON, now)).unwrap().verdict,
            Verdict::Hardware
        );
        let r = log.read(|v| c.resolve(v, fake, ON, now)).unwrap();
        assert_eq!(r.verdict, Verdict::Synthetic);
        assert!(r.chain.hid_down.is_none());
    }

    #[test]
    fn auto_repeat_is_attributed_to_the_held_press_until_release() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        let first = press(&log, USAGE_A, KEY_A, t);
        let rep_t = t + 500 * MS;
        log.record_tap(KeyPhase::Down, KEY_A, hardware_cg(rep_t, true));
        let repeat = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(rep_t, true)));

        let mut c = correlator(ON);
        let now = rep_t + 10 * MS;
        let a = log.read(|v| c.resolve(v, first, ON, now)).unwrap();
        let r = log.read(|v| c.resolve(v, repeat, ON, now)).unwrap();
        assert_eq!(r.verdict, Verdict::Hardware);
        assert_eq!(r.chain.hid_link, Some(HidLink::Autorepeat));
        assert_eq!(
            r.chain.hid_down.as_ref().unwrap().seq,
            a.chain.hid_down.unwrap().seq
        );
        // A repeat's origin is its own Quartz event, not the original press.
        assert_eq!(r.chain.origin_ns(), rep_t);

        // A "repeat" that shows up after the key was released has no backing.
        release(&log, USAGE_A, KEY_A, t + 600 * MS);
        let late_t = t + 700 * MS;
        let late = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(late_t, true)));
        let r = log
            .read(|v| c.resolve(v, late, ON, late_t + 500 * MS))
            .unwrap();
        assert_eq!(r.verdict, Verdict::Synthetic);
    }

    #[test]
    fn remapped_key_links_by_timing_and_says_so() {
        // Caps Lock (usage 0x39) remapped to Escape (keycode 0x35).
        let log = EventLog::new();
        let t = 1_000 * MS;
        let seq = press(&log, 0x39, 0x35, t);
        let mut c = correlator(ON);
        let r = log.read(|v| c.resolve(v, seq, ON, t + 5 * MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Hardware);
        assert_eq!(r.chain.hid_link, Some(HidLink::Remapped));
        assert!(r.reasons[0].contains("remapped"));
    }

    #[test]
    fn a_report_is_not_lent_to_a_different_key_pressed_at_the_same_instant() {
        // An injected 'A' with spoofed source fields, timed 1 ms before a
        // real press of 'L'. It is resolved first and is close enough for the
        // remapped-key rule, but the report has its own key-down.
        let log = EventLog::new();
        let t = 1_000 * MS;
        let fake_t = t - MS;
        let fake = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(fake_t, false)));
        let real = press(&log, USAGE_L, KEY_L, t);

        let mut c = correlator(ON);
        let now = t + 600 * MS;
        let fake_res = log.read(|v| c.resolve(v, fake, ON, now)).unwrap();
        let real_res = log.read(|v| c.resolve(v, real, ON, now)).unwrap();
        assert_eq!(fake_res.verdict, Verdict::Synthetic);
        assert!(fake_res.chain.hid_down.is_none());
        assert_eq!(real_res.verdict, Verdict::Hardware);
        assert_eq!(real_res.chain.hid_link, Some(HidLink::Exact));
    }

    #[test]
    fn an_injected_same_key_just_before_a_real_press_gets_nothing() {
        // Clean-looking injected 'A' 3 ms before a real 'A'. The real key's
        // tap event and report are both later than the fake, so neither can
        // have caused it.
        let log = EventLog::new();
        let t = 1_000 * MS;
        let fake = log.record_app(app_event(
            KeyPhase::Down,
            KEY_A,
            hardware_cg(t - 3 * MS, false),
        ));
        let real = press(&log, USAGE_A, KEY_A, t);

        let mut c = correlator(ON);
        let now = t + 600 * MS;
        let fake_res = log.read(|v| c.resolve(v, fake, ON, now)).unwrap();
        let real_res = log.read(|v| c.resolve(v, real, ON, now)).unwrap();
        assert_eq!(fake_res.verdict, Verdict::Synthetic);
        assert!(fake_res.chain.tap_down.is_none() && fake_res.chain.hid_down.is_none());
        assert_eq!(real_res.verdict, Verdict::Hardware);
        assert!(real_res.chain.tap_down.is_some());
    }

    #[test]
    fn the_tap_event_is_found_even_when_delivery_to_the_app_is_slow() {
        // The application's copy stamped 9 ms after the tap's (busy machine),
        // with a second press of the same key 40 ms later.
        let log = EventLog::new();
        let t = 1_000 * MS;
        let mut seqs = Vec::new();
        for start in [t, t + 40 * MS] {
            log.record_hid(start, 7, USAGE_A, true, keyboard());
            log.record_tap(KeyPhase::Down, KEY_A, hardware_cg(start, false));
            seqs.push(log.record_app(app_event(
                KeyPhase::Down,
                KEY_A,
                hardware_cg(start + 9 * MS, false),
            )));
            log.record_hid(start + 20 * MS, 7, USAGE_A, false, keyboard());
        }
        let mut c = correlator(ON);
        let now = t + 200 * MS;
        let first = log.read(|v| c.resolve(v, seqs[0], ON, now)).unwrap();
        let second = log.read(|v| c.resolve(v, seqs[1], ON, now)).unwrap();
        assert_eq!(first.chain.tap_down.as_ref().unwrap().uptime_ns(), t);
        assert_eq!(
            second.chain.tap_down.as_ref().unwrap().uptime_ns(),
            t + 40 * MS
        );
        assert_eq!(first.chain.hid_down.as_ref().unwrap().uptime_ns, t);
        assert_eq!(
            second.chain.hid_down.as_ref().unwrap().uptime_ns,
            t + 40 * MS
        );
    }

    #[test]
    fn an_event_marked_as_injected_never_uses_up_a_device_report() {
        // A real press of 'A' and, 1 ms earlier, an 'A' posted by pid 77.
        let log = EventLog::new();
        let t = 1_000 * MS;
        let mut cg = hardware_cg(t - MS, false);
        cg.source_pid = 77;
        let fake = log.record_app(app_event(KeyPhase::Down, KEY_A, cg));
        let real = press(&log, USAGE_A, KEY_A, t);

        let mut c = correlator(ON);
        let now = t + 10 * MS;
        let fake_res = log.read(|v| c.resolve(v, fake, ON, now)).unwrap();
        let real_res = log.read(|v| c.resolve(v, real, ON, now)).unwrap();
        assert_eq!(fake_res.verdict, Verdict::Synthetic);
        assert!(fake_res.chain.hid_down.is_none());
        // It does not borrow the real key's tap event either.
        assert!(fake_res.chain.tap_down.is_none());
        assert_eq!(real_res.verdict, Verdict::Hardware);
        assert!(real_res.chain.tap_down.is_some());
    }

    #[test]
    fn swapped_keys_typed_quickly_still_resolve() {
        // A and L swapped by the user: physical A produces keycode L and
        // vice versa. Typed 60 ms apart.
        let log = EventLog::new();
        let t = 1_000 * MS;
        let first = press(&log, USAGE_A, KEY_L, t);
        let second = press(&log, USAGE_L, KEY_A, t + 60 * MS);
        let mut c = correlator(ON);
        let now = t + 100 * MS;
        let a = log.read(|v| c.resolve(v, first, ON, now)).unwrap();
        let b = log.read(|v| c.resolve(v, second, ON, now)).unwrap();
        assert_eq!(
            (a.verdict, a.chain.hid_link),
            (Verdict::Hardware, Some(HidLink::Remapped))
        );
        assert_eq!(
            (b.verdict, b.chain.hid_link),
            (Verdict::Hardware, Some(HidLink::Remapped))
        );
        assert_eq!(a.chain.hid_down.unwrap().usage, USAGE_A);
        assert_eq!(b.chain.hid_down.unwrap().usage, USAGE_L);
    }

    #[test]
    fn a_held_modifier_never_stands_in_for_the_key() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        // Physical left shift goes down, then an injected 'A' 1 ms later.
        log.record_hid(t, 7, 0xE1, true, keyboard());
        let fake_t = t + MS;
        let fake = log.record_app(app_event(KeyPhase::Down, KEY_A, hardware_cg(fake_t, false)));
        let mut c = correlator(ON);
        let r = log
            .read(|v| c.resolve(v, fake, ON, fake_t + 500 * MS))
            .unwrap();
        assert_eq!(r.verdict, Verdict::Synthetic);
    }

    #[test]
    fn a_missing_release_is_given_up_on_eventually() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        let seq = press(&log, USAGE_A, KEY_A, t);
        let mut c = correlator(ON);
        let r = log
            .read(|v| c.resolve(v, seq, ON, t + 11_000 * MS))
            .unwrap();
        assert!(r.complete);
        assert_eq!(r.chain.dwell_ns(), None);
    }

    #[test]
    fn with_no_tap_layer_a_key_resolves_from_the_device_straight_to_the_app() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        log.record_hid(t, 7, USAGE_A, true, keyboard());
        let seq = log.record_app(toolkit_down(KEY_A, t + DELIVERED, false));
        let mut c = correlator(HID_ONLY);

        let r = log
            .read(|v| c.resolve(v, seq, HID_ONLY, t + 10 * MS))
            .unwrap();
        assert_eq!(r.verdict, Verdict::Hardware);
        assert_eq!(r.chain.hid_link, Some(HidLink::Exact));
        assert!(r.chain.tap_down.is_none());
        assert_eq!(r.chain.origin_ns(), t);
        assert!(!r.complete, "the key is still down");

        log.record_hid(t + 80 * MS, 7, USAGE_A, false, keyboard());
        log.record_app(toolkit_up(KEY_A, t + 80 * MS + DELIVERED));
        let r = log
            .read(|v| c.resolve(v, seq, HID_ONLY, t + 100 * MS))
            .unwrap();
        // No tap layer to wait for: the chain is done as soon as both
        // layers that exist have seen the release.
        assert!(r.complete);
        assert_eq!(r.chain.dwell_ns(), Some(80 * MS));
    }

    #[test]
    fn with_no_tap_layer_a_key_no_device_reported_is_synthetic() {
        // Typed by a Wayland virtual keyboard or a remote-desktop portal:
        // the application gets a key, the kernel never saw one.
        let log = EventLog::new();
        let t = 1_000 * MS;
        let seq = log.record_app(toolkit_down(KEY_A, t, false));
        let mut c = correlator(HID_ONLY);
        let early = log
            .read(|v| c.resolve(v, seq, HID_ONLY, t + 50 * MS))
            .unwrap();
        assert_eq!(early.verdict, Verdict::Pending);
        let late = log
            .read(|v| c.resolve(v, seq, HID_ONLY, t + 500 * MS))
            .unwrap();
        assert_eq!(late.verdict, Verdict::Synthetic);
        assert!(late.reasons[0].contains("No keyboard"));
    }

    #[test]
    fn a_report_from_a_software_device_does_not_vouch_for_a_key_press() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        log.record_hid(t, 7, USAGE_A, true, uinput_device());
        let seq = log.record_app(toolkit_down(KEY_A, t + DELIVERED, false));
        let mut c = correlator(HID_ONLY);
        let r = log
            .read(|v| c.resolve(v, seq, HID_ONLY, t + 500 * MS))
            .unwrap();
        // Not hardware; not called fake either: a key remapper looks the same.
        assert_eq!(r.verdict, Verdict::Unverified);
        assert_eq!(r.chain.hid_down.as_ref().unwrap().device.registry_id, 77);
        assert!(r.reasons[0].contains("ydotoold virtual device reported"));
        assert!(r.reasons[1].contains("virtual device created by a program"));
    }

    #[test]
    fn a_keyboard_is_preferred_to_a_software_device_echoing_it() {
        // A remapper that does not hide the keyboard it reads: both report
        // the key, the software copy a moment later (so nearer the app's).
        let log = EventLog::new();
        let t = 1_000 * MS;
        log.record_hid(t, 7, USAGE_A, true, keyboard());
        log.record_hid(t + MS, 7, USAGE_A, true, uinput_device());
        let seq = log.record_app(toolkit_down(KEY_A, t + DELIVERED, false));
        let mut c = correlator(HID_ONLY);
        let r = log
            .read(|v| c.resolve(v, seq, HID_ONLY, t + 10 * MS))
            .unwrap();
        assert_eq!(r.verdict, Verdict::Hardware);
        assert_eq!(r.chain.hid_down.unwrap().device.registry_id, 42);
    }

    #[test]
    fn a_key_the_toolkit_names_differently_is_matched_by_delivery_time() {
        // Another layout: the key at the 'A' position produced something the
        // US table files under 'L'. Delivery took 30 ms on a busy machine.
        let log = EventLog::new();
        let t = 1_000 * MS;
        log.record_hid(t, 7, USAGE_A, true, keyboard());
        let seq = log.record_app(toolkit_down(KEY_L, t + 30 * MS, false));
        let mut c = correlator(HID_ONLY);
        let r = log
            .read(|v| c.resolve(v, seq, HID_ONLY, t + 40 * MS))
            .unwrap();
        assert_eq!(
            (r.verdict, r.chain.hid_link),
            (Verdict::Hardware, Some(HidLink::Remapped))
        );

        // With a system timestamp on the event, 30 ms is no longer "the same
        // instant".
        let log = EventLog::new();
        log.record_hid(t, 7, USAGE_A, true, keyboard());
        let seq = log.record_app(app_event(
            KeyPhase::Down,
            KEY_L,
            hardware_cg(t + 30 * MS, false),
        ));
        let mut c = correlator(ON);
        let r = log.read(|v| c.resolve(v, seq, ON, t + 500 * MS)).unwrap();
        assert_eq!(r.verdict, Verdict::Synthetic);
    }

    #[test]
    fn a_repeat_the_toolkit_made_just_after_the_release_still_belongs_to_the_press() {
        let log = EventLog::new();
        let t = 1_000 * MS;
        log.record_hid(t, 7, USAGE_A, true, keyboard());
        let first = log.record_app(toolkit_down(KEY_A, t + DELIVERED, false));
        // Released at +600 ms; the toolkit's repeat timer fires 5 ms later,
        // before the release has reached it.
        log.record_hid(t + 600 * MS, 7, USAGE_A, false, keyboard());
        let trailing = log.record_app(toolkit_down(KEY_A, t + 605 * MS, true));
        // And a "repeat" long after the key was let go.
        let stray = log.record_app(toolkit_down(KEY_A, t + 900 * MS, true));

        let mut c = correlator(HID_ONLY);
        let now = t + 2_000 * MS;
        let a = log.read(|v| c.resolve(v, first, HID_ONLY, now)).unwrap();
        let b = log.read(|v| c.resolve(v, trailing, HID_ONLY, now)).unwrap();
        let s = log.read(|v| c.resolve(v, stray, HID_ONLY, now)).unwrap();
        assert_eq!(a.verdict, Verdict::Hardware);
        assert_eq!(
            (b.verdict, b.chain.hid_link),
            (Verdict::Hardware, Some(HidLink::Autorepeat))
        );
        assert_eq!(b.chain.hid_down.unwrap().seq, a.chain.hid_down.unwrap().seq);
        assert_eq!(s.verdict, Verdict::Synthetic);
    }

    #[test]
    fn a_press_mistaken_for_a_repeat_is_matched_to_its_own_report() {
        // The first release never reached the application (focus moved away),
        // so the toolkit layer believes the next press of the key repeats it.
        let log = EventLog::new();
        let t = 1_000 * MS;
        log.record_hid(t, 7, USAGE_A, true, keyboard());
        let first = log.record_app(toolkit_down(KEY_A, t + DELIVERED, false));
        log.record_hid(t + 90 * MS, 7, USAGE_A, false, keyboard());
        let second_t = t + 1_500 * MS;
        log.record_hid(second_t, 7, USAGE_A, true, keyboard());
        let second = log.record_app(toolkit_down(KEY_A, second_t + DELIVERED, true));

        let mut c = correlator(HID_ONLY);
        let now = second_t + 20 * MS;
        let a = log.read(|v| c.resolve(v, first, HID_ONLY, now)).unwrap();
        let b = log.read(|v| c.resolve(v, second, HID_ONLY, now)).unwrap();
        assert_eq!(a.chain.hid_down.as_ref().unwrap().uptime_ns, t);
        assert_eq!(
            (b.verdict, b.chain.hid_link),
            (Verdict::Hardware, Some(HidLink::Exact))
        );
        assert_eq!(b.chain.hid_down.unwrap().uptime_ns, second_t);
    }

    #[test]
    fn unknown_seq_resolves_to_none() {
        let log = EventLog::new();
        let mut c = correlator(ON);
        assert!(log.read(|v| c.resolve(v, 999, ON, 0)).is_none());
    }
}
