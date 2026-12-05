import HTECore
import XCTest
@testable import HumanTextEditor

/// The session is where an edit becomes a record: what kind of input it
/// was, what it put in the document, and which key (if any) was behind it.
@MainActor
final class EditorSessionTests: XCTestCase {
    private var directory: URL!

    override func setUp() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("hte-app-tests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: directory)
    }

    private func entry(_ name: String = "Essay") -> LibraryEntry {
        LibraryEntry(kind: .document, name: name, url: directory.appendingPathComponent("\(name).htedoc"))
    }

    private func open(_ name: String = "Essay") throws -> EditorSession {
        try EditorSession(document: entry(name))
    }

    /// Type at the caret, as the text view reports it, and move the caret on.
    @discardableResult
    private func type(_ session: EditorSession, _ text: String, source: EditSource = .textInput) -> RecordID {
        let applied = session.applyEdit(range: session.selection, text: text, source: source)!
        session.selection = NSRange(location: NSMaxRange(applied.inserted), length: 0)
        let cell = session.doc.cell(utf16: max(applied.inserted.location, 0))
        return cell?.origin ?? session.ledger.recordsByID.last!.id
    }

    private func last(_ session: EditorSession) -> Record {
        session.ledger.recordsByID.last!
    }

    private var now: TimeInterval { ProcessInfo.processInfo.systemUptime }

    // MARK: The on-screen keyboard

