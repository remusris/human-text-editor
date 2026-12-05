// The document model: a list of paragraph blocks, each a list of cells.
//
// A cell is one Unicode scalar plus its inline style and the id of the input
// record that put it there. It is the same model as the desktop app's
// (`crates/app/src/doc.rs`) and reads and writes the same `document.json`.

import Foundation

/// Id of a `Record`. `0` means "no record".
public typealias RecordID = UInt64
public typealias BlockID = UInt64

/// Inline formatting flags.
public struct Style: OptionSet, Hashable, Sendable {
    public let rawValue: UInt8

    public init(rawValue: UInt8) {
        self.rawValue = rawValue & 0b1111
    }

    public static let bold = Style(rawValue: 1)
    public static let italic = Style(rawValue: 1 << 1)
    public static let underline = Style(rawValue: 1 << 2)
    public static let strike = Style(rawValue: 1 << 3)
}

public struct Cell: Equatable, Sendable {
    public var ch: Unicode.Scalar
    public var style: Style
    public var origin: RecordID

    public init(ch: Unicode.Scalar, style: Style = [], origin: RecordID = 0) {
        self.ch = ch
        self.style = style
        self.origin = origin
    }
}

public struct Block: Equatable, Sendable {
    /// Stable identity, independent of the block's position in the document.
    public var id: BlockID
    public var cells: [Cell]
    /// The input that created this block (Return, or a multi-line paste).
    public var origin: RecordID

    public var text: String {
        var out = String.UnicodeScalarView()
        out.append(contentsOf: cells.lazy.map(\.ch))
        return String(out)
    }
}

/// A cell boundary inside a block.
public struct Pos: Comparable, Hashable, Sendable {
    public var block: Int
    public var offset: Int

    public init(_ block: Int, _ offset: Int) {
        self.block = block
        self.offset = offset
    }

    public static func < (a: Pos, b: Pos) -> Bool {
        (a.block, a.offset) < (b.block, b.offset)
    }
}

public struct Doc: Equatable, Sendable {
    /// Never empty: a document always has at least one block.
    public private(set) var blocks: [Block]
    private var nextBlockID: BlockID

    /// A document with one empty paragraph.
    public init() {
        blocks = [Block(id: 1, cells: [], origin: 0)]
        nextBlockID = 2
    }

    /// One block per line, no provenance. Convenience for tests.
    public init(plain text: String) {
        self.init()
        _ = insertLines(at: start, text, style: [], origin: 0)
    }

    private mutating func allocID() -> BlockID {
        defer { nextBlockID = nextBlockID.saturatingAdd(1) }
        return nextBlockID
    }

    public var start: Pos { Pos(0, 0) }

    public var end: Pos {
        Pos(blocks.count - 1, blocks[blocks.count - 1].cells.count)
    }

    public var isBlank: Bool {
        blocks.count == 1 && blocks[0].cells.isEmpty
    }

    public var charCount: Int {
        blocks.reduce(0) { $0 + $1.cells.count }
    }

    /// Force a position into the document.
    public func clamp(_ pos: Pos) -> Pos {
        let block = min(max(pos.block, 0), blocks.count - 1)
        return Pos(block, min(max(pos.offset, 0), blocks[block].cells.count))
    }

    // MARK: Editing

    /// Insert `text` inside one block. A line feed becomes a soft line break
    /// in that block. Returns the position after the inserted text.
    @discardableResult
    public mutating func insert(at pos: Pos, _ text: String, style: Style, origin: RecordID) -> Pos {
        let at = clamp(pos)
        let cells = text.unicodeScalars.filter(Doc.isStorable).map {
            Cell(ch: $0, style: style, origin: origin)
        }
        blocks[at.block].cells.insert(contentsOf: cells, at: at.offset)
        return Pos(at.block, at.offset + cells.count)
    }

