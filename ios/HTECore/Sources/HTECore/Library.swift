// The library: every document on the device, and the exports that were
// opened. A folder, laid out as the desktop app's is
// (`crates/app/src/library.rs`):
//
//     Default.htedoc/    a document; one directory per document, named after it
//     Notes.htedoc/
//     Imported/          copies of the exports that were opened
//     signing.key        this installation's export signing key
//     .last-open         the document to reopen at launch

import Foundation

public struct LibraryEntry: Hashable, Identifiable, Sendable {
    public enum Kind: Hashable, Sendable {
        /// An editable document directory.
        case document
        /// An export, opened read-only.
        case imported
    }

    public var kind: Kind
    public var name: String
    public var url: URL

    public init(kind: Kind, name: String, url: URL) {
        self.kind = kind
        self.name = name
        self.url = url
    }

    public var id: URL { url }
}

/// A sentence for the user about a name they cannot use.
public struct NameError: Error, Equatable, LocalizedError {
    public var message: String
    public var errorDescription: String? { message }
}

public struct Library {
    public static let documentExtension = "htedoc"
    static let importedSuffix = ".hte.json"
    static let maxNameCharacters = 120

    public let directory: URL

    public init(directory: URL) {
        self.directory = directory
    }

    /// The library in the app's own data directory.
    public static func standard() throws -> Library {
        let support = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true
        )
        return Library(directory: support.appendingPathComponent("Human Text Editor"))
    }

    private var importedDirectory: URL { directory.appendingPathComponent("Imported") }

    public var signingKeyURL: URL { directory.appendingPathComponent("signing.key") }

    /// Documents, then imports, each sorted by name (ignoring case).
    public func list() -> [LibraryEntry] {
        let files = FileManager.default
        func contents(_ url: URL) -> [URL] {
            (try? files.contentsOfDirectory(at: url, includingPropertiesForKeys: [.isDirectoryKey])) ?? []
        }
        func isDirectory(_ url: URL) -> Bool {
            (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true
        }
        var documents: [LibraryEntry] = []
        for url in contents(directory) where isDirectory(url) {
            // The URL is built from the name, not taken from the listing,
            // so that an entry is equal to itself however it was come by.
            if let name = Library.documentName(url) {
                documents.append(LibraryEntry(kind: .document, name: name, url: documentURL(name)))
            }
        }
        var imported: [LibraryEntry] = []
        for url in contents(importedDirectory) where !isDirectory(url) {
            if let name = Library.importedName(url) {
                imported.append(LibraryEntry(kind: .imported, name: name, url: importedURL(name)))
            }
        }
        let byName: (LibraryEntry, LibraryEntry) -> Bool = {
            ($0.name.lowercased(), $0.name) < ($1.name.lowercased(), $1.name)
        }
        return documents.sorted(by: byName) + imported.sorted(by: byName)
    }

    private func names(_ kind: LibraryEntry.Kind) -> [String] {
        list().filter { $0.kind == kind }.map(\.name)
    }

    /// Make a new, empty document named `base`, or `base 2`, `base 3`, ...
    /// if that name is taken.
    public func createDocument(named base: String = "Untitled") throws -> LibraryEntry {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let name = Library.uniqueName(base, taken: names(.document))
        let url = documentURL(name)
        // Fails rather than adopting a directory that appeared meanwhile.
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
        return LibraryEntry(kind: .document, name: name, url: url)
    }

    /// Check a rename without doing it: the cleaned-up name the entry would
    /// get, or nil if that is the name it has. Throws a sentence for the
    /// user if the name cannot be used. Two entries of a kind can't share a
    /// name, ignoring case.
    public func planRename(_ entry: LibraryEntry, to newName: String) throws -> String? {
        let name = try Library.validate(name: newName)
        if name == entry.name { return nil }
        let caseOnly = name.lowercased() == entry.name.lowercased()
        if !caseOnly, names(entry.kind).contains(where: { $0.lowercased() == name.lowercased() }) {
            throw NameError(message: "“\(name)” already exists.")
        }
        return name
    }

    /// Rename an entry. Returns the entry as it is afterwards.
    public func rename(_ entry: LibraryEntry, to newName: String) throws -> LibraryEntry {
        guard let name = try planRename(entry, to: newName) else { return entry }
        let caseOnly = name.lowercased() == entry.name.lowercased()
        let target = entry.kind == .document ? documentURL(name) : importedURL(name)
        if caseOnly {
            // On a case-insensitive volume the target "exists": go through a
            // name nothing else can have.
            let temporary = entry.url.deletingLastPathComponent().appendingPathComponent(".rename-\(UUID().uuidString)")
            try FileManager.default.moveItem(at: entry.url, to: temporary)
            try FileManager.default.moveItem(at: temporary, to: target)
        } else {
            try FileManager.default.moveItem(at: entry.url, to: target)
        }
        if entry.kind == .document, lastOpened == entry.name { lastOpened = name }
        return LibraryEntry(kind: entry.kind, name: name, url: target)
    }

    /// Delete an entry for good. iOS has no Trash to move it to.
    public func remove(_ entry: LibraryEntry) throws {
        try FileManager.default.removeItem(at: entry.url)
    }

    /// Keep a copy of an export in the library, named after `fileName`.
    /// Importing bytes that are already there returns the existing entry.
    /// `bytes` should be the bytes whose signature was checked, so that what
    /// is kept is exactly what was verified.
    public func importExport(named fileName: String, bytes: Data) throws -> LibraryEntry {
        let files = FileManager.default
        try files.createDirectory(at: importedDirectory, withIntermediateDirectories: true)
        for entry in list() where entry.kind == .imported {
            let size = (try? files.attributesOfItem(atPath: entry.url.path)[.size] as? Int) ?? nil
            if size == bytes.count, files.contents(atPath: entry.url.path) == bytes {
                return entry
            }
        }
        var base = fileName
        if base.hasSuffix(Library.importedSuffix) {
            base.removeLast(Library.importedSuffix.count)
        } else if let dot = base.lastIndex(of: "."), dot != base.startIndex {
            base = String(base[..<dot])
        }
        let name = Library.uniqueName((try? Library.validate(name: base)) ?? "Imported", taken: names(.imported))
        let url = importedURL(name)
        try bytes.write(to: url, options: .atomic)
        return LibraryEntry(kind: .imported, name: name, url: url)
    }

    /// The document that was open when the app was last used.
    public var lastOpened: String? {
        get {
            guard let text = try? String(contentsOf: directory.appendingPathComponent(".last-open"), encoding: .utf8) else {
                return nil
            }
            let name = text.trimmingCharacters(in: .whitespacesAndNewlines)
            return name.isEmpty ? nil : name
        }
        nonmutating set {
            // Only a convenience: failing to remember is not worth reporting.
            try? Data((newValue ?? "").utf8).write(to: directory.appendingPathComponent(".last-open"))
        }
    }

    public func documentURL(_ name: String) -> URL {
        directory.appendingPathComponent("\(name).\(Library.documentExtension)", isDirectory: true)
    }

    private func importedURL(_ name: String) -> URL {
        importedDirectory.appendingPathComponent(name + Library.importedSuffix)
    }

    static func documentName(_ url: URL) -> String? {
        guard url.pathExtension == documentExtension else { return nil }
        let name = url.deletingPathExtension().lastPathComponent
        return name.isEmpty || name.hasPrefix(".") ? nil : name
    }

    static func importedName(_ url: URL) -> String? {
        let file = url.lastPathComponent
        guard file.hasSuffix(importedSuffix) else { return nil }
        let name = String(file.dropLast(importedSuffix.count))
        return name.isEmpty || name.hasPrefix(".") ? nil : name
    }

    /// Trim a proposed name and check it can be a file name everywhere the
    /// library might live.
    public static func validate(name proposed: String) throws -> String {
        let name = proposed.trimmingCharacters(in: .whitespacesAndNewlines)
        if name.isEmpty { throw NameError(message: "A name can't be empty.") }
        if name.hasPrefix(".") { throw NameError(message: "A name can't start with a dot.") }
        for scalar in name.unicodeScalars {
            if scalar.properties.generalCategory == .control {
                throw NameError(message: "A name can't contain control characters.")
            }
            if scalar == "/" || scalar == "\\" || scalar == ":" {
                throw NameError(message: "A name can't contain “\(scalar)”.")
            }
        }
        if name.unicodeScalars.count > maxNameCharacters {
            throw NameError(message: "A name can be at most \(maxNameCharacters) characters long.")
        }
        return name
    }

    static func uniqueName(_ base: String, taken: [String]) -> String {
        let lowered = Set(taken.map { $0.lowercased() })
        if !lowered.contains(base.lowercased()) { return base }
        var n = 2
        while lowered.contains("\(base) \(n)".lowercased()) { n += 1 }
        return "\(base) \(n)"
    }
}
