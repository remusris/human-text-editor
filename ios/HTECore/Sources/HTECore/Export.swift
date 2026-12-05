// Signed, self-contained exports of a document: the `.hte.json` file both
// apps write and both apps open.
//
//     {
//       "format": "human-text-editor/export",
//       "version": 1,
//       "signature": { "algorithm": "ed25519", "public_key": …, "fingerprint": …, "value": … },
//       "payload": { title, doc, records, segments, media, … }
//     }
//
// The signature covers the exact bytes of `payload` as they appear in the
// file, so any change to them makes it fail. The private half of the key
// never leaves the device that exported; the public half travels in the
// file. See `crates/app/src/export.rs` for the desktop's side of this.

import CryptoKit
import Foundation

public enum ExportFormat {
    public static let name = "human-text-editor/export"
    public static let version = 1
    /// The file extension exports are saved with.
    public static let fileExtension = "hte.json"
    /// Prefixed to the payload before signing, so that a signature made for
    /// an export can never be passed off as a signature over anything else.
    static let domain = Data("human-text-editor export v1\0".utf8)
}

/// The kind of machine an export was recorded on. It decides how the input
/// records are to be read: which layers exist, and what a missing one means.
public struct Source: Codable, Equatable, Sendable {
    /// `macos`, `linux` or `ios`.
    public var platform: String
    /// The device as it names itself, e.g. `iPhone17,1`. Empty when unknown.
    public var device: String
    /// The operating system's version, e.g. `27.0`. Empty when unknown.
    public var osVersion: String

    enum CodingKeys: String, CodingKey {
        case platform, device
        case osVersion = "os_version"
    }

    public init(platform: String, device: String = "", osVersion: String = "") {
        self.platform = platform
        self.device = device
        self.osVersion = osVersion
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        platform = try c.decode(String.self, forKey: .platform)
        device = try c.decodeIfPresent(String.self, forKey: .device) ?? ""
        osVersion = try c.decodeIfPresent(String.self, forKey: .osVersion) ?? ""
    }

    public var isIOS: Bool { platform == "ios" }

    /// For people: `iPhone17,1 · iOS 27.0`, `macOS`, `Linux`.
    public var label: String {
        var system: String
        switch platform {
        case "ios": system = "iOS"
        case "macos": system = "macOS"
        case "linux": system = "Linux"
        default: system = platform
        }
        if !osVersion.isEmpty { system += " " + osVersion }
        return device.isEmpty ? system : "\(device) · \(system)"
    }
}

/// One media file, at its path relative to the media directory.
public struct MediaFile: Codable, Equatable, Sendable {
    public var path: String
    /// Base64 of the file's bytes.
    public var data: String

    public init(path: String, data: String) {
        self.path = path
        self.data = data
    }
}

/// What an export holds.
public struct Payload: Codable, Equatable, Sendable {
    public var title: String
    public var exportedUnixMs: UInt64
    public var appVersion: String
    public var doc: Doc
    /// Every input record, ordered by id: also those of text deleted later.
    public var records: [Record]
    /// Media segment descriptions. Empty when media was left out.
    public var segments: [Segment]
    public var mediaIncluded: Bool
    /// The segment files, when media is included.
    public var media: [MediaFile]
    /// What recorded the document. Old desktop exports do not say.
    public var source: Source?

    enum CodingKeys: String, CodingKey {
        case title
        case exportedUnixMs = "exported_unix_ms"
        case appVersion = "app_version"
        case doc, records, segments
        case mediaIncluded = "media_included"
        case media, source
    }

    public init(
        title: String, exportedUnixMs: UInt64, appVersion: String, doc: Doc, records: [Record],
        segments: [Segment] = [], mediaIncluded: Bool = false, media: [MediaFile] = [], source: Source? = nil
    ) {
        self.title = title
        self.exportedUnixMs = exportedUnixMs
        self.appVersion = appVersion
        self.doc = doc
        self.records = records
        self.segments = segments
        self.mediaIncluded = mediaIncluded
        self.media = media
        self.source = source
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        title = try c.decode(String.self, forKey: .title)
        exportedUnixMs = try c.decode(UInt64.self, forKey: .exportedUnixMs)
        appVersion = try c.decode(String.self, forKey: .appVersion)
        doc = try c.decode(Doc.self, forKey: .doc)
        records = try c.decode([Record].self, forKey: .records)
        segments = try c.decode([Segment].self, forKey: .segments)
        mediaIncluded = try c.decode(Bool.self, forKey: .mediaIncluded)
        media = try c.decodeIfPresent([MediaFile].self, forKey: .media) ?? []
        source = try c.decodeIfPresent(Source.self, forKey: .source)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(title, forKey: .title)
        try c.encode(exportedUnixMs, forKey: .exportedUnixMs)
        try c.encode(appVersion, forKey: .appVersion)
        try c.encode(doc, forKey: .doc)
        try c.encode(records, forKey: .records)
        try c.encode(segments, forKey: .segments)
        try c.encode(mediaIncluded, forKey: .mediaIncluded)
        // Left out when empty, as the desktop does; `Export.data` relies on
        // it to add the files itself.
        if !media.isEmpty { try c.encode(media, forKey: .media) }
        try c.encodeIfPresent(source, forKey: .source)
    }
}

