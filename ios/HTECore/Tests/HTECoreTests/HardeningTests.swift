import XCTest
@testable import HTECore

/// Files come from other people and from disks that fail. Whatever is in
/// them, reading one ends in a document or in an error, never in the app
/// stopping, looping or quietly losing what was there.
final class HardeningTests: XCTestCase {
    // MARK: The signing key

    func testAKeyFileThatCannotBeReadAsAKeyIsAnErrorNotALoop() throws {
        let directory = temporaryDirectory(self)
        // Not text at all.
        let binary = directory.appendingPathComponent("binary.key")
        try Data([0xFF, 0xFE, 0x00, 0xC3]).write(to: binary)
        XCTAssertThrowsError(try Identity.loadOrCreate(at: binary))
        XCTAssertEqual(try Data(contentsOf: binary), Data([0xFF, 0xFE, 0x00, 0xC3]), "the file was replaced")
        // Not a file at all.
        let folder = directory.appendingPathComponent("folder.key")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        XCTAssertThrowsError(try Identity.loadOrCreate(at: folder))
        // The right length of hex, give or take.
        let short = directory.appendingPathComponent("short.key")
        try Data(String(repeating: "ab", count: 31).utf8).write(to: short)
        XCTAssertThrowsError(try Identity.loadOrCreate(at: short))
        // And a real one with the newline the desktop writes after it.
        let good = directory.appendingPathComponent("good.key")
        try Data((String(repeating: "07", count: 32) + "\n").utf8).write(to: good)
        XCTAssertEqual(try Identity.loadOrCreate(at: good).fingerprint, "FE81-2C12-F3AB-4CE6-AC5D", "the desktop tests' key")
    }

    // MARK: Numbers at the edge of their range

    func testIdsAndOffsetsAsLargeAsTheyGoDoNotStopTheApp() throws {
        let top = UInt64.max
        let json = """
        {"version":1,"next_block_id":\(top),"blocks":[
          {"id":\(top),"origin":\(top),"text":"ab","origins":[[0,2,\(top)]],"styles":[[\(top),\(top),255],[0,\(top),1]]}]}
        """
        var doc = try JSONDecoder().decode(Doc.self, from: Data(json.utf8))
        XCTAssertEqual(doc.blocks[0].cells.map(\.origin), [top, top])
        XCTAssertEqual(doc.blocks[0].cells.map(\.style), [.bold, .bold])
        // Editing it goes on working, with ids that have nowhere left to go.
        doc.split(at: Pos(0, 1), origin: top)
        doc.split(at: Pos(0, 0), origin: top)
        XCTAssertEqual(doc.blocks.count, 3)

        // (Built by hand: the helper the other tests use does sums on the id.)
        func tap(_ id: RecordID, _ text: String, media: KeystrokeMedia = KeystrokeMedia()) -> Record {
            Record(id: id, kind: .touch, action: "insert", text: text, unixMs: 1, handledUptimeNs: 1, media: media)
        }
        var ledger = Ledger(loaded: [tap(top, "a")], minNextID: top)
        XCTAssertEqual(ledger.trust(top), .touch)
        _ = ledger.push { tap($0, "b") }
        _ = ledger.push { tap($0, "c") }
        XCTAssertEqual(ledger.count, 1, "the id that is left is reused, not run past")
        _ = ledger.previous(before: top) { _ in true }
        _ = ledger.previous(before: 0) { _ in true }

        // The slice of a segment that belongs to a key press at no real time.
        let window = clipWindow(ClipRef(segment: 1, offsetMs: .max), durationMs: 10)
        XCTAssertTrue(window.from <= .max && window.to >= window.from)
        XCTAssertTrue(clipWindow(ClipRef(segment: 1, offsetMs: 0), durationMs: 0) == (0, 0))
        XCTAssertEqual(UInt32.max.saturatingAdd(1), .max)
        XCTAssertEqual(UInt64(41).saturatingAdd(1), 42)

        // All of it inside a signed export: anyone can sign.
        var record = tap(top, "ab", media: KeystrokeMedia(audio: ClipRef(segment: top, offsetMs: .max), motion: ClipRef(segment: 0, offsetMs: .max)))
        record.unixMs = top
        record.handledUptimeNs = top
        let payload = Payload(
            title: "Edge", exportedUnixMs: top, appVersion: "x", doc: doc, records: [record],
            segments: [Segment(
                id: top, kind: .motion, startUptimeNs: top, startUnixMs: top, durationMs: .max, keystrokeOffsetsMs: [.max],
                path: "motion/x.json", motion: MotionInfo(sampleRate: .max, samples: .max)
            )],
            mediaIncluded: true
        )
        let verified = try Export.verify(Export.data(payload, identity: testIdentity()).data)
        XCTAssertEqual(verified.payload.records, [record])
        let reopened = Ledger(loaded: verified.payload.records)
        XCTAssertEqual(reopened.count, 1)
        XCTAssertEqual(verified.payload.segments[0].keystrokeOffsetsMs, [.max])
        XCTAssertEqual(formatted(top), "18446744073709551615")
    }

