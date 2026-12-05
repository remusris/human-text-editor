// The ledger's records: one per input the editor consumed.
//
// These are the desktop app's types (`crates/app/src/provenance.rs`,
// `crates/sysevents/src/types.rs`, `crates/sysevents/src/correlate.rs`),
// field for field, so that either app reads the other's records. The key
// layers below the application exist on the desktop only; they are here to
// be read and shown, never written.

import Foundation

public enum InputKind: String, Codable, Sendable {
    /// Text or an editing command produced directly by a key press.
    case key = "Key"
    /// Clipboard contents.
    case paste = "Paste"
    /// Text that arrived with no key press behind it: dictation, a
    /// suggestion, a swiped word, a replacement the keyboard made.
    case noKeyEvent = "NoKeyEvent"
    /// One character from the on-screen keyboard. The system reports the
    /// text and not the touch that typed it.
    case touch = "Touch"
}

public enum Verdict: String, Codable, Sendable {
    case pending = "Pending"
    case hardware = "Hardware"
    case unverified = "Unverified"
    case synthetic = "Synthetic"
}

public enum HidLink: String, Codable, Sendable {
    case exact = "Exact"
    case remapped = "Remapped"
    case autorepeat = "Autorepeat"
}

public enum KeyPhase: String, Codable, Sendable {
    case down = "Down"
    case up = "Up"
    case flagsChanged = "FlagsChanged"
}

/// A keyboard, as the desktop's device layer describes it.
public struct HidDevice: Codable, Equatable, Sendable {
    public var registryID: UInt64
    public var vendorID: UInt32
    public var productID: UInt32
    public var product: String
    public var manufacturer: String
    public var transport: String
    public var locationID: UInt32
    public var builtIn: Bool
    public var virtualDevice: Bool

    enum CodingKeys: String, CodingKey {
        case registryID = "registry_id"
        case vendorID = "vendor_id"
        case productID = "product_id"
        case product, manufacturer, transport
        case locationID = "location_id"
        case builtIn = "built_in"
        case virtualDevice = "virtual_device"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        registryID = try c.decode(UInt64.self, forKey: .registryID)
        vendorID = try c.decode(UInt32.self, forKey: .vendorID)
        productID = try c.decode(UInt32.self, forKey: .productID)
        product = try c.decode(String.self, forKey: .product)
        manufacturer = try c.decode(String.self, forKey: .manufacturer)
        transport = try c.decode(String.self, forKey: .transport)
        locationID = try c.decode(UInt32.self, forKey: .locationID)
        builtIn = try c.decode(Bool.self, forKey: .builtIn)
        virtualDevice = try c.decodeIfPresent(Bool.self, forKey: .virtualDevice) ?? false
    }
}

/// Desktop layer 0: one key transition reported by a keyboard device.
public struct HidKeyEvent: Codable, Equatable, Sendable {
    public var seq: UInt64
    public var uptimeNs: UInt64
    public var usagePage: UInt32
    public var usage: UInt32
    public var pressed: Bool
    public var device: HidDevice

    enum CodingKeys: String, CodingKey {
        case seq
        case uptimeNs = "uptime_ns"
        case usagePage = "usage_page"
        case usage, pressed, device
    }
}

/// The fields of a Quartz event that say where a key event came from (macOS).
public struct CgKeyFields: Codable, Equatable, Sendable {
    public var uptimeNs: UInt64
    public var flags: UInt64
    public var autorepeat: Bool
    public var keyboardType: Int64
    public var sourceStateID: Int64
    public var sourcePid: Int64
    public var sourceUid: Int64
    public var sourceUserData: Int64

    enum CodingKeys: String, CodingKey {
        case uptimeNs = "uptime_ns"
        case flags, autorepeat
        case keyboardType = "keyboard_type"
        case sourceStateID = "source_state_id"
        case sourcePid = "source_pid"
        case sourceUid = "source_uid"
        case sourceUserData = "source_user_data"
    }
}

/// Desktop layer 1: a key event as the macOS window server received it.
public struct TapKeyEvent: Codable, Equatable, Sendable {
    public var seq: UInt64
    public var phase: KeyPhase
    public var keycode: UInt16
    public var cg: CgKeyFields
}

/// Layer 2: the key event delivered to the application. On iOS this is a
/// `UIPress` from a hardware keyboard; the on-screen keyboard delivers none.
public struct AppKeyEvent: Codable, Equatable, Sendable {
    public var seq: UInt64
    public var phase: KeyPhase
    /// macOS virtual keycode, which is the name for a key at this layer on
    /// every platform (see `Keymap`).
    public var keycode: UInt16
    public var uptimeNs: UInt64
    public var modifierFlags: UInt64
    public var characters: String?
    public var charactersIgnoringModifiers: String?
    public var isRepeat: Bool
    public var windowNumber: Int64
    public var cg: CgKeyFields?

    enum CodingKeys: String, CodingKey {
        case seq, phase, keycode
        case uptimeNs = "uptime_ns"
        case modifierFlags = "modifier_flags"
        case characters
        case charactersIgnoringModifiers = "characters_ignoring_modifiers"
        case isRepeat = "is_repeat"
        case windowNumber = "window_number"
        case cg
    }

