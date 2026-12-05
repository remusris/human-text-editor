import Foundation
import HTECore

/// The library's contents and the operations on them. What is on screen is
/// the view controller's business.
@MainActor
final class LibraryModel {
    let library: Library
    private(set) var entries: [LibraryEntry] = []
    /// Why the library itself could not be opened, if it could not.
    private(set) var problem: String?

    /// A model of the library in `directory`: the app's own when nil.
    init(directory: URL? = nil) {
        do {
            library = try directory.map(Library.init(directory:)) ?? Library.standard()
        } catch {
            // No Application Support directory: nothing can be kept, but the
            // app can still say so.
            library = Library(directory: FileManager.default.temporaryDirectory.appendingPathComponent("Human Text Editor"))
            problem = "The library could not be opened: \(error.localizedDescription)"
        }
        refresh()
    }

    var documents: [LibraryEntry] { entries.filter { $0.kind == .document } }
    var imported: [LibraryEntry] { entries.filter { $0.kind == .imported } }

    func refresh() {
        entries = library.list()
    }

    /// Of this installation's signing key, once it has signed something. The
    /// key is made by the first export, not by looking for it.
    var fingerprint: String? {
        guard FileManager.default.fileExists(atPath: library.signingKeyURL.path) else { return nil }
        return try? Identity.loadOrCreate(at: library.signingKeyURL).fingerprint
    }

    /// The document that was open when the app was last used.
    var lastDocument: LibraryEntry? {
        library.lastOpened.flatMap { name in documents.first { $0.name == name } }
    }

    func newDocument() throws -> LibraryEntry {
        defer { refresh() }
        return try library.createDocument()
    }

    func rename(_ entry: LibraryEntry, to name: String) throws {
        defer { refresh() }
        _ = try library.rename(entry, to: name)
    }

    func delete(_ entry: LibraryEntry) throws {
        defer { refresh() }
        try library.remove(entry)
        if entry.kind == .document, library.lastOpened == entry.name { library.lastOpened = nil }
    }

    /// Take in an export from somewhere else: check its signature, and if it
    /// holds keep a copy. One that fails the check is not kept.
    func importExport(at url: URL) async throws -> LibraryEntry {
        let bytes = try await Task.detached { try LibraryModel.read(url) }.value
        _ = try await Task.detached { try Export.verify(bytes) }.value
        defer { refresh() }
        return try library.importExport(named: url.lastPathComponent, bytes: bytes)
    }

    /// The file's bytes. A file picked in Files is only readable while its
    /// security scope is held; one handed over by another app arrives as a
    /// copy in the Inbox, which is ours to delete once read.
    private nonisolated static func read(_ url: URL) throws -> Data {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let bytes = try Data(contentsOf: url)
        if url.deletingLastPathComponent().lastPathComponent == "Inbox" {
            try? FileManager.default.removeItem(at: url)
        }
        return bytes
    }
}