    private func formatted(_ value: UInt64) -> String { String(format: "%llu", value) }

    func testMotionThatIsNotWhatItSaysItIsIsStillOnlyNumbers() {
        // Ragged, unsorted, short and non-finite: a trace comes out, of the
        // samples that are whole, and nothing in it is not a number.
        var samples = MotionSamples(sampleRate: 0)
        samples.offsetsMs = [50, 10, 10, .infinity, -5, 20]
        samples.accel = [[0, 0, -1], [.nan, 1], [.greatestFiniteMagnitude, .greatestFiniteMagnitude, 0], [1, 2, 3, 4], [.infinity, 0, 0]]
        samples.gyro = [[1, 1, 1], [.greatestFiniteMagnitude, 0, 0], [0, 0], [0, 0, 0], [0, 0, 0], [9, 9, 9]]
        let trace = MotionTrace(samples)
        XCTAssertEqual(trace.count, 5)
        XCTAssertTrue(trace.movement.allSatisfy(\.isFinite))
        XCTAssertTrue(trace.movementAxes.allSatisfy { $0.count == 3 && $0.allSatisfy(\.isFinite) })
        XCTAssertTrue(trace.rotationAxes.allSatisfy { $0.count == 3 })
        XCTAssertTrue(trace.rotation.allSatisfy(\.isFinite))
        XCTAssertTrue(trace.offsetsMs.allSatisfy(\.isFinite))
        // One absurd reading does not wipe out the readings after it.
        XCTAssertEqual(trace.rotation.last, 0)
        XCTAssertGreaterThan(trace.movement[3], 0)
        _ = trace.peak(nearMs: .infinity)
        _ = trace.peakOverall
    }

    // MARK: Positions at the edges of blocks

    func testEmptyBlocksAndTheBreaksBetweenThem() {
        var doc = Doc(plain: "a\n\nb")
        XCTAssertEqual(doc.blocks.count, 3)
        XCTAssertEqual(doc.utf16Count, 4)
        XCTAssertEqual([0, 1, 2, 3, 4].map { doc.pos(utf16: $0) }, [Pos(0, 0), Pos(0, 1), Pos(1, 0), Pos(2, 0), Pos(2, 1)])
        for offset in 0...4 { XCTAssertEqual(doc.utf16(of: doc.pos(utf16: offset)), offset) }
        XCTAssertNil(doc.cell(utf16: 1))
        XCTAssertNil(doc.cell(utf16: 2))
        XCTAssertEqual(doc.cell(utf16: 3)?.ch, "b")
        // Exactly the two breaks: the three blocks become one.
        doc.replace(utf16: 1..<3, with: "", style: [], origin: 1)
        XCTAssertEqual(doc.blocks.map(\.text), ["ab"])

        // Nothing but a break.
        var empty = Doc(plain: "\n")
        XCTAssertEqual(empty.blocks.count, 2)
        XCTAssertEqual(empty.utf16Count, 1)
        XCTAssertEqual(empty.pos(utf16: 0), Pos(0, 0))
        XCTAssertEqual(empty.pos(utf16: 1), Pos(1, 0))
        XCTAssertEqual(empty.flatText, "\n")
        empty.replace(utf16: 1..<1, with: "x", style: [], origin: 1)
        XCTAssertEqual(empty.blocks.map(\.text), ["", "x"])
        empty.replace(utf16: 0..<1, with: "", style: [], origin: 2)
        XCTAssertEqual(empty.blocks.map(\.text), ["x"])
        // An empty range anywhere deletes nothing.
        empty.replace(utf16: 1..<1, with: "", style: [], origin: 3)
        empty.replace(utf16: 99..<120, with: "", style: [], origin: 3)
        XCTAssertEqual(empty.flatText, "x")
    }

