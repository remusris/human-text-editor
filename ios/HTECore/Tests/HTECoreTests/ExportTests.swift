import XCTest
@testable import HTECore

final class ExportTests: XCTestCase {
    private func payload() -> Payload {
        var doc = Doc()
        doc.replace(utf16: 0..<0, with: "hello", style: .bold, origin: 1)
        return Payload(
            title: "Essay", exportedUnixMs: 1_700_000_000_000, appVersion: "test", doc: doc,
            records: [Record(id: 1, kind: .paste, action: "paste", text: "hello", unixMs: 5, handledUptimeNs: 123)],
            source: Source(platform: "ios", device: "iPhone17,1", osVersion: "27.0")
        )
    }

    private func verifyError(_ data: Data, file: StaticString = #filePath, line: UInt = #line) -> ExportError? {
        do {
            _ = try Export.verify(data)
            XCTFail("the export was accepted", file: file, line: line)
            return nil
        } catch {
            return error as? ExportError
        }
    }

    private func isUnreadable(_ error: ExportError?) -> Bool {
        if case .unreadable = error { return true }
        return false
    }

    private func isInvalid(_ error: ExportError?) -> Bool {
        if case .invalid = error { return true }
        return false
    }

    func testSignedExportRoundTrips() throws {
        let me = testIdentity()
        let original = payload()
        let verified = try Export.verify(Export.data(original, identity: me).data)
        XCTAssertEqual(verified.payload, original)
        XCTAssertEqual(verified.fingerprint, me.fingerprint)
        XCTAssertEqual(me.fingerprint.count, 24)
    }

    func testAnyChangeToThePayloadIsDetected() throws {
        let text = try XCTUnwrap(String(data: Export.data(payload(), identity: testIdentity()).data, encoding: .utf8))
        // Change the text, a verdict-bearing field, and only whitespace.
        for (from, to) in [("\"hello\"", "\"HELLO\""), ("\"Paste\"", "\"Key\""), ("\"title\" : \"Essay\"", "\"title\" :  \"Essay\"")] {
            XCTAssertTrue(text.contains(from), "fixture lacks \(from)")
            let edited = text.replacingOccurrences(of: from, with: to)
            XCTAssertEqual(verifyError(Data(edited.utf8)), .modified, "editing \(from) went unnoticed")
        }
    }

    func testReSigningWithAnotherKeyChangesTheFingerprint() throws {
        var forged = payload()
        forged.title = "Forged"
        let verified = try Export.verify(Export.data(forged, identity: testIdentity(2)).data)
        XCTAssertNotEqual(verified.fingerprint, testIdentity().fingerprint)
    }

    func testTheFingerprintWrittenInTheFileIsNotTrusted() throws {
        let me = testIdentity()
        let text = try XCTUnwrap(String(data: Export.data(payload(), identity: me).data, encoding: .utf8))
        let edited = text.replacingOccurrences(of: me.fingerprint, with: "AAAA-AAAA-AAAA-AAAA-AAAA")
        XCTAssertNotEqual(edited, text)
        XCTAssertEqual(try Export.verify(Data(edited.utf8)).fingerprint, me.fingerprint)
    }

    func testNotAnExportIsUnreadable() {
        for text in ["{}", "not json", #"{"format":"other","version":1}"#, "", "[1,2]", #"{"format":"human-text-editor/export""#] {
            XCTAssertTrue(isUnreadable(verifyError(Data(text.utf8))), text)
        }
    }

    func testOtherVersionsAndFormatsAreRefusedBeforeAnythingElse() throws {
        let text = try XCTUnwrap(String(data: Export.data(payload(), identity: testIdentity()).data, encoding: .utf8))
        XCTAssertEqual(
            verifyError(Data(text.replacingOccurrences(of: "\"version\": 1", with: "\"version\": 2").utf8)),
            .unreadable("version 2 (this app reads version 1)")
        )
        XCTAssertTrue(isUnreadable(verifyError(Data(text.replacingOccurrences(of: "human-text-editor/export", with: "something/else").utf8))))
        XCTAssertTrue(isUnreadable(verifyError(Data(text.replacingOccurrences(of: "ed25519", with: "rsa").utf8))))
    }

    /// Two payloads in one file, or one hidden behind an escaped name, would
    /// let a file show one reader a signed payload and another a different
    /// one. Neither is accepted.
    func testAFileWithTwoPayloadsIsRefused() throws {
        let text = try XCTUnwrap(String(data: Export.data(payload(), identity: testIdentity()).data, encoding: .utf8))
        let twice = text.replacingOccurrences(of: "\"payload\": ", with: "\"payload\": {\"title\":\"other\"},\n  \"payload\": ")
        XCTAssertNotEqual(twice, text)
        XCTAssertEqual(verifyError(Data(twice.utf8)), .unreadable("duplicate field \"payload\""))
        let escaped = text.replacingOccurrences(of: "\"payload\": ", with: "\"pay\\u006coad\": {},\n  \"payload\": ")
        XCTAssertTrue(isUnreadable(verifyError(Data(escaped.utf8))))
    }

