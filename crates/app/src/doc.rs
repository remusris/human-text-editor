//! The document model: a list of paragraph blocks, each a list of cells.
//!
//! A cell is one `char` plus its inline style and the id of the input record
//! that put it there. Keeping provenance on the character itself means it
//! survives every edit for free: splitting, merging, dragging blocks around
//! and undo all move cells, never renumber them.
//!
//! Positions are `(block index, cell offset)`. Nothing in here knows about
//! GPUI; everything is plain data and is unit-tested directly.

use serde::{Deserialize, Serialize};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Id of a [`crate::provenance::Record`]. `0` means "no record" (text that
/// was not entered through the editor, e.g. a document created by hand).
pub type RecordId = u64;
pub type BlockId = u64;

/// Inline formatting flags.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Style(u8);

impl Style {
    pub const NONE: Style = Style(0);
    pub const BOLD: Style = Style(1);
    pub const ITALIC: Style = Style(1 << 1);
    pub const UNDERLINE: Style = Style(1 << 2);
    pub const STRIKE: Style = Style(1 << 3);

    pub fn contains(self, flag: Style) -> bool {
        self.0 & flag.0 == flag.0
    }

    #[must_use]
    pub fn with(self, flag: Style, on: bool) -> Style {
        if on {
            Style(self.0 | flag.0)
        } else {
            Style(self.0 & !flag.0)
        }
    }

    pub fn bits(self) -> u8 {
        self.0
    }

    pub fn from_bits(bits: u8) -> Style {
        Style(bits & 0b1111)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: Style,
    pub origin: RecordId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Stable identity, independent of the block's position in the document.
    pub id: BlockId,
    pub cells: Vec<Cell>,
    /// The input that created this block (Enter, or a multi-line paste).
    pub origin: RecordId,
}

/// A caret position: a cell boundary inside a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub block: usize,
    pub offset: usize,
}

impl Pos {
    pub const fn new(block: usize, offset: usize) -> Self {
        Self { block, offset }
    }
}

impl Block {
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn text(&self) -> String {
        self.cells.iter().map(|c| c.ch).collect()
    }

    /// UTF-8 byte index of a cell offset (for the text layout engine).
    pub fn byte_of(&self, offset: usize) -> usize {
        self.cells
            .iter()
            .take(offset)
            .map(|c| c.ch.len_utf8())
            .sum()
    }

    /// Cell offset of a UTF-8 byte index; indices inside a char round down.
    pub fn offset_of_byte(&self, byte: usize) -> usize {
        let mut seen = 0;
        for (i, cell) in self.cells.iter().enumerate() {
            let next = seen + cell.ch.len_utf8();
            if next > byte {
                return i;
            }
            seen = next;
        }
        self.cells.len()
    }

    /// UTF-16 code unit index of a cell offset (for the system input method).
    pub fn utf16_of(&self, offset: usize) -> usize {
        self.cells
            .iter()
            .take(offset)
            .map(|c| c.ch.len_utf16())
            .sum()
    }

    /// Cell offset of a UTF-16 index; indices inside a surrogate pair round down.
    pub fn offset_of_utf16(&self, utf16: usize) -> usize {
        let mut seen = 0;
        for (i, cell) in self.cells.iter().enumerate() {
            let next = seen + cell.ch.len_utf16();
            if next > utf16 {
                return i;
            }
            seen = next;
        }
        self.cells.len()
    }

    /// Cell offsets at which the caret may rest: grapheme cluster boundaries,
    /// so an emoji with modifiers or a letter with combining marks is one stop.
    fn boundaries(&self) -> Vec<usize> {
        let text = self.text();
        let mut out = Vec::with_capacity(self.cells.len() + 1);
        let mut offset = 0;
        out.push(0);
        for grapheme in text.graphemes(true) {
            offset += grapheme.chars().count();
            out.push(offset);
        }
        out
    }

    pub fn prev_boundary(&self, offset: usize) -> usize {
        self.boundaries()
            .into_iter()
            .rev()
            .find(|b| *b < offset)
            .unwrap_or(0)
    }

    pub fn next_boundary(&self, offset: usize) -> usize {
        self.boundaries()
            .into_iter()
            .find(|b| *b > offset)
            .unwrap_or(self.len())
    }

    /// Snap an arbitrary cell offset down to a caret stop.
    pub fn snap(&self, offset: usize) -> usize {
        self.boundaries()
            .into_iter()
            .rev()
            .find(|b| *b <= offset)
            .unwrap_or(0)
    }

    /// Word spans as cell ranges (whitespace and punctuation runs excluded).
    fn words(&self) -> Vec<Range<usize>> {
        let text = self.text();
        let mut out = Vec::new();
        let mut offset = 0;
        for piece in text.split_word_bounds() {
            let len = piece.chars().count();
            if piece.chars().any(char::is_alphanumeric) {
                out.push(offset..offset + len);
            }
            offset += len;
        }
        out
    }

    /// Where option-left lands from `offset`.
    pub fn prev_word_start(&self, offset: usize) -> usize {
        self.words()
            .into_iter()
            .rev()
            .find(|w| w.start < offset)
            .map_or(0, |w| w.start)
    }

    /// Where option-right lands from `offset`.
    pub fn next_word_end(&self, offset: usize) -> usize {
        self.words()
            .into_iter()
            .find(|w| w.end > offset)
            .map_or(self.len(), |w| w.end)
    }

    /// The word under `offset` (double-click), or the single cell there.
    pub fn word_at(&self, offset: usize) -> Range<usize> {
        if let Some(word) = self
            .words()
            .into_iter()
            .find(|w| w.start <= offset && offset < w.end)
        {
            return word;
        }
        let start = self.snap(offset.min(self.len()));
        start..self.next_boundary(start)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    pub blocks: Vec<Block>,
    next_block_id: BlockId,
}

impl Default for Doc {
    fn default() -> Self {
        Self::new()
    }
}

impl Doc {
    /// A document with one empty paragraph. A document always has at least
    /// one block.
    pub fn new() -> Self {
        Self {
            blocks: vec![Block {
                id: 1,
                cells: Vec::new(),
                origin: 0,
            }],
            next_block_id: 2,
        }
    }

    /// One block per line, no provenance. Convenience for tests.
    pub fn from_plain(text: &str) -> Self {
        let mut doc = Doc {
            blocks: Vec::new(),
            next_block_id: 1,
        };
        for line in text.split('\n') {
            let id = doc.alloc_id();
            let cells = line
                .chars()
                .map(|ch| Cell {
                    ch,
                    style: Style::NONE,
                    origin: 0,
                })
                .collect();
            doc.blocks.push(Block {
                id,
                cells,
                origin: 0,
            });
        }
        doc
    }

    fn alloc_id(&mut self) -> BlockId {
        let id = self.next_block_id;
        self.next_block_id += 1;
        id
    }

    pub fn start(&self) -> Pos {
        Pos::new(0, 0)
    }

    pub fn end(&self) -> Pos {
        let last = self.blocks.len() - 1;
        Pos::new(last, self.blocks[last].len())
    }

    pub fn block_end(&self, block: usize) -> Pos {
        Pos::new(block, self.blocks[block].len())
    }

    /// Force a position into the document and onto a caret stop.
    pub fn clamp(&self, pos: Pos) -> Pos {
        let block = pos.block.min(self.blocks.len() - 1);
        let offset = self.blocks[block].snap(pos.offset.min(self.blocks[block].len()));
        Pos::new(block, offset)
    }

    pub fn index_of(&self, id: BlockId) -> Option<usize> {
        self.blocks.iter().position(|b| b.id == id)
    }

    pub fn is_blank(&self) -> bool {
        self.blocks.len() == 1 && self.blocks[0].is_empty()
    }

    pub fn char_count(&self) -> usize {
        self.blocks.iter().map(Block::len).sum()
    }

    // ---- editing ---------------------------------------------------------

    /// Insert `text` inside one block. A `'\n'` becomes a soft line break in
    /// that block. Returns the position after the inserted text.
    pub fn insert(&mut self, at: Pos, text: &str, style: Style, origin: RecordId) -> Pos {
        let at = self.clamp(at);
        let cells: Vec<Cell> = sanitize(text)
            .map(|ch| Cell { ch, style, origin })
            .collect();
        let count = cells.len();
        self.blocks[at.block]
            .cells
            .splice(at.offset..at.offset, cells);
        Pos::new(at.block, at.offset + count)
    }

    /// Insert `text`, starting a new block at every line break (paste).
    /// Returns the position after the inserted text.
    pub fn insert_lines(&mut self, at: Pos, text: &str, style: Style, origin: RecordId) -> Pos {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut pos = self.clamp(at);
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                pos = self.split(pos, origin);
            }
            pos = self.insert(pos, line, style, origin);
        }
        pos
    }

    /// Delete everything between two positions (in either order), merging
    /// the blocks they span. Returns the collapsed position.
    pub fn delete(&mut self, a: Pos, b: Pos) -> Pos {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        let (from, to) = (self.clamp(from), self.clamp(to));
        if from == to {
            return from;
        }
        if from.block == to.block {
            self.blocks[from.block].cells.drain(from.offset..to.offset);
            return from;
        }
        let tail: Vec<Cell> = self.blocks[to.block].cells.split_off(to.offset);
        self.blocks[from.block].cells.truncate(from.offset);
        self.blocks[from.block].cells.extend(tail);
        self.blocks.drain(from.block + 1..=to.block);
        from
    }

    /// Split a block in two at `at`. Returns the start of the new block.
    pub fn split(&mut self, at: Pos, origin: RecordId) -> Pos {
        let at = self.clamp(at);
        let tail = self.blocks[at.block].cells.split_off(at.offset);
        let id = self.alloc_id();
        self.blocks.insert(
            at.block + 1,
            Block {
                id,
                cells: tail,
                origin,
            },
        );
        Pos::new(at.block + 1, 0)
    }

    /// Move the block at index `from` so that it sits before the block that
    /// is currently at index `before` (`before == len` moves it to the end).
    /// Returns the block's new index.
    pub fn move_block(&mut self, from: usize, before: usize) -> usize {
        let before = before.min(self.blocks.len());
        if from >= self.blocks.len() || before == from || before == from + 1 {
            return from.min(self.blocks.len() - 1);
        }
        let block = self.blocks.remove(from);
        let target = if before > from { before - 1 } else { before };
        self.blocks.insert(target, block);
        target
    }

    // ---- reading ---------------------------------------------------------

    /// Plain text between two positions, blocks separated by `'\n'`.
    pub fn text(&self, a: Pos, b: Pos) -> String {
        let (from, to) = self.ordered(a, b);
        let mut out = String::new();
        for (index, cells) in self.spans(from, to) {
            // Every block after the first contributes its line break, even
            // when it contributes no characters.
            if index > from.block {
                out.push('\n');
            }
            out.extend(cells.iter().map(|c| c.ch));
        }
        out
    }

    /// The slice of each block that lies between two ordered positions.
    fn spans(&self, from: Pos, to: Pos) -> impl Iterator<Item = (usize, &[Cell])> {
        self.blocks
            .iter()
            .enumerate()
            .take(to.block + 1)
            .skip(from.block)
            .map(move |(index, block)| {
                let start = if index == from.block { from.offset } else { 0 };
                let end = if index == to.block {
                    to.offset
                } else {
                    block.len()
                };
                (index, &block.cells[start..end])
            })
    }

    fn ordered(&self, a: Pos, b: Pos) -> (Pos, Pos) {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        (self.clamp(from), self.clamp(to))
    }

    /// Every cell between two positions, with its position.
    pub fn cells(&self, a: Pos, b: Pos) -> impl Iterator<Item = (Pos, &Cell)> {
        let (from, to) = self.ordered(a, b);
        self.spans(from, to).flat_map(move |(index, cells)| {
            let start = if index == from.block { from.offset } else { 0 };
            cells
                .iter()
                .enumerate()
                .map(move |(i, cell)| (Pos::new(index, start + i), cell))
        })
    }

    /// True if the range is non-empty and every cell in it has `flag`.
    pub fn all_styled(&self, a: Pos, b: Pos, flag: Style) -> bool {
        let mut any = false;
        for (_, cell) in self.cells(a, b) {
            if !cell.style.contains(flag) {
                return false;
            }
            any = true;
        }
        any
    }

    pub fn set_style(&mut self, a: Pos, b: Pos, flag: Style, on: bool) {
        let (from, to) = self.ordered(a, b);
        for (index, block) in self
            .blocks
            .iter_mut()
            .enumerate()
            .take(to.block + 1)
            .skip(from.block)
        {
            let start = if index == from.block { from.offset } else { 0 };
            let end = if index == to.block {
                to.offset
            } else {
                block.len()
            };
            for cell in &mut block.cells[start..end] {
                cell.style = cell.style.with(flag, on);
            }
        }
    }

    /// The style newly typed text takes on at `pos`: that of the character
    /// before the caret.
    pub fn style_at(&self, pos: Pos) -> Style {
        let pos = self.clamp(pos);
        match pos.offset.checked_sub(1) {
            Some(prev) => self.blocks[pos.block].cells[prev].style,
            None => Style::NONE,
        }
    }

    // ---- caret movement --------------------------------------------------

    pub fn prev_pos(&self, pos: Pos) -> Pos {
        let pos = self.clamp(pos);
        if pos.offset > 0 {
            Pos::new(pos.block, self.blocks[pos.block].prev_boundary(pos.offset))
        } else if pos.block > 0 {
            self.block_end(pos.block - 1)
        } else {
            pos
        }
    }

    pub fn next_pos(&self, pos: Pos) -> Pos {
        let pos = self.clamp(pos);
        if pos.offset < self.blocks[pos.block].len() {
            Pos::new(pos.block, self.blocks[pos.block].next_boundary(pos.offset))
        } else if pos.block + 1 < self.blocks.len() {
            Pos::new(pos.block + 1, 0)
        } else {
            pos
        }
    }

    pub fn prev_word(&self, pos: Pos) -> Pos {
        let pos = self.clamp(pos);
        if pos.offset == 0 {
            return self.prev_pos(pos);
        }
        Pos::new(
            pos.block,
            self.blocks[pos.block].prev_word_start(pos.offset),
        )
    }

    pub fn next_word(&self, pos: Pos) -> Pos {
        let pos = self.clamp(pos);
        if pos.offset == self.blocks[pos.block].len() {
            return self.next_pos(pos);
        }
        Pos::new(pos.block, self.blocks[pos.block].next_word_end(pos.offset))
    }
}

