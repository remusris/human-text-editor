//! The ledger: one record per input the editor consumed.
//!
//! Every character in the document points at the record that produced it
//! (see [`crate::doc::Cell::origin`]). A record created from a key press
//! starts out [`Verdict::Pending`] and is resolved over the following
//! milliseconds as the lower layers of the input stack report in.

use crate::doc::RecordId;
use hte_media::KeystrokeMedia;
use hte_sysevents::correlate::{Correlator, KeyChain, Layers, Verdict};
use hte_sysevents::{AppKeyEvent, Capture, Seq};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputKind {
    /// Text or an editing command produced directly by a key press.
    Key,
    /// Clipboard contents (however the paste was triggered).
    Paste,
    /// Text that arrived with no key press behind it: dictation, the emoji
    /// picker, text replacement, a system service, another program.
    NoKeyEvent,
    /// One character from a phone's on-screen keyboard (recorded by the iOS
    /// app). The system reports the text and not the touch that typed it, so
    /// there is no key event to judge: what speaks for the tap is the motion,
    /// audio and video recorded around it.
    Touch,
}

/// What the UI toolkit reported for the key press (layer 3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuiKey {
    /// e.g. `shift-a`, `cmd-b`, `backspace`.
    pub keystroke: String,
    pub key_char: Option<String>,
    pub uptime_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: RecordId,
    pub kind: InputKind,
    /// What the editor did with it: `insert`, `backspace`, `newline`, `paste`, ...
    /// `key` for a key press the editor did not act on.
    pub action: String,
    /// The text this input put into the document (may be empty).
    pub text: String,
    /// Wall-clock time of the input, unix milliseconds.
    pub unix_ms: u64,
    /// Uptime at which the editor applied it (layer 4).
    pub handled_uptime_ns: u64,
    pub gpui: Option<GpuiKey>,
    /// The key press at every layer that saw it. `None` when there was no key.
    pub chain: Option<KeyChain>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    pub media: KeystrokeMedia,
}

/// How a character should be presented: the record's kind and verdict folded
/// into one judgement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Trust {
    /// Typed on a physical keyboard, confirmed at the device layer.
    Hardware,
    /// Typed, nothing suspicious, but the device layer was not observed.
    Unverified,
    /// Still waiting for the lower layers.
    Pending,
    /// A key event that did not come from a keyboard.
    Synthetic,
    Pasted,
    /// Inserted with no key press.
    NoKeyEvent,
    /// Typed on a phone's on-screen keyboard.
    Touch,
    /// No record at all (text that predates the ledger).
    Unknown,
}

impl Trust {
    pub fn label(self) -> &'static str {
        match self {
            Trust::Hardware => "Hardware keystroke",
            Trust::Unverified => "Keystroke, hardware not verified",
            Trust::Pending => "Verifying…",
            Trust::Synthetic => "Synthetic key event",
            Trust::Pasted => "Pasted",
            Trust::NoKeyEvent => "Inserted without a key press",
            Trust::Touch => "On-screen keyboard",
            Trust::Unknown => "No record",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Trust::Hardware => "hardware",
            Trust::Unverified => "unverified",
            Trust::Pending => "verifying",
            Trust::Synthetic => "synthetic",
            Trust::Pasted => "pasted",
            Trust::NoKeyEvent => "no key press",
            Trust::Touch => "on-screen",
            Trust::Unknown => "no record",
        }
    }

    pub const ALL: [Trust; 8] = [
        Trust::Hardware,
        Trust::Unverified,
        Trust::Touch,
        Trust::Pending,
        Trust::Synthetic,
        Trust::Pasted,
        Trust::NoKeyEvent,
        Trust::Unknown,
    ];
}

impl Record {
    pub fn trust(&self) -> Trust {
        match self.kind {
            InputKind::Paste => Trust::Pasted,
            InputKind::NoKeyEvent => Trust::NoKeyEvent,
            InputKind::Touch => Trust::Touch,
            InputKind::Key => match self.verdict {
                Verdict::Hardware => Trust::Hardware,
                Verdict::Unverified => Trust::Unverified,
                Verdict::Pending => Trust::Pending,
                Verdict::Synthetic => Trust::Synthetic,
            },
        }
    }