    /// Insert `text`, starting a new block at every line break.
    /// Returns the position after the inserted text.
    @discardableResult
    public mutating func insertLines(at pos: Pos, _ text: String, style: Style, origin: RecordID) -> Pos {
        var at = clamp(pos)
        // Split on scalars: "\r\n" is a single Character and would be missed.
        var line = String.UnicodeScalarView()
        var previous: Unicode.Scalar?
        for scalar in text.unicodeScalars {
            defer { previous = scalar }
            switch scalar {
            case "\n" where previous == "\r":
                continue
            case "\n", "\r":
                at = insert(at: at, String(line), style: style, origin: origin)
                at = split(at: at, origin: origin)
                line.removeAll()
            default:
                line.append(scalar)
            }
        }
        return insert(at: at, String(line), style: style, origin: origin)
    }

    /// Delete everything between two positions (in either order), merging
    /// the blocks they span. Returns the collapsed position.
    @discardableResult
    public mutating func delete(_ a: Pos, _ b: Pos) -> Pos {
        let (from, to) = ordered(a, b)
        if from == to { return from }
        if from.block == to.block {
            blocks[from.block].cells.removeSubrange(from.offset..<to.offset)
            return from
        }
        let tail = blocks[to.block].cells[to.offset...]
        blocks[from.block].cells.removeSubrange(from.offset...)
        blocks[from.block].cells.append(contentsOf: tail)
        blocks.removeSubrange((from.block + 1)...to.block)
        return from
    }

    /// Split a block in two at `pos`. Returns the start of the new block.
    @discardableResult
    public mutating func split(at pos: Pos, origin: RecordID) -> Pos {
        let at = clamp(pos)
        let tail = Array(blocks[at.block].cells[at.offset...])
        blocks[at.block].cells.removeSubrange(at.offset...)
        blocks.insert(Block(id: allocID(), cells: tail, origin: origin), at: at.block + 1)
        return Pos(at.block + 1, 0)
    }

    public mutating func setStyle(_ a: Pos, _ b: Pos, _ flag: Style, on: Bool) {
        let (from, to) = ordered(a, b)
        for index in from.block...to.block {
            let start = index == from.block ? from.offset : 0
            let end = index == to.block ? to.offset : blocks[index].cells.count
            for i in start..<end {
                if on {
                    blocks[index].cells[i].style.insert(flag)
                } else {
                    blocks[index].cells[i].style.remove(flag)
                }
            }
        }
    }

    // MARK: Reading

    private func ordered(_ a: Pos, _ b: Pos) -> (Pos, Pos) {
        let (from, to) = a <= b ? (a, b) : (b, a)
        return (clamp(from), clamp(to))
    }

    /// Every cell between two positions, with its position.
    public func cells(_ a: Pos, _ b: Pos) -> [(pos: Pos, cell: Cell)] {
        let (from, to) = ordered(a, b)
        var out: [(Pos, Cell)] = []
        for index in from.block...to.block {
            let start = index == from.block ? from.offset : 0
            let end = index == to.block ? to.offset : blocks[index].cells.count
            for i in start..<end {
                out.append((Pos(index, i), blocks[index].cells[i]))
            }
        }
        return out
    }

    /// Plain text between two positions, blocks separated by a line feed.
    public func text(_ a: Pos, _ b: Pos) -> String {
        let (from, to) = ordered(a, b)
        var out = String.UnicodeScalarView()
        for index in from.block...to.block {
            if index > from.block { out.append("\n") }
            let start = index == from.block ? from.offset : 0
            let end = index == to.block ? to.offset : blocks[index].cells.count
            out.append(contentsOf: blocks[index].cells[start..<end].lazy.map(\.ch))
        }
        return String(out)
    }

    /// True if the range is non-empty and every cell in it has `flag`.
    public func allStyled(_ a: Pos, _ b: Pos, _ flag: Style) -> Bool {
        let cells = cells(a, b)
        return !cells.isEmpty && cells.allSatisfy { $0.cell.style.contains(flag) }
    }

    /// The style newly typed text takes on at `pos`: that of the character
    /// before the caret.
    public func style(at pos: Pos) -> Style {
        let pos = clamp(pos)
        return pos.offset > 0 ? blocks[pos.block].cells[pos.offset - 1].style : []
    }

