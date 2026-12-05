// Turns streams of media into files on disk, keyed to key presses.
//
// The capture devices live in the app (they need a phone); this is everything
// after them, and it has no device in it: chunks go in from whatever thread a
// device calls back on, key presses go in from the main thread, finished
// segments come out. It follows the desktop app's recorder
// (`crates/media/src/{shared,writer,recorder}.rs`).

import Foundation

public struct RecorderConfig: Sendable {
    /// Media kept from before the first key press of a segment.
    public var preRollMs: UInt32 = 1000
    /// Quiet time after the last key press before the segment is closed.
    public var debounceMs: UInt32 = 250
    /// Ids for new segments start here, per kind, so a new session does not
    /// collide with segments already on disk.
    public var firstSegment: [MediaKind: UInt64] = [:]

    public init() {}
}

public enum CaptureState: Equatable, Sendable {
    case off
    /// Waiting for permission or for the device to deliver its first data.
    case starting
    case on
    /// Could not start (permission denied, no device, ...), for people to read.
    case failed(String)

    public var isWanted: Bool {
        switch self {
        case .off, .failed: return false
        case .starting, .on: return true
        }
    }
}

/// One audio callback's worth of samples, downmixed to mono.
public struct AudioChunk: Chunk, Sendable {
    public var startNs: UInt64
    public var endNs: UInt64
    public var sampleRate: UInt32
    public var samples: [Int16]

    public init(startNs: UInt64, sampleRate: UInt32, samples: [Int16]) {
        self.startNs = startNs
        self.sampleRate = sampleRate
        self.samples = samples
        self.endNs = startNs + UInt64(samples.count) * 1_000_000_000 / UInt64(max(sampleRate, 1))
    }
}

/// One camera frame, already JPEG-encoded.
public struct VideoFrame: Chunk, Sendable {
    public var ptsNs: UInt64
    /// Nominal time until the next frame.
    public var durationNs: UInt64
    public var width: UInt32
    public var height: UInt32
    public var jpeg: Data

    public init(ptsNs: UInt64, durationNs: UInt64, width: UInt32, height: UInt32, jpeg: Data) {
        self.ptsNs = ptsNs
        self.durationNs = durationNs
        self.width = width
        self.height = height
        self.jpeg = jpeg
    }

    public var startNs: UInt64 { ptsNs }
    public var endNs: UInt64 { ptsNs + durationNs }
}

/// One reading of the accelerometer and the gyroscope.
public struct MotionSample: Chunk, Sendable {
    public var tNs: UInt64
    /// Nominal time until the next sample.
    public var periodNs: UInt64
    /// Acceleration in g, gravity included.
    public var accel: (x: Float, y: Float, z: Float)
    /// Rotation rate in radians per second.
    public var gyro: (x: Float, y: Float, z: Float)

    public init(tNs: UInt64, periodNs: UInt64, accel: (x: Float, y: Float, z: Float), gyro: (x: Float, y: Float, z: Float)) {
        self.tNs = tNs
        self.periodNs = periodNs
        self.accel = accel
        self.gyro = gyro
    }

    public var startNs: UInt64 { tNs }
    public var endNs: UInt64 { tNs + periodNs }
}

/// One capture kind: its segmenter plus the device's lifecycle state.
struct Track<C: Chunk> {
    /// A key press is only tied to a stream that delivered data this
    /// recently; otherwise the stream is stalled and there is no evidence to
    /// point at.
    static var staleNs: UInt64 { 500_000_000 }

    var segmenter: Segmenter<C>
    var state: CaptureState = .off
    /// Bumped on every on/off transition. Capture callbacks carry the
    /// generation they were started under, so a device that is slow to shut
    /// down cannot feed a later session.
    var generation: UInt64 = 0

    init(config: RecorderConfig, firstID: UInt64) {
        segmenter = Segmenter(
            preRollNs: UInt64(config.preRollMs) * 1_000_000,
            debounceNs: UInt64(config.debounceMs) * 1_000_000,
            firstID: firstID
        )
    }