    func testEachTapIsItsOwnOnScreenRecord() throws {
        let session = try open()
        for character in ["H", "i", " ", "🙂"] { type(session, character) }
        XCTAssertEqual(session.doc.flatText, "Hi 🙂")
        XCTAssertEqual(session.ledger.count, 4)
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.origin), [1, 2, 3, 4])
        for record in session.ledger.recordsByID {
            XCTAssertEqual(record.kind, .touch)
            XCTAssertEqual(record.action, "insert")
            XCTAssertNil(record.chain)
            XCTAssertEqual(record.trust, .touch)
            XCTAssertFalse(record.reasons.isEmpty)
            // Nothing is recording: no claim that anything was.
            XCTAssertTrue(record.media.isEmpty)
        }
        XCTAssertEqual(session.ledger[4]?.text, "🙂")
        XCTAssertEqual(session.trustCounts.map(\.trust), [.touch])
        XCTAssertEqual(session.trustCounts.first?.count, 4)
        session.close()
    }

    func testBackspaceAndReturnAreTapsThatPutNoCharacterIn() throws {
        let session = try open()
        type(session, "a")
        type(session, "b")
        // Backspace: the keyboard deletes the character before the caret.
        session.applyEdit(range: NSRange(location: 1, length: 1), text: "", source: .textInput)
        session.selection = NSRange(location: 1, length: 0)
        XCTAssertEqual(session.doc.flatText, "a")
        XCTAssertEqual(last(session).kind, .touch)
        XCTAssertEqual(last(session).action, "backspace")
        XCTAssertEqual(last(session).text, "")

        type(session, "\n")
        XCTAssertEqual(last(session).action, "newline")
        XCTAssertEqual(last(session).kind, .touch)
        type(session, "c")
        XCTAssertEqual(session.doc.blocks.map(\.text), ["a", "c"])
        XCTAssertEqual(session.doc.blocks[1].origin, 4, "the block remembers the Return that made it")
        // The record of the deleted b is kept: it was typed.
        XCTAssertEqual(session.ledger[2]?.text, "b")
        XCTAssertEqual(session.ledger.count, 5)
        session.close()
    }

    func testOneCharacterOverASelectionIsATapButMoreThanATapsWorthIsNot() throws {
        let session = try open()
        for character in ["t", "e", "h"] { type(session, character) }

        // A suggestion or a swiped word: several characters at the caret.
        type(session, " quick")
        XCTAssertEqual(last(session).kind, .noKeyEvent)
        XCTAssertEqual(last(session).action, "insert")
        XCTAssertEqual(last(session).trust, .noKeyEvent)

        // An autocorrection: text the user had not selected is replaced.
        session.applyEdit(range: NSRange(location: 0, length: 3), text: "the", source: .textInput)
        XCTAssertEqual(last(session).kind, .noKeyEvent)
        XCTAssertEqual(last(session).action, "replace")
        XCTAssertEqual(session.doc.flatText, "the quick")
        // Even one character, if it replaces something that was not selected.
        session.applyEdit(range: NSRange(location: 0, length: 1), text: "T", source: .textInput)
        XCTAssertEqual(last(session).kind, .noKeyEvent)

        // The user selects a word and types one character over it: a tap.
        session.selection = NSRange(location: 4, length: 5)
        session.applyEdit(range: NSRange(location: 4, length: 5), text: "x", source: .textInput)
        XCTAssertEqual(last(session).kind, .touch)
        XCTAssertEqual(session.doc.flatText, "The x")
        session.close()
    }

    func testPasteDictationAndCommandsAreNeverTaps() throws {
        let session = try open()
        type(session, "x", source: .paste)
        XCTAssertEqual(last(session).kind, .paste)
        XCTAssertEqual(last(session).action, "paste")
        XCTAssertEqual(last(session).trust, .pasted)

        type(session, "y", source: .dictation)
        XCTAssertEqual(last(session).kind, .noKeyEvent)
        XCTAssertEqual(last(session).action, "dictation")

        type(session, "z", source: .unobserved("unobserved"))
        XCTAssertEqual(last(session).kind, .noKeyEvent)

        session.selection = NSRange(location: 0, length: 3)
        session.applyEdit(range: NSRange(location: 0, length: 3), text: "", source: .command("cut"))
        XCTAssertEqual(last(session).kind, .noKeyEvent)
        XCTAssertEqual(last(session).action, "cut")
        XCTAssertTrue(session.doc.isBlank)

        // A paste of several lines makes several blocks, all of one record.
        session.selection = NSRange(location: 0, length: 0)
        let id = type(session, "one\r\ntwo\nthree", source: .paste)
        XCTAssertEqual(session.doc.blocks.map(\.text), ["one", "two", "three"])
        XCTAssertTrue(session.doc.blocks.allSatisfy { $0.cells.allSatisfy { $0.origin == id } })
        XCTAssertEqual(session.trustCounts.first?.count, 11)
        session.close()
    }

    // MARK: A keyboard attached to the phone

    func testAHardwareKeyIsLinkedToItsTextAndItsRelease() throws {
        let session = try open()
        session.keyDown(usage: 0x04, characters: "a", charactersIgnoringModifiers: "a", modifierFlags: 0, timestamp: now)
        type(session, "a")
        let record = last(session)
        XCTAssertEqual(record.kind, .key)
        XCTAssertEqual(record.action, "insert")
        XCTAssertEqual(record.verdict, .unverified, "iOS shows nothing below the app's own key event")
        XCTAssertEqual(record.trust, .unverified)
        let chain = try XCTUnwrap(record.chain)
        XCTAssertEqual(chain.appDown.keycode, 0x00, "the macOS keycode for A")
        XCTAssertEqual(chain.appDown.characters, "a")
        XCTAssertEqual(chain.appDown.phase, .down)
        XCTAssertFalse(chain.appDown.isRepeat)
        XCTAssertNil(chain.appUp)
        XCTAssertNil(chain.hidDown)

        session.keyUp(usage: 0x04, timestamp: now)
        let released = try XCTUnwrap(session.ledger[record.id]?.chain)
        XCTAssertEqual(released.appUp?.phase, .up)
        XCTAssertNotNil(released.dwellNs)
        XCTAssertEqual(released.appUp?.seq, released.appDown.seq)

        // The same text again with no key behind it is not that key press.
        type(session, "a")
        XCTAssertEqual(last(session).kind, .touch)
        session.close()
    }

    func testAHeldKeyRepeatsAndEveryRepeatGetsTheRelease() throws {
        let session = try open()
        session.keyDown(usage: 0x1B, characters: "x", charactersIgnoringModifiers: "x", modifierFlags: 0, timestamp: now)
        type(session, "x")
        type(session, "x")
        type(session, "x")
        let records = session.ledger.recordsByID
        XCTAssertEqual(records.map(\.kind), [.key, .key, .key])
        XCTAssertEqual(records.map { $0.chain?.appDown.isRepeat }, [false, true, true])
        XCTAssertEqual(Set(records.map { $0.chain!.appDown.seq }).count, 1, "one press")

        session.keyUp(usage: 0x1B, timestamp: now)
        XCTAssertTrue(session.ledger.recordsByID.allSatisfy { $0.chain?.appUp != nil })
        // Released: it repeats no more.
        type(session, "x")
        XCTAssertEqual(last(session).kind, .touch)
        session.close()
    }

    func testAKeyOnlyAccountsForWhatItTypesAndOnlyForAMoment() throws {
        let session = try open()
        // More than one character is not one press of a key that types one.
        session.keyDown(usage: 0x04, characters: "a", charactersIgnoringModifiers: "a", modifierFlags: 0, timestamp: now)
        type(session, "ab")
        XCTAssertEqual(last(session).kind, .noKeyEvent)
        session.keyUp(usage: 0x04, timestamp: now)
        session.applyEdit(range: NSRange(location: 0, length: 2), text: "b", source: .command("test"))
        session.selection = NSRange(location: 1, length: 0)

        // (Long enough for the press above to be no longer fresh.)
        Thread.sleep(forTimeInterval: 0.35)

        // An arrow key "types" its own name: a character that arrives just
        // after one is not its doing.
        session.keyDown(usage: 0x4F, characters: "UIKeyInputRightArrow", charactersIgnoringModifiers: "UIKeyInputRightArrow", modifierFlags: 0, timestamp: now)
        session.keyDown(usage: 0x29, characters: "\u{1B}", charactersIgnoringModifiers: "\u{1B}", modifierFlags: 0, timestamp: now)
        session.applyEdit(range: NSRange(location: 1, length: 0), text: "x", source: .textInput)
        XCTAssertEqual(last(session).kind, .touch)
        session.applyEdit(range: NSRange(location: 1, length: 1), text: "", source: .command("test"))
        session.keyUp(usage: 0x4F, timestamp: now)
        session.keyUp(usage: 0x29, timestamp: now)

        // A press from a second ago, let go without typing: stale.
        session.keyDown(usage: 0x05, characters: "b", charactersIgnoringModifiers: "b", modifierFlags: 0, timestamp: now - 1)
        session.keyUp(usage: 0x05, timestamp: now - 0.9)
        type(session, "b")
        XCTAssertEqual(last(session).kind, .touch)

        // Modifiers are not key presses the editor acts on.
        session.keyDown(usage: 0xE1, characters: "", charactersIgnoringModifiers: "", modifierFlags: 1 << 17, timestamp: now)
        session.applyEdit(range: NSRange(location: 2, length: 0), text: "", source: .textInput)
        XCTAssertEqual(last(session).kind, .touch)

        // Delete, Return and Tab are matched by what they do.
        session.selection = NSRange(location: 2, length: 0)
        session.keyDown(usage: 0x28, characters: "\r", charactersIgnoringModifiers: "\r", modifierFlags: 0, timestamp: now)
        type(session, "\n")
        XCTAssertEqual(last(session).kind, .key)
        XCTAssertEqual(last(session).action, "newline")
        session.keyUp(usage: 0x28, timestamp: now)

        session.keyDown(usage: 0x2A, characters: "\u{8}", charactersIgnoringModifiers: "\u{8}", modifierFlags: 0, timestamp: now)
        session.applyEdit(range: NSRange(location: 2, length: 1), text: "", source: .textInput)
        XCTAssertEqual(last(session).kind, .key)
        XCTAssertEqual(last(session).action, "backspace")
        XCTAssertEqual(session.doc.flatText, "bb")

        // A paste made with a key (⌘V) is a paste.
        session.keyDown(usage: 0x19, characters: "v", charactersIgnoringModifiers: "v", modifierFlags: 1 << 20, timestamp: now)
        session.selection = NSRange(location: 2, length: 0)
        type(session, "v", source: .paste)
        XCTAssertEqual(last(session).kind, .paste)
        session.close()
    }

    /// The system capitalises the start of a sentence, and a layout may make
    /// of a key something other than what the key reports. A character that
    /// arrives with a key freshly down is that key's, and the record says
    /// what the key reported.
    func testAKeyStillAccountsForItsTextWhenTheSystemChangesIt() throws {
        let session = try open()
        session.keyDown(usage: 0x0B, characters: "h", charactersIgnoringModifiers: "h", modifierFlags: 0, timestamp: now)
        type(session, "H")
        var record = last(session)
        XCTAssertEqual(record.kind, .key, "a hardware key press was taken for a tap on the glass")
        XCTAssertEqual(record.text, "H")
        XCTAssertEqual(record.chain?.appDown.characters, "h")
        XCTAssertEqual(record.reasons.count, 2)
        XCTAssertTrue(record.reasons[1].contains("“h”") && record.reasons[1].contains("“H”"), record.reasons[1])
        session.keyUp(usage: 0x0B, timestamp: now)

        // A layout: the key in the Y position types z.
        session.keyDown(usage: 0x1C, characters: "y", charactersIgnoringModifiers: "y", modifierFlags: 0, timestamp: now)
        type(session, "z")
        record = last(session)
        XCTAssertEqual(record.kind, .key)
        XCTAssertEqual(record.chain?.appDown.keycode, 0x10)
        session.keyUp(usage: 0x1C, timestamp: now)

        // Two keys down together: each gets its own text, the exact match
        // first.
        session.keyDown(usage: 0x04, characters: "a", charactersIgnoringModifiers: "a", modifierFlags: 0, timestamp: now)
        session.keyDown(usage: 0x05, characters: "b", charactersIgnoringModifiers: "b", modifierFlags: 0, timestamp: now)
        type(session, "a")
        XCTAssertEqual(last(session).chain?.appDown.characters, "a")
        type(session, "b")
        XCTAssertEqual(last(session).chain?.appDown.characters, "b")
        XCTAssertEqual(last(session).reasons.count, 1, "exactly what the key reported: nothing to remark on")
        session.close()
    }

    /// A key whose release never arrives (the keyboard went away with it
    /// down) must not go on claiming every later character it could type.
    func testAKeyWhoseReleaseIsNeverSeenDoesNotClaimTextForEver() throws {
        let session = try open()
        session.keyDown(usage: 0x04, characters: "a", charactersIgnoringModifiers: "a", modifierFlags: 0, timestamp: now)
        type(session, "a")
        type(session, "a")
        XCTAssertEqual(session.ledger.recordsByID.map(\.kind), [.key, .key])
        // The text view loses the keyboard; the release goes nowhere.
        session.releaseAllKeys()
        type(session, "a")
        XCTAssertEqual(last(session).kind, .touch, "a tap was taken for a repeat of a key that is no longer there")
        // A different character while a key is held is not that key
        // repeating, either.
        session.keyDown(usage: 0x05, characters: "b", charactersIgnoringModifiers: "b", modifierFlags: 0, timestamp: now)
        type(session, "b")
        type(session, "c")
        XCTAssertEqual(last(session).kind, .touch)
        session.close()
    }

    /// A save that fails loses nothing: what could not be written is written
    /// by the next save that works.
    func testRecordsThatCouldNotBeSavedAreSavedLater() throws {
        var session = try open()
        type(session, "a")
        // The document's directory goes away under the session.
        let url = entry().url
        let aside = directory.appendingPathComponent("aside")
        try FileManager.default.moveItem(at: url, to: aside)
        session.flushToDisk()
        XCTAssertFalse(session.warnings.isEmpty, "a save that failed was not reported")
        type(session, "b")
        session.flushToDisk()

        // And comes back: everything since it left is written.
        try FileManager.default.moveItem(at: aside, to: url)
        session.close()
        session = try open()
        XCTAssertEqual(session.doc.flatText, "ab")
        XCTAssertEqual(session.ledger.recordsByID.map(\.text), ["a", "b"])
        XCTAssertEqual(session.trustCounts.first?.count, 2, "characters were left without their records")
        session.close()
    }

    /// The document is only written once the records it names are: if the
    /// app is killed after a save that got only halfway, no character is
    /// left on disk without its record.
    func testADocumentIsNeverSavedAheadOfItsRecords() throws {
        let session = try open()
        type(session, "a")
        session.flushToDisk()
        // The ledger cannot be appended to; the document still could be.
        let ledger = entry().url.appendingPathComponent("ledger.jsonl")
        try FileManager.default.copyItem(at: ledger, to: directory.appendingPathComponent("ledger-after-a.jsonl"))
        try FileManager.default.removeItem(at: ledger)
        try FileManager.default.createDirectory(at: ledger, withIntermediateDirectories: false)
        type(session, "b")
        session.flushToDisk()
        XCTAssertFalse(session.warnings.isEmpty, "a save that failed was not reported")

        // The app is killed here. What is on disk is opened again.
        try FileManager.default.removeItem(at: ledger)
        try FileManager.default.copyItem(
            at: directory.appendingPathComponent("ledger-after-a.jsonl"), to: ledger)
        let reopened = try open()
        let recorded = Set(reopened.ledger.recordsByID.map(\.id))
        let origins = reopened.doc.blocks.flatMap { $0.cells.map(\.origin) }
        XCTAssertTrue(origins.allSatisfy(recorded.contains), "characters on disk without their records: \(reopened.doc.flatText)")
        reopened.close()
        session.close()
    }

    // MARK: Styles

    func testStylesApplyToTheSelectionOrToWhatIsTypedNext() throws {
        let session = try open()
        for character in ["a", "b", "c"] { type(session, character) }

        // With a caret: pending, and taken by the next character.
        XCTAssertFalse(session.isOn(.bold))
        session.toggle(.bold)
        XCTAssertTrue(session.isOn(.bold))
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.style), [[], [], []], "nothing typed yet, nothing changed")
        type(session, "d")
        type(session, "e")
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.style), [[], [], [], .bold, .bold], "typing carries the style on")
        session.toggle(.bold)
        type(session, "f")
        XCTAssertEqual(session.doc.blocks[0].cells.last?.style, [])

        // With a selection: on unless all of it already is, then off.
        session.selection = NSRange(location: 2, length: 3)
        XCTAssertFalse(session.isOn(.bold), "c is not bold")
        session.toggle(.bold)
        XCTAssertEqual(session.doc.blocks[0].cells.map { $0.style.contains(.bold) }, [false, false, true, true, true, false])
        XCTAssertTrue(session.isOn(.bold))
        session.toggle(.italic)
        session.toggle(.bold)
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.style), [[], [], .italic, .italic, .italic, []])
        // Formatting is not input: it makes no record.
        XCTAssertEqual(session.ledger.count, 6)
        session.close()
    }

    // MARK: What the inspector is pointed at

    func testInspectedCellsAreTheSelectionElseTheTappedTextElseTheCharacterBeforeTheCaret() throws {
        let session = try open()
        for character in ["a", "🙂", "c", "\n", "d"] { type(session, character) }
        // "a🙂c\nd": the emoji is two UTF-16 units.
        session.selection = NSRange(location: 6, length: 0)
        XCTAssertEqual(session.inspectedCells().cells.map(\.ch), ["d"])
        session.selection = NSRange(location: 3, length: 0)
        XCTAssertEqual(session.inspectedCells().cells.map(\.ch), ["🙂"], "the whole character before the caret")
        session.selection = NSRange(location: 0, length: 0)
        XCTAssertTrue(session.inspectedCells().cells.isEmpty)

        session.inspected = NSRange(location: 3, length: 1)
        XCTAssertEqual(session.inspectedCells().cells.map(\.ch), ["c"])
        // A selection across the paragraph break: the break is no character.
        session.selection = NSRange(location: 1, length: 5)
        let (cells, total) = session.inspectedCells(limit: 2)
        XCTAssertEqual(total, 3)
        XCTAssertEqual(cells.map(\.ch), ["🙂", "c"])

        // Closing the panel forgets what was tapped.
        session.inspecting = true
        session.inspecting = false
        XCTAssertNil(session.inspected)
        session.close()
    }

    // MARK: Saving, reopening, exporting

    func testADocumentComesBackAsItWasAndCarriesOnNumbering() throws {
        var session = try open()
        type(session, "H")
        session.toggle(.underline)
        type(session, "i")
        type(session, "\n")
        type(session, "pasted", source: .paste)
        session.close()
        // Closed: nothing more is recorded.
        XCTAssertNil(session.applyEdit(range: NSRange(location: 0, length: 0), text: "x", source: .textInput))

        let files = try FileManager.default.contentsOfDirectory(atPath: entry().url.path).sorted()
        XCTAssertEqual(files, ["document.json", "ledger.jsonl"], "no media directory when nothing was recorded")

        session = try open()
        XCTAssertTrue(session.warnings.isEmpty)
        XCTAssertEqual(session.doc.blocks.map(\.text), ["Hi", "pasted"])
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.style), [[], .underline])
        XCTAssertEqual(session.ledger.count, 4)
        XCTAssertEqual(session.trustCounts.map(\.count), [2, 6])
        session.selection = NSRange(location: 9, length: 0)
        XCTAssertEqual(type(session, "!"), 5, "ids go on from where they stopped")
        session.close()
        XCTAssertEqual(try open().ledger.count, 5)
    }

    func testAnExportHoldsTheDocumentAndVerifies() throws {
        let session = try open("My Essay")
        type(session, "H")
        session.keyDown(usage: 0x0C, characters: "i", charactersIgnoringModifiers: "i", modifierFlags: 0, timestamp: now)
        type(session, "i")
        session.keyUp(usage: 0x0C, timestamp: now)
        type(session, " there", source: .paste)

        let key = directory.appendingPathComponent("signing.key")
        for includeMedia in [true, false] {
            let job = try XCTUnwrap(session.exportJob(includeMedia: includeMedia, signingKey: key))
            let outcome = try job.write()
            XCTAssertEqual(outcome.file.lastPathComponent, "My Essay.hte.json")
            XCTAssertTrue(outcome.notice.contains("signed by "))
            XCTAssertEqual(outcome.notice.contains("without media"), !includeMedia)

            let verified = try Export.verify(Data(contentsOf: outcome.file))
            XCTAssertEqual(verified.fingerprint, try Identity.loadOrCreate(at: key).fingerprint)
            let payload = verified.payload
            XCTAssertEqual(payload.title, "My Essay")
            XCTAssertEqual(payload.doc, session.doc)
            XCTAssertEqual(payload.records, session.ledger.recordsByID)
            XCTAssertEqual(payload.records.map(\.kind), [.touch, .key, .paste])
            XCTAssertEqual(payload.mediaIncluded, includeMedia)
            XCTAssertTrue(payload.segments.isEmpty && payload.media.isEmpty)
            XCTAssertEqual(payload.source?.platform, "ios")
            XCTAssertFalse(payload.source?.device.isEmpty ?? true)
            XCTAssertFalse(payload.appVersion.isEmpty)
        }
        session.close()
    }

    func testAnExportBeingViewedCannotBeChanged() throws {
        let writer = try open()
        type(writer, "a")
        let outcome = try XCTUnwrap(writer.exportJob(includeMedia: true, signingKey: directory.appendingPathComponent("signing.key"))).write()
        writer.close()

        let viewer = EditorSession(viewing: try Export.verify(Data(contentsOf: outcome.file)), named: "Essay")
        XCTAssertTrue(viewer.isReadOnly)
        XCTAssertTrue(viewer.inspecting, "an export opens ready to be inspected")
        XCTAssertNil(viewer.capture)
        XCTAssertNil(viewer.applyEdit(range: NSRange(location: 0, length: 1), text: "", source: .textInput))
        viewer.selection = NSRange(location: 0, length: 1)
        viewer.toggle(.bold)
        viewer.keyDown(usage: 0x04, characters: "a", charactersIgnoringModifiers: "a", modifierFlags: 0, timestamp: now)
        XCTAssertEqual(viewer.doc.flatText, "a")
        XCTAssertEqual(viewer.doc.blocks[0].cells[0].style, [])
        XCTAssertEqual(viewer.ledger.count, 1)
        XCTAssertNil(viewer.exportJob(includeMedia: true, signingKey: directory.appendingPathComponent("signing.key")), "an opened export is not exported again")
        XCTAssertEqual(viewer.viewing?.recordedOn?.isIOS, true)
        viewer.close()
    }

    func testChangesAreAnnouncedOncePerTurnOfTheRunLoop() async throws {
        let session = try open()
        var announced = 0
        session.onChange = { announced += 1 }
        type(session, "a")
        type(session, "b")
        session.showTrust = true
        XCTAssertEqual(announced, 0, "not in the middle of the change")
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(announced, 1)
        session.inspecting = true
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(announced, 2)
        session.close()
    }
}
