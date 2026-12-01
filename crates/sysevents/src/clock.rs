//! The single clock every layer is measured on.
//!
//! `CLOCK_UPTIME_RAW` is `mach_absolute_time` expressed in nanoseconds: it
//! does not advance while the machine sleeps. IOKit HID timestamps,
//! `CGEventGetTimestamp` and `NSEvent.timestamp` are all on this clock.

use std::time::{SystemTime, UNIX_EPOCH};

/// Nanoseconds of uptime, now.
pub fn uptime_ns() -> u64 {
    // SAFETY: plain libc call with no pointer arguments.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

/// Raw `mach_absolute_time` ticks, now.
pub fn mach_ticks_now() -> u64 {
    // SAFETY: no arguments.
    unsafe { mach_absolute_time() }
}

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

// Declared here rather than taken from `libc`, which does not bind the first
// and has deprecated the other two.
unsafe extern "C" {
    /// In libSystem since macOS 10.12.
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
}

/// Convert raw `mach_absolute_time` ticks (what IOKit HID reports) to nanoseconds.
pub fn mach_ticks_to_ns(ticks: u64) -> u64 {
    let (numer, denom) = timebase();
    ((ticks as u128 * numer as u128) / denom as u128) as u64
}

fn timebase() -> (u32, u32) {
    use std::sync::OnceLock;
    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: `info` is a valid out-pointer for the duration of the call.
        unsafe { mach_timebase_info(&mut info) };
        if info.denom == 0 {
            (1, 1)
        } else {
            (info.numer, info.denom)
        }
    })
}

/// Wall-clock time (unix milliseconds) of an uptime timestamp, assuming the
/// machine has not slept between that moment and now.
pub fn unix_ms_for_uptime(event_uptime_ns: u64) -> u64 {
    let now_wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let age_ms = uptime_ns().saturating_sub(event_uptime_ns) / 1_000_000;
    now_wall.saturating_sub(age_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_is_monotonic_and_matches_mach_time() {
        let a = uptime_ns();
        let ticks = mach_ticks_now();
        let b = uptime_ns();
        let via_mach = mach_ticks_to_ns(ticks);
        assert!(a <= via_mach && via_mach <= b, "{a} <= {via_mach} <= {b}");
    }
}