/// Characters we store: no carriage returns, no control characters other
/// than line break and tab.
fn sanitize(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .filter(|ch| *ch == '\n' || *ch == '\t' || !ch.is_control())
}

// ---- on-disk form --------------------------------------------------------

/// Serialized document. Styles and origins are run-length encoded over cell
/// offsets so the file stays readable and small.
#[derive(Serialize, Deserialize)]
struct DocFile {
    version: u32,
    next_block_id: BlockId,
    blocks: Vec<BlockFile>,
}

#[derive(Serialize, Deserialize)]
struct BlockFile {
    id: BlockId,
    #[serde(default)]
    origin: RecordId,
    text: String,
    /// `[start, end, style bits]` for every run with a non-empty style.
    #[serde(default)]
    styles: Vec<(usize, usize, u8)>,
    /// `[start, end, record id]` for every run with a record.
    #[serde(default)]
    origins: Vec<(usize, usize, RecordId)>,
}

fn runs<T: PartialEq + Copy>(
    cells: &[Cell],
    key: impl Fn(&Cell) -> T,
    skip: T,
) -> Vec<(usize, usize, T)> {
    let mut out: Vec<(usize, usize, T)> = Vec::new();
    for (i, cell) in cells.iter().enumerate() {
        let value = key(cell);
        if value == skip {
            continue;
        }
        match out.last_mut() {
            Some((_, end, last)) if *end == i && *last == value => *end = i + 1,
            _ => out.push((i, i + 1, value)),
        }
    }
    out
}

