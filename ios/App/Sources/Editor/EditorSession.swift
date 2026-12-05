import HTECore
import UIKit

struct SegmentKey: Hashable {
    var kind: MediaKind
    var id: UInt64
}

/// What a read-only view of an export shows about where it came from.
struct Viewing {
    var title: String
    /// Of the key that signed the export (checked, not taken from the file).
    var fingerprint: String
    var exportedUnixMs: UInt64
    var mediaIncluded: Bool
    /// What recorded it, when the export says.
    var recordedOn: Source?
}

/// How an edit reached the text view.
enum EditSource {
    /// Through the text input system: the on-screen keyboard, or a hardware
    /// key if one is down that accounts for it.
    case textInput
    case paste
    case dictation
    /// A menu command that removes or rewrites text (Cut, Replace…).
    case command(String)
    /// The text changed without the text view saying how. Seen after the
    /// fact, by comparing.
    case unobserved(String)
}

/// A hardware key that went down and has not been let go of, or was let go
/// of so recently that text may still arrive for it.
private struct HeldKey {
    var event: AppKeyEvent
    var usage: UInt32
    /// The records of the edits this press caused: the first, and one for
    /// each repeat while the key stayed down.
    var records: [RecordID] = []
    var released = false
    /// What it last typed, and when: a held key repeats that, and soon.
    var lastText: String?
    var lastUseNs: UInt64 = 0

    /// Whether this is a key that puts a character in the text, as opposed
    /// to an arrow, Escape or a function key (which report a name, or a
    /// control character, as what they "type").
    var typesCharacters: Bool {
        guard let characters = event.characters, characters.count == 1, let scalar = characters.unicodeScalars.first else {
            return false
        }
        return scalar.properties.generalCategory != .control && scalar.properties.generalCategory != .privateUse
    }
}

/// One open document, or one export being viewed: the text, the record
/// behind every character, the media around the key presses, and (for a
/// document) the capture that is adding to all three.
@MainActor
final class EditorSession {
    let name: String
    private(set) var doc: Doc { didSet { revision += 1 } }
    private(set) var ledger: Ledger { didSet { revision += 1 } }
    private(set) var segments: [SegmentKey: Segment] = [:] { didSet { revision += 1 } }
    /// Goes up with every change to the text, the records or the segments.
    private(set) var revision = 0 { didSet { changed() } }
    let media: MediaSource
    /// Set when this is a read-only view of an export.
    let viewing: Viewing?
    let capture: CaptureController?

    var warnings: [String] { didSet { changed() } }
    /// Outcome of the last export.
    var notice: String? { didSet { changed() } }
    var showTrust = false { didSet { changed() } }
    /// The metadata panel is open: the text is for reading and tapping.
    var inspecting = false {
        didSet {
            // What was being looked at is forgotten with the panel.
            if !inspecting { inspected = nil }
            changed()
        }
    }
    /// The text view's selection, in UTF-16 units of `doc.flatText`.
    var selection = NSRange(location: 0, length: 0) { didSet { changed() } }
    /// The text being inspected, when it is not the selection: the character
    /// that was tapped, or the selection the panel was opened on.
    var inspected: NSRange? { didSet { changed() } }
    /// Formatting toggled with no selection, applied to the next typed text.
    var pendingStyle: Style?

    /// Called after anything the screen shows has changed: once for however
    /// many changes one turn of the run loop made.
    var onChange: (() -> Void)?
    private var changePending = false

    private let store: DocumentStore?
    private let recorder: SegmentRecorder?
    private var heldKeys: [HeldKey] = []
    private var nextKeySeq: UInt64 = 1
    private var dirtySince: Date?
    /// Segments whose descriptions are not on disk yet.
    private var unsavedSegments: [Segment] = []
    private var ticker: Task<Void, Never>?
    private var closed = false
    /// The text view showing this session, for changes it has to be told of.
    weak var textView: EditorTextController?

    var isReadOnly: Bool { viewing != nil }

    private func changed() {
        guard !changePending else { return }
        changePending = true
        DispatchQueue.main.async { [weak self] in
            self?.changePending = false
            self?.onChange?()
        }
    }

    // MARK: Opening