    func testSignedPathsThatEscapeTheMediaFolderAreRefused() throws {
        for path in ["../outside.wav", "/etc/passwd", "audio/../../x.wav", "", "audio//x.wav", "./x"] {
            var evil = payload()
            evil.mediaIncluded = true
            evil.segments = [Segment(id: 1, kind: .audio, startUptimeNs: 0, startUnixMs: 0, durationMs: 1, keystrokeOffsetsMs: [], path: path)]
            XCTAssertTrue(isInvalid(verifyError(try Export.data(evil, identity: testIdentity()).data)), "\(path) was accepted")

            // `Export.data` names embedded files itself, so a hostile one
            // has to be signed by hand.
            var files = payload()
            files.media = [MediaFile(path: path, data: "")]
            let hostile = try Export.envelope(payloadJSON: JSONEncoder().encode(files), identity: testIdentity())
            XCTAssertTrue(isInvalid(verifyError(hostile)), "media file \(path) was accepted")

            var frames = payload()
            frames.segments = [Segment(
                id: 1, kind: .video, startUptimeNs: 0, startUnixMs: 0, durationMs: 1, keystrokeOffsetsMs: [],
                path: "video/000001", video: VideoInfo(width: 1, height: 1, frames: [FrameInfo(offsetMs: 0, file: path)])
            )]
            XCTAssertTrue(isInvalid(verifyError(try Export.data(frames, identity: testIdentity()).data)), "frame \(path) was accepted")
        }
        XCTAssertTrue(Export.isPlainRelative("video/000002/0000.jpg"))
    }

    func testMediaIsEmbeddedFromFilesAndReadBack() throws {
        let root = temporaryDirectory(self)
        let files = FileManager.default
        try files.createDirectory(at: root.appendingPathComponent("video/000002"), withIntermediateDirectories: true)
        try files.createDirectory(at: root.appendingPathComponent("audio"), withIntermediateDirectories: true)
        try Data("RIFF-audio".utf8).write(to: root.appendingPathComponent("audio/000001.wav"))
        try Data([0xFF, 0xD8, 0x00, 0x22, 0x5C]).write(to: root.appendingPathComponent("video/000002/0000.jpg"))

        var withMedia = payload()
        withMedia.mediaIncluded = true
        withMedia.segments = [
            Segment(id: 1, kind: .audio, startUptimeNs: 0, startUnixMs: 0, durationMs: 1, keystrokeOffsetsMs: [], path: "audio/000001.wav"),
            Segment(
                id: 2, kind: .video, startUptimeNs: 0, startUnixMs: 0, durationMs: 1, keystrokeOffsetsMs: [],
                path: "video/000002", video: VideoInfo(width: 2, height: 2, frames: [FrameInfo(offsetMs: 0, file: "0000.jpg")])
            ),
            // Its file was never written: left out, not fatal.
            Segment(id: 3, kind: .audio, startUptimeNs: 0, startUnixMs: 0, durationMs: 1, keystrokeOffsetsMs: [], path: "audio/000003.wav"),
        ]
        let source = DirectoryMedia(root: root)
        let (data, skipped) = try Export.data(withMedia, identity: testIdentity()) { source.data(at: $0) }
        XCTAssertEqual(skipped.map(\.id), [3])

        let verified = try Export.verify(data)
        XCTAssertEqual(verified.payload.segments.map(\.id), [1, 2])
        XCTAssertEqual(verified.payload.media.map(\.path), ["audio/000001.wav", "video/000002/0000.jpg"])
        let embedded = EmbeddedMedia(verified.payload)
        XCTAssertEqual(embedded.data(at: "audio/000001.wav"), Data("RIFF-audio".utf8))
        XCTAssertEqual(embedded.data(at: "video/000002/0000.jpg"), Data([0xFF, 0xD8, 0x00, 0x22, 0x5C]))
        XCTAssertNil(embedded.data(at: "audio/000003.wav"))

        // Without media the descriptions go too, and nothing is read.
        var without = withMedia
        without.mediaIncluded = false
        without.segments = []
        let bare = try Export.verify(Export.data(without, identity: testIdentity()) { _ in XCTFail("read media"); return nil }.data)
        XCTAssertTrue(bare.payload.media.isEmpty)
    }

    func testSigningKeyIsKeptAndReused() throws {
        let directory = temporaryDirectory(self)
        let url = directory.appendingPathComponent("library/signing.key")
        let first = try Identity.loadOrCreate(at: url)
        XCTAssertEqual(try Identity.loadOrCreate(at: url).fingerprint, first.fingerprint)
        // The desktop's format: the 32-byte secret in hex, and only the
        // owner may read it.
        let text = try String(contentsOf: url, encoding: .utf8)
        XCTAssertEqual(text.trimmingCharacters(in: .newlines).count, 64)
        let mode = try XCTUnwrap(FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? Int)
        XCTAssertEqual(mode & 0o777, 0o600)
        XCTAssertNotEqual(try Identity.loadOrCreate(at: directory.appendingPathComponent("other.key")).fingerprint, first.fingerprint)

        try Data("not a key".utf8).write(to: url)
        XCTAssertThrowsError(try Identity.loadOrCreate(at: url), "a damaged key must not be silently replaced")
    }
}
