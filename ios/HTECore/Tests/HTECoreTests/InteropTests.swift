import XCTest
@testable import HTECore

/// The iOS app and the desktop app read each other's exports. Each side
/// keeps one export it made in `fixtures/`, and each side's tests open the
/// other's. The desktop's half is `crates/app/tests/interop.rs`.
final class InteropTests: XCTestCase {
    // MARK: Desktop -> iOS

    func testADesktopExportOpensOnIOS() throws {
        let data = try Data(contentsOf: fixtureURL("desktop.hte.json"))
        let verified = try Export.verify(data)
        let payload = verified.payload
        // Of the key the desktop's tests sign with; also what the file says.
        XCTAssertEqual(verified.fingerprint, "FE81-2C12-F3AB-4CE6-AC5D")
        XCTAssertEqual(payload.title, "Desktop fixture")
        XCTAssertEqual(payload.exportedUnixMs, 1_800_000_001_000)
        XCTAssertEqual(payload.source, Source(platform: "macos"))
        XCTAssertEqual(payload.source?.label, "macOS")

        // The text: an emoji outside the BMP and a combining mark, which
        // each side has to count the same way for runs to land right.
        XCTAssertEqual(payload.doc.blocks.map(\.text), ["hello, wörld", "🙂 e\u{301}"])
        XCTAssertEqual(payload.doc.blocks[0].cells.map(\.origin), [1] + Array(repeating: 2, count: 11))
        XCTAssertEqual(payload.doc.blocks[0].cells[0].style, .bold)
        XCTAssertEqual(payload.doc.blocks[1].origin, 3)
        XCTAssertEqual(payload.doc.blocks[1].cells.map(\.style), Array(repeating: [.italic, .underline], count: 4))
        XCTAssertEqual(payload.doc.flatText.utf16.count, 12 + 1 + 5)

        let ledger = Ledger(loaded: payload.records)
        var tally: [Trust: Int] = [:]
        for cell in payload.doc.blocks.flatMap(\.cells) { tally[ledger.trust(cell.origin), default: 0] += 1 }
        XCTAssertEqual(tally, [.hardware: 1, .pasted: 11, .noKeyEvent: 4])

        // A key press with every layer of the macOS stack behind it.
        let typed = try XCTUnwrap(ledger[1])
        XCTAssertEqual(typed.kind, .key)
        XCTAssertEqual(typed.verdict, .hardware)
        XCTAssertEqual(typed.reasons, ["Reported by Apple Internal Keyboard / Trackpad"])
        XCTAssertEqual(typed.gpui?.keystroke, "h")
        let chain = try XCTUnwrap(typed.chain)
        XCTAssertEqual(chain.hidDown?.usage, 0x0B)
        XCTAssertEqual(chain.hidDown?.device.product, "Apple Internal Keyboard / Trackpad")
        XCTAssertEqual(chain.hidDown?.device.registryID, 0x1_0000_0A2B)
        XCTAssertEqual(chain.hidDown?.device.builtIn, true)
        XCTAssertEqual(chain.hidLink, .exact)
        XCTAssertEqual(chain.tapDown?.cg.sourceStateID, 1)
        XCTAssertEqual(chain.appDown.characters, "h")
        XCTAssertEqual(chain.appDown.windowNumber, 42)
        XCTAssertEqual(chain.appDown.cg?.keyboardType, 106)
        XCTAssertNil(chain.tapUp)
        XCTAssertEqual(chain.originNs, 5_000_000_000 - 300_000, "the keyboard saw it first")
        XCTAssertEqual(chain.dwellNs, 80_000_000)
        XCTAssertEqual(Keymap.name(forKeycode: chain.appDown.keycode), "H")
        XCTAssertEqual(Keymap.name(forUsage: chain.hidDown!.usage), "H")
        XCTAssertEqual(typed.media, KeystrokeMedia(audio: ClipRef(segment: 1, offsetMs: 1000), video: ClipRef(segment: 1, offsetMs: 1000)))
        XCTAssertEqual(ledger[2]?.trust, .pasted)
        XCTAssertNil(ledger[2]?.chain)

        // The media, by the paths the segments name.
        XCTAssertTrue(payload.mediaIncluded)
        XCTAssertEqual(payload.segments.map(\.kind), [.audio, .video])
        XCTAssertEqual(payload.segments[0].audio, AudioInfo(sampleRate: 8000, channels: 1, peaks: [0, 0.25, 0.5]))
        XCTAssertEqual(payload.segments[1].video?.frames.map(\.offsetMs), [0, 990])
        let media = EmbeddedMedia(payload)
        XCTAssertEqual(media.data(at: payload.segments[0].filePaths[0]), Data("RIFF-not-really-audio".utf8))
        XCTAssertEqual(payload.segments[1].filePaths.map { media.data(at: $0) }, [
            Data([0xFF, 0xD8] + Array("frame-0".utf8)), Data([0xFF, 0xD8] + Array("frame-1".utf8)),
        ])
    }

    func testAChangedDesktopExportIsRefused() throws {
        let text = try String(contentsOf: fixtureURL("desktop.hte.json"), encoding: .utf8)
        let edited = text.replacingOccurrences(of: "\"Hardware\"", with: "\"Synthetic\"")
        XCTAssertNotEqual(edited, text)
        XCTAssertThrowsError(try Export.verify(Data(edited.utf8))) { XCTAssertEqual($0 as? ExportError, .modified) }
    }

    // MARK: iOS -> desktop

