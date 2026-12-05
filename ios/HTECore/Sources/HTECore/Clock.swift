// The clock everything is stamped on: nanoseconds of system uptime. Touches,
// key presses, audio buffers, camera frames and motion samples all report on
// it (it is `mach_absolute_time`, which `ProcessInfo.systemUptime` and the
// host time clock also are), which is what lets a key press be placed inside
// a recording exactly.

import Foundation

extension FixedWidthInteger {
    /// `self + other`, or the largest value there is where that would
    /// overflow. Ids and offsets are read from files that anyone may have
    /// written; arithmetic on them must not be able to stop the app.
    public func saturatingAdd(_ other: Self) -> Self {
        let (sum, overflowed) = addingReportingOverflow(other)
        return overflowed ? .max : sum
    }
}

public enum Clock {
    /// Nanoseconds of uptime, now.
    public static func uptimeNs() -> UInt64 {
        clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    }

    /// An event timestamp in seconds of uptime (`UIPress.timestamp`,
    /// `CMLogItem.timestamp`), as nanoseconds.
    public static func ns(fromSeconds seconds: TimeInterval) -> UInt64 {
        seconds > 0 ? UInt64(seconds * 1_000_000_000) : 0
    }

    /// Wall-clock time (unix milliseconds) of an uptime timestamp, assuming
    /// the device has not slept between that moment and now.
    public static func unixMs(forUptimeNs eventNs: UInt64) -> UInt64 {
        let nowWall = UInt64(max(Date().timeIntervalSince1970 * 1000, 0))
        let now = uptimeNs()
        let ageMs = (now >= eventNs ? now - eventNs : 0) / 1_000_000
        return nowWall >= ageMs ? nowWall - ageMs : 0
    }

    /// `candidate` (a timestamp something else supplied) if it plausibly is
    /// on the uptime clock: not in the future and no more than `maxAgeNs`
    /// old. Otherwise `fallback`.
    public static func plausible(_ candidate: UInt64, now: UInt64, maxAgeNs: UInt64, fallback: UInt64) -> UInt64 {
        // A few ms of "future" is tolerated: clocks are read at different moments.
        let futureSlackNs: UInt64 = 5_000_000
        if candidate <= now + futureSlackNs, (now >= candidate ? now - candidate : 0) <= maxAgeNs {
            return candidate
        }
        return fallback
    }
}
