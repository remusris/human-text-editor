import HTECore
import UIKit

/// The text view. UIKit does the caret, the selection, the keyboard and the
/// scrolling; what this adds is that every change it makes is told to the
/// session first, with what is known about where the change came from.
final class ProvenanceTextView: UITextView {
    weak var session: EditorSession?
    /// Set while a paste is being delivered, and for a moment after in case
    /// the system delivers it late.
    private var pasteDeadline: Date?
    private var commandName: String?

    /// How the edit the delegate is being asked about got here.
    func takeEditSource() -> EditSource {
        defer {
            pasteDeadline = nil
            commandName = nil
        }
        // A command in progress is what the edit is, whatever came before.
        if let commandName { return .command(commandName) }
        if let pasteDeadline, Date() < pasteDeadline { return .paste }
        if textInputMode?.primaryLanguage == "dictation" { return .dictation }
        return .textInput
    }

    override func paste(_ sender: Any?) {
        pasteDeadline = Date().addingTimeInterval(1)
        super.paste(sender)
        // Usually the paste has arrived by now and taken the flag with it.
        // If it has not, it is either still coming (the system fetching it
        // from another device) or was a paste of nothing: wait only briefly,
        // so that the next thing typed is not taken for it.
        if pasteDeadline != nil { pasteDeadline = Date().addingTimeInterval(0.3) }
    }

    override func cut(_ sender: Any?) {
        commandName = "cut"
        super.cut(sender)
        commandName = nil
    }

    /// Undo would bring text back without the input that first produced it.
    override var undoManager: UndoManager? { nil }

    // Hardware keyboards only: the on-screen keyboard sends no presses.

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        for press in presses {
            guard let key = press.key else { continue }
            session?.keyDown(
                usage: UInt32(key.keyCode.rawValue), characters: key.characters,
                charactersIgnoringModifiers: key.charactersIgnoringModifiers,
                modifierFlags: UInt64(key.modifierFlags.rawValue), timestamp: press.timestamp
            )
        }
        super.pressesBegan(presses, with: event)
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        keysUp(presses)
        super.pressesEnded(presses, with: event)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        keysUp(presses)
        super.pressesCancelled(presses, with: event)
    }

    private func keysUp(_ presses: Set<UIPress>) {
        for press in presses {
            guard let key = press.key else { continue }
            session?.keyUp(usage: UInt32(key.keyCode.rawValue), timestamp: press.timestamp)
        }
    }
}

/// Everything between the text view and the session: it owns the view,
/// passes each edit to the session before the view makes it, and redraws
/// what the session changes.
@MainActor
final class EditorTextCoordinator: NSObject, UITextViewDelegate, UIGestureRecognizerDelegate, EditorTextController {
    let textView = ProvenanceTextView(usingTextLayoutManager: true)
    private let session: EditorSession
    private var view: ProvenanceTextView? { textView }
    private var renderer = TextRenderer()
    /// The text the last edit put in, waiting to be given its attributes
    /// once the text view has made the change.
    private var inserted: NSRange?
    /// Where the caret lands after the edit in progress.
    private var expectedSelection: NSRange?
    private var highlight: NSRange?
    private var composing = false
    private var styleButtons: [(Style, UIBarButtonItem)] = []
    private var styleBar: UIToolbar?

    init(session: EditorSession) {
        self.session = session
        super.init()
        let view = textView
        view.session = session
        view.delegate = self
        view.accessibilityIdentifier = "editor"
        view.backgroundColor = .systemBackground
        view.alwaysBounceVertical = true
        view.keyboardDismissMode = .interactive
        view.textContainerInset = UIEdgeInsets(top: 16, left: 14, bottom: 24, right: 14)
        // One character per tap, each with its own record: nothing may
        // rewrite the text on the way in.
        view.autocorrectionType = .no
        view.spellCheckingType = .no
        view.smartQuotesType = .no
        view.smartDashesType = .no
        view.smartInsertDeleteType = .no
        view.inlinePredictionType = .no
        view.autocapitalizationType = .sentences
        if #available(iOS 18.0, *) {
            view.writingToolsBehavior = .none
        }
        // The model holds the styles; the system's own formatting commands
        // would change the view behind its back.
        view.allowsEditingTextAttributes = false
        // Text dragged in would arrive looking like typing.
        if let drop = view.textDropInteraction { view.removeInteraction(drop) }
        view.inputAccessoryView = makeStyleBar()

