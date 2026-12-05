import XCTest
@testable import HTECore

private struct T: Chunk, Equatable {
    var startNs: UInt64
    var endNs: UInt64
}

final class SegmenterTests: XCTestCase {
    private func segmenter() -> Segmenter<T> {
        Segmenter(preRollNs: 1000 * ms, debounceNs: 250 * ms, firstID: 1)
    }

    /// Feed contiguous 10 ms chunks covering `from..<to` ms; collect closes.
    private func feed(_ s: inout Segmenter<T>, _ from: UInt64, _ to: UInt64) -> [Closed<T>] {
        stride(from: from, to: to, by: 10).compactMap { s.push(T(startNs: $0 * ms, endNs: ($0 + 10) * ms)) }
    }

    private func span(_ closed: Closed<T>) -> [UInt64] {
        [closed.chunks.first!.startNs / ms, closed.chunks.last!.endNs / ms]
    }

    /// The first id comes from the segments a document already has, which
    /// were read from disk and can be anything: one at the top of the range
    /// must not stop the app at the next key press.
    func testASegmenterWhoseIdsHaveRunOutKeepsRecording() {
        var s = Segmenter<T>(preRollNs: 1000 * ms, debounceNs: 250 * ms, firstID: .max)
        _ = feed(&s, 0, 1_000)
        XCTAssertEqual(s.keystroke(1_000 * ms).clip.segment, .max)
        _ = feed(&s, 1_000, 2_000)
        XCTAssertEqual(s.keystroke(5_000 * ms).clip.segment, .max)
    }

    func testNothingIsKeptWithoutAKeyPress() {
        var s = segmenter()
        XCTAssertTrue(feed(&s, 0, 10_000).isEmpty)
        XCTAssertFalse(s.isOpen)
        // The ring holds the pre-roll plus slack, not the whole history.
        XCTAssertLessThanOrEqual(s.ringCount, 126)
        XCTAssertEqual(s.newestNs, 10_000 * ms)
    }

    func testSegmentStartsOnePreRollBeforeTheKeyPressAndEndsAfterTheDebounce() {
        var s = segmenter()
        _ = feed(&s, 0, 5_000)
        let key = s.keystroke(5_000 * ms)
        XCTAssertEqual(key.clip, ClipRef(segment: 1, offsetMs: 1000))
        XCTAssertNil(key.closed)

        let closed = feed(&s, 5_000, 6_000)
        XCTAssertEqual(closed.count, 1)
        XCTAssertEqual(closed[0].id, 1)
        XCTAssertEqual(closed[0].startNs, 4_000 * ms)
        XCTAssertEqual(closed[0].endNs, 5_250 * ms)
        XCTAssertEqual(closed[0].durationMs, 1250)
        XCTAssertEqual(closed[0].keystrokeOffsetsMs, [1000])
        XCTAssertEqual(span(closed[0]), [4_000, 5_250])
        XCTAssertFalse(s.isOpen)
    }

    func testKeyPressesWithinTheDebounceShareASegmentAndExtendIt() {
        var s = segmenter()
        _ = feed(&s, 0, 2_000)
        let a = s.keystroke(2_000 * ms)
        var closed = feed(&s, 2_000, 2_200)
        let b = s.keystroke(2_200 * ms)
        closed += feed(&s, 2_200, 2_440)
        let c = s.keystroke(2_440 * ms)
        XCTAssertTrue(closed.isEmpty)
        closed += feed(&s, 2_440, 3_500)

        XCTAssertEqual([a.clip.segment, b.clip.segment, c.clip.segment], [1, 1, 1])
        XCTAssertEqual([a.clip.offsetMs, b.clip.offsetMs, c.clip.offsetMs], [1000, 1200, 1440])
        XCTAssertEqual(closed.count, 1)
        XCTAssertEqual(closed[0].endNs, 2_690 * ms)
        XCTAssertEqual(closed[0].keystrokeOffsetsMs, [1000, 1200, 1440])
        // The next key press opens a second segment, with its own pre-roll.
        XCTAssertEqual(s.keystroke(3_500 * ms).clip, ClipRef(segment: 2, offsetMs: 1000))
    }

    func testAKeyPressRightAfterCaptureStartsGetsWhatPreRollThereIs() {
        var s = segmenter()
        XCTAssertEqual(s.keystroke(100 * ms).clip.offsetMs, 0, "no data yet: the segment starts at the key press")
        _ = s.flush()
        _ = feed(&s, 1_000, 1_300)
        XCTAssertEqual(s.keystroke(1_300 * ms).clip, ClipRef(segment: 2, offsetMs: 300))
    }

    func testAStalledStreamIsClosedByTheNextKeyPressOrByFlush() {
        var s = segmenter()
        _ = feed(&s, 0, 1_000)
        _ = s.keystroke(1_000 * ms)
        _ = feed(&s, 1_000, 1_100)
        // Nothing more arrives; a key press well past the deadline starts anew.
        let later = s.keystroke(9_000 * ms)
        XCTAssertEqual(later.clip.segment, 2)
        XCTAssertEqual(later.closed?.id, 1)
        XCTAssertEqual(later.closed?.endNs, 1_100 * ms, "cut where the data stopped")
        XCTAssertEqual(s.flush()?.id, 2)
        XCTAssertNil(s.flush())
    }

