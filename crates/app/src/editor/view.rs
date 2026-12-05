//! Rendering: top bar, the page of blocks, the floating selection toolbar,
//! and the status bar. The inspector panel lives in its own module.

use super::*;
use crate::provenance::Trust;
use crate::theme::Theme;
use gpui::{
    AnyElement, AvailableSpace, ClickEvent, Div, ElementInputHandler, FontStyle, FontWeight,
    HighlightStyle, Hsla, KeyUpEvent, Stateful, StrikethroughStyle, StyledText, UnderlineStyle,
    canvas, div, fill, prelude::*, size,
};
use std::collections::HashSet;

const GUTTER: Pixels = px(30.);
const TOOLBAR_HEIGHT: Pixels = px(34.);
const TEXT_SIZE: Pixels = px(16.);
const LINE_HEIGHT: Pixels = px(26.);
const BLOCK_PAD: Pixels = px(3.);

impl Render for DraggedBlock {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(420.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(self.theme.raised)
            .border_1()
            .border_color(self.theme.border)
            .shadow_md()
            .opacity(0.92)
            .text_color(self.theme.text)
            .text_size(px(14.))
            .truncate()
            .child(self.preview.clone())
    }
}

/// What distinguishes one run of text from the next when painting a block.
#[derive(Clone, Copy, PartialEq)]
struct RunKey {
    style: Style,
    selected: bool,
    marked: bool,
    trust: Option<Trust>,
}

impl RunKey {
    fn is_plain(&self) -> bool {
        self.style == Style::NONE && !self.selected && !self.marked && self.trust.is_none()
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        if !cx.has_active_drag() {
            self.drop_before = None;
        }

        let mut root = div()
            .id("editor-root")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            // The release half of layer 2, where the toolkit has to supply it.
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                this.capture.toolkit_key_up(&event.keystroke.key);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.text)
            .text_size(px(13.));
        root = self.bind_actions(root, cx);

        let page = self.render_page(&theme, window, cx).into_any_element();
        let inspector = self
            .inspector_open
            .then(|| self.render_inspector(&theme, window, cx).into_any_element());

        root.child(self.render_top_bar(&theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(page)
                    .children(inspector),
            )
            .child(self.render_status_bar(&theme))
    }
}