    func testASurrogatePairAtTheEndOfABlock() {
        var doc = Doc(plain: "🙂\nx")
        XCTAssertEqual(doc.utf16Count, 4)
        XCTAssertEqual([0, 1, 2, 3, 4].map { doc.pos(utf16: $0) }, [Pos(0, 0), Pos(0, 0), Pos(0, 1), Pos(1, 0), Pos(1, 1)])
        XCTAssertEqual(doc.utf16(of: Pos(1, 0)), 3)
        // Deleting the break alone leaves the emoji whole.
        doc.replace(utf16: 2..<3, with: "", style: [], origin: 1)
        XCTAssertEqual(doc.blocks.map(\.text), ["🙂x"])
        // A range that starts inside the pair takes the whole pair.
        doc.replace(utf16: 1..<2, with: "", style: [], origin: 1)
        XCTAssertEqual(doc.flatText, "x")
    }

    func testLineEndingsOfEveryKindAcrossABlockBoundary() {
        var doc = Doc(plain: "ab\ncd")
        // "b\nc" -> text with a CR LF, a lone CR, a paragraph separator and
        // a soft break in it.
        doc.replace(utf16: 1..<4, with: "X\r\nY\rZ\u{2029}W\u{2028}V", style: [], origin: 9)
        XCTAssertEqual(doc.blocks.map(\.text), ["aX", "Y", "Z", "W\nVd"])
        XCTAssertEqual(doc.flatText, "aX\nY\nZ\nW\u{2028}Vd")
        XCTAssertEqual(doc.blocks.map(\.origin), [0, 9, 9, 9])
        XCTAssertEqual(doc.utf16Count, doc.flatText.utf16.count)
        // And back: what the view shows maps to the same positions.
        for offset in 0...doc.utf16Count { XCTAssertEqual(doc.utf16(of: doc.pos(utf16: offset)), offset) }
    }

    // MARK: The export file

    func testTheMediaIsSplicedIntoAnyPayload() throws {
        let root = temporaryDirectory(self)
        try Data("RIFF".utf8).write(to: root.appendingPathComponent("a.wav"))
        let segment = Segment(id: 1, kind: .audio, startUptimeNs: 0, startUnixMs: 0, durationMs: 1, keystrokeOffsetsMs: [], path: "a.wav")
        let media = DirectoryMedia(root: root)
        for source in [nil, Source(platform: "ios")] {
            for title in ["Essay", "", "\"}\n] quoted \\ {"] {
                var payload = Payload(title: title, exportedUnixMs: 1, appVersion: "t", doc: Doc(plain: "x"), records: [], segments: [segment], mediaIncluded: true, source: source)
                let verified = try Export.verify(Export.data(payload, identity: testIdentity()) { media.data(at: $0) }.data)
                payload.media = [MediaFile(path: "a.wav", data: Data("RIFF".utf8).base64EncodedString())]
                XCTAssertEqual(verified.payload, payload)
            }
        }
        // Media wanted, and none of it there to read: every segment is left
        // out, and what is written is still a whole export.
        let payload = Payload(title: "t", exportedUnixMs: 1, appVersion: "t", doc: Doc(), records: [], segments: [segment], mediaIncluded: true)
        let (data, skipped) = try Export.data(payload, identity: testIdentity()) { _ in nil }
        XCTAssertEqual(skipped.map(\.id), [1])
        let verified = try Export.verify(data)
        XCTAssertTrue(verified.payload.segments.isEmpty && verified.payload.media.isEmpty)
        XCTAssertTrue(verified.payload.mediaIncluded)
    }