    /// The moment the key press began, at the lowest layer that saw it.
    pub fn origin_ns(&self) -> u64 {
        self.chain
            .as_ref()
            .map_or(self.handled_uptime_ns, KeyChain::origin_ns)
    }
}

struct Pending {
    record: RecordId,
    app_seq: Seq,
}

#[derive(Default)]
pub struct Ledger {
    records: HashMap<RecordId, Record>,
    next_id: RecordId,
    /// Key records whose chain is not complete yet, oldest first.
    pending: Vec<Pending>,
    correlator: Correlator,
    /// Low-level layers running as of the last [`Ledger::note_layers`].
    layers: Layers,
    /// Records changed since they were last written to disk, and complete.
    unsaved: Vec<RecordId>,
}

impl Ledger {
    /// A ledger continuing from records loaded from disk. `min_next_id` must
    /// be above every record id the document refers to, so that ids are
    /// never reused even if the ledger file lost its tail.
    pub fn new(loaded: Vec<Record>, min_next_id: RecordId) -> Self {
        let max_loaded = loaded.iter().map(|r| r.id).max().unwrap_or(0);
        Self {
            records: loaded.into_iter().map(|r| (r.id, r)).collect(),
            next_id: max_loaded.saturating_add(1).max(min_next_id).max(1),
            ..Self::default()
        }
    }

    pub fn get(&self, id: RecordId) -> Option<&Record> {
        self.records.get(&id)
    }