impl Editor {
    fn bind_actions(&self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        macro_rules! on {
            ($root:expr, $( $action:ty => |$this:ident, $cx:ident| $body:expr ),* $(,)?) => {
                $root$(.on_action(cx.listener(|$this, _: &$action, _window, $cx| $body)))*
            };
        }
        on!(root,
            Backspace => |this, cx| this.backspace(cx),
            Delete => |this, cx| this.delete_forward(cx),
            DeleteWordLeft => |this, cx| this.delete_to("backspace", |t, head| t.doc.prev_word(head), cx),
            DeleteWordRight => |this, cx| this.delete_to("delete", |t, head| t.doc.next_word(head), cx),
            DeleteToLineStart => |this, cx| this.delete_to("backspace", |t, head| t.line_edge(head, false), cx),
            Newline => |this, cx| this.newline(cx),
            SoftBreak => |this, cx| this.soft_break(cx),
            MoveLeft => |this, cx| this.move_caret(Motion::Left, false, cx),
            MoveRight => |this, cx| this.move_caret(Motion::Right, false, cx),
            MoveUp => |this, cx| this.move_caret(Motion::Up, false, cx),
            MoveDown => |this, cx| this.move_caret(Motion::Down, false, cx),
            MoveWordLeft => |this, cx| this.move_caret(Motion::WordLeft, false, cx),
            MoveWordRight => |this, cx| this.move_caret(Motion::WordRight, false, cx),
            MoveLineStart => |this, cx| this.move_caret(Motion::LineStart, false, cx),
            MoveLineEnd => |this, cx| this.move_caret(Motion::LineEnd, false, cx),
            MoveDocStart => |this, cx| this.move_caret(Motion::DocStart, false, cx),
            MoveDocEnd => |this, cx| this.move_caret(Motion::DocEnd, false, cx),
            SelectLeft => |this, cx| this.move_caret(Motion::Left, true, cx),
            SelectRight => |this, cx| this.move_caret(Motion::Right, true, cx),
            SelectUp => |this, cx| this.move_caret(Motion::Up, true, cx),
            SelectDown => |this, cx| this.move_caret(Motion::Down, true, cx),
            SelectWordLeft => |this, cx| this.move_caret(Motion::WordLeft, true, cx),
            SelectWordRight => |this, cx| this.move_caret(Motion::WordRight, true, cx),
            SelectLineStart => |this, cx| this.move_caret(Motion::LineStart, true, cx),
            SelectLineEnd => |this, cx| this.move_caret(Motion::LineEnd, true, cx),
            SelectDocStart => |this, cx| this.move_caret(Motion::DocStart, true, cx),
            SelectDocEnd => |this, cx| this.move_caret(Motion::DocEnd, true, cx),
            SelectAll => |this, cx| this.select_all(cx),
            Copy => |this, cx| this.copy(cx),
            Cut => |this, cx| this.cut(cx),
            Paste => |this, cx| this.paste(cx),
            Undo => |this, cx| this.undo(cx),
            Redo => |this, cx| this.redo(cx),
            ToggleBold => |this, cx| this.toggle_style(Style::BOLD, cx),
            ToggleItalic => |this, cx| this.toggle_style(Style::ITALIC, cx),
            ToggleUnderline => |this, cx| this.toggle_style(Style::UNDERLINE, cx),
            ToggleStrike => |this, cx| this.toggle_style(Style::STRIKE, cx),
            ToggleInspector => |this, cx| this.toggle_inspector(cx),
            ToggleProvenance => |this, cx| { this.show_trust = !this.show_trust; cx.notify() },
            Cancel => |this, cx| this.cancel(cx),
            ExportDocument => |this, cx| this.export(true, cx),
            ExportWithoutMedia => |this, cx| this.export(false, cx),
        )
    }

    // ---- top bar -----------------------------------------------------------

    /// A small pill button for the top bar.
    fn chip(
        id: &'static str,
        label: impl Into<SharedString>,
        dot: Option<Hsla>,
        active: bool,
        theme: &Theme,
    ) -> Stateful<Div> {
        let hover = theme.hover;
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .when(active, |d| d.bg(theme.active))
            .hover(move |s| s.bg(hover))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(if active { theme.text } else { theme.muted })
            .children(dot.map(|color| div().size(px(7.)).rounded_full().bg(color)))
            .child(label.into())
    }

    fn render_top_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let media_chip = |id, name: &str, state: &CaptureState| {
            let (label, dot, active) = match state {
                CaptureState::Off => (format!("{name} off"), None, false),
                CaptureState::Starting => (format!("{name} starting…"), Some(theme.warn), true),
                CaptureState::On => (format!("{name} on"), Some(theme.bad), true),
                CaptureState::Failed(_) => (format!("{name} unavailable"), Some(theme.warn), false),
            };
            Self::chip(id, label, dot, active, theme)
        };

