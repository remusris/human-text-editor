//! A bounded, thread-safe log of recent events from every layer.
//!
//! The HID and event-tap layers write from their own run-loop threads; the
//! AppKit layer writes from the main thread. Readers correlate across the
//! three rings under one lock, so they always see a consistent snapshot.

use crate::types::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Events kept per layer. At a very fast 15 keys/s (30 transitions/s) this
/// is over two minutes of history; correlation only ever looks back seconds.
const RING_CAPACITY: usize = 4096;

#[derive(Default)]
pub struct LogView {
    pub hid: VecDeque<HidKeyEvent>,
    pub tap: VecDeque<TapKeyEvent>,
    pub app: VecDeque<AppKeyEvent>,
    /// Events ever recorded per layer (not just those still in the ring).
    pub totals: Totals,
    next_seq: Seq,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub hid: u64,
    pub tap: u64,
    pub app: u64,
}

pub struct EventLog {
    inner: Mutex<LogView>,
    /// While false, HID and tap events are dropped on arrival. Those layers
    /// see every key pressed on the machine, in any application; the owner
    /// turns listening off whenever its own window is not the one being
    /// typed into, so nothing typed elsewhere is ever kept.
    listening: AtomicBool,
}

impl Default for EventLog {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            listening: AtomicBool::new(true),
        }
    }
}

impl EventLog {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Keep (true) or drop (false) system-wide HID and tap events from now
    /// on. Turning it off also forgets the ones already held.
    pub fn set_listening(&self, listening: bool) {
        self.listening.store(listening, Ordering::SeqCst);
        if !listening {
            let mut log = self.lock();
            log.hid.clear();
            log.tap.clear();
        }
    }

    pub fn is_listening(&self) -> bool {
        self.listening.load(Ordering::SeqCst)
    }

    fn lock(&self) -> MutexGuard<'_, LogView> {
        // A panic while holding the lock cannot leave the rings in a state
        // that is unsafe to read, so recover from poisoning.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn record_hid(
        &self,
        uptime_ns: u64,
        usage_page: u32,
        usage: u32,
        pressed: bool,
        device: Arc<HidDevice>,
    ) -> Seq {
        let mut log = self.lock();
        let seq = log.bump();
        // Checked under the lock, so an event cannot slip in after
        // `set_listening(false)` has cleared the rings.
        if !self.is_listening() {
            return seq;
        }
        log.totals.hid += 1;
        push(
            &mut log.hid,
            HidKeyEvent {
                seq,
                uptime_ns,
                usage_page,
                usage,
                pressed,
                device,
            },
        );
        seq
    }

    pub fn record_tap(&self, phase: KeyPhase, keycode: u16, cg: CgKeyFields) -> Seq {
        let mut log = self.lock();
        let seq = log.bump();
        if !self.is_listening() {
            return seq;
        }
        log.totals.tap += 1;
        push(
            &mut log.tap,
            TapKeyEvent {
                seq,
                phase,
                keycode,
                cg,
            },
        );
        seq
    }

    /// Records an AppKit event, overwriting `event.seq` with the assigned id.
    pub fn record_app(&self, mut event: AppKeyEvent) -> Seq {
        let mut log = self.lock();
        let seq = log.bump();
        event.seq = seq;
        log.totals.app += 1;
        push(&mut log.app, event);
        seq
    }

    /// Run `f` with a consistent view of all three rings.
    pub fn read<R>(&self, f: impl FnOnce(&LogView) -> R) -> R {
        f(&self.lock())
    }

    pub fn totals(&self) -> Totals {
        self.lock().totals
    }

    /// The recorded AppKit event with exactly this identity, newest first.
    pub fn find_app(&self, phase: KeyPhase, keycode: u16, uptime_ns: u64) -> Option<AppKeyEvent> {
        self.lock()
            .app
            .iter()
            .rev()
            .find(|e| e.phase == phase && e.keycode == keycode && e.uptime_ns == uptime_ns)
            .cloned()
    }

    pub fn app_by_seq(&self, seq: Seq) -> Option<AppKeyEvent> {
        self.lock().app.iter().rev().find(|e| e.seq == seq).cloned()
    }
}

impl LogView {
    fn bump(&mut self) -> Seq {
        self.next_seq += 1;
        self.next_seq
    }
}

fn push<T>(ring: &mut VecDeque<T>, event: T) {
    if ring.len() == RING_CAPACITY {
        ring.pop_front();
    }
    ring.push_back(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(keycode: u16, uptime_ns: u64) -> AppKeyEvent {
        AppKeyEvent {
            seq: 0,
            phase: KeyPhase::Down,
            keycode,
            uptime_ns,
            modifier_flags: 0,
            characters: None,
            characters_ignoring_modifiers: None,
            is_repeat: false,
            window_number: 0,
            cg: None,
        }
    }

    #[test]
    fn not_listening_drops_and_forgets_system_wide_events_only() {
        let log = EventLog::new();
        let dev = Arc::new(HidDevice::default());
        log.record_hid(1, 7, 4, true, dev.clone());
        log.record_tap(KeyPhase::Down, 0, CgKeyFields::default());
        log.record_app(app(0, 3));

        log.set_listening(false);
        log.read(|v| {
            assert!(
                v.hid.is_empty() && v.tap.is_empty(),
                "held events are forgotten"
            )
        });
        log.record_hid(5, 7, 4, true, dev.clone());
        log.record_tap(KeyPhase::Down, 0, CgKeyFields::default());
        // The application's own events are not system-wide and are kept.
        log.record_app(app(0, 9));
        log.read(|v| {
            assert!(v.hid.is_empty() && v.tap.is_empty());
            assert_eq!(v.app.len(), 2);
        });
        assert_eq!(
            log.totals(),
            Totals {
                hid: 1,
                tap: 1,
                app: 2
            }
        );

        log.set_listening(true);
        log.record_hid(10, 7, 4, true, dev);
        log.read(|v| assert_eq!(v.hid.len(), 1));
    }

    #[test]
    fn seqs_are_unique_across_layers_and_rings_are_bounded() {
        let log = EventLog::new();
        let dev = Arc::new(HidDevice::default());
        let a = log.record_hid(1, 7, 4, true, dev);
        let b = log.record_tap(KeyPhase::Down, 0, CgKeyFields::default());
        let c = log.record_app(app(0, 3));
        assert!(a < b && b < c);

        for i in 0..(RING_CAPACITY as u64 + 10) {
            log.record_app(app(1, 100 + i));
        }
        log.read(|v| assert_eq!(v.app.len(), RING_CAPACITY));
        assert_eq!(log.totals().app, RING_CAPACITY as u64 + 11);
        // The oldest entries were evicted, the newest is findable by identity.
        assert!(log.find_app(KeyPhase::Down, 0, 3).is_none());
        let newest = 100 + RING_CAPACITY as u64 + 9;
        assert_eq!(
            log.find_app(KeyPhase::Down, 1, newest).unwrap().uptime_ns,
            newest
        );
    }
}
