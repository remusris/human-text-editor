import AVFoundation
import CoreImage
import HTECore
import XCTest
@testable import HumanTextEditor

/// The parts of capture that can be checked without a camera or a
/// microphone: what is done with a frame and with a buffer of audio once a
/// device has delivered it.
final class CaptureTests: XCTestCase {
    /// A picture `width` by `height` whose top-left pixel alone is red.
    private func marked(width: Int, height: Int) -> CIImage {
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        for i in stride(from: 3, to: pixels.count, by: 4) { pixels[i] = 255 }
        pixels[0] = 255
        let context = CGContext(
            data: &pixels, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        )!
        return CIImage(cgImage: context.makeImage()!)
    }

    /// Where the red pixel is, counting from the top left.
    private func redPixel(_ image: CIImage) -> (x: Int, y: Int)? {
        let width = Int(image.extent.width), height = Int(image.extent.height)
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        CIContext().render(
            image, toBitmap: &pixels, rowBytes: width * 4, bounds: image.extent,
            format: .RGBA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)
        )
        for y in 0..<height {
            for x in 0..<width where pixels[(y * width + x) * 4] > 200 { return (x, y) }
        }
        return nil
    }

    /// A phone's camera sensors are mounted sideways: a frame arrives lying
    /// on its side, and is turned upright before it is kept. Which way
    /// depends on which camera.
    func testAFrameTheCameraDeliversSidewaysIsTurnedUpright() throws {
        let sideways = marked(width: 4, height: 2)
        XCTAssertEqual(redPixel(sideways)?.x, 0)

        // The front camera: a quarter turn anticlockwise, so what was the
        // top left is the bottom left.
        var upright = DeviceCapture.upright(sideways, facingUser: true)
        XCTAssertEqual(upright.extent, CGRect(x: 0, y: 0, width: 2, height: 4), "still wider than it is tall")
        var red = try XCTUnwrap(redPixel(upright))
        XCTAssertEqual([red.x, red.y], [0, 3])

        // The back camera: a quarter turn clockwise, to the top right.
        upright = DeviceCapture.upright(sideways, facingUser: false)
        XCTAssertEqual(upright.extent, CGRect(x: 0, y: 0, width: 2, height: 4))
        red = try XCTUnwrap(redPixel(upright))
        XCTAssertEqual([red.x, red.y], [1, 0])

        // A frame that is upright already is left alone.
        let tall = marked(width: 2, height: 4)
        for facingUser in [true, false] {
            upright = DeviceCapture.upright(tall, facingUser: facingUser)
            XCTAssertEqual(upright.extent, tall.extent)
            red = try XCTUnwrap(redPixel(upright))
            XCTAssertEqual([red.x, red.y], [0, 0])
        }

        // And as a JPEG, which is what is kept: 480 by 640.
        let frame = DeviceCapture.upright(marked(width: 640, height: 480), facingUser: true)
        let jpeg = try XCTUnwrap(CIContext().jpegRepresentation(of: frame, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!))
        XCTAssertEqual(try XCTUnwrap(UIImage(data: jpeg)).size, CGSize(width: 480, height: 640))
    }

    /// A buffer of audio as a microphone delivers one.
    private func buffer<T>(_ samples: [T], rate: Double, channels: UInt32, flags: AudioFormatFlags, bits: UInt32, frames: Int) throws -> CMSampleBuffer {
        let interleaved = flags & kAudioFormatFlagIsNonInterleaved == 0
        var format = AudioStreamBasicDescription(
            mSampleRate: rate, mFormatID: kAudioFormatLinearPCM, mFormatFlags: flags,
            mBytesPerPacket: bits / 8 * (interleaved ? channels : 1), mFramesPerPacket: 1,
            mBytesPerFrame: bits / 8 * (interleaved ? channels : 1), mChannelsPerFrame: channels, mBitsPerChannel: bits, mReserved: 0
        )
        var description: CMAudioFormatDescription?
        XCTAssertEqual(CMAudioFormatDescriptionCreate(allocator: nil, asbd: &format, layoutSize: 0, layout: nil, magicCookieSize: 0, magicCookie: nil, extensions: nil, formatDescriptionOut: &description), noErr)
        let size = samples.count * MemoryLayout<T>.size
        var block: CMBlockBuffer?
        XCTAssertEqual(CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: size, blockAllocator: nil, customBlockSource: nil, offsetToData: 0, dataLength: size, flags: 0, blockBufferOut: &block), noErr)
        try samples.withUnsafeBytes { bytes in
            XCTAssertEqual(CMBlockBufferReplaceDataBytes(with: try XCTUnwrap(bytes.baseAddress), blockBuffer: try XCTUnwrap(block), offsetIntoDestination: 0, dataLength: size), noErr)
        }
        var sample: CMSampleBuffer?
        XCTAssertEqual(CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            allocator: nil, dataBuffer: try XCTUnwrap(block), formatDescription: try XCTUnwrap(description), sampleCount: frames,
            presentationTimeStamp: CMTime(value: 1, timescale: 1), packetDescriptions: nil, sampleBufferOut: &sample
        ), noErr)
        return try XCTUnwrap(sample)
    }

    func testAudioOfEveryShapeAMicrophoneDeliversBecomesMono16() throws {
        let packedInt = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked
        let packedFloat = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked

        // What an iPhone's microphone gives: 16-bit, one channel.
        var mono = try XCTUnwrap(DeviceCapture.mono16(buffer([Int16(0), 1000, -32768, 32767], rate: 48_000, channels: 1, flags: packedInt, bits: 16, frames: 4)))
        XCTAssertEqual(mono.rate, 48_000)
        XCTAssertEqual(mono.pcm, [0, 999, -32767, 32766], "within a step of what went in")

        // Two channels side by side: their average.
        mono = try XCTUnwrap(DeviceCapture.mono16(buffer([Int16(1000), 3000, -2000, -4000, 100, -100], rate: 44_100, channels: 2, flags: packedInt, bits: 16, frames: 3)))
        XCTAssertEqual(mono.rate, 44_100)
        XCTAssertEqual(mono.pcm, [1999, -2999, 0])

        // Floats, and floats beyond full scale, and one that is no number.
        mono = try XCTUnwrap(DeviceCapture.mono16(buffer([Float(0), 0.5, -1, 2.5, -7, .nan], rate: 48_000, channels: 1, flags: packedFloat, bits: 32, frames: 6)))
        XCTAssertEqual(mono.pcm, [0, 16383, -32767, 32767, -32767, 0])

        // 32-bit integers.
        mono = try XCTUnwrap(DeviceCapture.mono16(buffer([Int32(0), Int32.max, Int32.min, 1 << 30], rate: 16_000, channels: 1, flags: packedInt, bits: 32, frames: 4)))
        XCTAssertEqual(mono.pcm, [0, 32767, -32767, 16383])

        // A channel to a buffer: all of the first channel, then the second.
        mono = try XCTUnwrap(DeviceCapture.mono16(buffer([Float(0.5), 0.5, 0.5, -0.5, 0.5, 0], rate: 48_000, channels: 2, flags: packedFloat | kAudioFormatFlagIsNonInterleaved, bits: 32, frames: 3)))
        XCTAssertEqual(mono.pcm, [0, 16383, 8191])

        // Not audio this can use: refused, not misread.
        XCTAssertNil(DeviceCapture.mono16(try buffer([UInt8(1), 2, 3], rate: 8_000, channels: 1, flags: packedInt, bits: 8, frames: 3)))
        XCTAssertNil(DeviceCapture.mono16(try buffer([Double(0.5)], rate: 8_000, channels: 1, flags: packedFloat, bits: 64, frames: 1)))
    }
}