    public init(
        seq: UInt64, phase: KeyPhase, keycode: UInt16, uptimeNs: UInt64, modifierFlags: UInt64,
        characters: String?, charactersIgnoringModifiers: String?, isRepeat: Bool = false,
        windowNumber: Int64 = 0, cg: CgKeyFields? = nil
    ) {
        self.seq = seq
        self.phase = phase
        self.keycode = keycode
        self.uptimeNs = uptimeNs
        self.modifierFlags = modifierFlags
        self.characters = characters
        self.charactersIgnoringModifiers = charactersIgnoringModifiers
        self.isRepeat = isRepeat
        self.windowNumber = windowNumber
        self.cg = cg
    }

    /// The best timestamp for the moment the application got the event.
    public var matchNs: UInt64 { cg?.uptimeNs ?? uptimeNs }
}

/// One key press, seen at every layer that observed it.
public struct KeyChain: Codable, Equatable, Sendable {
    public var appDown: AppKeyEvent
    public var tapDown: TapKeyEvent?
    public var hidDown: HidKeyEvent?
    public var hidLink: HidLink?
    public var appUp: AppKeyEvent?
    public var tapUp: TapKeyEvent?
    public var hidUp: HidKeyEvent?

    enum CodingKeys: String, CodingKey {
        case appDown = "app_down"
        case tapDown = "tap_down"
        case hidDown = "hid_down"
        case hidLink = "hid_link"
        case appUp = "app_up"
        case tapUp = "tap_up"
        case hidUp = "hid_up"
    }

    public init(appDown: AppKeyEvent) {
        self.appDown = appDown
    }

    private var hidIsThisPress: Bool {
        hidLink == .exact || hidLink == .remapped
    }

    /// The earliest moment this key press is known to have existed.
    public var originNs: UInt64 {
        if let hid = hidDown, hidIsThisPress { return hid.uptimeNs }
        return tapDown?.cg.uptimeNs ?? appDown.matchNs
    }

    /// How long the key was held, from the lowest layer that saw both edges.
    public var dwellNs: UInt64? {
        if let down = hidDown, let up = hidUp, hidIsThisPress {
            return up.uptimeNs >= down.uptimeNs ? up.uptimeNs - down.uptimeNs : 0
        }
        if let down = tapDown, let up = tapUp {
            return up.cg.uptimeNs >= down.cg.uptimeNs ? up.cg.uptimeNs - down.cg.uptimeNs : 0
        }
        guard let up = appUp else { return nil }
        return up.matchNs >= appDown.matchNs ? up.matchNs - appDown.matchNs : 0
    }
}

/// Desktop layer 3: what its UI toolkit reported for the key press.
public struct GpuiKey: Codable, Equatable, Sendable {
    public var keystroke: String
    public var keyChar: String?
    public var uptimeNs: UInt64

    enum CodingKeys: String, CodingKey {
        case keystroke
        case keyChar = "key_char"
        case uptimeNs = "uptime_ns"
    }
}

/// Where one key press sits inside a media segment.
public struct ClipRef: Codable, Equatable, Hashable, Sendable {
    /// `Segment.id`. Ids are unique per kind, not across kinds.
    public var segment: UInt64
    /// Milliseconds from the start of the segment to the key press.
    public var offsetMs: UInt32

    enum CodingKeys: String, CodingKey {
        case segment
        case offsetMs = "offset_ms"
    }

    public init(segment: UInt64, offsetMs: UInt32) {
        self.segment = segment
        self.offsetMs = offsetMs
    }
}

/// The media recorded around one key press. A field is nil when that kind of
/// capture was off, or not delivering, at the time.
public struct KeystrokeMedia: Codable, Equatable, Sendable {
    public var audio: ClipRef?
    public var video: ClipRef?
    public var motion: ClipRef?

    public init(audio: ClipRef? = nil, video: ClipRef? = nil, motion: ClipRef? = nil) {
        self.audio = audio
        self.video = video
        self.motion = motion
    }

    public var isEmpty: Bool { audio == nil && video == nil && motion == nil }
}

public struct Record: Codable, Equatable, Identifiable, Sendable {
    public var id: RecordID
    public var kind: InputKind
    /// What the editor did with it: `insert`, `backspace`, `newline`, `paste`, ...
    public var action: String
    /// The text this input put into the document (may be empty).
    public var text: String
    /// Wall-clock time of the input, unix milliseconds.
    public var unixMs: UInt64
    /// Uptime at which the editor applied it.
    public var handledUptimeNs: UInt64
    public var gpui: GpuiKey?
    /// The key press at every layer that saw it. Nil when there was no key.
    public var chain: KeyChain?
    public var verdict: Verdict
    public var reasons: [String]
    public var media: KeystrokeMedia

    enum CodingKeys: String, CodingKey {
        case id, kind, action, text
        case unixMs = "unix_ms"
        case handledUptimeNs = "handled_uptime_ns"
        case gpui, chain, verdict, reasons, media
    }