    mutating func turnOn() -> UInt64 {
        generation += 1
        state = .starting
        segmenter.clearRing()
        return generation
    }

    mutating func turnOff(_ newState: CaptureState = .off) -> Closed<C>? {
        generation += 1
        state = newState
        let closed = segmenter.flush()
        segmenter.clearRing()
        return closed
    }

    mutating func accept(_ generation: UInt64, _ chunk: C) -> Closed<C>? {
        guard generation == self.generation else { return nil }
        switch state {
        case .starting: state = .on
        case .on: break
        case .off, .failed: return nil
        }
        return segmenter.push(chunk)
    }

    mutating func keystroke(_ tNs: UInt64) -> (ClipRef?, Closed<C>?) {
        let delivering = state == .on
            && segmenter.newestNs.map { tNs <= $0 || tNs - $0 <= Track.staleNs } == true
        guard delivering else {
            // Do not leave a segment hanging open on a stalled stream.
            return (nil, segmenter.flush())
        }
        let outcome = segmenter.keystroke(tNs)
        return (outcome.clip, outcome.closed)
    }
}

public final class SegmentRecorder: @unchecked Sendable {
    public let root: URL
    private let lock = NSLock()
    private var audio: Track<AudioChunk>
    private var video: Track<VideoFrame>
    private var motion: Track<MotionSample>
    private var finished: [Segment] = []
    private var lastError: String?
    private var level: Float = 0
    /// Closed segments are written here, off the capture callbacks.
    private let writer = DispatchQueue(label: "hte.segment-writer", qos: .utility)

    /// `root` is the document's media directory; segment paths are relative
    /// to it. Nothing is created there until a segment is written.
    public init(root: URL, config: RecorderConfig = RecorderConfig()) {
        self.root = root
        audio = Track(config: config, firstID: config.firstSegment[.audio] ?? 1)
        video = Track(config: config, firstID: config.firstSegment[.video] ?? 1)
        motion = Track(config: config, firstID: config.firstSegment[.motion] ?? 1)
    }

    // MARK: Device lifecycle

    /// A device of this kind is being started. Chunks it delivers must carry
    /// the returned generation.
    public func begin(_ kind: MediaKind) -> UInt64 {
        lock.withLock {
            switch kind {
            case .audio: return audio.turnOn()
            case .video: return video.turnOn()
            case .motion: return motion.turnOn()
            }
        }
    }

    /// The device was turned off, or (with a reason) could not run. Closes
    /// the open segment with what it has.
    public func end(_ kind: MediaKind, failure: String? = nil) {
        turnOff(kind, failure.map { .failed($0) } ?? .off, onlyIf: nil)
    }

    /// The device started under `generation` failed. Ignored if it has been
    /// turned off or restarted since.
    public func fail(_ kind: MediaKind, generation: UInt64, reason: String) {
        turnOff(kind, .failed(reason), onlyIf: generation)
    }

    /// `generation` nil turns the kind off whatever it is running under.
    /// Checked and done under one hold of the lock: a device that fails as
    /// its successor starts must not take the successor down.
    private func turnOff(_ kind: MediaKind, _ state: CaptureState, onlyIf generation: UInt64?) {
        lock.lock()
        switch kind {
        case .audio:
            guard generation == nil || generation == audio.generation else { return lock.unlock() }
            let closed = audio.turnOff(state)
            level = 0
            lock.unlock()
            submit(closed, SegmentFiles.writeAudio)
        case .video:
            guard generation == nil || generation == video.generation else { return lock.unlock() }
            let closed = video.turnOff(state)
            lock.unlock()
            submit(closed, SegmentFiles.writeVideo)
        case .motion:
            guard generation == nil || generation == motion.generation else { return lock.unlock() }
            let closed = motion.turnOff(state)
            lock.unlock()
            submit(closed, SegmentFiles.writeMotion)
        }
    }

    public func state(_ kind: MediaKind) -> CaptureState {
        lock.withLock {
            switch kind {
            case .audio: return audio.state
            case .video: return video.state
            case .motion: return motion.state
            }
        }
    }

