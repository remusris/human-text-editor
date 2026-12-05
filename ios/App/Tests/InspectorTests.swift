import HTECore
import XCTest
@testable import HumanTextEditor

/// The metadata panel, built for every character of real exports: the one
/// the desktop's tests wrote, the one the iPhone core's tests wrote, and one
/// written to be as awkward as a signed file can be.
@MainActor
final class InspectorTests: XCTestCase {
    private func fixture(_ name: String, file: String = #filePath) throws -> Verified {
        let url = URL(fileURLWithPath: file)
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // App
            .deletingLastPathComponent() // ios
            .deletingLastPathComponent()
            .appendingPathComponent("fixtures").appendingPathComponent(name)
        return try Export.verify(Data(contentsOf: url))
    }

    /// Every label and every kind of view in the panel, as built.
    private func contents(_ view: UIView) -> (texts: [String], kinds: Set<String>) {
        var texts: [String] = []
        var kinds: Set<String> = []
        func walk(_ view: UIView) {
            kinds.insert(String(describing: type(of: view)))
            if let label = view as? UILabel, let text = label.text ?? label.attributedText?.string { texts.append(text) }
            if let button = view as? UIButton, let title = button.configuration?.title { texts.append(title) }
            view.subviews.forEach(walk)
        }
        walk(view)
        return (texts, kinds)
    }

    /// Open the panel on a range of the text and lay it out as on a phone.
    private func inspect(_ session: EditorSession, _ range: NSRange, in inspector: InspectorViewController) -> (texts: [String], kinds: Set<String>) {
        session.selection = NSRange(location: range.location, length: 0)
        session.inspected = range
        inspector.view.frame = CGRect(x: 0, y: 0, width: 390, height: 400)
        inspector.refresh()
        inspector.view.layoutIfNeeded()
        // Drawing is where a bad number would be found out.
        _ = UIGraphicsImageRenderer(bounds: inspector.view.bounds).image { context in
            inspector.view.layer.render(in: context.cgContext)
        }
        return contents(inspector.view)
    }

    func testAnExportFromAnIPhoneShowsItsTapsWithAllThreeRecordings() throws {
        let session = EditorSession(viewing: try fixture("ios.hte.json"), named: "ios")
        let inspector = InspectorViewController(session: session)

        // H: tapped on the glass, with everything recording.
        var panel = inspect(session, NSRange(location: 0, length: 1), in: inspector)
        XCTAssertTrue(panel.texts.contains("On-screen keyboard"))
        XCTAssertTrue(panel.texts.contains("U+0048 · bold"))
        XCTAssertTrue(panel.kinds.isSuperset(of: ["WaveformView", "VideoClipView", "MotionPlotView"]), "\(panel.kinds)")
        XCTAssertTrue(panel.texts.contains { $0.hasPrefix("Segment #1 · 1.25 s · 125 samples · this key press at 1.000 s") })
        XCTAssertTrue(panel.texts.contains { $0.contains("(200 ms before to 40 ms after)") })
        XCTAssertTrue(panel.texts.contains("frame 11/13 · 1.000 s · the key press"))
        XCTAssertTrue(panel.texts.contains("▶ This key press"))
        XCTAssertTrue(panel.texts.contains("Record #1"))
        XCTAssertFalse(panel.texts.contains { $0.contains("System events".uppercased()) }, "a tap has no key event")

        // i: a keyboard attached to the phone, nothing recording.
        panel = inspect(session, NSRange(location: 1, length: 1), in: inspector)
        XCTAssertTrue(panel.texts.contains("Keystroke, hardware not verified"))
        XCTAssertTrue(panel.texts.contains("Application (UIKit key press)"))
        XCTAssertTrue(panel.texts.contains("iOS does not let an app observe the keyboard below UIKit"))
        XCTAssertTrue(panel.texts.contains("Key held for"))
        XCTAssertTrue(panel.texts.contains("70.0 ms"))
        XCTAssertFalse(panel.texts.contains("Window server (CGEventTap)"), "a layer the phone does not have")
        XCTAssertTrue(panel.texts.contains("The microphone was off for this key press."))
        XCTAssertTrue(panel.texts.contains("Motion recording was off for this key press."))
        XCTAssertFalse(panel.kinds.contains("MotionPlotView"))

        // The emoji is one character of two UTF-16 units.
        panel = inspect(session, NSRange(location: 3, length: 2), in: inspector)
        XCTAssertTrue(panel.texts.contains("U+1F642"))
        XCTAssertFalse(panel.texts.contains { $0.hasSuffix("characters selected") })

        // The pasted paragraph.
        panel = inspect(session, NSRange(location: 6, length: 6), in: inspector)
        XCTAssertTrue(panel.texts.contains("6 characters selected"))
        XCTAssertTrue(panel.texts.contains("Pasted"))
        XCTAssertTrue(panel.texts.contains("6 characters arrived from the clipboard in one step. They were not typed."))
        XCTAssertTrue(panel.texts.contains("Audio is recorded around key presses only."))
        XCTAssertEqual(panel.kinds.contains("FlowView"), true)

        // Across the paragraph break, and nothing at all.
        panel = inspect(session, NSRange(location: 3, length: 5), in: inspector)
        XCTAssertTrue(panel.texts.contains("3 characters selected"), "the emoji and two letters; the break is no character")
        session.inspected = nil
        session.selection = NSRange(location: 0, length: 0)
        inspector.refresh()
        XCTAssertTrue(contents(inspector.view).texts.contains("Tap a character, or select some text, to see how it got here."))
    }

