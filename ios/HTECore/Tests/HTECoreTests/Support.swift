import Foundation
import XCTest
@testable import HTECore

let ms: UInt64 = 1_000_000

/// `fixtures/` at the top of the repository: one export made by each app,
/// opened by the other's tests. See `crates/app/tests/interop.rs`.
func fixtureURL(_ name: String, file: String = #filePath) -> URL {
    URL(fileURLWithPath: file)
        .deletingLastPathComponent() // HTECoreTests
        .deletingLastPathComponent() // Tests
        .deletingLastPathComponent() // HTECore
        .deletingLastPathComponent() // ios
        .deletingLastPathComponent()
        .appendingPathComponent("fixtures")
        .appendingPathComponent(name)
}

var writingFixtures: Bool {
    ProcessInfo.processInfo.environment["HTE_WRITE_FIXTURES"] != nil
}

/// A directory of its own for one test, removed when the test ends.
func temporaryDirectory(_ test: XCTestCase) -> URL {
    let url = FileManager.default.temporaryDirectory
        .appendingPathComponent("hte-core-tests-\(UUID().uuidString)")
    try! FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    test.addTeardownBlock { try? FileManager.default.removeItem(at: url) }
    return url
}

/// A key that exists only to sign in tests.
func testIdentity(_ byte: UInt8 = 9) -> Identity {
    try! Identity(seed: Data(repeating: byte, count: 32))
}

func touch(_ id: RecordID, _ text: String, action: String = "insert", media: KeystrokeMedia = KeystrokeMedia()) -> Record {
    Record(
        id: id, kind: .touch, action: action, text: text, unixMs: 1_800_000_000_000 + id,
        handledUptimeNs: 5_000 * ms + id * 200 * ms,
        reasons: ["On-screen keyboard: iOS reports the text, not the touch"], media: media
    )
}
