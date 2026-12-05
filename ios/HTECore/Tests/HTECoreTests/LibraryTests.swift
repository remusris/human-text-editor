import XCTest
@testable import HTECore

final class LibraryTests: XCTestCase {
    private func names(_ library: Library) -> [String] {
        library.list().map { ($0.kind == .document ? "doc:" : "import:") + $0.name }
    }

    func testNewDocumentsGetFreeNamesAndListSorted() throws {
        let library = Library(directory: temporaryDirectory(self).appendingPathComponent("lib"))
        XCTAssertTrue(library.list().isEmpty)
        XCTAssertEqual(try library.createDocument().name, "Untitled")
        XCTAssertEqual(try library.createDocument().name, "Untitled 2")
        XCTAssertEqual(try library.createDocument(named: "essay").name, "essay")
        XCTAssertEqual(try library.createDocument(named: "Essay").name, "Essay 2", "names differ by more than case")
        XCTAssertEqual(names(library), ["doc:essay", "doc:Essay 2", "doc:Untitled", "doc:Untitled 2"])
    }

    func testRenamingMovesTheDirectoryAndKeepsItsContents() throws {
        let library = Library(directory: temporaryDirectory(self))
        let entry = try library.createDocument(named: "Draft")
        let (store, _) = try DocumentStore.open(entry.url)
        try store.save(Doc(plain: "kept"))
        library.lastOpened = "Draft"

        let renamed = try library.rename(entry, to: "  Final  ")
        XCTAssertEqual(renamed.name, "Final")
        XCTAssertEqual(names(library), ["doc:Final"])
        XCTAssertEqual(try DocumentStore.open(renamed.url).1.doc.flatText, "kept")
        XCTAssertEqual(library.lastOpened, "Final")
        // Changing only the case is a rename too, not a clash with itself.
        XCTAssertEqual(try library.rename(renamed, to: "FINAL").name, "FINAL")
        XCTAssertEqual(names(library), ["doc:FINAL"])
    }

    func testBadAndTakenNamesAreRefused() throws {
        let library = Library(directory: temporaryDirectory(self))
        let a = try library.createDocument(named: "A")
        _ = try library.createDocument(named: "B")
        for bad in ["", "   ", ".hidden", "a/b", "a\\b", "a:b", "a\u{07}b", String(repeating: "x", count: 121)] {
            XCTAssertThrowsError(try library.rename(a, to: bad), bad) { XCTAssertTrue($0 is NameError) }
        }
        XCTAssertThrowsError(try library.rename(a, to: "b")) {
            XCTAssertEqual(($0 as? NameError)?.message, "“b” already exists.")
        }
        XCTAssertEqual(try library.rename(a, to: "A").url, a.url)
        // Checking a name says the same, and moves nothing.
        XCTAssertNil(try library.planRename(a, to: " A "))
        XCTAssertEqual(try library.planRename(a, to: " C "), "C")
        XCTAssertThrowsError(try library.planRename(a, to: "b"))
        XCTAssertThrowsError(try library.planRename(a, to: "a/b"))
        XCTAssertEqual(names(library), ["doc:A", "doc:B"])
    }

    func testImportsAreCopiedListedAndDeduplicated() throws {
        let library = Library(directory: temporaryDirectory(self))
        _ = try library.createDocument(named: "Mine")
        let first = try library.importExport(named: "Essay.hte.json", bytes: Data("one".utf8))
        XCTAssertEqual(first.name, "Essay")
        XCTAssertEqual(first.url.lastPathComponent, "Essay.hte.json")
        XCTAssertEqual(try library.importExport(named: "Renamed copy.hte.json", bytes: Data("one".utf8)), first, "the same bytes are the same import")
        XCTAssertEqual(try library.importExport(named: "Essay.hte.json", bytes: Data("two".utf8)).name, "Essay 2")
        XCTAssertEqual(try library.importExport(named: "notes.json", bytes: Data("three".utf8)).name, "notes")
        XCTAssertEqual(try library.importExport(named: ".hte.json", bytes: Data("four".utf8)).name, "Imported")
        XCTAssertEqual(names(library), ["doc:Mine", "import:Essay", "import:Essay 2", "import:Imported", "import:notes"])

        try library.remove(first)
        XCTAssertEqual(names(library).count, 4)
        XCTAssertFalse(FileManager.default.fileExists(atPath: first.url.path))
    }
}

final class StoreTests: XCTestCase {
    func testRoundTripDocumentLedgerAndSegments() throws {
        let directory = temporaryDirectory(self).appendingPathComponent("Essay.htedoc")
        let (store, fresh) = try DocumentStore.open(directory)
        XCTAssertTrue(fresh.doc.isBlank && fresh.records.isEmpty && fresh.warnings.isEmpty)

        var ledger = Ledger()
        var doc = Doc()
        let id = ledger.push { touch($0, "h") }
        doc.replace(utf16: 0..<0, with: "h", style: .bold, origin: id)
        try store.save(doc)
        try store.append(ledger.takeUnsaved())
        XCTAssertTrue(ledger.takeUnsaved().isEmpty)

        // The same record saved again later (it changed): last line wins.
        ledger.update(id) { $0.media.motion = ClipRef(segment: 4, offsetMs: 12) }
        try store.append(ledger.takeUnsaved())
        let segment = Segment(
            id: 4, kind: .motion, startUptimeNs: 9, startUnixMs: 8, durationMs: 1250, keystrokeOffsetsMs: [12],
            path: "motion/000004.json", motion: MotionInfo(sampleRate: 100, samples: 126)
        )
        try store.append([segment])

        let (_, loaded) = try DocumentStore.open(directory)
        XCTAssertEqual(loaded.doc, doc)
        XCTAssertEqual(loaded.records, [ledger[id]!])
        XCTAssertEqual(loaded.records[0].media.motion?.segment, 4)
        XCTAssertEqual(loaded.segments, [segment])
        XCTAssertTrue(loaded.warnings.isEmpty)

        // A ledger continues after what it loaded, and after anything the
        // document refers to that the ledger lost.
        var next = Ledger(loaded: loaded.records, minNextID: 41)
        XCTAssertEqual(next.push { touch($0, "i") }, 41)
        XCTAssertEqual(next.trust(40), .unknown)
        XCTAssertEqual(next.trust(1), .touch)
        XCTAssertEqual(next.previous(before: 41) { $0.kind == .touch }?.id, 1)
    }

    func testUnreadableDocumentIsPreservedNotOverwritten() throws {
        let directory = temporaryDirectory(self)
        try Data("{ not json".utf8).write(to: directory.appendingPathComponent("document.json"))
        try Data("garbage\n\n".utf8).write(to: directory.appendingPathComponent("ledger.jsonl"))

        let (store, loaded) = try DocumentStore.open(directory)
        XCTAssertTrue(loaded.doc.isBlank)
        XCTAssertEqual(loaded.warnings.count, 2)
        try store.save(loaded.doc)

        let kept = try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix("document.unreadable-") }
        XCTAssertEqual(kept.count, 1)
        XCTAssertEqual(FileManager.default.contents(atPath: directory.appendingPathComponent(kept[0]).path), Data("{ not json".utf8))
    }
}