        let status = &self.capture_status;
        let hardware = if status.hid.is_active() {
            Self::chip(
                "hardware",
                "Hardware verification on",
                Some(theme.ok),
                true,
                theme,
            )
        } else if status.access == Access::Granted {
            Self::chip(
                "hardware",
                "Hardware verification unavailable",
                Some(theme.warn),
                false,
                theme,
            )
        } else {
            Self::chip(
                "hardware",
                "Enable hardware verification…",
                Some(theme.warn),
                false,
                theme,
            )
            .on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| this.enable_hardware_verification(cx)),
            )
        };

        let bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .h(px(44.))
            .flex_none()
            .px(px(12.))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.panel);
        let bar = match &self.viewing {
            Some(viewing) => bar.child(Self::render_viewing_banner(viewing, theme)),
            None => bar
                .child(div().flex_1())
                .child(hardware)
                .child(
                    media_chip("mic", "Microphone", &self.media_status.audio)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_audio(cx))),
                )
                .child(
                    media_chip("camera", "Camera", &self.media_status.video)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_video(cx))),
                ),
        };
        bar.child(
            Self::chip(
                "trust-overlay",
                "Show provenance",
                None,
                self.show_trust,
                theme,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.show_trust = !this.show_trust;
                cx.notify();
            })),
        )
        .child(
            Self::chip(
                "inspector-toggle",
                "Inspector",
                None,
                self.inspector_open,
                theme,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_inspector(cx))),
        )
    }

    /// Who signed the export being viewed, and that it cannot be edited.
    fn render_viewing_banner(viewing: &Viewing, theme: &Theme) -> Stateful<Div> {
        let media = if viewing.media_included {
            "media included"
        } else {
            "media not included"
        };
        div()
            .id("viewing-banner")
            .debug_selector(|| "viewing-banner".into())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(theme.active)
                    .text_size(px(11.))
                    .text_color(theme.text)
                    .child("Read-only"),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .child(div().size(px(7.)).rounded_full().bg(theme.ok))
                    .child(format!(
                        "Signature valid · signed by {}",
                        viewing.fingerprint
                    )),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.muted)
                    .child(format!(
                        "{}{} · exported {} · {media}",
                        viewing.title,
                        viewing
                            .recorded_on
                            .as_ref()
                            .map_or_else(String::new, |source| format!(
                                " · recorded on {}",
                                source.label()
                            )),
                        // To the second: milliseconds mean nothing here.
                        super::inspector::format_local_time(viewing.exported_unix_ms)
                            .rsplit_once('.')
                            .map_or_else(String::new, |(time, _)| time.to_string())
                    )),
            )
    }

    // ---- status bar --------------------------------------------------------

    fn trust_counts(&mut self) -> Vec<(Trust, usize)> {
        if let Some(counts) = &self.trust_counts {
            return counts.clone();
        }
        let mut tally: HashMap<Trust, usize> = HashMap::new();
        for block in &self.doc.blocks {
            for cell in &block.cells {
                *tally.entry(self.ledger.trust(cell.origin)).or_default() += 1;
            }
        }
        let counts: Vec<_> = Trust::ALL
            .into_iter()
            .filter_map(|trust| tally.get(&trust).map(|n| (trust, *n)))
            .collect();
        self.trust_counts = Some(counts.clone());
        counts
    }

    fn render_status_bar(&mut self, theme: &Theme) -> Div {
        let counts = self.trust_counts();
        let total: usize = counts.iter().map(|(_, n)| n).sum();

        let mut notes: Vec<String> = self.warnings.clone();
        if let CaptureState::Failed(reason) = &self.media_status.audio {
            notes.push(reason.clone());
        }
        if let CaptureState::Failed(reason) = &self.media_status.video {
            notes.push(reason.clone());
        }
        if self.capture_status.access == Access::Granted {
            for (layer, state) in [
                ("Keyboard devices", &self.capture_status.hid),
                ("Event tap", &self.capture_status.tap),
            ] {
                // A layer the platform does not have is not a problem to report.
                if let LayerState::Inactive(reason) = state {
                    notes.push(format!("{layer}: {reason}"));
                }
            }
        }
        notes.extend(self.access_help());

        let saved = match (&self.store, self.dirty_since) {
            _ if self.exporting => "Exporting…".to_string(),
            (None, _) if let Some(viewing) = &self.viewing => {
                format!("Read-only export · {}", viewing.source.display())
            }
            (None, _) => "Not saved (in memory)".to_string(),
            (Some(_), Some(_)) => "Saving…".to_string(),
            (Some(store), None) => format!("Saved locally · {}", store.dir().display()),
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.))
            .h(px(26.))
            .flex_none()
            .px(px(12.))
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .text_size(px(11.))
            .text_color(theme.muted)
            .child(format!("{total} characters"))
            .children(counts.into_iter().map(|(trust, n)| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.))
                    .child(div().size(px(6.)).rounded_full().bg(theme.trust(trust)))
                    .child(format!("{n} {}", trust.short()))
            }))
            .children(
                notes
                    .into_iter()
                    .map(|note| div().text_color(theme.warn).truncate().child(note)),
            )
            .child(div().flex_1())
            .children(
                self.notice
                    .clone()
                    .map(|notice| div().truncate().text_color(theme.text).child(notice)),
            )
            .child(div().truncate().child(saved))
    }

    // ---- page --------------------------------------------------------------

    fn render_page(&mut self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let focused = self.focus.is_focused(window);
        let blocks: Vec<AnyElement> = (0..self.doc.blocks.len())
            .map(|ix| self.render_block(ix, theme, focused, cx).into_any_element())
            .collect();
        let overlay = self.render_overlay(theme, cx);

        let page = div()
            .id("page")
            .debug_selector(|| "page".into())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .cursor_text()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_drag_move::<DraggedBlock>(cx.listener(Self::on_block_drag_move))
            .on_drop(cx.listener(Self::on_block_drop))
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_w(px(780.))
                    .mx_auto()
                    .pl(px(26.))
                    .pr(px(56.))
                    .pt(px(48.))
                    .pb(px(160.))
                    .flex()
                    .flex_col()
                    .children(blocks)
                    .child(overlay),
            );

        // The page is taken out of flow so that it is only ever laid out at
        // its real width. A flex item is first measured with no width to find
        // its minimum size, and that pass lays the column out with every
        // paragraph on one line. The column's `max_w` then clamps the result
        // to 780px, which is also its real width in a wide window, so the
        // layout cache treats the one-line layout as the answer for the real
        // pass and no paragraph wraps. Out-of-flow children are skipped by
        // the measuring pass.
        div().relative().flex_1().min_w_0().h_full().child(page)
    }

    fn highlights(
        &self,
        ix: usize,
        theme: &Theme,
        focused: bool,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let block = &self.doc.blocks[ix];
        let (from, to) = self.sel.range();
        let has_selection = !self.sel.is_empty();
        let marked = self
            .marked
            .as_ref()
            .filter(|(b, _)| *b == ix)
            .map(|(_, r)| r.clone());
        let selection = if focused {
            theme.selection
        } else {
            theme.selection.opacity(0.5)
        };

        let to_highlight = |key: RunKey| HighlightStyle {
            font_weight: key.style.contains(Style::BOLD).then_some(FontWeight::BOLD),
            font_style: key
                .style
                .contains(Style::ITALIC)
                .then_some(FontStyle::Italic),
            underline: (key.style.contains(Style::UNDERLINE) || key.marked).then_some(
                UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                },
            ),
            strikethrough: key
                .style
                .contains(Style::STRIKE)
                .then_some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                }),
            background_color: if key.selected {
                Some(selection)
            } else {
                key.trust.map(|trust| theme.trust(trust).opacity(0.22))
            },
            ..HighlightStyle::default()
        };

        let mut out = Vec::new();
        let mut run: Option<(RunKey, usize)> = None;
        let mut byte = 0;
        for (offset, cell) in block.cells.iter().enumerate() {
            let pos = Pos::new(ix, offset);
            let key = RunKey {
                style: cell.style,
                selected: has_selection && pos >= from && pos < to,
                marked: marked.as_ref().is_some_and(|r| r.contains(&offset)),
                trust: self.show_trust.then(|| self.ledger.trust(cell.origin)),
            };
            if run.is_none_or(|(current, _)| current != key) {
                if let Some((done, start)) = run
                    && !done.is_plain()
                {
                    out.push((start..byte, to_highlight(done)));
                }
                run = Some((key, byte));
            }
            byte += cell.ch.len_utf8();
        }
        if let Some((done, start)) = run
            && !done.is_plain()
        {
            out.push((start..byte, to_highlight(done)));
        }
        out
    }

    fn render_block(
        &self,
        ix: usize,
        theme: &Theme,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let block = &self.doc.blocks[ix];
        let id = block.id;
        let text = block.text();
        let preview: SharedString = if text.trim().is_empty() {
            "Empty block".into()
        } else {
            text.chars().take(80).collect::<String>().into()
        };

        let styled = StyledText::new(text).with_highlights(self.highlights(ix, theme, focused));
        let text_layout = styled.layout().clone();
        let layouts = self.layouts.clone();
        let caret = (focused && self.caret_on && self.sel.is_empty() && self.sel.head.block == ix)
            .then(|| CaretAt::new(block, self.sel.head.offset));
        let caret_color = theme.caret;

        // Sits over the text: records where it was laid out, paints the caret.
        let tracker = canvas(
            move |bounds, _, _| {
                layouts.borrow_mut().insert(
                    id,
                    BlockLayout {
                        text: text_layout.clone(),
                        row: bounds,
                    },
                );
                text_layout
            },
            move |_, text_layout, window, _| {
                if let Some(caret) = caret
                    && let Some(top) = caret.top(&text_layout)
                {
                    let height = text_layout.line_height();
                    window.paint_quad(fill(
                        Bounds::new(
                            point(top.x - px(0.75), top.y + px(3.)),
                            size(px(1.5), height - px(6.)),
                        ),
                        caret_color,
                    ));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let (hover, muted) = (theme.hover, theme.muted);
        let read_only = self.is_read_only();
        let handle = div()
            .id(("handle", id))
            .debug_selector(move || format!("handle-{ix}"))
            .w(px(18.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .text_size(px(13.))
            .text_color(theme.faint)
            .cursor_grab()
            .invisible()
            .when(!read_only, |d| d.group_hover("block-row", |s| s.visible()))
            .hover(move |s| s.bg(hover).text_color(muted))
            .child("⋮⋮")
            // Don't let the page treat a grab as a click into the text.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!read_only, |d| {
                d.on_drag(
                    DraggedBlock {
                        id,
                        preview,
                        theme: *theme,
                    },
                    |dragged, _, _, cx| cx.new(|_| dragged.clone()),
                )
            });

        let drop_line = |at_bottom: bool| {
            div()
                .absolute()
                .left(GUTTER)
                .right_0()
                .h(px(2.))
                .rounded_full()
                .bg(theme.accent)
                .when(at_bottom, |d| d.bottom(px(-1.)))
                .when(!at_bottom, |d| d.top(px(-1.)))
        };
        let is_last = ix + 1 == self.doc.blocks.len();
        let dragging_this = cx.has_active_drag() && self.drop_before.is_some();

        div()
            .id(("block", id))
            .debug_selector(move || format!("block-{ix}"))
            .group("block-row")
            .relative()
            .flex()
            .flex_row()
            .items_start()
            .w_full()
            .child(
                div()
                    .w(GUTTER)
                    .flex_none()
                    .flex()
                    .justify_center()
                    .pt(px(4.))
                    .child(handle),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h(LINE_HEIGHT + BLOCK_PAD * 2.)
                    .py(BLOCK_PAD)
                    .text_size(TEXT_SIZE)
                    .line_height(LINE_HEIGHT)
                    .child(styled)
                    .child(tracker)
                    .when(
                        self.doc.is_blank() && self.marked.is_none() && !read_only,
                        |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(BLOCK_PAD)
                                    .left_0()
                                    .text_color(theme.faint)
                                    .child("Start typing…"),
                            )
                        },
                    ),
            )
            .when(dragging_this && self.drop_before == Some(ix), |d| {
                d.child(drop_line(false))
            })
            .when(
                dragging_this && is_last && self.drop_before == Some(ix + 1),
                |d| d.child(drop_line(true)),
            )
    }

    /// An invisible layer over the page that runs after every block has been
    /// laid out. It registers the text-input handler, keeps the caret in
    /// view, and positions the floating toolbar from this frame's geometry.
    fn render_overlay(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let toolbar = (!self.sel.is_empty() && !self.selecting && self.marked.is_none())
            .then(|| self.render_toolbar(theme, cx).into_any_element());

        let caret_at = |pos: Pos| {
            let block = &self.doc.blocks[pos.block];
            (block.id, CaretAt::new(block, pos.offset))
        };
        let (from, to) = self.sel.range();
        let from = caret_at(from);
        let to = caret_at(to);
        let head = caret_at(self.sel.head);
        let live: HashSet<BlockId> = self.doc.blocks.iter().map(|b| b.id).collect();
        let reveal = std::mem::take(&mut self.reveal_caret);

        let layouts = self.layouts.clone();
        let scroll = self.scroll.clone();
        let focus = self.focus.clone();
        let entity = cx.entity();

        canvas(
            move |_, window, cx| {
                let mut layouts = layouts.borrow_mut();
                layouts.retain(|id, _| live.contains(id));
                let viewport = scroll.bounds();
                let locate = |(id, caret): (BlockId, CaretAt)| {
                    let layout = layouts.get(&id)?;
                    Some((caret.top(&layout.text)?, layout.text.line_height()))
                };

                if reveal && let Some((caret, line_height)) = locate(head) {
                    let margin = px(28.);
                    let mut offset = scroll.offset();
                    let before = offset.y;
                    if caret.y < viewport.top() + margin {
                        offset.y += viewport.top() + margin - caret.y;
                    } else if caret.y + line_height > viewport.bottom() - margin {
                        offset.y -= caret.y + line_height - (viewport.bottom() - margin);
                    }
                    offset.y = offset.y.min(px(0.));
                    if offset.y != before {
                        scroll.set_offset(offset);
                        // This frame was laid out with the old offset.
                        window.request_animation_frame();
                    }
                }

                if let Some(mut toolbar) = toolbar
                    && let Some((start, line_height)) = locate(from)
                {
                    // Lay the toolbar out now so it can be placed against
                    // this frame's text, then draw it above everything else.
                    let bar = toolbar.layout_as_root(AvailableSpace::min_size(), window, cx);
                    let gap = px(8.);
                    let mut origin = point(start.x, start.y - bar.height - gap);
                    if origin.y < viewport.top() + gap {
                        // No room above the selection: go below its last line.
                        let end_y = locate(to).map_or(start.y, |(end, _)| end.y);
                        origin.y = end_y + line_height + gap;
                    }
                    origin.x = origin
                        .x
                        .min(viewport.right() - bar.width - gap)
                        .max(viewport.left() + gap);
                    if origin.y > viewport.top() && origin.y + bar.height < viewport.bottom() {
                        window.defer_draw(toolbar, origin, 1);
                    }
                }
            },
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    // ---- floating toolbar --------------------------------------------------

    fn render_toolbar(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (hover, active_bg, text, muted) = (theme.hover, theme.active, theme.text, theme.muted);
        let button = move |id: &'static str, active: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .h(px(26.))
                .min_w(px(28.))
                .px(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(14.))
                .text_color(if active { text } else { muted })
                .when(active, |d| d.bg(active_bg))
                .hover(move |s| s.bg(hover).text_color(text))
        };
        let style_button =
            |id: &'static str, label: &'static str, flag: Style, cx: &mut Context<Self>| {
                button(id, self.style_active(flag))
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_style(flag, cx);
                        }),
                    )
            };

        div()
            .id("selection-toolbar")
            .debug_selector(|| "selection-toolbar".into())
            .occlude()
            .h(TOOLBAR_HEIGHT)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(4.))
            .rounded(px(8.))
            .bg(theme.raised)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .cursor_default()
            // A press on the bar itself must not reach the page underneath.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!self.is_read_only(), |bar| {
                bar.child(
                    style_button("tb-bold", "B", Style::BOLD, cx).font_weight(FontWeight::BOLD),
                )
                .child(style_button("tb-italic", "I", Style::ITALIC, cx).italic())
                .child(style_button("tb-underline", "U", Style::UNDERLINE, cx).underline())
                .child(style_button("tb-strike", "S", Style::STRIKE, cx).line_through())
                .child(div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(theme.border))
            })
            .child(
                button("tb-inspect", self.inspector_open)
                    .gap(px(5.))
                    .text_size(px(12.))
                    .child(
                        div()
                            .size(px(15.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .border_1()
                            .border_color(theme.accent)
                            .text_color(theme.accent)
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .italic()
                            .child("i"),
                    )
                    .child("Metadata")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.inspector_open = true;
                            cx.notify();
                        }),
                    ),
            )
    }
}
