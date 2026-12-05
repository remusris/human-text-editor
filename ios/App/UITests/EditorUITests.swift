import XCTest

/// The app, driven the way a person drives it: taps on the on-screen
/// keyboard, the paste menu, the inspector, the share sheet.
///
/// Run in a simulator, which has no motion sensors: the app is launched
/// with `-SimulatedMotion YES` so that the motion path has something in it.
///
/// Set `HTE_SCREENSHOT_DIR` (as `TEST_RUNNER_HTE_SCREENSHOT_DIR` on the
/// `xcodebuild` command line) to keep a picture of each step.
final class EditorUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() {
        continueAfterFailure = false
        app = XCUIApplication()
        app.launchArguments = ["-SimulatedMotion", "YES"]
    }

    private func snapshot(_ name: String) {
        guard let directory = ProcessInfo.processInfo.environment["HTE_SCREENSHOT_DIR"] else { return }
        let url = URL(fileURLWithPath: directory).appendingPathComponent("\(name).png")
        try? FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: url)
    }

    /// Tap keys of the on-screen keyboard, one at a time.
    private func tapKeys(_ keys: [String]) {
        for key in keys {
            let element = app.keyboards.keys[key].firstMatch
            XCTAssertTrue(element.waitForExistence(timeout: 5), "no key \(key) on the keyboard")
            element.tap()
            // About as fast as a person: each tap gets its own record, and
            // a run of them shares a media segment.
            Thread.sleep(forTimeInterval: 0.12)
        }
    }

    private func label(_ identifier: String) -> String {
        let element = app.descendants(matching: .any)[identifier].firstMatch
        XCTAssertTrue(element.waitForExistence(timeout: 5), "no \(identifier)")
        return element.label
    }

    func testTypingPastingInspectingAndExporting() throws {
        app.launch()
        // The library may open straight into the last document.
        if !app.buttons["new-document"].waitForExistence(timeout: 3) {
            app.navigationBars.buttons.firstMatch.tap()
        }
        app.buttons["new-document"].tap()

        let editor = app.textViews["editor"]
        XCTAssertTrue(editor.waitForExistence(timeout: 5))
        // Motion is on from the start; the simulator's is made up.
        let motion = app.buttons["capture-motion"]
        XCTAssertTrue(motion.waitForExistence(timeout: 5))
        expectation(for: NSPredicate(format: "value == 'on'"), evaluatedWith: motion)
        waitForExpectations(timeout: 5)

        // A simulator has no camera either. Asking for it must say so and
        // leave the editor usable, with nothing recorded for it.
        let camera = app.buttons["capture-video"]
        camera.tap()
        // The first time, the system asks.
        let allowCamera = XCUIApplication(bundleIdentifier: "com.apple.springboard").alerts.buttons["Allow"]
        if allowCamera.waitForExistence(timeout: 3) { allowCamera.tap() }
        expectation(for: NSPredicate(format: "value == 'This device has no camera'"), evaluatedWith: camera)
        waitForExpectations(timeout: 10)

        editor.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "the on-screen keyboard did not come up")
        // It exists before it has finished sliding in.
        let firstKey = app.keyboards.keys["H"].firstMatch
        for _ in 0..<50 where !firstKey.isHittable { Thread.sleep(forTimeInterval: 0.1) }
        snapshot("0-keyboard")
        // Sentence capitalisation gives the first letter its capital.
        tapKeys(["H", "i", "space", "y", "o", "u"])
        XCTAssertEqual(editor.value as? String, "Hi you")
        XCTAssertTrue(label("trust-counts").contains("6 on-screen"), label("trust-counts"))
        snapshot("1-typed")

        // Select a word and ask for its metadata from the menu over it.
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 58, dy: 28)).doubleTap()
        let metadata = app.menuItems["Metadata"]
        XCTAssertTrue(metadata.waitForExistence(timeout: 5), "no Metadata in the menu over the selection")
        snapshot("1b-selection-menu")
        metadata.tap()
        XCTAssertTrue(app.staticTexts["3 characters selected"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["chip-2"].exists, "one chip for each selected character")
        XCTAssertFalse(app.buttons["chip-3"].exists)
        XCTAssertEqual(app.staticTexts["trust-label"].label, "On-screen keyboard")
        snapshot("1c-selection-metadata")
        // Back to writing. A tap below the text puts the caret at its end:
        // mid-sentence, so the keyboard comes up in lower case.
        app.buttons["inspector-close"].tap()
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        let lowercase = app.keyboards.keys["a"].firstMatch
        XCTAssertTrue(lowercase.waitForExistence(timeout: 5), "the caret is not at the end of the text")
        for _ in 0..<50 where !lowercase.isHittable { Thread.sleep(forTimeInterval: 0.1) }

        // Bold for what comes next, then more taps.
        app.buttons["style-bold"].tap()
        tapKeys(["space", "a", "l", "l"])
        XCTAssertEqual(editor.value as? String, "Hi you all")

        // A paste arrives in one piece and is recorded as one.
        UIPasteboard.general.string = " pasted in"
        editor.press(forDuration: 1.0)
        let paste = app.menuItems["Paste"]
        if !paste.waitForExistence(timeout: 3) {
            // The first long press may only place the caret.
            editor.tap()
            editor.press(forDuration: 1.2)
        }
        XCTAssertTrue(paste.waitForExistence(timeout: 5), "no Paste in the edit menu")
        paste.tap()
        // The system asks before it lets an app read the pasteboard.
        let allow = app.alerts.buttons["Allow Paste"]
        if allow.waitForExistence(timeout: 2) { allow.tap() }
        expectation(for: NSPredicate(format: "label CONTAINS '10 pasted'"), evaluatedWith: app.descendants(matching: .any)["trust-counts"].firstMatch)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(label("trust-counts").contains("10 on-screen"), label("trust-counts"))
        snapshot("2-pasted")

        // Colour the text by where it came from.
        app.buttons["more-menu"].tap()
        app.buttons["Show Provenance"].tap()
        snapshot("3-provenance")

        // The inspector: reading mode. The first character is a tap.
        app.buttons["inspector-toggle"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["inspector"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.keyboards.firstMatch.exists, "the keyboard should go when the inspector opens")
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 24, dy: 28)).tap()
        let trust = app.staticTexts["trust-label"]
        XCTAssertTrue(trust.waitForExistence(timeout: 5))
        snapshot("4-inspector")
        XCTAssertEqual(trust.label, "On-screen keyboard")
        XCTAssertTrue(app.descendants(matching: .any)["motion-plot"].waitForExistence(timeout: 5), "no motion was recorded around the tap")
        app.descendants(matching: .any)["inspector"].swipeUp()
        snapshot("5-inspector-motion")
        app.buttons["inspector-close"].tap()

        // Export: a signed file, handed to the share sheet.
        app.buttons["more-menu"].tap()
        app.buttons["Export…"].tap()
        XCTAssertTrue(app.otherElements["ActivityListView"].waitForExistence(timeout: 15) || app.navigationBars["UIActivityContentView"].waitForExistence(timeout: 5), "the share sheet did not appear")
        snapshot("6-share")
    }

    /// A document is renamed from where it is open, and stays open: its text,
    /// and what it was recording, carry on under the new name.
    func testRenamingADocument() throws {
        app.launch()
        if !app.buttons["new-document"].waitForExistence(timeout: 3) {
            app.navigationBars.buttons.firstMatch.tap()
        }
        app.buttons["new-document"].tap()
        let editor = app.textViews["editor"]
        XCTAssertTrue(editor.waitForExistence(timeout: 5))
        editor.tap()
        let firstKey = app.keyboards.keys["K"].firstMatch
        XCTAssertTrue(firstKey.waitForExistence(timeout: 5))
        for _ in 0..<50 where !firstKey.isHittable { Thread.sleep(forTimeInterval: 0.1) }
        tapKeys(["K", "e", "p", "t"])

        // Simulators keep their documents between runs: a name of its own.
        let name = "Essay \(Int(Date().timeIntervalSince1970) % 1_000_000)"
        func rename(to newName: String) {
            app.buttons["more-menu"].tap()
            app.buttons["Rename…"].tap()
            let field = app.alerts.textFields["rename-field"]
            XCTAssertTrue(field.waitForExistence(timeout: 5))
            field.buttons["Clear text"].tap()
            field.typeText(newName)
            app.alerts.buttons["Rename"].tap()
        }
        rename(to: name)
        XCTAssertTrue(app.navigationBars[name].waitForExistence(timeout: 5), "the title did not change")
        XCTAssertEqual(app.textViews["editor"].value as? String, "Kept")
        XCTAssertTrue(label("trust-counts").contains("4 on-screen"), label("trust-counts"))
        let motion = app.buttons["capture-motion"]
        expectation(for: NSPredicate(format: "value == 'on'"), evaluatedWith: motion)
        waitForExpectations(timeout: 5)
        snapshot("9-renamed")

        // A name that cannot be used is refused with the reason, and the
        // document keeps the name it has.
        rename(to: "a/b")
        XCTAssertTrue(app.alerts.staticTexts["A name can't contain “/”."].waitForExistence(timeout: 5))
        app.alerts.buttons["OK"].tap()
        XCTAssertTrue(app.navigationBars[name].exists)

        // The title is the other way in: tap it, choose Rename, and type
        // over it in the navigation bar.
        let retitled = name + " b"
        app.navigationBars[name].buttons.matching(NSPredicate(format: "label CONTAINS %@", name)).firstMatch.tap()
        let renameInMenu = app.buttons["Rename"]
        XCTAssertTrue(renameInMenu.waitForExistence(timeout: 5), "no Rename under the title")
        snapshot("9b-title-menu")
        renameInMenu.tap()
        let titleField = app.navigationBars.textFields.firstMatch
        XCTAssertTrue(titleField.waitForExistence(timeout: 5))
        // The field opens with the whole title selected: typing replaces it.
        titleField.typeText(retitled + "\n")
        snapshot("9c-title-renamed")
        XCTAssertTrue(app.navigationBars[retitled].waitForExistence(timeout: 5), "the title did not change")
        XCTAssertEqual(app.textViews["editor"].value as? String, "Kept")

        // The library lists it under its new name, and offers to rename
        // there too: press and hold the row.
        app.navigationBars.buttons.firstMatch.tap()
        let row = app.cells.staticTexts[retitled]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.press(forDuration: 1.0)
        XCTAssertTrue(app.buttons["Rename…"].waitForExistence(timeout: 5))
        snapshot("10-library-menu")
    }

    /// Start a document with a name of its own (simulators keep their
    /// documents between runs) and the keyboard up.
    private func newDocument(named name: String) -> XCUIElement {
        if !app.buttons["new-document"].waitForExistence(timeout: 3) {
            app.navigationBars.buttons.firstMatch.tap()
        }
        app.buttons["new-document"].tap()
        let editor = app.textViews["editor"]
        XCTAssertTrue(editor.waitForExistence(timeout: 5))
        app.buttons["more-menu"].tap()
        app.buttons["Rename…"].tap()
        let field = app.alerts.textFields["rename-field"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.buttons["Clear text"].tap()
        field.typeText(name)
        app.alerts.buttons["Rename"].tap()
        XCTAssertTrue(app.navigationBars[name].waitForExistence(timeout: 5))
        let renamed = app.textViews["editor"]
        renamed.tap()
        let key = app.keyboards.keys["S"].firstMatch
        XCTAssertTrue(key.waitForExistence(timeout: 5))
        for _ in 0..<50 where !key.isHittable { Thread.sleep(forTimeInterval: 0.1) }
        return renamed
    }

    private func uniqueName(_ prefix: String) -> String {
        "\(prefix) \(Int(Date().timeIntervalSince1970) % 1_000_000)"
    }

    /// What is typed is on disk without anyone saving it: the app can be
    /// killed and comes back to the same document. And a document that is
    /// deleted is gone.
    func testADocumentSurvivesTheAppBeingKilledAndCanBeDeleted() throws {
        app.launch()
        let name = uniqueName("Saved")
        _ = newDocument(named: name)
        tapKeys(["S", "v"])
        // Long enough for the pause after typing that saves.
        Thread.sleep(forTimeInterval: 1.5)
        app.terminate()

        app.launch()
        XCTAssertTrue(app.navigationBars[name].waitForExistence(timeout: 10), "the app did not come back to the document")
        XCTAssertEqual(app.textViews["editor"].value as? String, "Sv")
        XCTAssertTrue(label("trust-counts").contains("2 on-screen"), label("trust-counts"))
        // Each character still has its record.
        app.buttons["inspector-toggle"].tap()
        app.textViews["editor"].coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 24, dy: 28)).tap()
        let trust = app.staticTexts["trust-label"]
        XCTAssertTrue(trust.waitForExistence(timeout: 5))
        XCTAssertEqual(trust.label, "On-screen keyboard")
        XCTAssertTrue(app.staticTexts["Record #1"].exists)

        // Delete it from the library: swipe, and confirm.
        app.navigationBars.buttons.firstMatch.tap()
        let row = app.cells.containing(.staticText, identifier: name).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["Delete"].firstMatch.tap()
        let confirm = app.sheets.buttons["Delete"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "deleting did not ask first")
        confirm.tap()
        XCTAssertTrue(row.waitForNonExistence(timeout: 5), "the document is still listed")

        // With it gone there is nothing to come back to.
        app.terminate()
        app.launch()
        XCTAssertTrue(app.buttons["new-document"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.staticTexts[name].exists)
    }

    /// A style set on a selection is on those characters and no others, and
    /// the bar's Metadata button opens the panel on the same selection.
    func testStylingASelectionAndInspectingItFromTheKeyboardBar() throws {
        app.launch()
        let editor = newDocument(named: uniqueName("Styled"))
        tapKeys(["S", "o", "space", "i", "t"])
        // Select "it" and make it italic and struck through.
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 52, dy: 28)).doubleTap()
        XCTAssertTrue(app.menuItems["Metadata"].waitForExistence(timeout: 5), "the word was not selected")
        app.buttons["style-italic"].tap()
        app.buttons["style-strikethrough"].tap()
        app.buttons["style-metadata"].tap()

        XCTAssertTrue(app.staticTexts["2 characters selected"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["U+0069 · italic, strikethrough"].exists, "the selected characters do not carry the style")
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        // The second character of the selection, by its chip.
        app.buttons["chip-1"].tap()
        XCTAssertTrue(app.staticTexts["U+0074 · italic, strikethrough"].waitForExistence(timeout: 5))
        // A character outside the selection was left alone.
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 24, dy: 28)).tap()
        XCTAssertTrue(app.staticTexts["U+0053"].waitForExistence(timeout: 5))
        snapshot("11-styled")
    }

    /// An export made by the iPhone app, with motion, audio and video in it,
    /// opens in the iPhone app.
    func testOpeningAnExportFromAnIPhone() throws {
        let fixtures = try XCTUnwrap(ProcessInfo.processInfo.environment["HTE_FIXTURES"], "set TEST_RUNNER_HTE_FIXTURES to the repository's fixtures directory")
        app.launch()
        app.open(URL(fileURLWithPath: fixtures).appendingPathComponent("ios.hte.json"))

        let banner = app.descendants(matching: .any)["viewing-banner"].firstMatch
        XCTAssertTrue(banner.waitForExistence(timeout: 10), "the export did not open")
        XCTAssertTrue(banner.label.contains("Signature valid · signed by DBC2-9825-1C51-321B-7266"), banner.label)
        XCTAssertTrue(banner.label.contains("recorded on iPhone17,1 · iOS 27.0"), banner.label)
        let editor = app.textViews["editor"]
        XCTAssertEqual(editor.value as? String, "Hi 🙂\npasted")
        XCTAssertTrue(label("trust-counts").contains("3 on-screen"), label("trust-counts"))
        XCTAssertTrue(label("trust-counts").contains("1 unverified"), label("trust-counts"))
        XCTAssertTrue(label("trust-counts").contains("6 pasted"), label("trust-counts"))

        // The H was tapped with everything recording.
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 24, dy: 28)).tap()
        let trust = app.staticTexts["trust-label"]
        XCTAssertTrue(trust.waitForExistence(timeout: 5))
        XCTAssertEqual(trust.label, "On-screen keyboard")
        let play = app.buttons["audio-play-key"]
        XCTAssertTrue(play.waitForExistence(timeout: 5), "no audio for the tap")
        let inspector = app.descendants(matching: .any)["inspector"]
        inspector.swipeUp()
        XCTAssertTrue(app.buttons["video-play-key"].waitForExistence(timeout: 5), "no video for the tap")
        inspector.swipeUp()
        XCTAssertTrue(app.descendants(matching: .any)["motion-plot"].waitForExistence(timeout: 5), "no motion for the tap")
        snapshot("12-iphone-export")

        // Playing a recording, whatever the simulator makes of the sound,
        // leaves the app standing.
        inspector.swipeDown()
        inspector.swipeDown()
        play.tap()
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertEqual(app.state, .runningForeground)
        XCTAssertTrue(trust.exists)

        // The pasted paragraph, selected whole: six characters, all pasted.
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 40, dy: 62)).doubleTap()
        snapshot("13-word-selected")
        XCTAssertTrue(app.staticTexts["6 characters selected"].waitForExistence(timeout: 5), "a word selected by double-tap is not what is inspected")
        XCTAssertEqual(app.staticTexts["trust-label"].label, "Pasted")
    }

    /// A file made by the desktop app, opened the way Files or AirDrop hands
    /// one over.
    func testOpeningADesktopExport() throws {
        let fixtures = try XCTUnwrap(ProcessInfo.processInfo.environment["HTE_FIXTURES"], "set TEST_RUNNER_HTE_FIXTURES to the repository's fixtures directory")
        app.launch()
        app.open(URL(fileURLWithPath: fixtures).appendingPathComponent("desktop.hte.json"))

        let banner = app.descendants(matching: .any)["viewing-banner"].firstMatch
        XCTAssertTrue(banner.waitForExistence(timeout: 10), "the export did not open")
        XCTAssertTrue(banner.label.contains("Signature valid · signed by FE81-2C12-F3AB-4CE6-AC5D"), banner.label)
        XCTAssertTrue(banner.label.contains("recorded on macOS"), banner.label)
        let editor = app.textViews["editor"]
        XCTAssertEqual(editor.value as? String, "hello, wörld\n🙂 e\u{301}")
        XCTAssertTrue(label("trust-counts").contains("1 hardware"), label("trust-counts"))

        // The first character was typed on the Mac's own keyboard, and the
        // record says so layer by layer.
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0)).withOffset(CGVector(dx: 20, dy: 28)).tap()
        let trust = app.staticTexts["trust-label"]
        XCTAssertTrue(trust.waitForExistence(timeout: 5))
        XCTAssertEqual(trust.label, "Hardware keystroke")
        XCTAssertTrue(app.staticTexts["Apple Internal Keyboard / Trackpad · Apple Inc."].waitForExistence(timeout: 5))
        snapshot("7-desktop-export")

        // Nothing in an export can be typed over.
        editor.tap()
        XCTAssertFalse(app.keyboards.firstMatch.waitForExistence(timeout: 2))

        // A file that was changed after signing is refused and not kept.
        let edited = FileManager.default.temporaryDirectory.appendingPathComponent("edited.hte.json")
        let text = try String(contentsOf: URL(fileURLWithPath: fixtures).appendingPathComponent("desktop.hte.json"), encoding: .utf8)
        try text.replacingOccurrences(of: "\"Hardware\"", with: "\"Synthetic\"").write(to: edited, atomically: true, encoding: .utf8)
        app.navigationBars.buttons.firstMatch.tap()
        app.open(edited)
        let alert = app.alerts.firstMatch
        XCTAssertTrue(alert.waitForExistence(timeout: 10))
        XCTAssertTrue(alert.staticTexts["This file was changed after it was signed, so it will not be opened."].exists)
        snapshot("8-refused")
        alert.buttons["OK"].tap()
        XCTAssertFalse(app.staticTexts["edited"].exists, "a refused export was kept")
    }
}