    /// Open (or create) a document directory.
    init(document entry: LibraryEntry) throws {
        let (store, loaded) = try DocumentStore.open(entry.url)
        name = entry.name
        doc = loaded.doc
        // Never hand out a record id the document already refers to.
        let maxOrigin = loaded.doc.blocks
            .flatMap { $0.cells.map(\.origin) + [$0.origin] }
            .max() ?? 0
        ledger = Ledger(loaded: loaded.records, minNextID: maxOrigin.saturatingAdd(1))
        warnings = loaded.warnings
        self.store = store
        viewing = nil
        media = DirectoryMedia(root: store.mediaDirectory)

        var config = RecorderConfig()
        for kind in MediaKind.allCases {
            config.firstSegment[kind] = (loaded.segments.filter { $0.kind == kind }.map(\.id).max() ?? 0).saturatingAdd(1)
        }
        let recorder = SegmentRecorder(root: store.mediaDirectory, config: config)
        self.recorder = recorder
        capture = CaptureController(recorder: recorder)
        for segment in loaded.segments {
            segments[SegmentKey(kind: segment.kind, id: segment.id)] = segment
        }
        capture?.onChange = { [weak self] in self?.changed() }
        ticker = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(250))
                self?.tick()
            }
        }
    }

    /// A read-only view of an export whose signature has been checked. No
    /// document directory, no capture.
    init(viewing verified: Verified, named name: String) {
        let payload = verified.payload
        self.name = name
        doc = payload.doc
        ledger = Ledger(loaded: payload.records)
        warnings = []
        store = nil
        recorder = nil
        capture = nil
        media = EmbeddedMedia(payload)
        viewing = Viewing(
            title: payload.title, fingerprint: verified.fingerprint, exportedUnixMs: payload.exportedUnixMs,
            mediaIncluded: payload.mediaIncluded, recordedOn: payload.source
        )
        for segment in payload.segments {
            segments[SegmentKey(kind: segment.kind, id: segment.id)] = segment
        }
        // An export is there to be inspected.
        inspecting = true
    }

    // MARK: Editing

    struct AppliedEdit {
        /// Where the new text sits afterwards, in UTF-16 units.
        var inserted: NSRange
        var style: Style
        var trust: Trust
    }

    /// Apply an edit the text view is about to make: `text` replaces `range`
    /// of the flat text. Records the input and returns what was inserted.
    @discardableResult
    func applyEdit(range: NSRange, text: String, source: EditSource) -> AppliedEdit? {
        guard !isReadOnly, !closed else { return nil }
        let now = Clock.uptimeNs()
        let at = doc.pos(utf16: range.location)
        let style = pendingStyle ?? doc.style(at: at)
        let replacesSelection = range == selection
            || (range.length == 0 && selection.length == 0 && range.location == selection.location)

        var record = Record(id: 0, kind: .noKeyEvent, action: "insert", text: text, unixMs: Clock.unixMs(forUptimeNs: now), handledUptimeNs: now)
        var heldIndex: Int?
        switch source {
        case .paste:
            record.kind = .paste
            record.action = "paste"
        case .dictation:
            record.action = "dictation"
            record.reasons = ["Dictated: the text came from speech recognition, not from keys"]
        case .command(let action):
            record.action = action
        case .unobserved(let action):
            record.action = action
            record.reasons = ["The text changed without the system reporting an edit; it was noticed afterwards"]
        case .textInput:
            let action = text.isEmpty ? "backspace" : (text == "\n" ? "newline" : "insert")
            if let index = heldKey(for: text, now: now) {
                // A hardware keyboard: this press, or the key still held
                // down repeating.
                heldIndex = index
                var event = heldKeys[index].event
                if !heldKeys[index].records.isEmpty {
                    event.isRepeat = true
                    event.uptimeNs = now
                }
                record.kind = .key
                record.action = action
                record.chain = KeyChain(appDown: event)
                record.verdict = .unverified
                record.unixMs = Clock.unixMs(forUptimeNs: event.uptimeNs)
                record.reasons = ["iOS does not let an app observe the keyboard below UIKit, so a physical key press cannot be confirmed"]
                if text.count == 1, text != "\n", text != "\t", let reported = event.characters, reported != text {
                    record.reasons.append("The key reports “\(reported)”; what arrived is “\(text)” (capitalised by the system, or a layout between the two)")
                }
                record.media = recorder?.keystroke(event.uptimeNs) ?? KeystrokeMedia()
            } else if text.isEmpty || (text.count == 1 && replacesSelection) {
                // One tap on the on-screen keyboard can do this, and nothing
                // says it did not.
                record.kind = .touch
                record.action = action
                record.reasons = ["On-screen keyboard: iOS reports the text, not the touch that typed it"]
                record.media = recorder?.keystroke(now) ?? KeystrokeMedia()
                #if targetEnvironment(simulator)
                capture?.simulateTap()
                #endif
            } else {
                // More than a tap's worth: a suggestion, a swiped word, a
                // text replacement, an autocorrection.
                record.action = replacesSelection ? "insert" : "replace"
                record.reasons = [
                    replacesSelection
                        ? "The keyboard delivered several characters at once (a suggestion, a swiped word, a text replacement)"
                        : "The keyboard replaced text that was not selected (an autocorrection)",
                ]
            }
        }

        let id = ledger.push { _ in record }
        if let heldIndex {
            heldKeys[heldIndex].records.append(id)
            heldKeys[heldIndex].lastText = text
            heldKeys[heldIndex].lastUseNs = now
        }
        let (from, to) = doc.replace(utf16: range.location..<(range.location + range.length), with: text, style: style, origin: id)
        let start = doc.utf16(of: from)
        markDirty()
        return AppliedEdit(
            inserted: NSRange(location: start, length: doc.utf16(of: to) - start),
            style: style, trust: record.trust
        )
    }

    /// Turn a style on or off: over the selection, or for what is typed next.
    func toggle(_ flag: Style) {
        guard !isReadOnly, !closed else { return }
        if selection.length == 0 {
            var style = pendingStyle ?? doc.style(at: doc.pos(utf16: selection.location))
            style.formSymmetricDifference(flag)
            pendingStyle = style
            textView?.typingStyleChanged()
            return
        }
        let from = doc.pos(utf16: selection.location)
        let to = doc.pos(utf16: NSMaxRange(selection))
        doc.setStyle(from, to, flag, on: !doc.allStyled(from, to, flag))
        markDirty()
        textView?.restyle(selection)
    }

    /// Whether a style button should show as on.
    func isOn(_ flag: Style) -> Bool {
        if selection.length == 0 {
            return (pendingStyle ?? doc.style(at: doc.pos(utf16: selection.location))).contains(flag)
        }
        return doc.allStyled(doc.pos(utf16: selection.location), doc.pos(utf16: NSMaxRange(selection)), flag)
    }

    // MARK: Hardware keys

    /// How long after a hardware key goes down text is still taken to be its.
    private static let keyToTextNs: UInt64 = 300_000_000
    /// How long a held key may go without repeating and still be repeating.
    /// The longest delay iOS offers before a key starts to repeat is 2 s.
    private static let repeatGapNs: UInt64 = 2_500_000_000
    /// How long a key can be down with nothing coming of it before it is
    /// taken to have been let go of unseen.
    private static let stuckKeyNs: UInt64 = 10_000_000_000

    /// A key on a hardware keyboard went down.
    func keyDown(usage: UInt32, characters: String, charactersIgnoringModifiers: String, modifierFlags: UInt64, timestamp: TimeInterval) {
        guard !isReadOnly, !Keymap.isModifier(usage: usage) else { return }
        let now = Clock.uptimeNs()
        let event = AppKeyEvent(
            seq: nextKeySeq, phase: .down, keycode: Keymap.keycode(forUsage: usage),
            uptimeNs: Clock.plausible(Clock.ns(fromSeconds: timestamp), now: now, maxAgeNs: 2_000_000_000, fallback: now),
            modifierFlags: modifierFlags, characters: characters, charactersIgnoringModifiers: charactersIgnoringModifiers
        )
        nextKeySeq += 1
        // Forget presses that are over, and presses whose release never
        // came (the keyboard went away with a key down): left in, such a
        // key would go on claiming text for ever.
        heldKeys.removeAll { key in
            let quietSince = max(key.event.uptimeNs, key.lastUseNs)
            return now > quietSince + (key.released ? EditorSession.keyToTextNs : EditorSession.stuckKeyNs)
        }
        heldKeys.append(HeldKey(event: event, usage: usage))
    }

    /// A key on a hardware keyboard was let go of.
    func keyUp(usage: UInt32, timestamp: TimeInterval) {
        guard let index = heldKeys.lastIndex(where: { $0.usage == usage && !$0.released }) else { return }
        heldKeys[index].released = true
        guard !heldKeys[index].records.isEmpty else { return }
        let now = Clock.uptimeNs()
        var up = heldKeys[index].event
        up.phase = .up
        up.isRepeat = false
        up.uptimeNs = Clock.plausible(Clock.ns(fromSeconds: timestamp), now: now, maxAgeNs: 2_000_000_000, fallback: now)
        for id in heldKeys[index].records {
            ledger.update(id) { $0.chain?.appUp = up }
        }
        markDirty()
    }

    /// The hardware key that accounts for `text` arriving now, if one does.
    /// This is a match by content and time, not the exact link the desktop
    /// has: iOS does not say which key event text came from.
    ///
    /// A press that has typed nothing yet accounts for text that arrives
    /// within a moment of it: best if it is what the key says it types, but
    /// the system capitalises, and layouts differ from what a key reports,
    /// so one character from a key that types characters is taken for that
    /// key's whatever it is. A key that is still down accounts for more of
    /// what it last typed: it is repeating.
    private func heldKey(for text: String, now: UInt64) -> Int? {
        func does(_ key: HeldKey) -> Bool {
            switch text {
            case "": return key.usage == 0x2A || key.usage == 0x4C
            case "\n": return key.usage == 0x28 || key.usage == 0x58
            case "\t": return key.usage == 0x2B
            default: return false
            }
        }
        if let repeating = heldKeys.lastIndex(where: { key in
            !key.records.isEmpty && !key.released && key.lastText == text
                && now <= key.lastUseNs + EditorSession.repeatGapNs
        }) {
            return repeating
        }
        let fresh = heldKeys.indices.filter { index in
            heldKeys[index].records.isEmpty && now <= heldKeys[index].event.uptimeNs + EditorSession.keyToTextNs
        }
        if text.isEmpty || text == "\n" || text == "\t" {
            return fresh.last { does(heldKeys[$0]) }
        }
        guard text.count == 1 else { return nil }
        let typing = fresh.filter { heldKeys[$0].typesCharacters }
        return typing.last { heldKeys[$0].event.characters == text }
            ?? typing.last { heldKeys[$0].event.characters?.lowercased() == text.lowercased() }
            ?? typing.last
    }

    /// The text view gave up the keyboard. A key that was down then will
    /// send its release somewhere else, if anywhere: it is not held here.
    func releaseAllKeys() {
        for index in heldKeys.indices { heldKeys[index].released = true }
    }

    // MARK: Inspecting

    /// The characters the inspector is about: the selection, else the
    /// character that was tapped, else the one just before the caret. With
    /// them, how many there are in all (only the first few hundred are listed).
    func inspectedCells(limit: Int = 300) -> (cells: [Cell], total: Int) {
        var range = selection
        if range.length == 0 {
            if let inspected {
                range = inspected
            } else if range.location > 0 {
                let previous = (doc.flatText as NSString).rangeOfComposedCharacterSequence(at: range.location - 1)
                range = previous
            } else {
                return ([], 0)
            }
        }
        let cells = doc.cells(doc.pos(utf16: range.location), doc.pos(utf16: NSMaxRange(range))).map(\.cell)
        return (Array(cells.prefix(limit)), cells.count)
    }

    func segment(_ kind: MediaKind, _ clip: ClipRef) -> Segment? {
        segments[SegmentKey(kind: kind, id: clip.segment)]
    }

    /// How many characters of the document there are of each provenance.
    var trustCounts: [(trust: Trust, count: Int)] {
        var tally: [Trust: Int] = [:]
        for block in doc.blocks {
            for cell in block.cells { tally[ledger.trust(cell.origin), default: 0] += 1 }
        }
        return Trust.allCases.compactMap { trust in tally[trust].map { (trust, $0) } }
    }

    // MARK: Saving

    private func markDirty() {
        if dirtySince == nil { dirtySince = Date() }
    }

    /// A few times a second: pick up finished media segments, and save what
    /// has changed once typing pauses.
    private func tick() {
        guard !closed, let store, let recorder else { return }
        collectSegments(from: recorder, into: store)
        if let error = recorder.takeError() { warn(error) }
        capture?.refresh()
        if let dirtySince, Date().timeIntervalSince(dirtySince) > 0.8 {
            save()
        }
    }

    /// Take the segments the recorder has finished, and write their
    /// descriptions. One that could not be written is tried again next time.
    private func collectSegments(from recorder: SegmentRecorder, into store: DocumentStore) {
        let finished = recorder.takeFinished()
        for segment in finished {
            segments[SegmentKey(kind: segment.kind, id: segment.id)] = segment
        }
        unsavedSegments += finished
        guard !unsavedSegments.isEmpty else { return }
        do {
            try store.append(unsavedSegments)
            unsavedSegments = []
        } catch {
            warn("Could not save media segments: \(error.localizedDescription)")
        }
    }

    private func save() {
        guard let store else { return }
        do {
            // Records first: if the app is killed between the two writes, the
            // ledger holds records no character names yet, which is harmless,
            // and never the reverse. They stay unsaved until known to be on disk.
            let records = ledger.unsavedRecords
            try store.append(records)
            ledger.markSaved(records)
            try store.save(doc)
            dirtySince = nil
        } catch {
            // Try again a little later, not on every tick.
            dirtySince = Date()
            warn("Could not save the document: \(error.localizedDescription)")
        }
    }

    /// Everything recorded so far goes to disk: close open media segments
    /// and save. Blocks for as long as the last segment takes to write.
    func flushToDisk() {
        guard let store, let recorder, !closed else { return }
        recorder.flush()
        collectSegments(from: recorder, into: store)
        save()
    }

    /// The app is going to the background: the system is about to take the
    /// camera and the microphone away, and may not bring the app back.
    func suspend() {
        capture?.suspend()
        flushToDisk()
    }

    func resume() {
        capture?.resume()
    }

    /// Save and stop. The session records and writes nothing more.
    func close() {
        guard !closed else { return }
        capture?.stopAll()
        flushToDisk()
        closed = true
        ticker?.cancel()
    }

    func warn(_ message: String) {
        if !warnings.contains(message) { warnings.append(message) }
    }

    // MARK: Exporting

    /// Everything an export needs, taken on the main thread; `write` can
    /// then run off it.
    func exportJob(includeMedia: Bool, signingKey: URL) -> ExportJob? {
        guard !isReadOnly else { return nil }
        flushToDisk()
        let order = MediaKind.allCases
        let listed = segments.values.sorted {
            (order.firstIndex(of: $0.kind)!, $0.id) < (order.firstIndex(of: $1.kind)!, $1.id)
        }
        let payload = Payload(
            title: name,
            exportedUnixMs: UInt64(max(Date().timeIntervalSince1970 * 1000, 0)),
            appVersion: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "",
            doc: doc, records: ledger.recordsByID,
            segments: includeMedia ? listed : [], mediaIncluded: includeMedia,
            source: Device.source
        )
        return ExportJob(payload: payload, media: media, signingKey: signingKey)
    }
}