    func testCutShortOrBottomlessFilesAreRefusedNotCrashedOn() {
        let whole = String(data: try! Export.data(Payload(title: "t", exportedUnixMs: 1, appVersion: "t", doc: Doc(), records: []), identity: testIdentity()).data, encoding: .utf8)!
        var inputs = [
            #"{"a":"\"#, #"{"a":"#, #"{"a":[1,"#, #"{"a":{"b""#, #"{"a""#, "{", #"{"a":1,}"#, #"{"a":1}x"#, #"{"a" 1}"#, #"{1:2}"#, "\u{FEFF}{}",
            #"{"payload":"# + String(repeating: "[", count: 5000),
            #"{"payload":"# + String(repeating: "[", count: 200) + String(repeating: "]", count: 200) + "}",
        ]
        // The real file, cut off after every one of its first 400 bytes and
        // at a spread of points after that.
        let bytes = Array(whole.utf8)
        inputs += (0..<400).map { String(decoding: bytes[..<$0], as: UTF8.self) }
        inputs += stride(from: 400, to: bytes.count, by: 37).map { String(decoding: bytes[..<$0], as: UTF8.self) }
        for input in inputs {
            XCTAssertThrowsError(try Export.verify(Data(input.utf8)), String(input.prefix(40))) {
                XCTAssertTrue($0 is ExportError)
            }
        }
        XCTAssertNoThrow(try Export.verify(Data(whole.utf8)))
        // Bytes that are not text at all.
        XCTAssertThrowsError(try Export.verify(Data([0xFF, 0x00, 0x7B, 0x22])))
        XCTAssertThrowsError(try Export.verify(Data((0..<2048).map { UInt8(truncatingIfNeeded: $0 &* 31) })))
    }

    // MARK: Documents on disk

    /// The document directory is the desktop's too. This is one as the
    /// desktop writes it: every optional field present and null.
    func testADocumentDirectoryWrittenByTheDesktopOpens() throws {
        let directory = temporaryDirectory(self)
        let document = """
        {
          "version": 1,
          "next_block_id": 2,
          "blocks": [
            { "id": 1, "origin": 0, "text": "a🙂", "styles": [ [ 0, 1, 5 ] ], "origins": [ [ 0, 2, 1 ] ] }
          ]
        }
        """
        let ledger = """
        {"id":1,"kind":"Key","action":"insert","text":"a🙂","unix_ms":5,"handled_uptime_ns":6,"gpui":{"keystroke":"a","key_char":null,"uptime_ns":7},"chain":null,"verdict":"Pending","reasons":[],"media":{"audio":{"segment":1,"offset_ms":1000},"video":null}}
        {"id":2,"kind":"NoKeyEvent","action":"insert","text":"","unix_ms":5,"handled_uptime_ns":6,"gpui":null,"chain":null,"verdict":"Unverified","reasons":["r"],"media":{"audio":null,"video":null}}

        """
        let segments = """
        {"id":1,"kind":"Audio","start_uptime_ns":1,"start_unix_ms":2,"duration_ms":1250,"keystroke_offsets_ms":[1000],"path":"audio/000001.wav","audio":{"sample_rate":48000,"channels":1,"peaks":[0.0,0.5,1.0]},"video":null}
        {"id":1,"kind":"Video","start_uptime_ns":1,"start_unix_ms":2,"duration_ms":1250,"keystroke_offsets_ms":[1000],"path":"video/000001","audio":null,"video":{"width":640,"height":360,"frames":[{"offset_ms":0,"file":"0000.jpg"}]}}

        """
        try Data(document.utf8).write(to: directory.appendingPathComponent("document.json"))
        try Data(ledger.utf8).write(to: directory.appendingPathComponent("ledger.jsonl"))
        try Data(segments.utf8).write(to: directory.appendingPathComponent("segments.jsonl"))

        let (_, loaded) = try DocumentStore.open(directory)
        XCTAssertTrue(loaded.warnings.isEmpty, "\(loaded.warnings)")
        XCTAssertEqual(loaded.doc.blocks[0].text, "a🙂")
        XCTAssertEqual(loaded.doc.blocks[0].cells.map(\.style), [[.bold, .underline], []])
        XCTAssertEqual(loaded.records.map(\.id), [1, 2])
        XCTAssertEqual(loaded.records[0].trust, .pending)
        XCTAssertEqual(loaded.records[0].gpui?.keystroke, "a")
        XCTAssertNil(loaded.records[0].gpui?.keyChar)
        XCTAssertEqual(loaded.records[0].media, KeystrokeMedia(audio: ClipRef(segment: 1, offsetMs: 1000)))
        XCTAssertTrue(loaded.records[1].media.isEmpty)
        XCTAssertEqual(loaded.segments.map(\.kind), [.audio, .video])
        XCTAssertEqual(loaded.segments[0].audio?.peaks, [0, 0.5, 1])
        XCTAssertEqual(loaded.segments[1].filePaths, ["video/000001/0000.jpg"])
    }

