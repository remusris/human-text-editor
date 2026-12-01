//! Reading provenance fields out of a Quartz `CGEvent`.
//!
//! Shared by the event tap (L1) and the AppKit monitor (L2), so both layers
//! describe the same event with bit-identical values.

use crate::clock;
use crate::types::CgKeyFields;
use objc2_core_graphics::{CGEvent, CGEventField};

/// Put a Quartz/AppKit event timestamp on the `clock::uptime_ns()` clock.
///
/// `CGEventTimestamp` is documented as "roughly, nanoseconds since startup",
/// but what it actually holds depends on where the event came from. Observed
/// on Apple Silicon (mach timebase 125/3, so the two units differ ~41.7x):
///
/// * hardware key events seen by a tap at the HID tap point carry **raw
///   `mach_absolute_time` ticks**: the HID report's own timestamp, verbatim
///   (converted, it equals `IOHIDValueGetTimeStamp` to the nanosecond);
/// * events created and posted by a process carry **nanoseconds**.
///
/// On Intel the timebase is 1/1 and the question does not arise. Rather than
/// guess per source, interpret the value both ways and keep the reading that
/// lands next to "now": an event is observed within moments of happening, so
/// the two candidates (41.7x apart) are never both plausible.
pub(crate) fn normalize_timestamp(raw: u64, now_ns: u64) -> u64 {
    let as_ticks = clock::mach_ticks_to_ns(raw);
    if as_ticks.abs_diff(now_ns) < raw.abs_diff(now_ns) {
        as_ticks
    } else {
        raw
    }
}

fn int(event: &CGEvent, field: CGEventField) -> i64 {
    CGEvent::integer_value_field(Some(event), field)
}

pub(crate) fn keycode(event: &CGEvent) -> u16 {
    int(event, CGEventField::KeyboardEventKeycode) as u16
}

pub(crate) fn key_fields(event: &CGEvent) -> CgKeyFields {
    CgKeyFields {
        uptime_ns: normalize_timestamp(CGEvent::timestamp(Some(event)), clock::uptime_ns()),
        flags: CGEvent::flags(Some(event)).0,
        autorepeat: int(event, CGEventField::KeyboardEventAutorepeat) != 0,
        keyboard_type: int(event, CGEventField::KeyboardEventKeyboardType),
        // The state id is a 32-bit signed enum (-1 = private); make sure it
        // is sign-extended however the field accessor widened it.
        source_state_id: int(event, CGEventField::EventSourceStateID) as i32 as i64,
        source_pid: int(event, CGEventField::EventSourceUnixProcessID),
        source_uid: int(event, CGEventField::EventSourceUserID),
        source_user_data: int(event, CGEventField::EventSourceUserData),
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_timestamp;
    use crate::clock;

    #[test]
    fn nanoseconds_and_mach_ticks_both_land_on_the_uptime_clock() {
        let now = clock::uptime_ns();
        let event_ns = now - 3_000_000; // an event from 3 ms ago

        // Already nanoseconds: unchanged.
        assert_eq!(normalize_timestamp(event_ns, now), event_ns);

        // Raw mach ticks for the same instant: converted (to within one tick).
        let ticks_now = clock::mach_ticks_now();
        let ticks_per_ns = ticks_now as f64 / clock::mach_ticks_to_ns(ticks_now) as f64;
        let event_ticks = (event_ns as f64 * ticks_per_ns) as u64;
        let normalized = normalize_timestamp(event_ticks, now);
        assert!(
            normalized.abs_diff(event_ns) < 1_000,
            "{normalized} vs {event_ns}"
        );
    }

    #[test]
    fn the_observed_hardware_event_converts_to_its_hid_timestamp() {
        // A real Cmd key press captured on an M-series Mac: the tap reported
        // 496423995361 (ticks) while IOKit HID reported the same press at
        // 20684333140041 ns. Only meaningful with that machine's 125/3 timebase.
        if clock::mach_ticks_to_ns(3) != 125 {
            return;
        }
        let hid_ns = 20_684_333_140_041;
        assert_eq!(
            normalize_timestamp(496_423_995_361, hid_ns + 2_000_000),
            hid_ns
        );
    }
}