// MARK: - Signing key

/// This installation's signing key, created on first use.
public struct Identity {
    private let key: Curve25519.Signing.PrivateKey

    public init(seed: Data) throws {
        key = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
    }

    /// Load the key kept at `url`, or create one there. The file holds the
    /// 32-byte secret, hex-encoded, as the desktop app's `signing.key` does.
    public static func loadOrCreate(at url: URL) throws -> Identity {
        // Whatever is at that path is the key or is an error: only when
        // nothing is there is a key made.
        if FileManager.default.fileExists(atPath: url.path) {
            guard let text = try? String(contentsOf: url, encoding: .utf8),
                  let seed = Data(hex: text.trimmingCharacters(in: .whitespacesAndNewlines)), seed.count == 32
            else {
                throw CocoaError(.fileReadCorruptFile, userInfo: [
                    NSLocalizedDescriptionKey: "\(url.lastPathComponent) is not a signing key",
                ])
            }
            return try Identity(seed: seed)
        }
        let identity = Identity(key: Curve25519.Signing.PrivateKey())
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let contents = Data((identity.key.rawRepresentation.hex + "\n").utf8)
        do {
            // Never replace a key that appeared in the meantime.
            try contents.write(to: url, options: .withoutOverwriting)
        } catch let error as CocoaError where error.code == .fileWriteFileExists {
            return try loadOrCreate(at: url)
        }
        // Readable by the app only.
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        return identity
    }

    private init(key: Curve25519.Signing.PrivateKey) {
        self.key = key
    }

    public var publicKey: Data { key.publicKey.rawRepresentation }

    public var fingerprint: String { Export.fingerprint(ofPublicKey: publicKey) }

    func sign(_ message: Data) throws -> Data {
        try key.signature(for: message)
    }
}

// MARK: - Reading and writing

/// An export that has been read and whose signature checked out.
public struct Verified: Sendable {
    public var payload: Payload
    /// Of the key that signed it: recomputed, not taken from the file.
    public var fingerprint: String
}

/// Why an export could not be opened.
public enum ExportError: Error, Equatable, LocalizedError {
    /// Not an export file at all, or one this version cannot read.
    case unreadable(String)
    /// The signature does not match the content: the file was changed after
    /// it was signed.
    case modified
    /// The signature is valid but the content is not something the viewer
    /// will open.
    case invalid(String)

    public var errorDescription: String? {
        switch self {
        case .unreadable(let why): return "This is not a readable export: \(why)"
        case .modified: return "This file was changed after it was signed, so it will not be opened."
        case .invalid(let why): return "The export is not valid: \(why)"
        }
    }
}

public enum Export {
    /// The fingerprint people compare: the first 80 bits of the SHA-256 of
    /// the public key, as five groups of four hex digits.
    public static func fingerprint(ofPublicKey key: Data) -> String {
        let digest = Array(SHA256.hash(data: key).prefix(10))
        return stride(from: 0, to: 10, by: 2)
            .map { String(format: "%02X%02X", digest[$0], digest[$0 + 1]) }
            .joined(separator: "-")
    }

    private struct SignatureBlock: Codable {
        var algorithm: String
        /// Base64 of the 32-byte Ed25519 public key.
        var publicKey: String
        /// For people to compare; recomputed from `publicKey` when reading.
        var fingerprint: String
        /// Base64 of the 64-byte signature.
        var value: String

        enum CodingKeys: String, CodingKey {
            case algorithm
            case publicKey = "public_key"
            case fingerprint, value
        }
    }