    func testAFileThatIsThereButCannotBeReadIsNotTakenForAMissingOne() throws {
        // A directory where the file should be stands in for a disk that
        // will not give the file up.
        for name in ["document.json", "ledger.jsonl", "segments.jsonl"] {
            let directory = temporaryDirectory(self)
            let (store, _) = try DocumentStore.open(directory)
            try store.save(Doc(plain: "kept"))
            if name == "document.json" { try FileManager.default.removeItem(at: directory.appendingPathComponent(name)) }
            try FileManager.default.createDirectory(at: directory.appendingPathComponent(name), withIntermediateDirectories: false)
            XCTAssertThrowsError(try DocumentStore.open(directory), "\(name) was treated as missing")
        }
    }

    // MARK: Devices that fail

    func testAFailingDeviceClosesItsSegmentAndCannotTakeItsSuccessorDown() throws {
        let root = temporaryDirectory(self)
        let recorder = SegmentRecorder(root: root)
        let first = recorder.begin(.motion)
        for t in stride(from: UInt64(0), to: 1_000, by: 10) {
            recorder.push(MotionSample(tNs: t * ms, periodNs: 10 * ms, accel: (0, 0, -1), gyro: (0, 0, 0)), generation: first)
        }
        XCTAssertNotNil(recorder.keystroke(1_000 * ms).motion)
        recorder.fail(.motion, generation: first, reason: "The motion sensors stopped")
        XCTAssertEqual(recorder.state(.motion), .failed("The motion sensors stopped"))
        XCTAssertNil(recorder.keystroke(1_010 * ms).motion, "nothing is claimed for a sensor that has stopped")
        recorder.flush()
        let segments = recorder.takeFinished()
        XCTAssertEqual(segments.map(\.kind), [.motion], "what it had recorded is kept")
        XCTAssertEqual(segments[0].keystrokeOffsetsMs, [1000])

        // Started again; the old device reports its failure once more, late.
        let second = recorder.begin(.motion)
        recorder.fail(.motion, generation: first, reason: "late")
        XCTAssertEqual(recorder.state(.motion), .starting)
        recorder.push(MotionSample(tNs: 2_000 * ms, periodNs: 10 * ms, accel: (0, 0, -1), gyro: (0, 0, 0)), generation: first)
        XCTAssertEqual(recorder.state(.motion), .starting, "the old device's samples are not the new one's")
        recorder.push(MotionSample(tNs: 2_000 * ms, periodNs: 10 * ms, accel: (0, 0, -1), gyro: (0, 0, 0)), generation: second)
        XCTAssertEqual(recorder.state(.motion), .on)
        XCTAssertEqual(recorder.keystroke(2_005 * ms).motion?.segment, 2)

        // Many threads starting, failing and feeding at once end in a state
        // that makes sense, and in no crash.
        DispatchQueue.concurrentPerform(iterations: 200) { i in
            let generation = recorder.begin(.audio)
            recorder.push(AudioChunk(startNs: UInt64(i) * ms, sampleRate: 8_000, samples: [1, 2, 3]), generation: generation)
            if i % 3 == 0 { recorder.fail(.audio, generation: generation, reason: "x") }
            if i % 5 == 0 { recorder.end(.audio) }
            _ = recorder.keystroke(UInt64(i) * ms)
        }
        recorder.end(.audio)
        recorder.end(.motion)
        recorder.flush()
        XCTAssertEqual(recorder.state(.audio), .off)
    }
}