    /// Whether a kind that is on has stopped delivering: its device is
    /// running as far as anyone has said, but nothing has come from it for
    /// a while (it was interrupted, or has stalled). Key presses get no clip
    /// from it while that lasts.
    public func isStalled(_ kind: MediaKind, now: UInt64) -> Bool {
        lock.withLock {
            let (state, newest): (CaptureState, UInt64?)
            switch kind {
            case .audio: (state, newest) = (audio.state, audio.segmenter.newestNs)
            case .video: (state, newest) = (video.state, video.segmenter.newestNs)
            case .motion: (state, newest) = (motion.state, motion.segmenter.newestNs)
            }
            guard state == .on, let newest else { return false }
            return now > newest && now - newest > 2 * Track<AudioChunk>.staleNs
        }
    }

    // MARK: Media in

    public func push(_ chunk: AudioChunk, generation: UInt64) {
        let peak = chunk.samples.reduce(into: UInt16(0)) { $0 = max($0, $1.magnitude) }
        let closed: Closed<AudioChunk>? = lock.withLock {
            if generation == audio.generation { level = min(Float(peak) / 32768, 1) }
            return audio.accept(generation, chunk)
        }
        submit(closed, SegmentFiles.writeAudio)
    }

    public func push(_ frame: VideoFrame, generation: UInt64) {
        submit(lock.withLock { video.accept(generation, frame) }, SegmentFiles.writeVideo)
    }

    public func push(_ sample: MotionSample, generation: UInt64) {
        submit(lock.withLock { motion.accept(generation, sample) }, SegmentFiles.writeMotion)
    }

    // MARK: Key presses

    /// Report a key press at `uptimeNs`. Opens a segment (with pre-roll) for
    /// each kind that is delivering, or extends the open one, and says where
    /// the key press sits in each. Cheap and non-blocking.
    public func keystroke(_ uptimeNs: UInt64) -> KeystrokeMedia {
        lock.lock()
        let (audioClip, audioClosed) = audio.keystroke(uptimeNs)
        let (videoClip, videoClosed) = video.keystroke(uptimeNs)
        let (motionClip, motionClosed) = motion.keystroke(uptimeNs)
        lock.unlock()
        submit(audioClosed, SegmentFiles.writeAudio)
        submit(videoClosed, SegmentFiles.writeVideo)
        submit(motionClosed, SegmentFiles.writeMotion)
        return KeystrokeMedia(audio: audioClip, video: videoClip, motion: motionClip)
    }

    // MARK: Segments out

    /// Segments that finished being written since the last call. A segment
    /// closes 250 ms after its last key press and shows up here a few
    /// milliseconds later.
    public func takeFinished() -> [Segment] {
        lock.withLock {
            defer { finished.removeAll() }
            return finished
        }
    }

    /// Close any open segments now and block until everything is on disk.
    public func flush() {
        lock.lock()
        let closedAudio = audio.segmenter.flush()
        let closedVideo = video.segmenter.flush()
        let closedMotion = motion.segmenter.flush()
        lock.unlock()
        submit(closedAudio, SegmentFiles.writeAudio)
        submit(closedVideo, SegmentFiles.writeVideo)
        submit(closedMotion, SegmentFiles.writeMotion)
        writer.sync {}
    }

    /// Most recent microphone peak level, 0...1 (for a level meter).
    public var audioLevel: Float {
        lock.withLock { audio.state == .on ? level : 0 }
    }

    /// The most recent failure to write a segment, if any since the last call.
    public func takeError() -> String? {
        lock.withLock {
            defer { lastError = nil }
            return lastError
        }
    }

    private func submit<C>(_ closed: Closed<C>?, _ write: @escaping (URL, Closed<C>) throws -> Segment?) {
        guard let closed else { return }
        writer.async { [self] in
            do {
                if let segment = try write(root, closed) {
                    lock.withLock { finished.append(segment) }
                }
            } catch {
                lock.withLock { lastError = "Could not write a media segment: \(error.localizedDescription)" }
            }
        }
    }
}

