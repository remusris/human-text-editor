// Descriptions of the media recorded around key presses: audio, video, and
// on a phone the device's own motion. The desktop app's types
// (`crates/media/src/lib.rs`), field for field.

import Foundation

public enum MediaKind: String, Codable, CaseIterable, Hashable, Sendable {
    case audio = "Audio"
    case video = "Video"
    /// Accelerometer and gyroscope samples.
    case motion = "Motion"
}

/// A finished segment, already written to disk.
public struct Segment: Codable, Equatable, Sendable {
    public var id: UInt64
    public var kind: MediaKind
    /// Uptime of the first sample or frame (key press time minus pre-roll).
    public var startUptimeNs: UInt64
    /// Wall-clock time of the first sample or frame, unix milliseconds.
    public var startUnixMs: UInt64
    public var durationMs: UInt32
    /// Offsets of every key press that fell in this segment, ascending.
    public var keystrokeOffsetsMs: [UInt32]
    /// Relative to the media directory. Audio: a WAV file,
    /// `audio/000012.wav`. Video: a directory of JPEG frames,
    /// `video/000012`. Motion: a JSON file of samples, `motion/000012.json`.
    public var path: String
    public var audio: AudioInfo?
    public var video: VideoInfo?
    public var motion: MotionInfo?

    enum CodingKeys: String, CodingKey {
        case id, kind
        case startUptimeNs = "start_uptime_ns"
        case startUnixMs = "start_unix_ms"
        case durationMs = "duration_ms"
        case keystrokeOffsetsMs = "keystroke_offsets_ms"
        case path, audio, video, motion
    }

    public init(
        id: UInt64, kind: MediaKind, startUptimeNs: UInt64, startUnixMs: UInt64,
        durationMs: UInt32, keystrokeOffsetsMs: [UInt32], path: String,
        audio: AudioInfo? = nil, video: VideoInfo? = nil, motion: MotionInfo? = nil
    ) {
        self.id = id
        self.kind = kind
        self.startUptimeNs = startUptimeNs
        self.startUnixMs = startUnixMs
        self.durationMs = durationMs
        self.keystrokeOffsetsMs = keystrokeOffsetsMs
        self.path = path
        self.audio = audio
        self.video = video
        self.motion = motion
    }

    /// The files this segment is made of, relative to the media directory.
    public var filePaths: [String] {
        switch kind {
        case .audio, .motion: return [path]
        case .video: return (video?.frames ?? []).map { path + "/" + $0.file }
        }
    }
}

public struct AudioInfo: Codable, Equatable, Sendable {
    public var sampleRate: UInt32
    public var channels: UInt16
    /// Peak amplitude (0...1) per 10 ms window, for drawing a waveform
    /// without opening the file.
    public var peaks: [Float]

    enum CodingKeys: String, CodingKey {
        case sampleRate = "sample_rate"
        case channels, peaks
    }

    public init(sampleRate: UInt32, channels: UInt16, peaks: [Float]) {
        self.sampleRate = sampleRate
        self.channels = channels
        self.peaks = peaks
    }
}

public struct VideoInfo: Codable, Equatable, Sendable {
    public var width: UInt32
    public var height: UInt32
    public var frames: [FrameInfo]

    public init(width: UInt32, height: UInt32, frames: [FrameInfo]) {
        self.width = width
        self.height = height
        self.frames = frames
    }

    /// The frame showing a moment: the last one at or before it.
    public func frameIndex(atMs ms: UInt32) -> Int {
        frames.lastIndex { $0.offsetMs <= ms } ?? 0
    }
}

public struct FrameInfo: Codable, Equatable, Sendable {
    /// Milliseconds from the start of the segment.
    public var offsetMs: UInt32
    /// File name inside the segment directory, e.g. `0007.jpg`.
    public var file: String

    enum CodingKeys: String, CodingKey {
        case offsetMs = "offset_ms"
        case file
    }

    public init(offsetMs: UInt32, file: String) {
        self.offsetMs = offsetMs
        self.file = file
    }
}

public struct MotionInfo: Codable, Equatable, Sendable {
    /// Samples per second the sensors were asked for.
    public var sampleRate: UInt32
    /// How many samples the file holds.
    public var samples: UInt32

    enum CodingKeys: String, CodingKey {
        case sampleRate = "sample_rate"
        case samples
    }

    public init(sampleRate: UInt32, samples: UInt32) {
        self.sampleRate = sampleRate
        self.samples = samples
    }
}

/// The contents of a motion segment's file: what the accelerometer and the
/// gyroscope reported, sample by sample. The three arrays are the same
/// length. Axes are the device's own (x to its right, y to its top, z out of
/// the screen).
public struct MotionSamples: Codable, Equatable, Sendable {
    public var version: UInt32
    public var sampleRate: UInt32
    /// Milliseconds from the start of the segment to each sample.
    public var offsetsMs: [Float]
    /// Acceleration in g, gravity included: at rest its length is 1.
    public var accel: [[Float]]
    /// Rotation rate in radians per second.
    public var gyro: [[Float]]

    enum CodingKeys: String, CodingKey {
        case version
        case sampleRate = "sample_rate"
        case offsetsMs = "offsets_ms"
        case accel, gyro
    }