        let tap = UITapGestureRecognizer(target: self, action: #selector(tapped(_:)))
        tap.cancelsTouchesInView = false
        tap.delegate = self
        view.addGestureRecognizer(tap)

        session.textView = self
        renderer.showTrust = session.showTrust
        view.attributedText = renderer.attributedString(session.doc, session.ledger)
        view.typingAttributes = renderer.attributes(style: [], trust: nil)
        view.isEditable = !session.isReadOnly && !session.inspecting
        if !view.isEditable { view.inputAccessoryView = nil }
    }

    /// Bring the view in line with the session's state.
    func sync() {
        sync(
            editable: !session.isReadOnly && !session.inspecting,
            showTrust: session.showTrust,
            highlight: session.inspecting && session.selection.length == 0 ? session.inspected : nil
        )
    }

    private func sync(editable: Bool, showTrust: Bool, highlight newHighlight: NSRange?) {
        guard let view else { return }
        if view.isEditable != editable {
            view.isEditable = editable
            // The formatting bar belongs to the keyboard: a text view
            // that is only being read has neither.
            view.inputAccessoryView = editable ? styleBar : nil
            if !editable { view.resignFirstResponder() }
        }
        if renderer.showTrust != showTrust {
            renderer.showTrust = showTrust
            restyle(NSRange(location: 0, length: view.textStorage.length))
            typingStyleChanged()
        }
        if highlight != newHighlight {
            let old = highlight
            highlight = newHighlight
            if let old { restyle(old) }
            if let newHighlight { restyle(newHighlight) }
        }
    }

    // MARK: Edits