// MARK: - Files

/// Closed segments as files. Every function returns nil when the segment
/// holds no media, and writes nothing.
public enum SegmentFiles {
    static let peaksPerSecond: UInt32 = 100

    static func name(_ id: UInt64) -> String {
        String(format: "%06llu", id)
    }

    // MARK: Audio

    /// Lay the chunks out on the segment's timeline: sample 0 of the result
    /// is `closed.startNs`, so key press offsets index straight into it.
    static func assembleAudio(_ closed: Closed<AudioChunk>) -> (rate: UInt32, samples: [Int16])? {
        guard let first = closed.chunks.first, first.sampleRate > 0 else { return nil }
        let rate = first.sampleRate
        // A segment is at most half a minute long, so this cannot overflow.
        func samples(in ns: UInt64) -> Int {
            Int(min(ns, 3_600_000_000_000) * UInt64(rate) / 1_000_000_000)
        }
        let wanted = samples(in: closed.endNs >= closed.startNs ? closed.endNs - closed.startNs : 0)
        var out: [Int16] = []
        out.reserveCapacity(wanted)
        // Capture began after the nominal start: keep the timeline honest with silence.
        if first.startNs > closed.startNs {
            out.append(contentsOf: repeatElement(0, count: min(samples(in: first.startNs - closed.startNs), wanted)))
        }
        // The first chunk straddles the start: drop what precedes it.
        var skip = closed.startNs > first.startNs ? samples(in: closed.startNs - first.startNs) : 0
        for chunk in closed.chunks where chunk.sampleRate == rate {
            if skip >= chunk.samples.count {
                skip -= chunk.samples.count
                continue
            }
            out.append(contentsOf: chunk.samples[skip...])
            skip = 0
        }
        if out.count > wanted { out.removeLast(out.count - wanted) }
        return out.isEmpty ? nil : (rate, out)
    }

    static func peaks(_ samples: [Int16], sampleRate: UInt32) -> [Float] {
        let window = Int(max(sampleRate / peaksPerSecond, 1))
        return stride(from: 0, to: samples.count, by: window).map { start in
            let peak = samples[start..<min(start + window, samples.count)]
                .reduce(into: UInt16(0)) { $0 = max($0, $1.magnitude) }
            return min(Float(peak) / 32768, 1)
        }
    }

    public static func writeAudio(root: URL, _ closed: Closed<AudioChunk>) throws -> Segment? {
        guard let (rate, samples) = assembleAudio(closed) else { return nil }
        let relative = "audio/\(name(closed.id)).wav"
        try FileManager.default.createDirectory(at: root.appendingPathComponent("audio"), withIntermediateDirectories: true)
        try WAV.mono16(sampleRate: rate, samples: samples).write(to: root.appendingPathComponent(relative), options: .atomic)
        return Segment(
            id: closed.id, kind: .audio, startUptimeNs: closed.startNs,
            startUnixMs: Clock.unixMs(forUptimeNs: closed.startNs),
            durationMs: UInt32(UInt64(samples.count) * 1000 / UInt64(rate)),
            keystrokeOffsetsMs: closed.keystrokeOffsetsMs, path: relative,
            audio: AudioInfo(sampleRate: rate, channels: 1, peaks: peaks(samples, sampleRate: rate))
        )
    }

    // MARK: Video

    public static func writeVideo(root: URL, _ closed: Closed<VideoFrame>) throws -> Segment? {
        guard let first = closed.chunks.first else { return nil }
        let relative = "video/\(name(closed.id))"
        let directory = root.appendingPathComponent(relative)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        var frames: [FrameInfo] = []
        for (index, frame) in closed.chunks.enumerated() {
            let file = String(format: "%04d.jpg", index)
            try frame.jpeg.write(to: directory.appendingPathComponent(file))
            // A frame that straddles the start is what was on screen at 0.
            frames.append(FrameInfo(offsetMs: nsToMs(frame.ptsNs >= closed.startNs ? frame.ptsNs - closed.startNs : 0), file: file))
        }
        return Segment(
            id: closed.id, kind: .video, startUptimeNs: closed.startNs,
            startUnixMs: Clock.unixMs(forUptimeNs: closed.startNs),
            durationMs: closed.durationMs, keystrokeOffsetsMs: closed.keystrokeOffsetsMs, path: relative,
            video: VideoInfo(width: first.width, height: first.height, frames: frames)
        )
    }