    func testAnExportFromTheDesktopShowsEveryLayerOfItsKeyPress() throws {
        let session = EditorSession(viewing: try fixture("desktop.hte.json"), named: "desktop")
        let inspector = InspectorViewController(session: session)
        var panel = inspect(session, NSRange(location: 0, length: 1), in: inspector)
        XCTAssertTrue(panel.texts.contains("Hardware keystroke"))
        XCTAssertTrue(panel.texts.contains("Reported by Apple Internal Keyboard / Trackpad"))
        for layer in ["Keyboard device", "Window server (CGEventTap)", "Application", "UI toolkit (GPUI)", "Editor", "Key release"] {
            XCTAssertTrue(panel.texts.contains(layer), "no \(layer) layer")
        }
        XCTAssertTrue(panel.texts.contains("usage 0x07/0x0B (H) · pressed"))
        XCTAssertTrue(panel.texts.contains("vendor 0x05AC · product 0x0342 · FIFO · built-in"))
        XCTAssertTrue(panel.texts.contains("80.0 ms"))
        // It has audio (the fixture's is not a real recording) and video,
        // and a desktop records no motion: the panel does not mention it.
        XCTAssertTrue(panel.kinds.contains("WaveformView"))
        XCTAssertTrue(panel.texts.contains("Frame file could not be read"))
        XCTAssertFalse(panel.texts.contains("MOTION"))

        // Every other character, one at a time and all at once.
        let length = session.doc.utf16Count
        for location in 0..<length {
            _ = inspect(session, NSRange(location: location, length: 1), in: inspector)
        }
        panel = inspect(session, NSRange(location: 0, length: length), in: inspector)
        XCTAssertTrue(panel.texts.contains("16 characters selected"))
    }