@MainActor
final class LibraryModelTests: XCTestCase {
    private var directory: URL!

    override func setUp() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("hte-app-tests-\(UUID().uuidString)")
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: directory)
    }

    func testDeletingForgetsTheLastOpenedDocumentOnlyIfItIsTheOneDeleted() throws {
        let model = LibraryModel(directory: directory)
        XCTAssertNil(model.problem)
        XCTAssertNil(model.fingerprint, "no key until something is exported")
        let first = try model.newDocument()
        let second = try model.newDocument()
        XCTAssertEqual(model.documents.map(\.name), ["Untitled", "Untitled 2"])
        model.library.lastOpened = second.name
        XCTAssertEqual(model.lastDocument, second)

        try model.delete(first)
        XCTAssertEqual(model.lastDocument?.name, "Untitled 2", "deleting another document forgot the open one")
        try model.rename(second, to: "Essay")
        XCTAssertEqual(model.lastDocument?.name, "Essay", "the open document was lost by renaming it")
        try model.delete(try XCTUnwrap(model.lastDocument))
        XCTAssertNil(model.lastDocument)
        XCTAssertNil(model.library.lastOpened)
        XCTAssertTrue(model.entries.isEmpty)
        XCTAssertThrowsError(try model.rename(first, to: "Gone"), "a document that is gone cannot be renamed")
    }

    func testAnExportIsKeptOnceAndARefusedOneNotAtAll() async throws {
        let model = LibraryModel(directory: directory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let payload = Payload(title: "t", exportedUnixMs: 1, appVersion: "t", doc: Doc(plain: "x"), records: [])
        let data = try Export.data(payload, identity: try Identity(seed: Data(repeating: 5, count: 32))).data
        let file = directory.appendingPathComponent("Shared essay.hte.json")
        try data.write(to: file)

        let first = try await model.importExport(at: file)
        XCTAssertEqual(first.name, "Shared essay")
        XCTAssertEqual(first.kind, .imported)
        XCTAssertEqual(try Data(contentsOf: first.url), data, "what is kept is what was checked")
        // The same file again, under another name: the copy already kept.
        let again = directory.appendingPathComponent("copy.hte.json")
        try data.write(to: again)
        let second = try await model.importExport(at: again)
        XCTAssertEqual(second, first)
        XCTAssertEqual(model.imported.count, 1)

        // One byte different: refused, and nothing kept.
        var changed = data
        changed[changed.count / 2] ^= 0x01
        let bad = directory.appendingPathComponent("changed.hte.json")
        try changed.write(to: bad)
        do {
            _ = try await model.importExport(at: bad)
            XCTFail("a changed export was accepted")
        } catch {
            XCTAssertTrue(error is ExportError, "\(error)")
        }
        XCTAssertEqual(model.imported.map(\.name), ["Shared essay"])
        // A file handed over through the Inbox is ours to tidy away.
        let inbox = directory.appendingPathComponent("Inbox")
        try FileManager.default.createDirectory(at: inbox, withIntermediateDirectories: true)
        let handed = inbox.appendingPathComponent("handed.hte.json")
        try data.write(to: handed)
        _ = try await model.importExport(at: handed)
        XCTAssertFalse(FileManager.default.fileExists(atPath: handed.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: file.path), "a file picked from elsewhere is not ours to delete")
    }
}