    private struct Head: Decodable {
        var format: String
        var version: Int
        var signature: SignatureBlock
    }

    private static func signedMessage(_ payload: Data) -> Data {
        var message = ExportFormat.domain
        message.append(payload)
        return message
    }

    // MARK: Writing

    /// Serialize, sign and return the bytes of an export file.
    ///
    /// `media` is called once for each file of each segment in
    /// `payload.segments` and returns the file's bytes; `payload.media` is
    /// ignored. A segment with a file that cannot be read is left out whole,
    /// and its id is returned in `skipped`.
    public static func data(
        _ payload: Payload, identity: Identity, media: ((String) -> Data?)? = nil
    ) throws -> (data: Data, skipped: [Segment]) {
        var head = payload
        head.media = []
        var skipped: [Segment] = []
        var files: [(path: String, data: Data)] = []
        if let media, payload.mediaIncluded {
            var kept: [Segment] = []
            for segment in payload.segments {
                var segmentFiles: [(String, Data)] = []
                for path in segment.filePaths {
                    guard let bytes = media(path) else { break }
                    segmentFiles.append((path, bytes))
                }
                if segmentFiles.count == segment.filePaths.count {
                    kept.append(segment)
                    files.append(contentsOf: segmentFiles)
                } else {
                    skipped.append(segment)
                }
            }
            head.segments = kept
        }

        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        var json = try encoder.encode(head)
        // The media goes in by hand, straight from the files: recordings run
        // to tens of megabytes and an encoder would copy them several times.
        if !files.isEmpty {
            guard let brace = json.lastIndex(of: UInt8(ascii: "}")) else {
                throw ExportError.invalid("the payload did not encode as an object")
            }
            json.removeSubrange(brace...)
            while let last = json.last, last == 0x0A || last == 0x20 { json.removeLast() }
            json.append(Data(",\n  \"media\" : [".utf8))
            for (index, file) in files.enumerated() {
                json.append(Data((index == 0 ? "\n" : ",\n").utf8))
                json.append(Data("    {\"path\": ".utf8))
                json.append(try JSONEncoder.fragment(file.path))
                json.append(Data(", \"data\": \"".utf8))
                json.append(file.data.base64EncodedData())
                json.append(Data("\"}".utf8))
            }
            json.append(Data("\n  ]\n}".utf8))
        }

        return (try envelope(payloadJSON: json, identity: identity), skipped)
    }

    /// Sign `payloadJSON` as it stands and wrap it in an export file.
    static func envelope(payloadJSON json: Data, identity: Identity) throws -> Data {
        let signature = try identity.sign(signedMessage(json))
        let block = SignatureBlock(
            algorithm: "ed25519",
            publicKey: identity.publicKey.base64EncodedString(),
            fingerprint: identity.fingerprint,
            value: signature.base64EncodedString()
        )
        var out = Data("{\n  \"format\": \"\(ExportFormat.name)\",\n  \"version\": \(ExportFormat.version),\n  \"signature\": ".utf8)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        out.append(try encoder.encode(block))
        out.append(Data(",\n  \"payload\": ".utf8))
        out.append(json)
        out.append(Data("\n}\n".utf8))
        return out
    }

    // MARK: Reading

    /// Read an export file and check its signature. Nothing in the payload
    /// is looked at before the signature has been checked.
    public static func verify(_ data: Data) throws -> Verified {
        let (head, message) = try split(data)
        // The payload's bytes, behind the domain prefix they were signed with.
        let payloadBytes = message[(message.startIndex + ExportFormat.domain.count)...]
        guard head.format == ExportFormat.name else {
            throw ExportError.unreadable("unknown format \"\(head.format)\"")
        }
        guard head.version == ExportFormat.version else {
            throw ExportError.unreadable("version \(head.version) (this app reads version \(ExportFormat.version))")
        }
        guard head.signature.algorithm == "ed25519" else {
            throw ExportError.unreadable("unknown signature algorithm \"\(head.signature.algorithm)\"")
        }
        guard let publicBytes = Data(base64Encoded: head.signature.publicKey), publicBytes.count == 32 else {
            throw ExportError.unreadable("malformed public key")
        }
        guard let publicKey = try? Curve25519.Signing.PublicKey(rawRepresentation: publicBytes) else {
            throw ExportError.unreadable("invalid public key")
        }
        guard let signature = Data(base64Encoded: head.signature.value), signature.count == 64 else {
            throw ExportError.unreadable("malformed signature")
        }
        guard publicKey.isValidSignature(signature, for: message) else {
            throw ExportError.modified
        }

        let payload: Payload
        do {
            payload = try JSONDecoder().decode(Payload.self, from: payloadBytes)
        } catch {
            throw ExportError.invalid(describe(error))
        }
        try validate(payload)
        return Verified(payload: payload, fingerprint: fingerprint(ofPublicKey: publicBytes))
    }