    /// Anyone can sign a file. One whose numbers are as large as numbers go,
    /// whose segments point at media that is missing or is not media, and
    /// whose records contradict themselves, opens and can be inspected.
    func testAnAwkwardExportCanBeInspectedCharacterByCharacter() throws {
        let top = UInt64.max
        var doc = Doc()
        var records: [Record] = []
        let clips = KeystrokeMedia(
            audio: ClipRef(segment: 1, offsetMs: .max), video: ClipRef(segment: 1, offsetMs: .max), motion: ClipRef(segment: 1, offsetMs: .max)
        )
        var down = AppKeyEvent(seq: top, phase: .up, keycode: .max, uptimeNs: top, modifierFlags: top, characters: nil, charactersIgnoringModifiers: nil)
        var chain = KeyChain(appDown: down)
        down.uptimeNs = 0
        chain.appUp = down
        let kinds: [(InputKind, KeyChain?, KeystrokeMedia)] = [
            (.touch, nil, clips), (.key, chain, clips), (.key, nil, KeystrokeMedia()), (.paste, chain, clips),
            (.noKeyEvent, nil, KeystrokeMedia(audio: ClipRef(segment: 99, offsetMs: 0), video: ClipRef(segment: 2, offsetMs: 5), motion: ClipRef(segment: 2, offsetMs: 0))),
        ]
        for (index, (kind, chain, media)) in kinds.enumerated() {
            let id = index == 0 ? top : RecordID(index)
            records.append(Record(
                id: id, kind: kind, action: "", text: String(repeating: "x\n", count: 500), unixMs: top, handledUptimeNs: index == 1 ? 0 : top,
                chain: chain, verdict: .synthetic, reasons: ["", String(repeating: "long ", count: 200)], media: media
            ))
            doc.replace(utf16: doc.utf16Count..<doc.utf16Count, with: index == 3 ? "\n\t" : "a", style: Style(rawValue: 15), origin: id)
        }
        // And a character that points at a record that is not there.
        doc.replace(utf16: doc.utf16Count..<doc.utf16Count, with: "?", style: [], origin: 12345)

        let frames = [FrameInfo(offsetMs: .max, file: "missing.jpg"), FrameInfo(offsetMs: 0, file: "not-a-picture.jpg")]
        let segments = [
            Segment(id: 1, kind: .audio, startUptimeNs: top, startUnixMs: top, durationMs: .max, keystrokeOffsetsMs: [.max, 0], path: "a.wav",
                    audio: AudioInfo(sampleRate: 0, channels: 0, peaks: [.greatestFiniteMagnitude, -.greatestFiniteMagnitude, -1, 0])),
            Segment(id: 1, kind: .video, startUptimeNs: 0, startUnixMs: 0, durationMs: 0, keystrokeOffsetsMs: [], path: "v",
                    video: VideoInfo(width: 0, height: 0, frames: frames)),
            Segment(id: 2, kind: .video, startUptimeNs: 0, startUnixMs: 0, durationMs: 5, keystrokeOffsetsMs: [5], path: "v2",
                    video: VideoInfo(width: .max, height: .max, frames: [])),
            Segment(id: 1, kind: .motion, startUptimeNs: 0, startUnixMs: 0, durationMs: 0, keystrokeOffsetsMs: [.max], path: "m.json",
                    motion: MotionInfo(sampleRate: 0, samples: .max)),
            Segment(id: 2, kind: .motion, startUptimeNs: 0, startUnixMs: 0, durationMs: 10, keystrokeOffsetsMs: [0], path: "bad.json"),
        ]
        var motion = MotionSamples(sampleRate: 0)
        motion.offsetsMs = [0, .greatestFiniteMagnitude, -5, 3]
        motion.accel = [[1e30, -1e30, 3e38], [0, 0, 0], [5], []]
        motion.gyro = [[3e38, 3e38, 3e38], [0, 0, 0], [0, 0, 0], [1, 1, 1]]
        let files: [String: Data] = [
            "a.wav": Data("not audio".utf8),
            "v/not-a-picture.jpg": Data([0xFF, 0xD8, 0x00]),
            "m.json": try JSONEncoder().encode(motion),
            "bad.json": Data("{".utf8),
        ]
        let payload = Payload(
            title: String(repeating: "T", count: 300), exportedUnixMs: top, appVersion: "", doc: doc, records: records,
            segments: segments, mediaIncluded: true, source: Source(platform: "ios", device: "", osVersion: "")
        )
        let data = try Export.data(payload, identity: try Identity(seed: Data(repeating: 3, count: 32))) { path in
            // A file that is missing is asked for too: it is made empty here
            // so that its segment is kept and the viewer meets it.
            files[path] ?? Data()
        }.data

        let session = EditorSession(viewing: try Export.verify(data), named: "awkward")
        XCTAssertEqual(session.trustCounts.reduce(0) { $0 + $1.count }, session.doc.charCount)
        let inspector = InspectorViewController(session: session)
        let banner = ViewingBanner(viewing: try XCTUnwrap(session.viewing))
        banner.frame = CGRect(x: 0, y: 0, width: 390, height: 80)
        banner.layoutIfNeeded()
        let status = StatusBar()
        status.show(session)

        let length = session.doc.utf16Count
        for location in 0..<length {
            let panel = inspect(session, NSRange(location: location, length: 1), in: inspector)
            XCTAssertFalse(panel.texts.isEmpty)
        }
        var panel = inspect(session, NSRange(location: 0, length: length), in: inspector)
        XCTAssertTrue(panel.texts.contains("\(session.doc.charCount) characters selected"))
        // The character with no record says so.
        panel = inspect(session, NSRange(location: length - 1, length: 1), in: inspector)
        XCTAssertTrue(panel.texts.contains("No record"))
        // A motion file that is not one is reported, not drawn.
        panel = inspect(session, NSRange(location: length - 2, length: 1), in: inspector)
        XCTAssertTrue(panel.texts.contains("The motion samples could not be read."))
        XCTAssertTrue(panel.texts.contains("Segment #99 is not in this export."))
        XCTAssertTrue(panel.texts.contains("The segment has no frames."))

        // The text view shows it too, tinted, with every character tappable.
        let text = EditorTextCoordinator(session: session)
        text.textView.frame = CGRect(x: 0, y: 0, width: 390, height: 300)
        session.showTrust = true
        text.sync()
        text.textView.layoutIfNeeded()
        XCTAssertEqual(text.textView.textStorage.string, session.doc.flatText)
    }
}