@MainActor
final class SmallViewTests: XCTestCase {
    func testChipsWrapAtTheWidthTheyAreGiven() {
        let flow = FlowView()
        XCTAssertEqual(flow.intrinsicContentSize.height, 0, "no chips, no room")
        for _ in 0..<10 { flow.addSubview(UIView()) }
        // 28 pt squares 3 pt apart: three to a row in 100 pt.
        flow.frame = CGRect(x: 0, y: 0, width: 100, height: 10)
        flow.layoutIfNeeded()
        XCTAssertEqual(flow.subviews.map(\.frame.origin.x), [0, 31, 62, 0, 31, 62, 0, 31, 62, 0])
        XCTAssertEqual(flow.subviews.last?.frame.origin.y, 93)
        XCTAssertEqual(flow.intrinsicContentSize.height, 121)
        // Narrower than one chip: one to a row, not none.
        flow.frame.size.width = 10
        flow.layoutIfNeeded()
        XCTAssertEqual(flow.subviews.map(\.frame.origin.x), Array(repeating: 0, count: 10))
        XCTAssertEqual(flow.intrinsicContentSize.height, 10 * 31 - 3)
    }

    func testThePanelStartsAgainOnNewTextAndKeepsItsPlaceOnTheSame() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("hte-app-tests-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: directory) }
        let session = try EditorSession(document: LibraryEntry(kind: .document, name: "E", url: directory.appendingPathComponent("E.htedoc")))
        for character in ["a", "b", "c", "d"] {
            let applied = try XCTUnwrap(session.applyEdit(range: session.selection, text: character, source: .textInput))
            session.selection = NSRange(location: NSMaxRange(applied.inserted), length: 0)
        }
        let inspector = InspectorViewController(session: session)
        inspector.view.frame = CGRect(x: 0, y: 0, width: 390, height: 300)
        func chosen() -> String? {
            var found: String?
            func walk(_ view: UIView) {
                if let label = view as? UILabel, let text = label.text, text.hasPrefix("U+") { found = text }
                view.subviews.forEach(walk)
            }
            walk(inspector.view)
            return found
        }
        func chip(_ index: Int) -> UIButton? {
            var found: UIButton?
            func walk(_ view: UIView) {
                if let button = view as? UIButton, button.accessibilityIdentifier == "chip-\(index)" { found = button }
                view.subviews.forEach(walk)
            }
            walk(inspector.view)
            return found
        }
        session.inspected = NSRange(location: 0, length: 3)
        inspector.refresh()
        XCTAssertEqual(chosen(), "U+0061")
        try XCTUnwrap(chip(2)).sendActions(for: .primaryActionTriggered)
        XCTAssertEqual(chosen(), "U+0063", "the chip that was tapped")

        // The document changes under it (a recording arrives, a save): the
        // same character stays chosen.
        session.notice = "x"
        _ = session.applyEdit(range: NSRange(location: 4, length: 0), text: "e", source: .textInput)
        inspector.refresh()
        XCTAssertEqual(chosen(), "U+0063")

        // Other text: back to its first character, and never past its end.
        session.inspected = NSRange(location: 1, length: 2)
        inspector.refresh()
        XCTAssertEqual(chosen(), "U+0062")
        try XCTUnwrap(chip(1)).sendActions(for: .primaryActionTriggered)
        session.inspected = NSRange(location: 3, length: 1)
        inspector.refresh()
        XCTAssertEqual(chosen(), "U+0064")
        XCTAssertNil(chip(0), "one character needs no chips")
        session.close()
    }
}