    /// Characters we store: no carriage returns, no control characters other
    /// than line break and tab.
    static func isStorable(_ scalar: Unicode.Scalar) -> Bool {
        scalar == "\n" || scalar == "\t" || scalar.properties.generalCategory != .control
    }
}

// MARK: - As one string
//
// A text view holds the document as one string, addressed in UTF-16 units.
// Blocks are its paragraphs, separated by a line feed. A soft line break
// inside a block is stored as a line feed cell and shown as U+2028 LINE
// SEPARATOR, which a text view breaks the line at without ending the
// paragraph.

extension Doc {
    public static let softBreak: Unicode.Scalar = "\u{2028}"

    /// What a cell looks like in the flat string.
    public static func shown(_ scalar: Unicode.Scalar) -> Unicode.Scalar {
        scalar == "\n" ? softBreak : scalar
    }

    public var flatText: String {
        var out = String.UnicodeScalarView()
        for (index, block) in blocks.enumerated() {
            if index > 0 { out.append("\n") }
            out.append(contentsOf: block.cells.lazy.map { Doc.shown($0.ch) })
        }
        return String(out)
    }

    /// The length of `flatText` in UTF-16 units, without building it.
    public var utf16Count: Int {
        blocks.reduce(blocks.count - 1) { total, block in
            total + block.cells.reduce(0) { $0 + UTF16.width($1.ch) }
        }
    }

    /// The position at a UTF-16 offset of `flatText`. An offset inside a
    /// surrogate pair rounds down; one past the end is the end.
    public func pos(utf16 offset: Int) -> Pos {
        var remaining = max(offset, 0)
        for (index, block) in blocks.enumerated() {
            var seen = 0
            for (i, cell) in block.cells.enumerated() {
                let next = seen + UTF16.width(cell.ch)
                if next > remaining { return Pos(index, i) }
                seen = next
            }
            if remaining <= seen || index == blocks.count - 1 {
                return Pos(index, block.cells.count)
            }
            // The line feed that separates this block from the next.
            remaining -= seen + 1
        }
        return end
    }

    /// The UTF-16 offset of a position in `flatText`.
    public func utf16(of pos: Pos) -> Int {
        let pos = clamp(pos)
        var offset = 0
        for block in blocks[..<pos.block] {
            offset += block.cells.reduce(0) { $0 + UTF16.width($1.ch) } + 1
        }
        return offset + blocks[pos.block].cells[..<pos.offset].reduce(0) { $0 + UTF16.width($1.ch) }
    }

    /// Replace a UTF-16 range of `flatText` with `text`, as a text view
    /// reports an edit. In `text` a line feed (or U+2029) ends the block and
    /// U+2028 is a soft break. Returns the positions the new text spans.
    @discardableResult
    public mutating func replace(
        utf16 range: Range<Int>, with text: String, style: Style, origin: RecordID
    ) -> (from: Pos, to: Pos) {
        let from = delete(pos(utf16: range.lowerBound), pos(utf16: range.upperBound))
        var at = from
        var line = String.UnicodeScalarView()
        var previous: Unicode.Scalar?
        for scalar in text.unicodeScalars {
            defer { previous = scalar }
            switch scalar {
            case "\n" where previous == "\r":
                continue
            case "\n", "\r", "\u{2029}":
                at = insert(at: at, String(line), style: style, origin: origin)
                line.removeAll()
                at = split(at: at, origin: origin)
            case Doc.softBreak:
                line.append("\n")
            default:
                line.append(scalar)
            }
        }
        at = insert(at: at, String(line), style: style, origin: origin)
        return (from, at)
    }

    /// `text` as the document would show it once inserted: every kind of
    /// line ending as a single line feed, and no characters the document
    /// does not store. A text view that inserts this, and not what it was
    /// handed, holds exactly what the model holds.
    public static func sanitized(_ text: String) -> String {
        var out = String.UnicodeScalarView()
        var previous: Unicode.Scalar?
        for scalar in text.unicodeScalars {
            defer { previous = scalar }
            switch scalar {
            case "\n" where previous == "\r":
                continue
            case "\n", "\r", "\u{2029}":
                out.append("\n")
            case softBreak:
                out.append(softBreak)
            default:
                if isStorable(scalar) { out.append(scalar) }
            }
        }
        return String(out)
    }

