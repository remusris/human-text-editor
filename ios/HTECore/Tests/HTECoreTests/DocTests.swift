import XCTest
@testable import HTECore

final class DocTests: XCTestCase {
    private func lines(_ doc: Doc) -> [String] {
        doc.blocks.map(\.text)
    }

    func testTypingBuildsBlocksAndKeepsEachCharactersRecord() {
        var doc = Doc()
        var at = 0
        for (id, text) in ["H", "i", "\n", "y", "o"].enumerated() {
            doc.replace(utf16: at..<at, with: text, style: [], origin: RecordID(id + 1))
            at += text.utf16.count
        }
        XCTAssertEqual(lines(doc), ["Hi", "yo"])
        XCTAssertEqual(doc.flatText, "Hi\nyo")
        XCTAssertEqual(doc.blocks[0].cells.map(\.origin), [1, 2])
        // The block a Return made remembers the Return.
        XCTAssertEqual(doc.blocks[1].origin, 3)
        XCTAssertEqual(doc.blocks[1].cells.map(\.origin), [4, 5])
        XCTAssertEqual(doc.cell(utf16: 3)?.origin, 4)
        XCTAssertNil(doc.cell(utf16: 2), "the line break between blocks is no cell")
        XCTAssertNil(doc.cell(utf16: 5))
    }

    func testOffsetsAreUTF16InTheViewAndScalarsInTheModel() {
        // 🙂 is one scalar and two UTF-16 units; e + U+0301 is two of each.
        let doc = Doc(plain: "a🙂e\u{301}\nz")
        XCTAssertEqual(doc.flatText.utf16.count, 7)
        XCTAssertEqual(doc.utf16Count, 7)
        XCTAssertEqual(Doc().utf16Count, 0)
        XCTAssertEqual(doc.pos(utf16: 0), Pos(0, 0))
        XCTAssertEqual(doc.pos(utf16: 1), Pos(0, 1))
        XCTAssertEqual(doc.pos(utf16: 2), Pos(0, 1), "inside a surrogate pair rounds down")
        XCTAssertEqual(doc.pos(utf16: 3), Pos(0, 2))
        XCTAssertEqual(doc.pos(utf16: 5), Pos(0, 4), "the end of the first block")
        XCTAssertEqual(doc.pos(utf16: 6), Pos(1, 0))
        XCTAssertEqual(doc.pos(utf16: 7), Pos(1, 1))
        XCTAssertEqual(doc.pos(utf16: 99), doc.end)
        for offset in [0, 1, 3, 4, 5, 6, 7] {
            XCTAssertEqual(doc.utf16(of: doc.pos(utf16: offset)), offset)
        }
    }

    func testReplacingARangeDeletesAcrossBlocksAndSplitsAtLineBreaks() {
        var doc = Doc(plain: "one\ntwo\nthree")
        // "e\ntwo\nth" -> "X\r\nY"
        let (from, to) = doc.replace(utf16: 2..<10, with: "X\r\nY", style: .bold, origin: 7)
        XCTAssertEqual(lines(doc), ["onX", "Yree"])
        XCTAssertEqual(from, Pos(0, 2))
        XCTAssertEqual(to, Pos(1, 1))
        XCTAssertEqual(doc.blocks[0].cells[2].origin, 7)
        XCTAssertTrue(doc.blocks[1].cells[0].style.contains(.bold))
        XCTAssertEqual(doc.blocks[1].cells[1].origin, 0)
        // Deleting everything leaves one empty block, never none.
        doc.replace(utf16: 0..<doc.flatText.utf16.count, with: "", style: [], origin: 8)
        XCTAssertTrue(doc.isBlank)
    }

    func testSoftBreaksStayInsideTheirBlockAndControlCharactersAreDropped() {
        var doc = Doc()
        doc.replace(utf16: 0..<0, with: "a\u{2028}b\u{07}\tc", style: [], origin: 1)
        XCTAssertEqual(doc.blocks.count, 1)
        XCTAssertEqual(doc.blocks[0].text, "a\nb\tc")
        XCTAssertEqual(doc.flatText, "a\u{2028}b\tc")
        XCTAssertEqual(doc.text(doc.start, doc.end), "a\nb\tc")
    }

    func testStyles() {
        var doc = Doc(plain: "hello\nworld")
        doc.setStyle(Pos(0, 3), Pos(1, 2), .italic, on: true)
        XCTAssertTrue(doc.allStyled(Pos(0, 3), Pos(1, 2), .italic))
        XCTAssertFalse(doc.allStyled(Pos(0, 2), Pos(1, 2), .italic))
        XCTAssertFalse(doc.allStyled(Pos(0, 3), Pos(0, 3), .italic), "an empty range has no style")
        XCTAssertEqual(doc.style(at: Pos(1, 2)), .italic)
        XCTAssertEqual(doc.style(at: Pos(1, 3)), [])
        XCTAssertEqual(doc.style(at: Pos(1, 0)), [], "a block start takes no style from the block before")
        doc.setStyle(Pos(0, 4), Pos(1, 1), .italic, on: false)
        XCTAssertEqual(doc.cells(doc.start, doc.end).filter { $0.cell.style.contains(.italic) }.map(\.pos), [Pos(0, 3), Pos(1, 1)])
    }

    func testTheFileIsTheDesktopsFormat() throws {
        var doc = Doc()
        doc.replace(utf16: 0..<0, with: "a🙂b\nc", style: [], origin: 5)
        doc.setStyle(Pos(0, 1), Pos(0, 3), [.bold, .strike], on: true)
        let data = try JSONEncoder().encode(doc)
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(json["version"] as? Int, 1)
        XCTAssertEqual(json["next_block_id"] as? Int, 3)
        let blocks = try XCTUnwrap(json["blocks"] as? [[String: Any]])
        XCTAssertEqual(blocks[0]["text"] as? String, "a🙂b")
        // Runs count characters, so the emoji is one: [start, end, value].
        XCTAssertEqual(blocks[0]["styles"] as? [[Int]], [[1, 3, 9]])
        XCTAssertEqual(blocks[0]["origins"] as? [[Int]], [[0, 3, 5]])
        XCTAssertEqual(blocks[1]["origin"] as? Int, 5)
        XCTAssertEqual(try JSONDecoder().decode(Doc.self, from: data), doc)
    }

    func testHandEditedFilesAreTolerated() throws {
        let json = """
        {"version":1,"next_block_id":1,"blocks":[
          {"id":4,"text":"ab","styles":[[1,9,2],[5,6,1],[0,1]],"origins":[[0,1,3]]},
          {"id":9,"text":""}]}
        """
        var doc = try JSONDecoder().decode(Doc.self, from: Data(json.utf8))
        XCTAssertEqual(doc.blocks[0].cells.map(\.style), [[], .italic])
        XCTAssertEqual(doc.blocks[0].cells.map(\.origin), [3, 0])
        // Ids go on from the largest in the file, whatever it claimed.
        let made = doc.split(at: Pos(0, 1), origin: 0)
        XCTAssertEqual(doc.blocks[made.block].id, 10)
        let empty = try JSONDecoder().decode(Doc.self, from: Data(#"{"version":1,"next_block_id":7,"blocks":[]}"#.utf8))
        XCTAssertTrue(empty.isBlank)
    }
}