    /// The envelope's own fields, and the message that was signed: the domain
    /// prefix followed by the payload's bytes exactly as they appear in the
    /// file.
    private static func split(_ data: Data) throws -> (Head, Data) {
        do {
            return try data.withUnsafeBytes { raw -> (Head, Data) in
                let bytes = raw.bindMemory(to: UInt8.self)
                let members = try JSONScanner.topLevelMembers(bytes)
                // Put the small fields back together for a decoder; the
                // payload is not among them and is not parsed here.
                var small = Data("{".utf8)
                for (index, key) in ["format", "version", "signature"].enumerated() {
                    guard let range = members[key] else {
                        throw JSONScanner.Malformed(description: "missing field \"\(key)\"")
                    }
                    small.append(Data("\(index == 0 ? "" : ",")\"\(key)\":".utf8))
                    small.append(UnsafeBufferPointer(rebasing: bytes[range]))
                }
                small.append(UInt8(ascii: "}"))
                let head = try JSONDecoder().decode(Head.self, from: small)
                guard let payload = members["payload"] else {
                    throw JSONScanner.Malformed(description: "missing field \"payload\"")
                }
                var message = ExportFormat.domain
                message.append(UnsafeBufferPointer(rebasing: bytes[payload]))
                return (head, message)
            }
        } catch let error as ExportError {
            throw error
        } catch {
            throw ExportError.unreadable(describe(error))
        }
    }

    private static func describe(_ error: Error) -> String {
        if let malformed = error as? JSONScanner.Malformed { return malformed.description }
        if let decoding = error as? DecodingError {
            switch decoding {
            case .keyNotFound(let key, _): return "missing field \"\(key.stringValue)\""
            case .typeMismatch(_, let context), .valueNotFound(_, let context), .dataCorrupted(let context):
                let path = context.codingPath.map(\.stringValue).joined(separator: ".")
                return path.isEmpty ? context.debugDescription : "\(path): \(context.debugDescription)"
            @unknown default: break
            }
        }
        return error.localizedDescription
    }

    /// A signature only says who signed, not that they meant well: refuse
    /// anything that would make the viewer touch files outside its own folder.
    private static func validate(_ payload: Payload) throws {
        for segment in payload.segments {
            guard isPlainRelative(segment.path) else {
                throw ExportError.invalid("segment path \(segment.path)")
            }
            for frame in segment.video?.frames ?? [] where !isPlainRelative(frame.file) {
                throw ExportError.invalid("frame path \(frame.file)")
            }
        }
        for file in payload.media where !isPlainRelative(file.path) {
            throw ExportError.invalid("media path \(file.path)")
        }
    }

    /// Relative, and made of plain names only: no root, no `..`, no `.`.
    static func isPlainRelative(_ path: String) -> Bool {
        !path.isEmpty && path.split(separator: "/", omittingEmptySubsequences: false).allSatisfy {
            !$0.isEmpty && $0 != "." && $0 != ".." && !$0.contains("\0")
        }
    }
}

// MARK: - Small helpers

extension JSONEncoder {
    /// One string as a JSON string literal.
    static func fragment(_ string: String) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        // An array is always a valid top-level value; the brackets come off.
        let array = try encoder.encode([string])
        return array.subdata(in: (array.startIndex + 1)..<(array.endIndex - 1))
    }
}

extension Data {
    var hex: String {
        map { String(format: "%02x", $0) }.joined()
    }

    init?(hex: String) {
        let digits = Array(hex.utf8)
        guard digits.count % 2 == 0 else { return nil }
        var bytes: [UInt8] = []
        bytes.reserveCapacity(digits.count / 2)
        for i in stride(from: 0, to: digits.count, by: 2) {
            guard let high = Character(UnicodeScalar(digits[i])).hexDigitValue,
                  let low = Character(UnicodeScalar(digits[i + 1])).hexDigitValue
            else { return nil }
            bytes.append(UInt8(high << 4 | low))
        }
        self.init(bytes)
    }
}