    func testUnbrokenTypingIsCutIntoSegmentsOfHalfAMinute() {
        var s = segmenter()
        var closed: [Closed<T>] = []
        var segments = Set<UInt64>()
        for t in stride(from: UInt64(1_000), to: 65_000, by: 100) {
            closed += feed(&s, t - 100, t)
            let key = s.keystroke(t * ms)
            segments.insert(key.clip.segment)
            if let forced = key.closed { closed.append(forced) }
        }
        XCTAssertEqual(segments.count, 3)
        XCTAssertTrue(closed.allSatisfy { $0.endNs - $0.startNs <= 30_000 * ms + 250 * ms })
    }
}

final class RecorderTests: XCTestCase {
    /// 8 kHz audio in 10 ms chunks, each sample holding its chunk's number.
    private func feedAudio(_ recorder: SegmentRecorder, _ generation: UInt64, _ from: UInt64, _ to: UInt64) {
        for t in stride(from: from, to: to, by: 10) {
            let value = Int16(truncatingIfNeeded: Int(t / 10) % 20_000)
            recorder.push(AudioChunk(startNs: t * ms, sampleRate: 8_000, samples: Array(repeating: value, count: 80)), generation: generation)
        }
    }

    func testAnIdleRecorderDoesNothing() {
        let root = temporaryDirectory(self).appendingPathComponent("media")
        let recorder = SegmentRecorder(root: root)
        XCTAssertEqual(MediaKind.allCases.map(recorder.state), [.off, .off, .off])
        XCTAssertTrue(recorder.keystroke(Clock.uptimeNs()).isEmpty)
        recorder.flush()
        XCTAssertTrue(recorder.takeFinished().isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.path), "nothing is written without capture")
    }

    func testKeyPressesBecomeAudioSegmentsOnDisk() throws {
        let root = temporaryDirectory(self)
        var config = RecorderConfig()
        config.firstSegment[.audio] = 7
        let recorder = SegmentRecorder(root: root, config: config)
        let generation = recorder.begin(.audio)
        XCTAssertEqual(recorder.state(.audio), .starting)
        XCTAssertNil(recorder.keystroke(900 * ms).audio, "no data is flowing yet")

        feedAudio(recorder, generation, 0, 3_000)
        XCTAssertEqual(recorder.state(.audio), .on)
        XCTAssertGreaterThan(recorder.audioLevel, 0)
        let first = recorder.keystroke(3_000 * ms)
        XCTAssertEqual(first.audio, ClipRef(segment: 7, offsetMs: 1000))
        XCTAssertNil(first.video)
        XCTAssertNil(first.motion)
        feedAudio(recorder, generation, 3_000, 3_100)
        XCTAssertEqual(recorder.keystroke(3_100 * ms).audio, ClipRef(segment: 7, offsetMs: 1100))
        feedAudio(recorder, generation, 3_100, 4_000)
        recorder.flush()

        let segments = recorder.takeFinished()
        XCTAssertEqual(segments.count, 1)
        let segment = segments[0]
        XCTAssertEqual(segment.id, 7)
        XCTAssertEqual(segment.kind, .audio)
        XCTAssertEqual(segment.path, "audio/000007.wav")
        XCTAssertEqual(segment.startUptimeNs, 2_000 * ms)
        XCTAssertEqual(segment.durationMs, 1350)
        XCTAssertEqual(segment.keystrokeOffsetsMs, [1000, 1100])
        XCTAssertEqual(segment.audio?.sampleRate, 8_000)
        XCTAssertEqual(segment.audio?.peaks.count, 135)

        // The file is the desktop's: 16-bit mono PCM behind a 44-byte header,
        // and sample 0 is the segment's start.
        let wav = try XCTUnwrap(DirectoryMedia(root: root).data(at: segment.path))
        XCTAssertEqual(String(decoding: wav[0..<4], as: UTF8.self), "RIFF")
        XCTAssertEqual(String(decoding: wav[8..<16], as: UTF8.self), "WAVEfmt ")
        XCTAssertEqual(wav.count, 44 + 1350 * 8 * 2)
        XCTAssertEqual(wav[24..<28].withUnsafeBytes { $0.loadUnaligned(as: UInt32.self) }, 8_000)
        XCTAssertEqual(wav[44..<46].withUnsafeBytes { $0.loadUnaligned(as: Int16.self) }, 200, "the chunk that began at 2.000 s")
        XCTAssertTrue(recorder.takeFinished().isEmpty)
        XCTAssertNil(recorder.takeError())
    }

    func testTurningADeviceOffClosesItsSegmentAndIgnoresItsLateChunks() {
        let recorder = SegmentRecorder(root: temporaryDirectory(self))
        let generation = recorder.begin(.audio)
        feedAudio(recorder, generation, 0, 1_000)
        XCTAssertNotNil(recorder.keystroke(1_000 * ms).audio)
        recorder.end(.audio)
        // The device is slow to stop and delivers once more.
        feedAudio(recorder, generation, 1_000, 2_000)
        XCTAssertNil(recorder.keystroke(1_500 * ms).audio)
        recorder.flush()
        let segments = recorder.takeFinished()
        XCTAssertEqual(segments.map(\.durationMs), [1000], "what was recorded before it was turned off")

        // A failure reported by the old device does not touch the new one.
        let second = recorder.begin(.audio)
        recorder.fail(.audio, generation: generation, reason: "old")
        XCTAssertEqual(recorder.state(.audio), .starting)
        recorder.fail(.audio, generation: second, reason: "Microphone access denied")
        XCTAssertEqual(recorder.state(.audio), .failed("Microphone access denied"))
    }

    func testVideoFramesAndMotionSamplesAreWrittenOnTheSegmentsTimeline() throws {
        let root = temporaryDirectory(self)
        let recorder = SegmentRecorder(root: root)
        let video = recorder.begin(.video)
        let motion = recorder.begin(.motion)
        func feed(_ from: UInt64, _ to: UInt64) {
            for t in stride(from: from, to: to, by: 10) {
                if t % 100 == 0 {
                    recorder.push(VideoFrame(ptsNs: t * ms, durationNs: 100 * ms, width: 480, height: 640, jpeg: Data([0xFF, 0xD8, UInt8(t / 100 % 250)])), generation: video)
                }
                // Lying flat and still, but for one jolt at 5.000 s.
                let jolt: Float = t == 5_000 ? 0.3 : 0
                recorder.push(MotionSample(tNs: t * ms, periodNs: 10 * ms, accel: (0, 0, -1 - jolt), gyro: (jolt * 2, 0, .nan)), generation: motion)
            }
        }
        feed(0, 5_000)
        let key = recorder.keystroke(5_000 * ms)
        XCTAssertEqual(key.video, ClipRef(segment: 1, offsetMs: 1000))
        XCTAssertEqual(key.motion, ClipRef(segment: 1, offsetMs: 1000))
        feed(5_000, 6_000)
        recorder.flush()
        let segments = recorder.takeFinished()
        let media = DirectoryMedia(root: root)

        let videoSegment = try XCTUnwrap(segments.first { $0.kind == .video })
        XCTAssertEqual(videoSegment.path, "video/000001")
        XCTAssertEqual(videoSegment.durationMs, 1250)
        let info = try XCTUnwrap(videoSegment.video)
        XCTAssertEqual([info.width, info.height], [480, 640])
        XCTAssertEqual(info.frames.map(\.offsetMs), Array(stride(from: UInt32(0), through: 1200, by: 100)))
        XCTAssertEqual(info.frames[10].file, "0010.jpg")
        XCTAssertEqual(info.frameIndex(atMs: 1000), 10)
        XCTAssertEqual(info.frameIndex(atMs: 1099), 10)
        XCTAssertEqual(media.data(at: videoSegment.filePaths[10]), Data([0xFF, 0xD8, 50]), "the frame at 5.000 s")

        let motionSegment = try XCTUnwrap(segments.first { $0.kind == .motion })
        XCTAssertEqual(motionSegment.path, "motion/000001.json")
        // One sample every 10 ms from the start to the last before the end.
        XCTAssertEqual(motionSegment.motion, MotionInfo(sampleRate: 100, samples: 125))
        let samples = try JSONDecoder().decode(MotionSamples.self, from: XCTUnwrap(media.data(at: motionSegment.path)))
        XCTAssertEqual(samples.count, 125)
        XCTAssertEqual(samples.offsetsMs.first, 0)
        XCTAssertEqual(samples.offsetsMs.last, 1240)
        XCTAssertEqual(samples.accel[100], [0, 0, -1.3])
        XCTAssertEqual(samples.gyro[100], [0.6, 0, 0], "a reading that is not a number is stored as zero")

        let trace = MotionTrace(samples)
        XCTAssertLessThan(trace.movement[30], 0.01, "lying still reads as no movement, though the accelerometer says 1 g")
        XCTAssertGreaterThan(trace.peak(nearMs: 1000).movement, 0.28)
        XCTAssertEqual(trace.peak(nearMs: 1000).rotation, 0.6, accuracy: 1e-5)
        XCTAssertLessThan(trace.peak(nearMs: 300).movement, 0.02)
        XCTAssertEqual(trace.peakOverall.movement, trace.peak(nearMs: 1000).movement)
        XCTAssertTrue(MotionTrace(MotionSamples(sampleRate: 100)).isEmpty)
    }

    func testTheClipWindowIsThePreRollBeforeAndTheDebounceAfter() {
        XCTAssertTrue(clipWindow(ClipRef(segment: 1, offsetMs: 1440), durationMs: 5000) == (440, 1690))
        XCTAssertTrue(clipWindow(ClipRef(segment: 1, offsetMs: 300), durationMs: 400) == (0, 400))
    }
}