/// An export ready to be written off the main thread.
struct ExportJob: @unchecked Sendable {
    var payload: Payload
    var media: MediaSource
    var signingKey: URL

    struct Outcome {
        var file: URL
        var notice: String
    }

    func write() throws -> Outcome {
        let identity = try Identity.loadOrCreate(at: signingKey)
        let (data, skipped) = try Export.data(payload, identity: identity) { media.data(at: $0) }
        // A folder of its own, so the file can carry the document's name.
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("exports", isDirectory: true)
        try? FileManager.default.removeItem(at: directory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let file = directory.appendingPathComponent("\(payload.title).\(ExportFormat.fileExtension)")
        try data.write(to: file, options: .atomic)
        var notice = "Exported \(file.lastPathComponent)"
        if !payload.mediaIncluded {
            notice += " · without media"
        } else if !skipped.isEmpty {
            notice += " · \(skipped.count) media segment(s) missing on disk, left out"
        }
        return Outcome(file: file, notice: notice + " · signed by \(identity.fingerprint)")
    }
}

/// What this device calls itself, for the `source` of an export.
enum Device {
    static var source: Source {
        var model = ""
        #if targetEnvironment(simulator)
        model = (ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"] ?? "iPhone") + " (Simulator)"
        #else
        var info = utsname()
        uname(&info)
        model = withUnsafeBytes(of: &info.machine) { raw in
            String(decoding: raw.prefix { $0 != 0 }, as: UTF8.self)
        }
        #endif
        return Source(platform: "ios", device: model, osVersion: UIDevice.current.systemVersion)
    }
}

/// The text view's side of a session: what it has to redraw when the model
/// changes other than by typing.
@MainActor
protocol EditorTextController: AnyObject {
    /// Characters in this range changed style or provenance.
    func restyle(_ range: NSRange)
    /// The style the next typed character will take changed.
    func typingStyleChanged()
}
