// Local persistence. A document is a plain directory, the same one the
// desktop app keeps (`crates/app/src/store.rs`):
//
//     <name>.htedoc/
//       document.json     blocks, text, styles, and each character's record id
//       ledger.jsonl      one input record per line (append-only; a record
//                         that changes later is appended again, last line wins)
//       segments.jsonl    one media segment description per line
//       media/audio/*.wav
//       media/video/*/    JPEG frames
//       media/motion/*.json
//
// Nothing leaves this directory.

import Foundation

public struct Loaded {
    public var doc = Doc()
    public var records: [Record] = []
    public var segments: [Segment] = []
    /// Problems worth telling the user about (unreadable files). Loading
    /// never fails outright: what can be read is used.
    public var warnings: [String] = []
}

public struct DocumentStore {
    public let directory: URL

    public var mediaDirectory: URL { directory.appendingPathComponent("media") }

    private var documentURL: URL { directory.appendingPathComponent("document.json") }

    public static func open(_ directory: URL) throws -> (DocumentStore, Loaded) {
        let files = FileManager.default
        try files.createDirectory(at: directory, withIntermediateDirectories: true)
        let store = DocumentStore(directory: directory)
        var loaded = Loaded()

        // Unreadable is not the same as absent: a document that is there
        // but cannot be read must never be taken for a new, empty one and
        // saved over.
        if let bytes = try read(store.documentURL) {
            do {
                loaded.doc = try JSONDecoder().decode(Doc.self, from: bytes)
            } catch {
                // Never overwrite a document we could not read.
                let backup = directory.appendingPathComponent("document.unreadable-\(Int(Date().timeIntervalSince1970)).json")
                try files.moveItem(at: store.documentURL, to: backup)
                loaded.warnings.append("document.json could not be read; it was kept as \(backup.lastPathComponent)")
            }
        }

        let (records, badRecords): ([Record], Int) = try readLines(directory.appendingPathComponent("ledger.jsonl"))
        if badRecords > 0 {
            loaded.warnings.append("\(badRecords) unreadable line(s) in ledger.jsonl were skipped")
        }
        // Later lines supersede earlier ones for the same id.
        var byID: [RecordID: Record] = [:]
        for record in records { byID[record.id] = record }
        loaded.records = byID.values.sorted { $0.id < $1.id }

        let (segments, badSegments): ([Segment], Int) = try readLines(directory.appendingPathComponent("segments.jsonl"))
        if badSegments > 0 {
            loaded.warnings.append("\(badSegments) unreadable line(s) in segments.jsonl were skipped")
        }
        loaded.segments = segments
        return (store, loaded)
    }

    /// Replace `document.json` atomically: a crash mid-write leaves the
    /// previous version intact.
    public func save(_ doc: Doc) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        var bytes = try encoder.encode(doc)
        bytes.append(0x0A)
        try bytes.write(to: documentURL, options: .atomic)
    }

    public func append(_ records: [Record]) throws {
        try appendLines(records, to: directory.appendingPathComponent("ledger.jsonl"))
    }

    public func append(_ segments: [Segment]) throws {
        try appendLines(segments, to: directory.appendingPathComponent("segments.jsonl"))
    }

    private func appendLines<T: Encodable>(_ items: [T], to url: URL) throws {
        guard !items.isEmpty else { return }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        var buffer = Data()
        for item in items {
            buffer.append(try encoder.encode(item))
            buffer.append(0x0A)
        }
        // One write per batch keeps lines whole even if the process dies.
        if !FileManager.default.fileExists(atPath: url.path) {
            FileManager.default.createFile(atPath: url.path, contents: nil)
        }
        let handle = try FileHandle(forWritingTo: url)
        defer { try? handle.close() }
        try handle.seekToEnd()
        try handle.write(contentsOf: buffer)
    }

    /// A file's bytes, or nil if there is no such file. Any other failure
    /// to read it is an error.
    private static func read(_ url: URL) throws -> Data? {
        do {
            return try Data(contentsOf: url)
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
            return nil
        }
    }

    /// The parsed lines and the number of lines that failed to parse.
    private static func readLines<T: Decodable>(_ url: URL) throws -> ([T], Int) {
        guard let bytes = try read(url) else { return ([], 0) }
        let decoder = JSONDecoder()
        var items: [T] = []
        var bad = 0
        for line in bytes.split(separator: 0x0A) {
            if line.allSatisfy({ $0 == 0x20 || $0 == 0x0D || $0 == 0x09 }) { continue }
            if let item = try? decoder.decode(T.self, from: Data(line)) {
                items.append(item)
            } else {
                bad += 1
            }
        }
        return (items, bad)
    }
}

// MARK: - Where media comes from

/// The files behind a document's or an export's segments.
public protocol MediaSource {
    /// The bytes of a file, by its path relative to the media directory.
    func data(at path: String) -> Data?
}

/// A document's media directory.
public struct DirectoryMedia: MediaSource {
    public let root: URL

    public init(root: URL) {
        self.root = root
    }

    public func data(at path: String) -> Data? {
        guard Export.isPlainRelative(path) else { return nil }
        return FileManager.default.contents(atPath: root.appendingPathComponent(path).path)
    }
}

/// The media embedded in an export, decoded a file at a time as it is asked
/// for: an export can hold far more than is worth unpacking up front.
public struct EmbeddedMedia: MediaSource {
    private let files: [String: String]

    public init(_ payload: Payload) {
        files = Dictionary(payload.media.map { ($0.path, $0.data) }, uniquingKeysWith: { first, _ in first })
    }

    public func data(at path: String) -> Data? {
        files[path].flatMap { Data(base64Encoded: $0) }
    }
}