    /// What the iOS app would have written for a short session: "Hi 🙂"
    /// typed (the i on a hardware keyboard), then a paste, with the
    /// microphone, the camera and the motion sensors on. It is built with
    /// the code the app records with, fed by hand in place of the devices.
    private func session(in root: URL) throws -> (Payload, MediaSource) {
        let recorder = SegmentRecorder(root: root)
        let generations = (recorder.begin(.audio), recorder.begin(.video), recorder.begin(.motion))
        let keyNs: UInt64 = 5_000 * ms
        func feed(_ from: UInt64, _ to: UInt64) {
            for t in stride(from: from, to: to, by: 10) {
                // A quiet room, and a click as the finger lands.
                let click = t >= 5_000 && t < 5_020
                let samples: [Int16] = (0..<80).map { (i: Int) -> Int16 in
                    if click { return i % 2 == 0 ? 12_000 : -12_000 }
                    return Int16(i % 7) - 3
                }
                recorder.push(AudioChunk(startNs: t * ms, sampleRate: 8_000, samples: samples), generation: generations.0)
                if t % 100 == 0 {
                    let jpeg = Data([0xFF, 0xD8, 0xFF, UInt8(t / 100 % 250), 0xFF, 0xD9])
                    recorder.push(VideoFrame(ptsNs: t * ms, durationNs: 100 * ms, width: 480, height: 640, jpeg: jpeg), generation: generations.1)
                }
                // Lying still on a table, then jolted by the tap.
                var jolt: Float = 0
                if t == 5_000 { jolt = 0.25 }
                if t == 5_010 { jolt = -0.1 }
                let accel: (x: Float, y: Float, z: Float) = (0.01, -0.02, -1 - jolt)
                let gyro: (x: Float, y: Float, z: Float) = (jolt * 2, jolt, 0)
                recorder.push(MotionSample(tNs: t * ms, periodNs: 10 * ms, accel: accel, gyro: gyro), generation: generations.2)
            }
        }
        feed(3_000, 5_000)
        let media = recorder.keystroke(keyNs)
        feed(5_000, 6_000)
        recorder.flush()
        let segments = recorder.takeFinished().sorted { MediaKind.allCases.firstIndex(of: $0.kind)! < MediaKind.allCases.firstIndex(of: $1.kind)! }

        var ledger = Ledger()
        var doc = Doc()
        func type(_ record: Record, style: Style = []) {
            let at = doc.flatText.utf16.count
            let id = ledger.push { _ in record }
            doc.replace(utf16: at..<at, with: record.text, style: style, origin: id)
        }
        type(touch(0, "H", media: media), style: .bold)
        var keyDown = AppKeyEvent(
            seq: 1, phase: .down, keycode: Keymap.keycode(forUsage: 0x0C), uptimeNs: keyNs + 200 * ms,
            modifierFlags: 0, characters: "i", charactersIgnoringModifiers: "i"
        )
        var chain = KeyChain(appDown: keyDown)
        keyDown.phase = .up
        keyDown.uptimeNs += 70 * ms
        chain.appUp = keyDown
        type(Record(
            id: 0, kind: .key, action: "insert", text: "i", unixMs: 1_800_000_000_200, handledUptimeNs: keyNs + 201 * ms,
            chain: chain, verdict: .unverified,
            reasons: ["iOS does not let an app observe the keyboard below UIKit, so a physical key press cannot be confirmed"]
        ))
        type(touch(0, " "))
        type(touch(0, "🙂"))
        type(touch(0, "\n", action: "newline"))
        type(Record(id: 0, kind: .paste, action: "paste", text: "pasted", unixMs: 1_800_000_002_000, handledUptimeNs: keyNs + 2_000 * ms))

        let payload = Payload(
            title: "iOS fixture", exportedUnixMs: 1_800_000_003_000, appVersion: "0.1.0", doc: doc,
            records: ledger.recordsByID, segments: segments, mediaIncluded: true,
            source: Source(platform: "ios", device: "iPhone17,1", osVersion: "27.0")
        )
        return (payload, DirectoryMedia(root: root))
    }

    func testAnIOSExportIsWhatTheDesktopExpects() throws {
        let (payload, media) = try session(in: temporaryDirectory(self))
        XCTAssertEqual(payload.doc.blocks.map(\.text), ["Hi 🙂", "pasted"])
        XCTAssertEqual(payload.segments.map(\.kind), [.audio, .video, .motion])
        XCTAssertEqual(payload.segments.map(\.durationMs), [1250, 1250, 1250])

        let url = fixtureURL("ios.hte.json")
        if writingFixtures {
            let (data, skipped) = try Export.data(payload, identity: testIdentity()) { media.data(at: $0) }
            XCTAssertTrue(skipped.isEmpty)
            try data.write(to: url)
        }
        // The fixture is one this code wrote; its signature is not the same
        // twice (CryptoKit salts it), so it is compared by what it holds.
        let fixture = try Export.verify(Data(contentsOf: url))
        XCTAssertEqual(fixture.fingerprint, testIdentity().fingerprint)
        var held = fixture.payload
        XCTAssertEqual(held.media.map(\.path), payload.segments.flatMap(\.filePaths))
        XCTAssertEqual(EmbeddedMedia(held).data(at: "motion/000001.json"), media.data(at: "motion/000001.json"))
        XCTAssertEqual(EmbeddedMedia(held).data(at: "audio/000001.wav"), media.data(at: "audio/000001.wav"))
        held.media = []
        // Wall-clock times are taken when a segment is written.
        var expected = payload
        for i in expected.segments.indices { expected.segments[i].startUnixMs = held.segments[i].startUnixMs }
        XCTAssertEqual(held, expected, "fixtures/ios.hte.json is not what the iOS app writes any more")
    }
}