    func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
        guard let view, !session.isReadOnly, !session.inspecting else { return false }
        // What the edit replaces is judged against the selection as it
        // is now, whether or not a selection change was reported.
        // An input method is composing (a dead key, Chinese, Japanese): the
        // view holds provisional text that the model does not, so ranges in
        // one are not ranges in the other. Let the view have its way; what
        // was composed is taken up when it is committed.
        if view.markedTextRange != nil {
            composing = true
            return true
        }
        session.selection = view.selectedRange
        let source = view.takeEditSource()
        // The model folds line endings and stores no control characters. If
        // the view inserted the text as given, the two would differ: insert
        // what the model will hold instead.
        let clean = Doc.sanitized(text)
        if clean != text {
            guard let applied = session.applyEdit(range: range, text: clean, source: source) else { return false }
            view.textStorage.replaceCharacters(in: range, with: NSAttributedString(string: clean, attributes: view.typingAttributes))
            restyle(applied.inserted)
            view.selectedRange = NSRange(location: NSMaxRange(applied.inserted), length: 0)
            session.selection = view.selectedRange
            return false
        }
        guard let applied = session.applyEdit(range: range, text: text, source: source) else {
            return false
        }
        inserted = applied.inserted
        expectedSelection = NSRange(location: NSMaxRange(applied.inserted), length: 0)
        view.typingAttributes = renderer.attributes(style: applied.style, trust: applied.trust)
        return true
    }

    func textViewDidChange(_ textView: UITextView) {
        guard let view else { return }
        // An input method is still composing: what is in the view is
        // provisional. Wait for it to commit.
        if view.markedTextRange != nil {
            composing = true
            return
        }
        // Unit for unit: two strings can be equal as text and still differ
        // in length, and every range here is counted in UTF-16 units.
        if !(view.textStorage.string as NSString).isEqual(to: session.doc.flatText) {
            reconcile(view, action: composing ? "compose" : "unobserved")
        } else if let inserted {
            restyle(inserted)
        }
        inserted = nil
        composing = false
    }

    /// The view's text and the model's differ: something changed the
    /// text without asking the delegate first. Make the model follow,
    /// and record the difference as text that arrived unobserved.
    private func reconcile(_ view: ProvenanceTextView, action: String) {
        let old = Array(session.doc.flatText.utf16)
        let new = Array(view.textStorage.string.utf16)
        var prefix = 0
        while prefix < old.count, prefix < new.count, old[prefix] == new[prefix] { prefix += 1 }
        // Never cut a surrogate pair in two.
        if prefix > 0, UTF16.isLeadSurrogate(old[prefix - 1]) { prefix -= 1 }
        var suffix = 0
        while suffix < old.count - prefix, suffix < new.count - prefix,
              old[old.count - 1 - suffix] == new[new.count - 1 - suffix] { suffix += 1 }
        if suffix > 0, UTF16.isTrailSurrogate(old[old.count - suffix]) { suffix -= 1 }
        let replacement = String(decoding: new[prefix..<(new.count - suffix)], as: UTF16.self)
        session.applyEdit(
            range: NSRange(location: prefix, length: old.count - suffix - prefix),
            text: replacement, source: .unobserved(action)
        )
        if (view.textStorage.string as NSString).isEqual(to: session.doc.flatText) {
            restyle(NSRange(location: 0, length: view.textStorage.length))
        } else {
            // The model would not take the text as it stands (it drops
            // control characters): show what the model holds.
            let selection = view.selectedRange
            view.attributedText = renderer.attributedString(session.doc, session.ledger)
            view.selectedRange = NSRange(location: min(selection.location, view.textStorage.length), length: 0)
        }
    }

    func textViewDidEndEditing(_ textView: UITextView) {
        // The keyboard is gone, and with it the release of any key that was
        // down on it.
        session.releaseAllKeys()
    }

    func textViewDidChangeSelection(_ textView: UITextView) {
        let selection = textView.selectedRange
        guard selection != session.selection else { return }
        // The caret following what was just typed keeps the pending
        // style; the user moving it drops it.
        if selection != expectedSelection { session.pendingStyle = nil }
        expectedSelection = nil
        session.selection = selection
        if selection.length > 0 { session.inspected = nil }
        refreshStyleBar()
    }

    // MARK: Redrawing

    func restyle(_ range: NSRange) {
        guard let view else { return }
        let storage = view.textStorage
        let clamped = NSIntersectionRange(range, NSRange(location: 0, length: storage.length))
        guard clamped.length > 0, storage.length == session.doc.utf16Count else { return }
        renderer.restyle(storage, session.doc, session.ledger, clamped)
        if let highlight, NSIntersectionRange(highlight, clamped).length > 0 {
            let shown = NSIntersectionRange(highlight, NSRange(location: 0, length: storage.length))
            storage.addAttribute(.backgroundColor, value: UIColor.tintColor.withAlphaComponent(0.45), range: shown)
        }
    }

    func typingStyleChanged() {
        guard let view else { return }
        let style = session.pendingStyle ?? session.doc.style(at: session.doc.pos(utf16: view.selectedRange.location))
        view.typingAttributes = renderer.attributes(style: style, trust: nil)
        refreshStyleBar()
    }

    // MARK: Metadata for the selection

    /// The text the metadata panel would open on: the selection, or with
    /// only a caret the character before it. Nil if that is no text at all.
    private func inspectable(_ selection: NSRange) -> NSRange? {
        guard let view else { return nil }
        let text = view.textStorage.string as NSString
        var range = NSIntersectionRange(selection, NSRange(location: 0, length: text.length))
        if selection.length == 0 {
            guard selection.location > 0, selection.location <= text.length else { return nil }
            range = text.rangeOfComposedCharacterSequence(at: selection.location - 1)
        }
        let cells = session.doc.cells(session.doc.pos(utf16: range.location), session.doc.pos(utf16: NSMaxRange(range)))
        return cells.isEmpty ? nil : range
    }

    /// Open the metadata panel on the selected text. The selection itself
    /// goes (the text stops being editable, and with that the system stops
    /// drawing it), so the text is marked as the thing being inspected.
    func inspectSelection() {
        guard let view, let range = inspectable(view.selectedRange) else { return }
        view.selectedRange = NSRange(location: NSMaxRange(range), length: 0)
        session.selection = view.selectedRange
        session.inspected = range
        session.inspecting = true
    }

    /// The menu over selected text gains "Metadata", ahead of the system's
    /// own commands: select a word or a paragraph, and ask how it got here.
    func textView(_ textView: UITextView, editMenuForTextIn range: NSRange, suggestedActions: [UIMenuElement]) -> UIMenu? {
        guard !session.inspecting, inspectable(range) != nil else { return nil }
        let metadata = UIAction(title: "Metadata", image: UIImage(systemName: "info.circle")) { [weak self] _ in
            self?.inspectSelection()
        }
        return UIMenu(children: [metadata] + suggestedActions)
    }

    // MARK: Tapping a character

    @objc func tapped(_ recognizer: UITapGestureRecognizer) {
        guard let view, session.inspecting, recognizer.state == .ended else { return }
        let hit = character(at: recognizer.location(in: view), in: view)
        view.selectedRange = NSRange(location: hit?.location ?? view.selectedRange.location, length: 0)
        session.selection = view.selectedRange
        session.inspected = hit
    }

    /// The character drawn under a point, if there is one there. The
    /// nearest caret position is between two characters; it is the one
    /// whose box holds the point. (`characterRange(at:)` would be the
    /// call for this, but it finds nothing in a TextKit 2 text view.)
    private func character(at point: CGPoint, in view: UITextView) -> NSRange? {
        guard let nearest = view.closestPosition(to: point) else { return nil }
        let text = view.textStorage.string as NSString
        let caret = view.offset(from: view.beginningOfDocument, to: nearest)
        for index in [caret, caret - 1] where index >= 0 && index < text.length {
            let range = text.rangeOfComposedCharacterSequence(at: index)
            // The line break between two blocks is not a character.
            guard session.doc.cell(utf16: range.location) != nil,
                  let start = view.position(from: view.beginningOfDocument, offset: range.location),
                  let end = view.position(from: start, offset: range.length),
                  let textRange = view.textRange(from: start, to: end)
            else { continue }
            if view.firstRect(for: textRange).insetBy(dx: -1, dy: -3).contains(point) { return range }
        }
        return nil
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        true
    }

    /// Only the first tap of a run is a tap on a character. The second and
    /// third are the system selecting a word or a paragraph, and that
    /// selection is what gets inspected: leave it alone.
    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        touch.tapCount <= 1
    }

    // MARK: The bar above the keyboard

    func makeStyleBar() -> UIToolbar {
        let bar = UIToolbar(frame: CGRect(x: 0, y: 0, width: 320, height: 44))
        let styles: [(Style, String, String)] = [
            (.bold, "bold", "Bold"), (.italic, "italic", "Italic"),
            (.underline, "underline", "Underline"), (.strike, "strikethrough", "Strikethrough"),
        ]
        styleButtons = styles.map { style, symbol, label in
            let item = UIBarButtonItem(
                image: UIImage(systemName: symbol), primaryAction: UIAction { [weak self] _ in
                    self?.session.toggle(style)
                    self?.refreshStyleBar()
                }
            )
            item.accessibilityLabel = label
            item.accessibilityIdentifier = "style-\(symbol)"
            return (style, item)
        }
        // As on the desktop's toolbar: the styles, then the way to the record
        // behind the selected text (or the character before the caret).
        let metadata = UIBarButtonItem(
            image: UIImage(systemName: "info.circle"), primaryAction: UIAction { [weak self] _ in
                self?.inspectSelection()
            }
        )
        metadata.accessibilityLabel = "Metadata"
        metadata.accessibilityIdentifier = "style-metadata"
        let done = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak self] _ in
            self?.view?.resignFirstResponder()
        })
        done.accessibilityIdentifier = "keyboard-done"
        bar.items = styleButtons.map(\.1) + [.fixedSpace(12), metadata, UIBarButtonItem(systemItem: .flexibleSpace), done]
        bar.sizeToFit()
        styleBar = bar
        return bar
    }

    private func refreshStyleBar() {
        for (style, item) in styleButtons {
            item.isSelected = session.isOn(style)
        }
    }
}