impl Serialize for Doc {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let blocks = self
            .blocks
            .iter()
            .map(|block| BlockFile {
                id: block.id,
                origin: block.origin,
                text: block.text(),
                styles: runs(&block.cells, |c| c.style.bits(), 0),
                origins: runs(&block.cells, |c| c.origin, 0),
            })
            .collect();
        DocFile {
            version: 1,
            next_block_id: self.next_block_id,
            blocks,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Doc {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = DocFile::deserialize(deserializer)?;
        let mut max_id = 0;
        let mut blocks: Vec<Block> = Vec::with_capacity(file.blocks.len());
        for block in file.blocks {
            let mut cells: Vec<Cell> = block
                .text
                .chars()
                .map(|ch| Cell {
                    ch,
                    style: Style::NONE,
                    origin: 0,
                })
                .collect();
            // Tolerate hand-edited files: ignore runs that fall outside the text.
            for (start, end, bits) in block.styles {
                for cell in cells.iter_mut().take(end).skip(start) {
                    cell.style = Style::from_bits(bits);
                }
            }
            for (start, end, origin) in block.origins {
                for cell in cells.iter_mut().take(end).skip(start) {
                    cell.origin = origin;
                }
            }
            max_id = max_id.max(block.id);
            blocks.push(Block {
                id: block.id,
                cells,
                origin: block.origin,
            });
        }
        if blocks.is_empty() {
            return Ok(Doc::new());
        }
        Ok(Doc {
            blocks,
            next_block_id: file.next_block_id.max(max_id.saturating_add(1)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Documents come out of exports that anyone may have signed.
    #[test]
    fn a_block_id_as_large_as_ids_go_does_not_overflow() {
        let json = format!(
            r#"{{"version":1,"next_block_id":{max},"blocks":[
                {{"id":{max},"origin":{max},"text":"ab","origins":[[0,2,{max}]],"styles":[[0,{big},1]]}}]}}"#,
            max = u64::MAX,
            big = usize::MAX
        );
        let doc: Doc = serde_json::from_str(&json).unwrap();
        assert_eq!(doc.blocks[0].id, u64::MAX);
        assert_eq!(doc.blocks[0].cells[1].origin, u64::MAX);
        assert!(doc.blocks[0].cells[1].style.contains(Style::BOLD));
        assert_eq!(doc.text(doc.start(), doc.end()), "ab");
    }

    fn p(block: usize, offset: usize) -> Pos {
        Pos::new(block, offset)
    }

    fn lines(doc: &Doc) -> Vec<String> {
        doc.blocks.iter().map(Block::text).collect()
    }

    #[test]
    fn insert_tags_every_character_with_its_origin() {
        let mut doc = Doc::new();
        let end = doc.insert(p(0, 0), "ac", Style::NONE, 1);
        assert_eq!(end, p(0, 2));
        let end = doc.insert(p(0, 1), "b", Style::BOLD, 2);
        assert_eq!(end, p(0, 2));
        assert_eq!(lines(&doc), ["abc"]);
        let origins: Vec<_> = doc.blocks[0].cells.iter().map(|c| c.origin).collect();
        assert_eq!(origins, [1, 2, 1]);
        assert!(doc.blocks[0].cells[1].style.contains(Style::BOLD));
    }

    #[test]
    fn insert_drops_control_characters_but_keeps_soft_breaks() {
        let mut doc = Doc::new();
        doc.insert(p(0, 0), "a\r\n\u{7}b", Style::NONE, 1);
        assert_eq!(lines(&doc), ["a\nb"]);
    }

    #[test]
    fn split_and_merge_round_trip_keeps_cells_and_ids() {
        let mut doc = Doc::from_plain("hello world");
        doc.set_style(p(0, 6), p(0, 11), Style::ITALIC, true);
        let original = doc.blocks[0].cells.clone();
        let first_id = doc.blocks[0].id;

        let new_start = doc.split(p(0, 5), 7);
        assert_eq!(new_start, p(1, 0));
        assert_eq!(lines(&doc), ["hello", " world"]);
        assert_eq!(doc.blocks[1].origin, 7);
        assert_ne!(doc.blocks[1].id, first_id);

        // Backspace at the start of a block: delete across the boundary.
        let caret = doc.delete(doc.block_end(0), p(1, 0));
        assert_eq!(caret, p(0, 5));
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks[0].cells, original);
        assert_eq!(doc.blocks[0].id, first_id);
    }

    #[test]
    fn delete_across_several_blocks_merges_the_ends() {
        let mut doc = Doc::from_plain("one\ntwo\nthree\nfour");
        let caret = doc.delete(p(3, 1), p(0, 2)); // reversed on purpose
        assert_eq!(caret, p(0, 2));
        assert_eq!(lines(&doc), ["onour"]);
    }

    #[test]
    fn a_document_never_loses_its_last_block() {
        let mut doc = Doc::from_plain("a\nb");
        doc.delete(doc.start(), doc.end());
        assert_eq!(doc.blocks.len(), 1);
        assert!(doc.is_blank());
    }

    #[test]
    fn insert_lines_makes_a_block_per_line() {
        let mut doc = Doc::from_plain("ab");
        let end = doc.insert_lines(p(0, 1), "X\r\nY\nZ", Style::NONE, 9);
        assert_eq!(lines(&doc), ["aX", "Y", "Zb"]);
        assert_eq!(end, p(2, 1));
        assert_eq!(doc.blocks[1].origin, 9);
        assert!(doc.blocks[1].cells.iter().all(|c| c.origin == 9));
        // Ids stay unique.
        let mut ids: Vec<_> = doc.blocks.iter().map(|b| b.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn text_between_positions_includes_block_breaks() {
        let doc = Doc::from_plain("one\n\nthree");
        assert_eq!(doc.text(p(0, 1), p(2, 2)), "ne\n\nth");
        assert_eq!(doc.text(p(2, 2), p(0, 1)), "ne\n\nth");
        assert_eq!(doc.text(p(0, 1), p(0, 3)), "ne");
        assert_eq!(doc.text(p(0, 3), p(1, 0)), "\n");
        assert_eq!(doc.text(doc.start(), doc.end()), "one\n\nthree");
    }

    #[test]
    fn style_toggle_semantics() {
        let mut doc = Doc::from_plain("abcd");
        assert!(!doc.all_styled(p(0, 0), p(0, 4), Style::BOLD));
        doc.set_style(p(0, 1), p(0, 3), Style::BOLD, true);
        assert!(doc.all_styled(p(0, 1), p(0, 3), Style::BOLD));
        assert!(!doc.all_styled(p(0, 0), p(0, 3), Style::BOLD));
        assert!(
            !doc.all_styled(p(0, 2), p(0, 2), Style::BOLD),
            "empty range is not styled"
        );
        doc.set_style(p(0, 0), p(0, 4), Style::STRIKE, true);
        doc.set_style(p(0, 0), p(0, 4), Style::BOLD, false);
        assert!(doc.blocks[0].cells.iter().all(|c| c.style == Style::STRIKE));
        assert_eq!(doc.style_at(p(0, 2)), Style::STRIKE);
        assert_eq!(doc.style_at(p(0, 0)), Style::NONE);
    }

    #[test]
    fn move_block_before_index() {
        let ids = |doc: &Doc| {
            doc.blocks
                .iter()
                .map(|b| b.text())
                .collect::<Vec<_>>()
                .join("")
        };
        let mut doc = Doc::from_plain("a\nb\nc\nd");
        assert_eq!(doc.move_block(0, 3), 2);
        assert_eq!(ids(&doc), "bcad");
        assert_eq!(doc.move_block(3, 0), 0);
        assert_eq!(ids(&doc), "dbca");
        assert_eq!(doc.move_block(1, 4), 3);
        assert_eq!(ids(&doc), "dcab");
        // Dropping a block onto either of its own edges is a no-op.
        assert_eq!(doc.move_block(2, 2), 2);
        assert_eq!(doc.move_block(2, 3), 2);
        assert_eq!(ids(&doc), "dcab");
    }

    #[test]
    fn caret_moves_by_grapheme_and_across_blocks() {
        // "e" + combining acute, then a family emoji (ZWJ sequence).
        let mut doc = Doc::from_plain("e\u{301}👨‍👩‍👧x\nb");
        let block = &doc.blocks[0];
        assert_eq!(block.len(), 2 + 5 + 1);
        assert_eq!(doc.next_pos(p(0, 0)), p(0, 2));
        assert_eq!(doc.next_pos(p(0, 2)), p(0, 7));
        assert_eq!(doc.prev_pos(p(0, 7)), p(0, 2));
        assert_eq!(doc.next_pos(p(0, 8)), p(1, 0));
        assert_eq!(doc.prev_pos(p(1, 0)), p(0, 8));
        assert_eq!(doc.prev_pos(p(0, 0)), p(0, 0));
        assert_eq!(doc.next_pos(p(1, 1)), p(1, 1));
        // A position inside a cluster snaps to its start.
        assert_eq!(doc.clamp(p(0, 4)), p(0, 2));
        assert_eq!(doc.clamp(p(9, 9)), p(1, 1));
        // Backspace over the emoji removes the whole cluster.
        let caret = doc.delete(doc.prev_pos(p(0, 7)), p(0, 7));
        assert_eq!(caret, p(0, 2));
        assert_eq!(doc.blocks[0].text(), "e\u{301}x");
    }

    #[test]
    fn word_motion_and_word_at() {
        let doc = Doc::from_plain("hello, big world");
        let b = &doc.blocks[0];
        assert_eq!(b.next_word_end(0), 5);
        assert_eq!(b.next_word_end(5), 10);
        assert_eq!(b.prev_word_start(10), 7);
        assert_eq!(b.prev_word_start(7), 0);
        assert_eq!(b.word_at(8), 7..10);
        assert_eq!(b.word_at(5), 5..6, "punctuation selects itself");
        assert_eq!(doc.next_word(p(0, 16)), p(0, 16));
        assert_eq!(doc.prev_word(p(0, 0)), p(0, 0));
    }

    #[test]
    fn offset_conversions() {
        let doc = Doc::from_plain("aé😀b");
        let b = &doc.blocks[0];
        assert_eq!(
            (
                b.byte_of(0),
                b.byte_of(1),
                b.byte_of(2),
                b.byte_of(3),
                b.byte_of(4)
            ),
            (0, 1, 3, 7, 8)
        );
        assert_eq!(b.offset_of_byte(3), 2);
        assert_eq!(b.offset_of_byte(5), 2, "inside the emoji rounds down");
        assert_eq!(b.offset_of_byte(99), 4);
        assert_eq!((b.utf16_of(2), b.utf16_of(3), b.utf16_of(4)), (2, 4, 5));
        assert_eq!(b.offset_of_utf16(4), 3);
        assert_eq!(
            b.offset_of_utf16(3),
            2,
            "inside a surrogate pair rounds down"
        );
    }

    #[test]
    fn serde_round_trip_preserves_styles_origins_and_ids() {
        let mut doc = Doc::new();
        doc.insert(p(0, 0), "plain ", Style::NONE, 1);
        doc.insert(p(0, 6), "bold", Style::BOLD.with(Style::UNDERLINE, true), 2);
        let second = doc.split(p(0, 10), 3);
        doc.insert(second, "tail", Style::NONE, 0);

        let json = serde_json::to_string_pretty(&doc).unwrap();
        let back: Doc = serde_json::from_str(&json).unwrap();
        assert_eq!(back, doc);

        // New blocks in the reloaded document get fresh ids.
        let mut back = back;
        back.split(p(1, 2), 0);
        let mut ids: Vec<_> = back.blocks.iter().map(|b| b.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn deserialize_tolerates_out_of_range_runs_and_empty_files() {
        let json = r#"{"version":1,"next_block_id":1,"blocks":[
            {"id":5,"text":"ab","styles":[[1,99,1]],"origins":[[7,9,3]]}]}"#;
        let mut doc: Doc = serde_json::from_str(json).unwrap();
        assert!(doc.blocks[0].cells[1].style.contains(Style::BOLD));
        assert!(doc.blocks[0].cells.iter().all(|c| c.origin == 0));
        // next_block_id in the file was stale; ids must still not collide.
        doc.split(p(0, 1), 0);
        assert_ne!(doc.blocks[1].id, 5);

        let empty: Doc =
            serde_json::from_str(r#"{"version":1,"next_block_id":1,"blocks":[]}"#).unwrap();
        assert_eq!(empty.blocks.len(), 1);
    }
}