    public init(sampleRate: UInt32, offsetsMs: [Float] = [], accel: [[Float]] = [], gyro: [[Float]] = []) {
        self.version = 1
        self.sampleRate = sampleRate
        self.offsetsMs = offsetsMs
        self.accel = accel
        self.gyro = gyro
    }

    /// The number of complete samples, whatever the file claims.
    public var count: Int {
        min(offsetsMs.count, accel.count, gyro.count)
    }
}

/// The slice of a segment that belongs to one key press: the pre-roll before
/// it and the debounce window after it.
public func clipWindow(_ clip: ClipRef, durationMs: UInt32, config: RecorderConfig = RecorderConfig()) -> (from: UInt32, to: UInt32) {
    let from = clip.offsetMs >= config.preRollMs ? clip.offsetMs - config.preRollMs : 0
    let to = min(clip.offsetMs.saturatingAdd(config.debounceMs), durationMs)
    return (from, max(to, from))
}

// MARK: - Motion, reduced for display

/// One motion segment as a reader wants to see it: how hard the device was
/// being moved and how fast it was turning, sample by sample. The same
/// reduction the desktop app draws (`crates/app/src/motion.rs`).
public struct MotionTrace: Equatable, Sendable {
    /// Gravity and slow drift are taken out of the accelerometer by
    /// subtracting its average over this long either side of each sample. A
    /// tap lasts a few tens of milliseconds, so it survives.
    static let baselineHalfWindowMs: Float = 250

    /// How long before a key press a jolt still counts as belonging to it.
    /// The on-screen keyboard delivers a character when the finger lifts, so
    /// the moment the text arrived (which is what the record knows) trails
    /// the finger landing by however long the key was held.
    public static let beforeKeyMs: Float = 200
    /// And how long after: only enough to cover the finger lifting.
    public static let afterKeyMs: Float = 40

    /// Milliseconds from the start of the segment.
    public var offsetsMs: [Float] = []
    /// Acceleration with gravity removed, per axis, in g.
    public var movementAxes: [[Float]] = []
    /// Its length.
    public var movement: [Float] = []
    /// Rotation rate per axis, in radians per second.
    public var rotationAxes: [[Float]] = []
    /// Its length.
    public var rotation: [Float] = []

    public init() {}

    public init(_ samples: MotionSamples) {
        let n = samples.count
        // The file may hold anything. A reading that is not a number, or is
        // far beyond what a sensor can report, counts as no reading: left
        // in, it would overflow the sums below and then every sample after it.
        func sane(_ value: Float) -> Float {
            value.isFinite && abs(value) < 1_000_000 ? value : 0
        }
        func clean(_ v: [Float]) -> [Float] {
            (0..<3).map { $0 < v.count ? sane(v[$0]) : 0 }
        }
        offsetsMs = samples.offsetsMs[..<n].map { $0.isFinite ? $0 : 0 }
        // One bad reading must not poison the running sums below.
        let accel = samples.accel[..<n].map(clean)
        rotationAxes = samples.gyro[..<n].map(clean)
        rotation = rotationAxes.map { ($0[0] * $0[0] + $0[1] * $0[1] + $0[2] * $0[2]).squareRoot() }

        var lo = 0, hi = 0
        var sum: [Float] = [0, 0, 0]
        for i in 0..<n {
            let t = offsetsMs[i]
            // Slide the window `lo..<hi` so it covers t ± the half window.
            while hi < n, offsetsMs[hi] <= t + MotionTrace.baselineHalfWindowMs {
                for axis in 0..<3 { sum[axis] += accel[hi][axis] }
                hi += 1
            }
            while lo < hi, offsetsMs[lo] < t - MotionTrace.baselineHalfWindowMs {
                for axis in 0..<3 { sum[axis] -= accel[lo][axis] }
                lo += 1
            }
            let count = Float(max(hi - lo, 1))
            let moved = (0..<3).map { accel[i][$0] - sum[$0] / count }
            movementAxes.append(moved)
            let length = (moved[0] * moved[0] + moved[1] * moved[1] + moved[2] * moved[2]).squareRoot()
            movement.append(length.isFinite ? length : 0)
        }
    }

    public var count: Int { offsetsMs.count }
    public var isEmpty: Bool { offsetsMs.isEmpty }

    /// The largest movement and rotation around a key press: from
    /// `beforeKeyMs` before it to `afterKeyMs` after.
    public func peak(nearMs at: Float) -> (movement: Float, rotation: Float) {
        peak { $0 >= at - MotionTrace.beforeKeyMs && $0 <= at + MotionTrace.afterKeyMs }
    }

    /// The largest movement and rotation anywhere in the segment.
    public var peakOverall: (movement: Float, rotation: Float) {
        peak { _ in true }
    }

    private func peak(_ wanted: (Float) -> Bool) -> (movement: Float, rotation: Float) {
        var out: (Float, Float) = (0, 0)
        for (i, t) in offsetsMs.enumerated() where wanted(t) {
            out.0 = max(out.0, movement[i])
            out.1 = max(out.1, rotation[i])
        }
        return out
    }
}
