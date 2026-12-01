//! The system text-input protocol (what AppKit's `NSTextInputClient` asks of
//! a text view). This is the path every typed character arrives on, and also
//! how input methods compose text (dead keys, CJK, the emoji picker).
//!
//! The "document" the system sees is the block the caret is in; offsets on
//! this interface are UTF-16 code units within that block.

use super::{Editor, Selection};
use crate::doc::Pos;
use gpui::{
    Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point, px, size,
};
use std::ops::Range;

impl Editor {
    /// The range an input-method call applies to: the range it names, else
    /// the text being composed, else the selection.
    fn input_target(&self, range_utf16: Option<Range<usize>>) -> (Pos, Pos) {
        let block_ix = self.sel.head.block;
        let block = &self.doc.blocks[block_ix];
        if let Some(range) = range_utf16 {
            let start = block.offset_of_utf16(range.start);
            let end = block.offset_of_utf16(range.end).max(start);
            (Pos::new(block_ix, start), Pos::new(block_ix, end))
        } else if let Some((marked_block, range)) = &self.marked {
            (
                Pos::new(*marked_block, range.start),
                Pos::new(*marked_block, range.end),
            )
        } else {
            self.sel.range()
        }
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let block = self.doc.blocks.get(self.sel.head.block)?;
        let start = block.offset_of_utf16(range_utf16.start);
        let end = block.offset_of_utf16(range_utf16.end).max(start);
        *adjusted_range = Some(block.utf16_of(start)..block.utf16_of(end));
        Some(block.cells[start..end].iter().map(|c| c.ch).collect())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let block_ix = self.sel.head.block;
        let block = self.doc.blocks.get(block_ix)?;
        // A selection reaching into other blocks is reported as the part of
        // it that lies in this one.
        let (from, to) = self.sel.range();
        let start = if from.block == block_ix {
            from.offset
        } else {
            0
        };
        let end = if to.block == block_ix {
            to.offset
        } else {
            block.len()
        };
        Some(UTF16Selection {
            range: block.utf16_of(start)..block.utf16_of(end),
            reversed: self.sel.head < self.sel.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let (block_ix, range) = self.marked.as_ref()?;
        let block = self.doc.blocks.get(*block_ix)?;
        Some(block.utf16_of(range.start)..block.utf16_of(range.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        let (from, to) = self.input_target(range_utf16);
        self.marked = None;
        self.type_text(from, to, text, false, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        let (from, to) = self.input_target(range_utf16);
        let (start, end) = self.type_text(from, to, new_text, true, cx);
        self.marked = (start != end).then_some((start.block, start.offset..end.offset));
        if let Some(selected) = new_selected_range_utf16 {
            // The new selection is given relative to the start of the new text.
            let block = &self.doc.blocks[start.block];
            let base = block.utf16_of(start.offset);
            let anchor = block.offset_of_utf16(base + selected.start).min(end.offset);
            let head = block.offset_of_utf16(base + selected.end).min(end.offset);
            self.sel = Selection {
                anchor: Pos::new(start.block, anchor),
                head: Pos::new(start.block, head),
            };
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where the input method should put its candidate window.
        let block_ix = self.sel.head.block;
        let block = self.doc.blocks.get(block_ix)?;
        let start = Pos::new(block_ix, block.offset_of_utf16(range_utf16.start));
        let end = Pos::new(block_ix, block.offset_of_utf16(range_utf16.end));
        let (origin, line_height) = self.caret_point(start)?;
        let width = match self.caret_point(end) {
            Some((end_point, _)) if end_point.y == origin.y && end_point.x > origin.x => {
                end_point.x - origin.x
            }
            _ => px(1.),
        };
        Some(Bounds::new(
            point(origin.x, origin.y),
            size(width, line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (pos, _) = self.pos_for_point(at)?;
        (pos.block == self.sel.head.block).then(|| self.doc.blocks[pos.block].utf16_of(pos.offset))
    }
}
