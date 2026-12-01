//! The single clock every layer is measured on: nanoseconds of system uptime
//! that does not advance while the machine sleeps.
//!
//! * macOS: `CLOCK_UPTIME_RAW`, i.e. `mach_absolute_time` in nanoseconds.
//!   IOKit HID timestamps, `CGEventGetTimestamp` and `NSEvent.timestamp` are
//!   all on this clock.
//! * Linux: `CLOCK_MONOTONIC`. evdev devices are switched to it when they are
//!   opened (`EVIOCSCLOCKID`), so their kernel timestamps are on it too.

use std::time::{SystemTime, UNIX_EPOCH};

/// Nanoseconds of uptime, now.
#[cfg(target_os = "macos")]
pub fn uptime_ns() -> u64 {
    // SAFETY: plain libc call with no pointer arguments.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

/// Nanoseconds of uptime, now.
#[cfg(not(target_os = "macos"))]
pub fn uptime_ns() -> u64 {
    clock_ns(libc::CLOCK_MONOTONIC)
}

/// Nanoseconds on `clock`, or 0 if it cannot be read.
#[cfg(not(target_os = "macos"))]
pub(crate) fn clock_ns(clock: libc::clockid_t) -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out-pointer for the duration of the call.
    if unsafe { libc::clock_gettime(clock, &mut ts) } != 0 {
        return 0;
    }
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

/// Raw `mach_absolute_time` ticks, now.
#[cfg(target_os = "macos")]
pub fn mach_ticks_now() -> u64 {
    // SAFETY: no arguments.
    unsafe { mach_absolute_time() }
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

// Declared here rather than taken from `libc`, which does not bind the first
// and has deprecated the other two.
#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// In libSystem since macOS 10.12.
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
}

/// Convert raw `mach_absolute_time` ticks (what IOKit HID reports) to nanoseconds.
#[cfg(target_os = "macos")]
pub fn mach_ticks_to_ns(ticks: u64) -> u64 {
    let (numer, denom) = timebase();
    ((ticks as u128 * numer as u128) / denom as u128) as u64
}

#[cfg(target_os = "macos")]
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

    #[cfg(target_os = "macos")]
    #[test]
    fn uptime_is_monotonic_and_matches_mach_time() {
        let a = uptime_ns();
        let ticks = mach_ticks_now();
        let b = uptime_ns();
        let via_mach = mach_ticks_to_ns(ticks);
        assert!(a <= via_mach && via_mach <= b, "{a} <= {via_mach} <= {b}");
    }

    #[test]
    fn uptime_advances_and_maps_to_a_recent_wall_clock_time() {
        let a = uptime_ns();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = uptime_ns();
        assert!(a > 0 && b > a && b - a < 5_000_000_000, "{a} then {b}");

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert!(unix_ms_for_uptime(b).abs_diff(now_ms) < 1_000);
    }
}