    // MARK: Motion

    /// The samples inside the segment, on its timeline.
    static func assembleMotion(_ closed: Closed<MotionSample>) -> MotionSamples? {
        let inside = closed.chunks.filter { $0.tNs >= closed.startNs && $0.tNs <= closed.endNs }
        guard let first = inside.first else { return nil }
        let rate = first.periodNs > 0 ? UInt32((1_000_000_000 + first.periodNs / 2) / first.periodNs) : 0
        var samples = MotionSamples(sampleRate: rate)
        // Hundredths of a millisecond, five decimals of a g: more than the
        // sensors resolve, and it keeps the file a fraction of the size.
        func rounded(_ value: Float, _ scale: Float) -> Float {
            value.isFinite ? (value * scale).rounded() / scale : 0
        }
        for sample in inside {
            samples.offsetsMs.append(rounded(Float(Double(sample.tNs - closed.startNs) / 1_000_000), 100))
            samples.accel.append([sample.accel.x, sample.accel.y, sample.accel.z].map { rounded($0, 100_000) })
            samples.gyro.append([sample.gyro.x, sample.gyro.y, sample.gyro.z].map { rounded($0, 100_000) })
        }
        return samples
    }

    public static func writeMotion(root: URL, _ closed: Closed<MotionSample>) throws -> Segment? {
        guard let samples = assembleMotion(closed) else { return nil }
        let relative = "motion/\(name(closed.id)).json"
        try FileManager.default.createDirectory(at: root.appendingPathComponent("motion"), withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        // The same samples are the same file, byte for byte.
        encoder.outputFormatting = [.sortedKeys]
        try encoder.encode(samples).write(to: root.appendingPathComponent(relative), options: .atomic)
        return Segment(
            id: closed.id, kind: .motion, startUptimeNs: closed.startNs,
            startUnixMs: Clock.unixMs(forUptimeNs: closed.startNs),
            durationMs: closed.durationMs, keystrokeOffsetsMs: closed.keystrokeOffsetsMs, path: relative,
            motion: MotionInfo(sampleRate: samples.sampleRate, samples: UInt32(samples.count))
        )
    }
}

// MARK: - WAV

public enum WAV {
    /// A mono, 16-bit PCM WAV file: what the desktop app writes and plays.
    public static func mono16(sampleRate: UInt32, samples: [Int16]) -> Data {
        let dataLength = UInt32(samples.count * 2)
        var out = Data(capacity: 44 + samples.count * 2)
        func append<T: FixedWidthInteger>(_ value: T) {
            withUnsafeBytes(of: value.littleEndian) { out.append(contentsOf: $0) }
        }
        out.append(contentsOf: Array("RIFF".utf8))
        append(36 + dataLength)
        out.append(contentsOf: Array("WAVE".utf8))
        out.append(contentsOf: Array("fmt ".utf8))
        append(16 as UInt32) // fmt chunk size
        append(1 as UInt16) // PCM
        append(1 as UInt16) // channels
        append(sampleRate)
        append(sampleRate * 2) // byte rate
        append(2 as UInt16) // block align
        append(16 as UInt16) // bits per sample
        out.append(contentsOf: Array("data".utf8))
        append(dataLength)
        samples.withUnsafeBufferPointer { buffer in
            // Every platform this runs on is little-endian, as the format is.
            out.append(UnsafeBufferPointer(start: UnsafeRawPointer(buffer.baseAddress)?.assumingMemoryBound(to: UInt8.self), count: buffer.count * 2))
        }
        return out
    }
}