    public init(
        id: RecordID, kind: InputKind, action: String, text: String = "", unixMs: UInt64,
        handledUptimeNs: UInt64, chain: KeyChain? = nil, verdict: Verdict = .unverified,
        reasons: [String] = [], media: KeystrokeMedia = KeystrokeMedia()
    ) {
        self.id = id
        self.kind = kind
        self.action = action
        self.text = text
        self.unixMs = unixMs
        self.handledUptimeNs = handledUptimeNs
        self.chain = chain
        self.verdict = verdict
        self.reasons = reasons
        self.media = media
    }

    public var trust: Trust {
        switch kind {
        case .paste: return .pasted
        case .noKeyEvent: return .noKeyEvent
        case .touch: return .touch
        case .key:
            switch verdict {
            case .hardware: return .hardware
            case .unverified: return .unverified
            case .pending: return .pending
            case .synthetic: return .synthetic
            }
        }
    }

    /// Whether this is one press of a key, a keyboard's or the on-screen
    /// keyboard's. Media is recorded around these and nothing else.
    public var isKeyPress: Bool { chain != nil || kind == .touch }

    /// The moment the input began, at the lowest layer that saw it.
    public var originNs: UInt64 { chain?.originNs ?? handledUptimeNs }
}

/// How a character should be presented: the record's kind and verdict folded
/// into one judgement. The same seven the desktop has, plus the on-screen
/// keyboard.
public enum Trust: CaseIterable, Hashable, Sendable {
    case hardware, unverified, touch, pending, synthetic, pasted, noKeyEvent, unknown

    public var label: String {
        switch self {
        case .hardware: return "Hardware keystroke"
        case .unverified: return "Keystroke, hardware not verified"
        case .touch: return "On-screen keyboard"
        case .pending: return "Verifying…"
        case .synthetic: return "Synthetic key event"
        case .pasted: return "Pasted"
        case .noKeyEvent: return "Inserted without a key press"
        case .unknown: return "No record"
        }
    }

    public var short: String {
        switch self {
        case .hardware: return "hardware"
        case .unverified: return "unverified"
        case .touch: return "on-screen"
        case .pending: return "verifying"
        case .synthetic: return "synthetic"
        case .pasted: return "pasted"
        case .noKeyEvent: return "no key press"
        case .unknown: return "no record"
        }
    }
}

// MARK: - Ledger

/// Every record of a document, and which of them still need writing to disk.
public struct Ledger: Sendable {
    private var records: [RecordID: Record] = [:]
    private var nextID: RecordID = 1
    private var unsaved: [RecordID] = []

    /// A ledger continuing from records loaded from disk. `minNextID` must be
    /// above every record id the document refers to, so that ids are never
    /// reused even if the ledger file lost its tail.
    public init(loaded: [Record] = [], minNextID: RecordID = 0) {
        for record in loaded { records[record.id] = record }
        let maxLoaded = loaded.map(\.id).max() ?? 0
        nextID = max(maxLoaded.saturatingAdd(1), minNextID, 1)
    }

    public subscript(id: RecordID) -> Record? { records[id] }

    public var count: Int { records.count }

    /// Every record, ordered by id.
    public var recordsByID: [Record] {
        records.values.sorted { $0.id < $1.id }
    }

    public func trust(_ id: RecordID) -> Trust {
        records[id]?.trust ?? .unknown
    }

    /// Add a record, giving it the next free id.
    @discardableResult
    public mutating func push(_ make: (RecordID) -> Record) -> RecordID {
        let id = nextID
        nextID = nextID.saturatingAdd(1)
        var record = make(id)
        record.id = id
        records[id] = record
        unsaved.append(id)
        return id
    }

    /// Change a record after it was (possibly) already saved.
    public mutating func update(_ id: RecordID, _ change: (inout Record) -> Void) {
        guard var record = records[id] else { return }
        change(&record)
        records[id] = record
        if !unsaved.contains(id) { unsaved.append(id) }
    }

    /// Records that need writing to disk, ordered by id. They go on needing
    /// it until `markSaved` says they were written: a write that fails must
    /// not be the end of them.
    public var unsavedRecords: [Record] {
        Set(unsaved).sorted().compactMap { records[$0] }
    }

    /// The records `unsavedRecords` returned are on disk.
    public mutating func markSaved(_ saved: [Record]) {
        // Only as they were written: one changed since still needs writing.
        let written = Set(saved.filter { records[$0.id] == $0 }.map(\.id))
        unsaved.removeAll { written.contains($0) }
    }

    /// `unsavedRecords` and `markSaved` in one, for when nothing can fail.
    public mutating func takeUnsaved() -> [Record] {
        let taken = unsavedRecords
        unsaved.removeAll()
        return taken
    }

    /// The nearest earlier record that satisfies `wanted`, looking back a
    /// bounded distance.
    public func previous(before id: RecordID, where wanted: (Record) -> Bool) -> Record? {
        guard id > 1 else { return nil }
        var candidate = id - 1
        var looked = 0
        while candidate >= 1, looked < 64 {
            if let record = records[candidate], wanted(record) { return record }
            candidate -= 1
            looked += 1
        }
        return nil
    }
}
