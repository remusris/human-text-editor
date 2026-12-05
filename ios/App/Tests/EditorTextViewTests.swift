import HTECore
import XCTest
@testable import HumanTextEditor

/// The text view and the session, kept in step: every change the view makes
/// is in the model with a record behind it, and the view shows what the
/// model holds.
@MainActor
final class EditorTextViewTests: XCTestCase {
    private var directory: URL!
    private var session: EditorSession!
    private var coordinator: EditorTextCoordinator!
    private var window: UIWindow!

    private var view: ProvenanceTextView { coordinator.textView }

    override func setUp() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("hte-app-tests-\(UUID().uuidString)")
        session = try EditorSession(document: LibraryEntry(kind: .document, name: "Essay", url: directory.appendingPathComponent("Essay.htedoc")))
        attach()
    }

    override func tearDown() async throws {
        session.close()
        window.isHidden = true
        window = nil
        try? FileManager.default.removeItem(at: directory)
    }

    /// Put a text view for the session on screen, as the editor does.
    private func attach() {
        coordinator = EditorTextCoordinator(session: session)
        window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 600))
        view.frame = window.bounds
        window.addSubview(view)
        window.isHidden = false
        view.layoutIfNeeded()
    }

    /// What UIKit does for one edit from the keyboard: ask the delegate,
    /// change the text, move the caret, tell the delegate.
    private func edit(_ text: String, replacing range: NSRange? = nil) {
        let range = range ?? view.selectedRange
        guard coordinator.textView(view, shouldChangeTextIn: range, replacementText: text) else { return }
        view.textStorage.replaceCharacters(in: range, with: NSAttributedString(string: text, attributes: view.typingAttributes))
        view.selectedRange = NSRange(location: range.location + (text as NSString).length, length: 0)
        coordinator.textViewDidChangeSelection(view)
        coordinator.textViewDidChange(view)
    }

    private func assertInStep(file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(view.textStorage.string, session.doc.flatText, "the view and the model differ", file: file, line: line)
        XCTAssertEqual(view.textStorage.length, session.doc.utf16Count, file: file, line: line)
    }

    private func font(at index: Int) -> UIFont? {
        view.textStorage.attribute(.font, at: index, effectiveRange: nil) as? UIFont
    }

    private func background(at index: Int) -> UIColor? {
        view.textStorage.attribute(.backgroundColor, at: index, effectiveRange: nil) as? UIColor
    }

    // MARK: Typing

    func testTypingGoesToTheModelAndComesBackStyled() {
        for character in ["H", "i", "🙂", "\n", "x"] { edit(character) }
        assertInStep()
        XCTAssertEqual(session.doc.blocks.map(\.text), ["Hi🙂", "x"])
        XCTAssertEqual(session.ledger.recordsByID.map(\.kind), Array(repeating: .touch, count: 5))
        XCTAssertEqual(view.selectedRange, NSRange(location: 6, length: 0))

        // Bold for what comes next: the caret keeps it while typing goes on.
        session.toggle(.bold)
        edit("b")
        edit("c")
        assertInStep()
        XCTAssertTrue(font(at: 6)?.fontDescriptor.symbolicTraits.contains(.traitBold) ?? false)
        XCTAssertTrue(font(at: 7)?.fontDescriptor.symbolicTraits.contains(.traitBold) ?? false)
        XCTAssertFalse(font(at: 5)?.fontDescriptor.symbolicTraits.contains(.traitBold) ?? true)
        XCTAssertEqual(session.doc.blocks[1].cells.map(\.style), [[], .bold, .bold])

        // Moving the caret away drops a pending style.
        session.toggle(.italic)
        view.selectedRange = NSRange(location: 1, length: 0)
        coordinator.textViewDidChangeSelection(view)
        XCTAssertNil(session.pendingStyle)
        edit("!")
        XCTAssertEqual(session.doc.blocks[0].cells[1].style, [])
        assertInStep()
    }

    func testDeletingAndTypingOverASelection() {
        for character in ["a", "b", "c", "d"] { edit(character) }
        edit("", replacing: NSRange(location: 3, length: 1))
        XCTAssertEqual(session.ledger.recordsByID.last?.action, "backspace")
        view.selectedRange = NSRange(location: 0, length: 2)
        coordinator.textViewDidChangeSelection(view)
        edit("Z")
        assertInStep()
        XCTAssertEqual(session.doc.flatText, "Zc")
        XCTAssertEqual(session.ledger.recordsByID.last?.kind, .touch, "one character over the user's own selection")
        // The caret is after the Z. Deleting a paragraph break joins the
        // blocks either side of it.
        edit("\n")
        edit("q")
        XCTAssertEqual(session.doc.blocks.map(\.text), ["Z", "qc"])
        edit("", replacing: NSRange(location: 1, length: 1))
        assertInStep()
        XCTAssertEqual(session.doc.blocks.map(\.text), ["Zqc"])
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.origin).count, 3)
    }

    func testStylingASelectionRedrawsIt() {
        for character in ["a", "b", "c"] { edit(character) }
        view.selectedRange = NSRange(location: 1, length: 2)
        coordinator.textViewDidChangeSelection(view)
        session.toggle(.underline)
        session.toggle(.strike)
        XCTAssertNil(view.textStorage.attribute(.underlineStyle, at: 0, effectiveRange: nil))
        XCTAssertNotNil(view.textStorage.attribute(.underlineStyle, at: 1, effectiveRange: nil))
        XCTAssertNotNil(view.textStorage.attribute(.strikethroughStyle, at: 2, effectiveRange: nil))
        XCTAssertEqual(view.selectedRange, NSRange(location: 1, length: 2), "styling leaves the selection alone")
        session.toggle(.underline)
        XCTAssertNil(view.textStorage.attribute(.underlineStyle, at: 1, effectiveRange: nil))
        assertInStep()
    }

    // MARK: Changes nobody announced

    func testTextThatChangesBehindTheDelegatesBackIsNoticedAndRecorded() {
        for character in ["a", "🙂", "🙂", "b"] { edit(character) }
        let before = session.ledger.count

        // Something replaces the second emoji without asking: the first
        // emoji shares its first half with it and must not be cut in two.
        view.textStorage.replaceCharacters(in: NSRange(location: 3, length: 2), with: "🙃xy")
        coordinator.textViewDidChange(view)
        assertInStep()
        XCTAssertEqual(session.doc.flatText, "a🙂🙃xyb")
        XCTAssertEqual(session.ledger.count, before + 1)
        let record = session.ledger.recordsByID.last!
        XCTAssertEqual(record.kind, .noKeyEvent)
        XCTAssertEqual(record.action, "unobserved")
        XCTAssertEqual(record.text, "🙃xy")
        // What was typed keeps its record; only what changed gets the new one.
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.origin), [1, 2, record.id, record.id, record.id, 4])

        // Text removed, text added at either end, and all of it replaced.
        for mutate: (NSTextStorage) -> Void in [
            { $0.deleteCharacters(in: NSRange(location: 1, length: 2)) },
            { $0.insert(NSAttributedString(string: "start\n"), at: 0) },
            { $0.append(NSAttributedString(string: "\nend")) },
            { $0.replaceCharacters(in: NSRange(location: 0, length: $0.length), with: "new") },
            { $0.replaceCharacters(in: NSRange(location: 0, length: $0.length), with: "") },
        ] {
            mutate(view.textStorage)
            coordinator.textViewDidChange(view)
            assertInStep()
        }
        XCTAssertTrue(session.doc.isBlank)

        // A repeated character: which of the two was added cannot be told,
        // but the result is the same text.
        edit("a")
        edit("a")
        view.textStorage.insert(NSAttributedString(string: "a"), at: 1)
        coordinator.textViewDidChange(view)
        assertInStep()
        XCTAssertEqual(session.doc.flatText, "aaa")
    }

    func testTextTheModelWillNotHoldIsTakenBackOutOfTheView() {
        edit("a")
        // A control character slips into the view; the model stores none.
        view.textStorage.insert(NSAttributedString(string: "\u{07}"), at: 1)
        coordinator.textViewDidChange(view)
        assertInStep()
        XCTAssertEqual(view.textStorage.string, "a")
        edit("b")
        assertInStep()
        XCTAssertEqual(session.doc.flatText, "ab")
    }

    func testLineEndingsFromElsewhereGoInAsTheDocumentsOwn() {
        edit("a")
        // Text copied on Windows, with a stray control character in it.
        XCTAssertFalse(coordinator.textView(view, shouldChangeTextIn: view.selectedRange, replacementText: "x\r\ny\rz\u{07}!"), "the view was left to insert text the model will not hold")
        assertInStep()
        XCTAssertEqual(view.textStorage.string, "ax\ny\nz!")
        XCTAssertEqual(session.doc.blocks.map(\.text), ["ax", "y", "z!"], "a line ending became more than one paragraph break")
        XCTAssertEqual(session.ledger.count, 2, "one record for the one insertion")
        XCTAssertEqual(session.ledger.recordsByID.last?.text, "x\ny\nz!")
        XCTAssertEqual(view.selectedRange, NSRange(location: 7, length: 0), "the caret is after what was inserted")
        // And typing goes on from there.
        edit("?")
        assertInStep()
        XCTAssertEqual(session.doc.blocks.last?.text, "z!?")
        XCTAssertEqual(Doc.sanitized("a\r\nb\rc\u{2029}d\u{2028}e\u{0}\tf"), "a\nb\nc\nd\u{2028}e\tf")
        XCTAssertEqual(Doc.sanitized("plain 🙂"), "plain 🙂")
    }

    /// While an input method is composing, the view holds text the model
    /// does not. Nothing may be applied to the model by the view's ranges
    /// until the composition is committed, or the wrong characters go.
    func testTextComposedByAnInputMethodDoesNotDisturbItsNeighbours() {
        for character in ["a", "b", "c", "d"] { edit(character) }
        view.selectedRange = NSRange(location: 2, length: 0)
        coordinator.textViewDidChangeSelection(view)

        // A dead key: an accent appears, provisionally, between b and c.
        view.setMarkedText("´", selectedRange: NSRange(location: 1, length: 0))
        XCTAssertNotNil(view.markedTextRange)
        coordinator.textViewDidChange(view)
        XCTAssertEqual(session.doc.flatText, "abcd", "provisional text is not in the document yet")
        // The commit is announced with a range of the view's text, which
        // the model does not have.
        XCTAssertTrue(coordinator.textView(view, shouldChangeTextIn: NSRange(location: 2, length: 1), replacementText: "é"))
        XCTAssertEqual(session.doc.flatText, "abcd", "c was deleted by a range that was not the model's")
        view.insertText("é")
        XCTAssertNil(view.markedTextRange)
        coordinator.textViewDidChange(view)

        assertInStep()
        XCTAssertEqual(session.doc.flatText, "abécd")
        let composed = session.ledger.recordsByID.last!
        XCTAssertEqual(composed.action, "compose")
        XCTAssertEqual(composed.kind, .noKeyEvent)
        XCTAssertEqual(composed.text, "é")
        XCTAssertEqual(session.doc.blocks[0].cells.map(\.origin), [1, 2, composed.id, 3, 4], "the characters either side keep their own records")
    }

    func testCuttingIsRecordedAsACommandNotAsATapOrAPaste() {
        for character in ["a", "b", "c"] { edit(character) }
        view.selectedRange = NSRange(location: 0, length: 2)
        coordinator.textViewDidChangeSelection(view)
        let before = session.ledger.count
        view.cut(nil)
        coordinator.textViewDidChange(view)
        assertInStep()
        XCTAssertEqual(session.doc.flatText, "c")
        XCTAssertEqual(session.ledger.count, before + 1)
        XCTAssertEqual(session.ledger.recordsByID.last?.kind, .noKeyEvent)
        XCTAssertEqual(session.ledger.recordsByID.last?.action, "cut")
        // The flag does not outlive the cut.
        edit("z")
        XCTAssertEqual(session.ledger.recordsByID.last?.kind, .touch)
    }

    // MARK: Provenance tint and the metadata panel

    func testTheProvenanceTintFollowsTheSwitch() {
        edit("a")
        _ = session.applyEdit(range: NSRange(location: 1, length: 0), text: "pasted", source: .paste)
        view.attributedText = TextRenderer().attributedString(session.doc, session.ledger)
        XCTAssertNil(background(at: 0))

        session.showTrust = true
        coordinator.sync()
        let typed = background(at: 0), pasted = background(at: 1)
        XCTAssertNotNil(typed)
        XCTAssertNotNil(pasted)
        XCTAssertNotEqual(typed, pasted, "typed and pasted text are told apart")
        // What is typed next is tinted too.
        view.selectedRange = NSRange(location: 7, length: 0)
        coordinator.textViewDidChangeSelection(view)
        edit("z")
        XCTAssertEqual(background(at: 7), typed)

        session.showTrust = false
        coordinator.sync()
        XCTAssertNil(background(at: 0))
        XCTAssertNil(background(at: 7))
        assertInStep()
    }

    func testMetadataForASelectionOpensThePanelOnIt() throws {
        for character in ["H", "i", " ", "y", "o", "u"] { edit(character) }
        view.selectedRange = NSRange(location: 3, length: 3)
        coordinator.textViewDidChangeSelection(view)

        // The menu over the selection offers it first.
        let menu = try XCTUnwrap(coordinator.textView(view, editMenuForTextIn: view.selectedRange, suggestedActions: []))
        XCTAssertEqual(menu.children.first?.title, "Metadata")

        coordinator.inspectSelection()
        XCTAssertTrue(session.inspecting)
        XCTAssertEqual(session.inspected, NSRange(location: 3, length: 3))
        XCTAssertEqual(session.selection.length, 0)
        XCTAssertEqual(session.inspectedCells().cells.map(\.ch), ["y", "o", "u"])

        // Reading mode: no keyboard, no formatting bar, no edits, and the
        // inspected text marked in the document.
        coordinator.sync()
        XCTAssertFalse(view.isEditable)
        XCTAssertNil(view.inputAccessoryView)
        XCTAssertNotNil(background(at: 3))
        XCTAssertNotNil(background(at: 5))
        XCTAssertNil(background(at: 2))
        XCTAssertFalse(coordinator.textView(view, shouldChangeTextIn: NSRange(location: 0, length: 0), replacementText: "x"))
        XCTAssertNil(coordinator.textView(view, editMenuForTextIn: NSRange(location: 0, length: 2), suggestedActions: []), "already inspecting: the system's own menu")

        // Closed: back to writing, with nothing left marked.
        session.inspecting = false
        coordinator.sync()
        XCTAssertTrue(view.isEditable)
        XCTAssertNotNil(view.inputAccessoryView)
        XCTAssertNil(background(at: 3))
        XCTAssertNil(session.inspected)
        assertInStep()
    }

    func testMetadataWithOnlyACaretIsTheCharacterBeforeIt() throws {
        for character in ["a", "🙂", "\n"] { edit(character) }
        // At the start of a block there is nothing before the caret.
        XCTAssertNil(coordinator.textView(view, editMenuForTextIn: view.selectedRange, suggestedActions: []))
        coordinator.inspectSelection()
        XCTAssertFalse(session.inspecting)

        view.selectedRange = NSRange(location: 3, length: 0)
        coordinator.textViewDidChangeSelection(view)
        XCTAssertNotNil(coordinator.textView(view, editMenuForTextIn: view.selectedRange, suggestedActions: []))
        coordinator.inspectSelection()
        XCTAssertEqual(session.inspected, NSRange(location: 1, length: 2), "the whole emoji")

        session.inspecting = false
        view.selectedRange = NSRange(location: 0, length: 0)
        coordinator.textViewDidChangeSelection(view)
        XCTAssertNil(coordinator.textView(view, editMenuForTextIn: view.selectedRange, suggestedActions: []))
    }

    // MARK: Reading

    func testADocumentOpensLookingAsItWasWritten() throws {
        for character in ["a", "b", "\n", "c"] { edit(character) }
        view.selectedRange = NSRange(location: 0, length: 1)
        coordinator.textViewDidChangeSelection(view)
        session.toggle(.bold)
        session.toggle(.strike)
        session.close()
        window.isHidden = true

        session = try EditorSession(document: LibraryEntry(kind: .document, name: "Essay", url: directory.appendingPathComponent("Essay.htedoc")))
        attach()
        assertInStep()
        XCTAssertEqual(view.textStorage.string, "ab\nc")
        XCTAssertTrue(font(at: 0)?.fontDescriptor.symbolicTraits.contains(.traitBold) ?? false)
        XCTAssertNotNil(view.textStorage.attribute(.strikethroughStyle, at: 0, effectiveRange: nil))
        XCTAssertNil(view.textStorage.attribute(.strikethroughStyle, at: 1, effectiveRange: nil))
        XCTAssertTrue(view.isEditable)
        edit("d", replacing: NSRange(location: 4, length: 0))
        assertInStep()
        XCTAssertEqual(session.ledger.count, 5)
    }

    func testAnExportIsShownButCannotBeTypedInto() throws {
        edit("a")
        let outcome = try XCTUnwrap(session.exportJob(includeMedia: false, signingKey: directory.appendingPathComponent("signing.key"))).write()
        session.close()
        window.isHidden = true

        session = EditorSession(viewing: try Export.verify(Data(contentsOf: outcome.file)), named: "Essay")
        attach()
        XCTAssertEqual(view.textStorage.string, "a")
        XCTAssertFalse(view.isEditable)
        XCTAssertNil(view.inputAccessoryView)
        XCTAssertFalse(coordinator.textView(view, shouldChangeTextIn: NSRange(location: 1, length: 0), replacementText: "b"))
        // Even with the panel closed, an export stays read-only.
        session.inspecting = false
        coordinator.sync()
        XCTAssertFalse(view.isEditable)
        XCTAssertFalse(coordinator.textView(view, shouldChangeTextIn: NSRange(location: 1, length: 0), replacementText: "b"))
        XCTAssertEqual(session.doc.flatText, "a")
    }
}