    /// The record behind the character that starts at a UTF-16 offset.
    public func cell(utf16 offset: Int) -> Cell? {
        let pos = pos(utf16: offset)
        let cells = blocks[pos.block].cells
        return pos.offset < cells.count ? cells[pos.offset] : nil
    }
}

// MARK: - On-disk form

/// Serialized document. Styles and origins are run-length encoded over cell
/// offsets so the file stays readable and small.
extension Doc: Codable {
    private enum Keys: String, CodingKey {
        case version
        case nextBlockID = "next_block_id"
        case blocks
    }

    private struct BlockFile: Codable {
        var id: BlockID
        var origin: RecordID
        var text: String
        /// `[start, end, style bits]` for every run with a non-empty style.
        var styles: [[UInt64]]
        /// `[start, end, record id]` for every run with a record.
        var origins: [[UInt64]]

        enum CodingKeys: String, CodingKey {
            case id, origin, text, styles, origins
        }

        init(id: BlockID, origin: RecordID, text: String, styles: [[UInt64]], origins: [[UInt64]]) {
            self.id = id
            self.origin = origin
            self.text = text
            self.styles = styles
            self.origins = origins
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            id = try container.decode(BlockID.self, forKey: .id)
            origin = try container.decodeIfPresent(RecordID.self, forKey: .origin) ?? 0
            text = try container.decode(String.self, forKey: .text)
            styles = try container.decodeIfPresent([[UInt64]].self, forKey: .styles) ?? []
            origins = try container.decodeIfPresent([[UInt64]].self, forKey: .origins) ?? []
        }
    }

    private static func runs(_ cells: [Cell], _ key: (Cell) -> UInt64) -> [[UInt64]] {
        var out: [[UInt64]] = []
        for (i, cell) in cells.enumerated() {
            let value = key(cell)
            if value == 0 { continue }
            if let last = out.last, last[1] == UInt64(i), last[2] == value {
                out[out.count - 1][1] = UInt64(i + 1)
            } else {
                out.append([UInt64(i), UInt64(i + 1), value])
            }
        }
        return out
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: Keys.self)
        try container.encode(1 as UInt32, forKey: .version)
        try container.encode(nextBlockID, forKey: .nextBlockID)
        let files = blocks.map { block in
            BlockFile(
                id: block.id,
                origin: block.origin,
                text: block.text,
                styles: Doc.runs(block.cells) { UInt64($0.style.rawValue) },
                origins: Doc.runs(block.cells) { $0.origin }
            )
        }
        try container.encode(files, forKey: .blocks)
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: Keys.self)
        let next = try container.decode(BlockID.self, forKey: .nextBlockID)
        let files = try container.decode([BlockFile].self, forKey: .blocks)
        var blocks: [Block] = []
        var maxID: BlockID = 0
        for file in files {
            var cells = file.text.unicodeScalars.map { Cell(ch: $0) }
            // Tolerate hand-edited files: ignore runs that fall outside the text.
            func apply(_ runs: [[UInt64]], _ set: (inout Cell, UInt64) -> Void) {
                for run in runs where run.count == 3 {
                    let end = Int(min(run[1], UInt64(cells.count)))
                    let start = Int(min(run[0], UInt64(end)))
                    for i in start..<end { set(&cells[i], run[2]) }
                }
            }
            apply(file.styles) { $0.style = Style(rawValue: UInt8(truncatingIfNeeded: $1)) }
            apply(file.origins) { $0.origin = $1 }
            maxID = max(maxID, file.id)
            blocks.append(Block(id: file.id, cells: cells, origin: file.origin))
        }
        self.init()
        if !blocks.isEmpty {
            self.blocks = blocks
            self.nextBlockID = max(next, maxID.saturatingAdd(1))
        }
    }
}
