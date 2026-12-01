//! The clock media is stamped on: nanoseconds of system uptime, the same one
//! keystroke events are measured on (`CLOCK_UPTIME_RAW`, i.e.
//! `mach_absolute_time`, on macOS; `CLOCK_MONOTONIC` on Linux).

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
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out-pointer for the duration of the call.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return 0;
    }
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// In libSystem since macOS 10.12; the `libc` crate does not bind it.
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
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

/// Uses `candidate` (a device-supplied timestamp) if it plausibly is on the
/// uptime clock: not in the future and no more than `max_age_ns` old.
/// Otherwise returns `fallback`.
pub fn plausible_or(candidate: u64, now: u64, max_age_ns: u64, fallback: u64) -> u64 {
    // A few ms of "future" is tolerated: clocks are read at different moments.
    const FUTURE_SLACK_NS: u64 = 5_000_000;
    if candidate <= now + FUTURE_SLACK_NS && now.saturating_sub(candidate) <= max_age_ns {
        candidate
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_advances() {
        let a = uptime_ns();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = uptime_ns();
        assert!(b > a);
        assert!(b - a < 5_000_000_000);
    }

    #[test]
    fn plausibility_window() {
        let now = 10_000_000_000;
        let max_age = 2_000_000_000;
        assert_eq!(plausible_or(now - 1_000, now, max_age, 7), now - 1_000);
        assert_eq!(
            plausible_or(now + 1_000_000, now, max_age, 7),
            now + 1_000_000
        );
        assert_eq!(plausible_or(now + 50_000_000, now, max_age, 7), 7); // too far ahead
        assert_eq!(plausible_or(now - 3_000_000_000, now, max_age, 7), 7); // too old
        assert_eq!(plausible_or(123, now, max_age, 7), 7); // different epoch entirely
    }
}
