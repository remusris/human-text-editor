//! A single-line text field (GPUI has none built in), used to rename
//! documents in the sidebar. Enter confirms, Escape cancels; the owner
//! decides what losing focus means.
//!
//! Keys reuse the editor's actions under this field's own key context.

use crate::editor::{
    Backspace, Cancel, Copy, Delete, MoveLeft, MoveLineEnd, MoveLineStart, MoveRight, Paste,
    SelectAll,
};
use crate::theme::Theme;
use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, HighlightStyle, KeyBinding, MouseButton, MouseDownEvent, Pixels, Point,
    StyledText, TextLayout, UTF16Selection, UnderlineStyle, Window, actions, canvas, div, fill,
    point, prelude::*, px, size,
};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

actions!(text_field, [Confirm]);

pub const KEY_CONTEXT: &str = "TextField";

pub fn bind_keys(cx: &mut App) {
    let c = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("enter", Confirm, c),
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", MoveLeft, c),
        KeyBinding::new("right", MoveRight, c),
        KeyBinding::new("cmd-left", MoveLineStart, c),
        KeyBinding::new("cmd-right", MoveLineEnd, c),
        KeyBinding::new("home", MoveLineStart, c),
        KeyBinding::new("end", MoveLineEnd, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-v", Paste, c),
    ]);
}

pub enum TextFieldEvent {
    Confirmed,
    Cancelled,
}

pub struct TextField {
    focus: FocusHandle,
    text: String,
    /// Byte range; empty when it is just a caret.
    selection: Range<usize>,
    /// Text being composed by an input method.
    marked: Option<Range<usize>>,
    /// Where the text was laid out in the last frame.
    layout: Rc<RefCell<Option<TextLayout>>>,
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    /// A field holding `text`, all of it selected.
    pub fn new(text: &str, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: text.to_string(),
            selection: 0..text.len(),
            marked: None,
            layout: Rc::default(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn focus(&self, window: &mut Window) {
        window.focus(&self.focus);
    }

    fn replace(&mut self, range: Range<usize>, new: &str) -> Range<usize> {
        // Line breaks have no place in a name.
        let new: String = new.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        self.text.replace_range(range.clone(), &new);
        let inserted = range.start..range.start + new.len();
        self.selection = inserted.end..inserted.end;
        inserted
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|i| *i < offset)
            .last()
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, g)| i + g.len())
            .find(|end| *end > offset)
            .unwrap_or(self.text.len())
    }

    fn delete(&mut self, forward: bool, cx: &mut Context<Self>) {
        let range = if !self.selection.is_empty() {
            self.selection.clone()
        } else if forward {
            self.selection.start..self.next_boundary(self.selection.start)
        } else {
            self.prev_boundary(self.selection.start)..self.selection.start
        };
        self.replace(range, "");
        self.marked = None;
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selection = offset..offset;
        self.marked = None;
        cx.notify();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus(window);
        let layout = self.layout.borrow().clone();
        if let Some(layout) = layout {
            let at = layout
                .index_for_position(event.position)
                .unwrap_or_else(|nearest| nearest);
            self.move_to(at.min(self.text.len()), cx);
        }
    }

    fn utf16_to_offset(&self, utf16: usize) -> usize {
        let mut seen = 0;
        for (i, c) in self.text.char_indices() {
            if seen >= utf16 {
                return i;
            }
            seen += c.len_utf16();
        }
        self.text.len()
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset].chars().map(char::len_utf16).sum()
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_to_offset(range.start)..self.utf16_to_offset(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let focused = self.focus.is_focused(window);
        let mut highlights = Vec::new();
        if !self.selection.is_empty() {
            highlights.push((
                self.selection.clone(),
                HighlightStyle {
                    background_color: Some(theme.selection),
                    ..HighlightStyle::default()
                },
            ));
        }
        if let Some(marked) = &self.marked {
            highlights.push((
                marked.clone(),
                HighlightStyle {
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: None,
                        wavy: false,
                    }),
                    ..HighlightStyle::default()
                },
            ));
        }
        let styled = StyledText::new(self.text.clone()).with_highlights(highlights);
        let text_layout = styled.layout().clone();
        let store = self.layout.clone();
        let caret = (focused && self.selection.is_empty()).then_some(self.selection.start);
        let caret_color = theme.caret;
        let focus = self.focus.clone();
        let entity = cx.entity();

        div()
            .id("text-field")
            .debug_selector(|| "text-field".into())
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(TextFieldEvent::Confirmed)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(TextFieldEvent::Cancelled)))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| this.delete(false, cx)))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.delete(true, cx)))
            .on_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                let to = if this.selection.is_empty() {
                    this.prev_boundary(this.selection.start)
                } else {
                    this.selection.start
                };
                this.move_to(to, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveRight, _, cx| {
                let to = if this.selection.is_empty() {
                    this.next_boundary(this.selection.end)
                } else {
                    this.selection.end
                };
                this.move_to(to, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveLineStart, _, cx| this.move_to(0, cx)))
            .on_action(
                cx.listener(|this, _: &MoveLineEnd, _, cx| this.move_to(this.text.len(), cx)),
            )
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.selection = 0..this.text.len();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                if !this.selection.is_empty() {
                    let text = this.text[this.selection.clone()].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    this.replace(this.selection.clone(), &text);
                    this.marked = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .w_full()
            .h(px(24.))
            .px(px(6.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .border_1()
            .border_color(theme.accent)
            .bg(theme.bg)
            .text_color(theme.text)
            .text_size(px(13.))
            .cursor_text()
            .overflow_hidden()
            .child(
                div().relative().flex_1().min_w_0().child(styled).child(
                    canvas(
                        move |_, _, _| {
                            *store.borrow_mut() = Some(text_layout.clone());
                            text_layout
                        },
                        move |bounds, text_layout, window, cx| {
                            if let Some(index) = caret
                                && let Some(top) = text_layout.position_for_index(index)
                            {
                                let height = text_layout.line_height();
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(top.x, top.y + px(2.)),
                                        size(px(1.5), height - px(4.)),
                                    ),
                                    caret_color,
                                ));
                            }
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity),
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                ),
            )
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        *adjusted_range = Some(self.range_to_utf16(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selection),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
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
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        self.replace(range, text);
        self.marked = None;
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        let inserted = self.replace(range, new_text);
        self.marked = (!inserted.is_empty()).then_some(inserted.clone());
        if let Some(selected) = new_selected_range_utf16 {
            let base = self.offset_to_utf16(inserted.start);
            let start = self
                .utf16_to_offset(base + selected.start)
                .min(inserted.end);
            let end = self.utf16_to_offset(base + selected.end).min(inserted.end);
            self.selection = start..end;
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.borrow().clone()?;
        let range = self.range_from_utf16(&range_utf16);
        let start = layout.position_for_index(range.start)?;
        let end = layout.position_for_index(range.end).unwrap_or(start);
        Some(Bounds::new(
            start,
            size((end.x - start.x).max(px(1.)), element_bounds.size.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.borrow().clone()?;
        let index = layout.index_for_position(at).unwrap_or_else(|i| i);
        Some(self.offset_to_utf16(index.min(self.text.len())))
    }
}