    pub fn get_mut(&mut self, id: RecordId) -> Option<&mut Record> {
        self.records.get_mut(&id)
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Every record, ordered by id.
    pub fn records_by_id(&self) -> Vec<Record> {
        let mut records: Vec<Record> = self.records.values().cloned().collect();
        records.sort_by_key(|r| r.id);
        records
    }

    pub fn trust(&self, id: RecordId) -> Trust {
        self.get(id).map_or(Trust::Unknown, Record::trust)
    }

    /// Record an input caused by the key press `app_down`.
    pub fn push_key(
        &mut self,
        app_down: AppKeyEvent,
        kind: InputKind,
        action: &str,
        now_uptime_ns: u64,
        media: KeystrokeMedia,
    ) -> RecordId {
        let id = self.alloc();
        let app_seq = app_down.seq;
        let unix_ms = hte_sysevents::clock::unix_ms_for_uptime(app_down.match_ns());
        self.records.insert(
            id,
            Record {
                id,
                kind,
                action: action.to_string(),
                text: String::new(),
                unix_ms,
                handled_uptime_ns: now_uptime_ns,
                gpui: None,
                chain: Some(KeyChain {
                    app_down,
                    tap_down: None,
                    hid_down: None,
                    hid_link: None,
                    app_up: None,
                    tap_up: None,
                    hid_up: None,
                }),
                verdict: Verdict::Pending,
                reasons: Vec::new(),
                media,
            },
        );
        self.pending.push(Pending {
            record: id,
            app_seq,
        });
        id
    }

    /// Record an input that has no key press behind it.
    pub fn push_keyless(&mut self, kind: InputKind, action: &str, now_uptime_ns: u64) -> RecordId {
        let id = self.alloc();
        self.records.insert(
            id,
            Record {
                id,
                kind,
                action: action.to_string(),
                text: String::new(),
                unix_ms: hte_sysevents::clock::unix_ms_for_uptime(now_uptime_ns),
                handled_uptime_ns: now_uptime_ns,
                gpui: None,
                chain: None,
                // There is no key event to judge.
                verdict: Verdict::Unverified,
                reasons: Vec::new(),
                media: KeystrokeMedia::default(),
            },
        );
        self.unsaved.push(id);
        id
    }

    fn alloc(&mut self) -> RecordId {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Tell the ledger which low-level capture layers are running. Call at
    /// startup and whenever the capture status is re-checked, so that keys
    /// pressed while a layer was already running are judged against it.
    pub fn note_layers(&mut self, layers: Layers, now_uptime_ns: u64) {
        self.layers = layers;
        self.correlator.note_layers(layers, now_uptime_ns);
    }

    /// Advance every unresolved key record against the capture log. Returns
    /// true if any record changed.
    pub fn resolve_pending(&mut self, capture: &Capture, now_uptime_ns: u64) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        let layers = self.layers;
        let mut changed = false;
        let pending = std::mem::take(&mut self.pending);
        // Oldest first: the correlator hands each device report to the first
        // key press that can claim it.
        for entry in pending {
            let resolution = capture.log().read(|view| {
                self.correlator
                    .resolve(view, entry.app_seq, layers, now_uptime_ns)
            });
            let Some(record) = self.records.get_mut(&entry.record) else {
                continue;
            };
            match resolution {
                Some(resolution) => {
                    if record.chain.as_ref() != Some(&resolution.chain)
                        || record.verdict != resolution.verdict
                    {
                        changed = true;
                    }
                    record.chain = Some(resolution.chain);
                    record.verdict = resolution.verdict;
                    record.reasons = resolution.reasons;
                    if resolution.complete {
                        self.unsaved.push(entry.record);
                    } else {
                        self.pending.push(entry);
                    }
                }
                None => {
                    // The event left the log before it could be resolved.
                    if record.verdict == Verdict::Pending {
                        record.verdict = Verdict::Unverified;
                        record.reasons =
                            vec!["The event left the capture log before it was correlated".into()];
                        changed = true;
                    }
                    self.unsaved.push(entry.record);
                }
            }
        }
        changed
    }

    /// Mark a record as changed after it was (possibly) already saved.
    pub fn touch(&mut self, id: RecordId) {
        let is_pending = self.pending.iter().any(|p| p.record == id);
        if !is_pending && !self.unsaved.contains(&id) {
            self.unsaved.push(id);
        }
    }

    /// Complete records that need writing to disk. With `include_pending`
    /// (at quit) unresolved records are returned as they stand.
    pub fn take_unsaved(&mut self, include_pending: bool) -> Vec<Record> {
        let mut ids = std::mem::take(&mut self.unsaved);
        if include_pending {
            ids.extend(self.pending.iter().map(|p| p.record));
        }
        ids.sort_unstable();
        ids.dedup();
        ids.iter()
            .filter_map(|id| self.records.get(id).cloned())
            .collect()
    }

    /// The on-screen keyboard input immediately before `id`, for the time
    /// between taps.
    pub fn previous_touch(&self, id: RecordId) -> Option<&Record> {
        (1..id)
            .rev()
            .take(64)
            .filter_map(|i| self.get(i))
            .find(|r| r.kind == InputKind::Touch)
    }

    /// The key press immediately before `id`, for inter-key timing.
    pub fn previous_key(&self, id: RecordId) -> Option<&Record> {
        (1..id)
            .rev()
            .take(64)
            .filter_map(|i| self.get(i))
            .find(|r| r.chain.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hte_sysevents::correlate::Layers;
    use hte_sysevents::{CgKeyFields, HidDevice, KeyPhase};
    use std::sync::Arc;

    const MS: u64 = 1_000_000;

    fn key_down(t: u64, source_pid: i64) -> AppKeyEvent {
        AppKeyEvent {
            seq: 0,
            phase: KeyPhase::Down,
            keycode: 0,
            uptime_ns: t,
            modifier_flags: 0,
            characters: Some("a".into()),
            characters_ignoring_modifiers: Some("a".into()),
            is_repeat: false,
            window_number: 1,
            cg: Some(CgKeyFields {
                uptime_ns: t,
                source_state_id: 1,
                source_pid,
                ..CgKeyFields::default()
            }),
        }
    }

    /// Records come out of exports that anyone may have signed.
    #[test]
    fn a_record_id_as_large_as_ids_go_does_not_overflow() {
        let mut ledger = Ledger::new(Vec::new(), 0);
        let id = ledger.push_keyless(InputKind::Paste, "paste", 0);
        let mut record = ledger.get(id).unwrap().clone();
        record.id = u64::MAX;
        let ledger = Ledger::new(vec![record], u64::MAX);
        assert_eq!(ledger.trust(u64::MAX), Trust::Pasted);
        assert_eq!(ledger.len(), 1);
        assert!(ledger.previous_key(u64::MAX).is_none());
        assert!(ledger.previous_touch(u64::MAX).is_none());
    }

    #[test]
    fn ids_never_collide_with_loaded_records_or_document_references() {
        let mut ledger = Ledger::new(Vec::new(), 0);
        assert_eq!(ledger.push_keyless(InputKind::NoKeyEvent, "insert", 0), 1);
        let loaded = ledger.take_unsaved(false);

        let mut ledger = Ledger::new(loaded.clone(), 0);
        assert_eq!(ledger.push_keyless(InputKind::Paste, "paste", 0), 2);
        // The document refers to record 40 whose ledger line was lost.
        let mut ledger = Ledger::new(loaded, 41);
        assert_eq!(ledger.push_keyless(InputKind::Paste, "paste", 0), 41);
        assert_eq!(ledger.trust(40), Trust::Unknown);
        assert_eq!(ledger.trust(1), Trust::NoKeyEvent);
        assert_eq!(ledger.trust(41), Trust::Pasted);
    }

    #[test]
    fn key_record_goes_from_pending_to_unverified_without_low_level_capture() {
        let capture = Capture::disabled();
        let mut ledger = Ledger::new(Vec::new(), 0);
        let t = 5_000 * MS;
        let event = capture.set_current_for_test(Some(key_down(t, 0))).unwrap();
        let id = ledger.push_key(
            event,
            InputKind::Key,
            "insert",
            t,
            KeystrokeMedia::default(),
        );
        assert_eq!(ledger.trust(id), Trust::Pending);
        assert!(ledger.has_pending());
        assert!(
            ledger.take_unsaved(false).is_empty(),
            "pending records are not saved yet"
        );

        assert!(ledger.resolve_pending(&capture, t + MS));
        assert_eq!(ledger.trust(id), Trust::Unverified);
        // Verdict is in but the key has not been released: still tracked.
        assert!(ledger.has_pending());

        capture.log().record_app(AppKeyEvent {
            phase: KeyPhase::Up,
            ..key_down(t + 80 * MS, 0)
        });
        assert!(ledger.resolve_pending(&capture, t + 90 * MS));
        assert!(!ledger.has_pending());
        let saved = ledger.take_unsaved(false);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].chain.as_ref().unwrap().dwell_ns(), Some(80 * MS));
        assert!(ledger.take_unsaved(false).is_empty());
    }

    #[test]
    fn injected_key_is_synthetic_and_paste_overrides_the_key_verdict() {
        let capture = Capture::disabled();
        let mut ledger = Ledger::new(Vec::new(), 0);
        let t = 5_000 * MS;
        let injected = capture
            .set_current_for_test(Some(key_down(t, 777)))
            .unwrap();
        let a = ledger.push_key(
            injected,
            InputKind::Key,
            "insert",
            t,
            KeystrokeMedia::default(),
        );
        let cmd_v = capture
            .set_current_for_test(Some(key_down(t + MS, 0)))
            .unwrap();
        let b = ledger.push_key(
            cmd_v,
            InputKind::Paste,
            "paste",
            t,
            KeystrokeMedia::default(),
        );
        ledger.resolve_pending(&capture, t + 2 * MS);
        assert_eq!(ledger.trust(a), Trust::Synthetic);
        assert!(ledger.get(a).unwrap().reasons[0].contains("777"));
        assert_eq!(ledger.trust(b), Trust::Pasted);
    }

    #[test]
    fn full_hardware_chain_through_the_ledger() {
        let capture = Capture::disabled();
        let mut ledger = Ledger::new(Vec::new(), 0);
        let t = 5_000 * MS;
        let device = Arc::new(HidDevice {
            product: "Test Keyboard".into(),
            ..HidDevice::default()
        });
        // The hardware layers were seen running long before the key press.
        ledger.note_layers(
            Layers {
                hid: true,
                tap: true,
            },
            0,
        );

        capture.log().record_hid(t - 300_000, 7, 0x04, true, device);
        capture
            .log()
            .record_tap(KeyPhase::Down, 0, key_down(t, 0).cg.unwrap());
        let event = capture.set_current_for_test(Some(key_down(t, 0))).unwrap();
        let id = ledger.push_key(
            event,
            InputKind::Key,
            "insert",
            t,
            KeystrokeMedia::default(),
        );

        assert!(ledger.resolve_pending(&capture, t + MS));
        assert_eq!(ledger.trust(id), Trust::Hardware);
        let record = ledger.get(id).unwrap();
        assert_eq!(record.origin_ns(), t - 300_000);
        assert!(record.reasons[0].contains("Test Keyboard"));
    }

    #[test]
    fn a_key_with_no_device_report_is_synthetic_once_the_hardware_layer_is_watching() {
        let capture = Capture::disabled();
        let mut ledger = Ledger::new(Vec::new(), 0);
        let t = 5_000 * MS;
        ledger.note_layers(
            Layers {
                hid: true,
                tap: true,
            },
            0,
        );
        // Source fields look like hardware, but no keyboard reported the key.
        let event = capture.set_current_for_test(Some(key_down(t, 0))).unwrap();
        let id = ledger.push_key(
            event,
            InputKind::Key,
            "insert",
            t,
            KeystrokeMedia::default(),
        );
        ledger.resolve_pending(&capture, t + 10 * MS);
        assert_eq!(ledger.trust(id), Trust::Pending);
        ledger.resolve_pending(&capture, t + 600 * MS);
        assert_eq!(ledger.trust(id), Trust::Synthetic);
    }

    #[test]
    fn previous_key_skips_keyless_records() {
        let capture = Capture::disabled();
        let mut ledger = Ledger::new(Vec::new(), 0);
        let first = capture
            .set_current_for_test(Some(key_down(1_000 * MS, 0)))
            .unwrap();
        let a = ledger.push_key(
            first,
            InputKind::Key,
            "insert",
            0,
            KeystrokeMedia::default(),
        );
        ledger.push_keyless(InputKind::NoKeyEvent, "insert", 0);
        let second = capture
            .set_current_for_test(Some(key_down(1_200 * MS, 0)))
            .unwrap();
        let c = ledger.push_key(
            second,
            InputKind::Key,
            "insert",
            0,
            KeystrokeMedia::default(),
        );
        assert_eq!(ledger.previous_key(c).unwrap().id, a);
        assert!(ledger.previous_key(a).is_none());
    }

    #[test]
    fn previous_touch_skips_other_input_and_looks_back_only_so_far() {
        let mut ledger = Ledger::new(Vec::new(), 0);
        let a = ledger.push_keyless(InputKind::Touch, "insert", 0);
        ledger.push_keyless(InputKind::Paste, "insert", 0);
        ledger.push_keyless(InputKind::NoKeyEvent, "insert", 0);
        let b = ledger.push_keyless(InputKind::Touch, "insert", 0);
        assert_eq!(ledger.previous_touch(b).unwrap().id, a);
        assert!(ledger.previous_touch(a).is_none());
        // A tap further back than 64 records is not the previous one.
        for _ in 0..64 {
            ledger.push_keyless(InputKind::Paste, "insert", 0);
        }
        let c = ledger.push_keyless(InputKind::Touch, "insert", 0);
        assert!(ledger.previous_touch(c).is_none());
    }
}
