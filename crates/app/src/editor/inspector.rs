//! The metadata side panel: for the selected (or clicked) characters, the
//! input record behind each one — the key press at every layer of the stack,
//! and the audio/video captured around it.

use super::*;
use crate::motion::{self, Trace};
use crate::provenance::{InputKind, Record, Trust};
use crate::theme::Theme;
use gpui::{
    AnyElement, ClickEvent, Div, FontWeight, ObjectFit, RenderImage, Stateful, canvas, div, fill,
    img, prelude::*, size,
};
use hte_media::{ClipRef, Config};
use hte_sysevents::correlate::{HidLink, KeyChain};
use hte_sysevents::keymap;
use std::sync::Arc;

pub(super) const PANEL_WIDTH: Pixels = px(388.);
const PANEL_PAD: Pixels = px(14.);
/// At most this many characters get a chip; a longer selection is summarised.
const MAX_CHIPS: usize = 300;
const MONO: &str = "Menlo";

/// What the two layers the platforms implement differently are called.
const L0_TITLE: &str = if cfg!(target_os = "macos") {
    "Keyboard device (IOKit HID)"
} else {
    "Keyboard device (evdev)"
};
const L2_TITLE: &str = if cfg!(target_os = "macos") {
    "Application (NSEvent)"
} else {
    "Application (key event from the compositor)"
};

/// The application layer of a record made by the iOS app.
const L2_TITLE_IOS: &str = "Application (UIKit key press)";

/// One character under inspection.
#[derive(Clone, Copy)]
struct Inspected {
    ch: char,
    style: Style,
    record: RecordId,
}

/// The most recently decoded video frame, so each frame is decoded once and
/// only one is ever held in memory.
pub(super) struct FrameCache {
    path: PathBuf,
    image: Arc<RenderImage>,
}

/// The most recently read motion segment, reduced for drawing. `None` when
/// its file could not be read.
pub(super) struct MotionCache {
    path: PathBuf,
    trace: Option<Arc<Trace>>,
}

impl Editor {
    /// The characters the inspector is about: the selection, else the
    /// character that was clicked, else the one just before the caret.
    fn inspected(&self) -> (Vec<Inspected>, usize) {
        let cell = |(_, c): (Pos, &crate::doc::Cell)| Inspected {
            ch: c.ch,
            style: c.style,
            record: c.origin,
        };
        if !self.sel.is_empty() {
            let (from, to) = self.sel.range();
            let total = self.doc.cells(from, to).count();
            return (
                self.doc.cells(from, to).take(MAX_CHIPS).map(cell).collect(),
                total,
            );
        }
        let head = self.sel.head;
        let block = &self.doc.blocks[head.block];
        let offset = self
            .clicked
            .filter(|p| p.block == head.block && p.offset < block.len())
            .map(|p| p.offset)
            .or_else(|| (head.offset > 0).then(|| block.prev_boundary(head.offset)))
            .or_else(|| (!block.is_empty()).then_some(0));
        match offset {
            Some(offset) => {
                let start = Pos::new(head.block, offset);
                let end = Pos::new(head.block, offset + 1);
                (self.doc.cells(start, end).map(cell).collect(), 1)
            }
            None => (Vec::new(), 0),
        }
    }

    pub(super) fn render_inspector(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // A new target resets which character is shown.
        let key = (self.sel, self.clicked);
        if key != self.inspect_key {
            self.inspect_key = key;
            self.inspect_index = 0;
            self.video_frame = None;
            self.video_playback = None;
            self.playback = None;
        }
        let (chars, total) = self.inspected();
        let index = self.inspect_index.min(chars.len().saturating_sub(1));

        let mut body: Vec<AnyElement> = Vec::new();
        if chars.is_empty() {
            body.push(
                div()
                    .text_color(theme.muted)
                    .child("Select some text, or click a character, to see how it got here.")
                    .into_any_element(),
            );
        } else {
            if total > 1 {
                body.push(self.render_summary(&chars, total, theme).into_any_element());
                body.push(
                    self.render_chips(&chars, index, total, theme, cx)
                        .into_any_element(),
                );
            }
            let target = chars[index];
            let record = self.ledger.get(target.record).cloned();
            body.push(
                self.render_character(target, record.as_ref(), theme)
                    .into_any_element(),
            );
            match record {
                Some(record) => {
                    body.extend(self.render_record(&record, theme, window, cx));
                }
                None => body.push(
                    section("Record", theme)
                        .child(div().text_color(theme.muted).child(
                            "This character has no input record: it was not entered through this editor's input path.",
                        ))
                        .into_any_element(),
                ),
            }
        }

        div()
            .id("inspector")
            .debug_selector(|| "inspector".into())
            .w(PANEL_WIDTH)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .cursor_default()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(38.))
                    .flex_none()
                    .px(PANEL_PAD)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Keystroke metadata"),
                    )
                    .child(div().flex_1())
                    .child(small_button("inspector-close", "Close", theme).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_inspector(cx)),
                    )),
            )
            .child(
                div()
                    .id("inspector-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(PANEL_PAD)
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .children(body),
            )
    }

    fn render_summary(&self, chars: &[Inspected], total: usize, theme: &Theme) -> Div {
        let mut tally: Vec<(Trust, usize)> = Vec::new();
        for c in chars {
            let trust = self.ledger.trust(c.record);
            match tally.iter_mut().find(|(t, _)| *t == trust) {
                Some((_, n)) => *n += 1,
                None => tally.push((trust, 1)),
            }
        }
        let shown = chars.len();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_color(theme.muted).child(if total > shown {
                format!("{total} characters selected (first {shown} shown)")
            } else {
                format!("{total} characters selected")
            }))
            .child(div().flex().flex_row().flex_wrap().gap(px(10.)).children(
                tally.into_iter().map(|(trust, n)| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .child(dot(theme.trust(trust)))
                        .child(format!("{n} {}", trust.short()))
                }),
            ))
    }

    fn render_chips(
        &self,
        chars: &[Inspected],
        selected: usize,
        total: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let hover = theme.hover;
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(3.))
            .children(chars.iter().enumerate().map(|(i, c)| {
                let color = theme.trust(self.ledger.trust(c.record));
                let label: SharedString = match c.ch {
                    ' ' => "␣".into(),
                    '\n' => "↵".into(),
                    '\t' => "⇥".into(),
                    ch => ch.to_string().into(),
                };
                div()
                    .id(("chip", i))
                    .debug_selector(move || format!("chip-{i}"))
                    .min_w(px(20.))
                    .h(px(24.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if i == selected { color } else { theme.border })
                    .border_b_2()
                    .when(i == selected, |d| d.bg(color.opacity(0.25)))
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .child(label)
                    // The coloured underline is the character's provenance.
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(color),
                    )
                    .relative()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.inspect_index = i;
                        this.video_frame = None;
                        this.video_playback = None;
                        this.playback = None;
                        cx.notify();
                    }))
            }))
            .children((total > chars.len()).then(|| {
                div()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .text_color(theme.muted)
                    .child(format!("+{} more", total - chars.len()))
            }))
    }

    fn render_character(&self, target: Inspected, record: Option<&Record>, theme: &Theme) -> Div {
        let trust = record.map_or(Trust::Unknown, Record::trust);
        let glyph: String = match target.ch {
            ' ' => "space".into(),
            '\n' => "line break".into(),
            '\t' => "tab".into(),
            ch => ch.to_string(),
        };
        let mut styles = Vec::new();
        for (flag, name) in [
            (Style::BOLD, "bold"),
            (Style::ITALIC, "italic"),
            (Style::UNDERLINE, "underline"),
            (Style::STRIKE, "strikethrough"),
        ] {
            if target.style.contains(flag) {
                styles.push(name);
            }
        }
        let color = theme.trust(trust);

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .min_w(px(40.))
                            .h(px(40.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(theme.raised)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(if glyph.chars().count() == 1 {
                                px(22.)
                            } else {
                                px(12.)
                            })
                            .child(glyph),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(dot(color))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(color)
                                            .child(trust.label()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(theme.muted)
                                    .child(format!(
                                        "U+{:04X}{}",
                                        target.ch as u32,
                                        if styles.is_empty() {
                                            String::new()
                                        } else {
                                            format!(" · {}", styles.join(", "))
                                        }
                                    )),
                            ),
                    ),
            )
            .children(record.map(|record| {
                div().flex().flex_col().gap(px(3.)).children(
                    record
                        .reasons
                        .iter()
                        .map(|reason| div().text_color(theme.muted).child(reason.clone())),
                )
            }))
    }

    fn render_record(
        &mut self,
        record: &Record,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();

        // --- what kind of input this was ---
        match record.kind {
            InputKind::Paste => out.push(
                section("Pasted text", theme)
                    .child(div().text_color(theme.muted).child(format!(
                        "{} characters arrived from the clipboard in one step. They were not typed.",
                        record.text.chars().count()
                    )))
                    .child(mono_block(preview(&record.text, 240), theme))
                    .into_any_element(),
            ),
            InputKind::NoKeyEvent => out.push(
                section("No key press", theme)
                    .child(div().text_color(theme.muted).child(
                        "No key event was being dispatched when this text arrived. \
                         Dictation, the emoji picker, text replacement and other programs insert text this way.",
                    ))
                    .child(mono_block(preview(&record.text, 240), theme))
                    .into_any_element(),
            ),
            InputKind::Touch => out.push(
                section("On-screen keyboard", theme)
                    .child(div().text_color(theme.muted).child(
                        "One character from the phone's on-screen keyboard. iOS hands an app the \
                         text, not the touch that typed it, so there is no key event to check. \
                         What speaks for the tap is how the phone moved, and what the microphone \
                         and camera caught, at that moment.",
                    ))
                    .into_any_element(),
            ),
            InputKind::Key => {}
        }

        // --- timing ---
        let mut timing = section("Timing", theme).child(row(
            "Entered at",
            format_local_time(record.unix_ms),
            theme,
        ));
        if let Some(chain) = &record.chain {
            if let Some(previous) = self.ledger.previous_key(record.id) {
                let gap = chain.origin_ns() as i64 - previous.origin_ns() as i64;
                if (0..10_000_000_000).contains(&gap) {
                    timing = timing.child(row(
                        "Since previous key",
                        format!("{:.1} ms", gap as f64 / 1e6),
                        theme,
                    ));
                }
            }
            if let Some(dwell) = chain.dwell_ns() {
                timing = timing.child(row(
                    "Key held for",
                    format!("{:.1} ms", dwell as f64 / 1e6),
                    theme,
                ));
            }
            let latency = record.handled_uptime_ns as i64 - chain.origin_ns() as i64;
            timing = timing.child(row(
                "Key press → editor",
                format!("{:.2} ms", latency as f64 / 1e6),
                theme,
            ));
        } else if record.kind == InputKind::Touch
            && let Some(previous) = self.ledger.previous_touch(record.id)
        {
            let gap = record.handled_uptime_ns as i64 - previous.handled_uptime_ns as i64;
            if (0..10_000_000_000).contains(&gap) {
                timing = timing.child(row(
                    "Since previous tap",
                    format!("{:.1} ms", gap as f64 / 1e6),
                    theme,
                ));
            }
        }
        out.push(timing.into_any_element());

        // --- the event at every layer ---
        if let Some(chain) = &record.chain {
            let title = if record.kind == InputKind::Paste {
                "System events (the key press that triggered the paste)"
            } else {
                "System events"
            };
            out.push(
                self.render_chain(title, record, chain, theme)
                    .into_any_element(),
            );
        }

        // --- media ---
        out.push(self.render_audio(record, theme, cx).into_any_element());
        out.push(
            self.render_video(record, theme, window, cx)
                .into_any_element(),
        );
        // Only a phone records motion: say nothing about it otherwise.
        if record.media.motion.is_some() || self.recorded_on_ios() {
            out.push(self.render_motion(record, theme).into_any_element());
        }

        // --- raw ---
        let json = serde_json::to_string_pretty(record).unwrap_or_default();
        out.push(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_color(theme.faint)
                        .child(format!("Record #{}", record.id)),
                )
                .child(div().flex_1())
                .child(
                    small_button("copy-json", "Copy record as JSON", theme).on_click(cx.listener(
                        move |_, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(json.clone()));
                        },
                    )),
                )
                .into_any_element(),
        );
        out
    }

    fn render_chain(
        &self,
        title: &'static str,
        record: &Record,
        chain: &KeyChain,
        theme: &Theme,
    ) -> Div {
        let origin = chain.origin_ns();
        let rel = |ns: u64| format!("{:+.3} ms", (ns as i64 - origin as i64) as f64 / 1e6);
        let ios = self.recorded_on_ios();
        let status = &self.capture_status;
        let not_seen = |state: &LayerState| match Self::layer_note(state) {
            // The layer is running now; it either was not when this key was
            // pressed, or it is, and saw nothing.
            None => "This layer did not see the key press".to_string(),
            Some(reason) => format!("Not observed: {reason}"),
        };

        let hid = match &chain.hid_down {
            Some(hid) => {
                let device = &hid.device;
                let key = keymap::usage_name(hid.usage).unwrap_or("?");
                let link = match chain.hid_link {
                    Some(HidLink::Autorepeat) => " · auto-repeat of this held key",
                    Some(HidLink::Remapped) => " · remapped key, matched by time",
                    _ => "",
                };
                layer(
                    "L0",
                    L0_TITLE,
                    Some(rel(hid.uptime_ns)),
                    vec![
                        format!(
                            "usage 0x{:02X}/0x{:02X} ({key}) · pressed{link}",
                            hid.usage_page, hid.usage
                        ),
                        format!(
                            "{} · {}",
                            if device.product.is_empty() {
                                "unnamed device"
                            } else {
                                &device.product
                            },
                            if device.manufacturer.is_empty() {
                                "unknown maker"
                            } else {
                                &device.manufacturer
                            },
                        ),
                        format!(
                            "vendor 0x{:04X} · product 0x{:04X} · {} · {}",
                            device.vendor_id,
                            device.product_id,
                            if device.transport.is_empty() {
                                "unknown transport"
                            } else {
                                &device.transport
                            },
                            if device.virtual_device {
                                "virtual device (software)"
                            } else if device.built_in {
                                "built-in"
                            } else {
                                "external"
                            },
                        ),
                    ],
                    if device.virtual_device {
                        theme.warn
                    } else {
                        theme.ok
                    },
                    theme,
                )
            }
            None => layer(
                "L0",
                L0_TITLE,
                None,
                vec![not_seen(&status.hid)],
                theme.faint,
                theme,
            ),
        };

        let cg_lines = |cg: &hte_sysevents::CgKeyFields| {
            let state = match cg.source_state_id {
                1 => "HID system",
                0 => "combined session",
                -1 => "private",
                _ => "other",
            };
            format!(
                "source state {} ({state}) · source pid {} · keyboard type {} · auto-repeat {}",
                cg.source_state_id,
                cg.source_pid,
                cg.keyboard_type,
                if cg.autorepeat { "yes" } else { "no" },
            )
        };
        let suspicious =
            |cg: &hte_sysevents::CgKeyFields| cg.source_pid != 0 || cg.source_state_id != 1;

        let tap = match &chain.tap_down {
            Some(tap) => layer(
                "L1",
                "Window server (CGEventTap)",
                Some(rel(tap.uptime_ns())),
                vec![
                    format!(
                        "keycode {} ({}) · flags 0x{:X}",
                        tap.keycode,
                        keymap::keycode_name(tap.keycode).unwrap_or("?"),
                        tap.cg.flags
                    ),
                    cg_lines(&tap.cg),
                ],
                if suspicious(&tap.cg) {
                    theme.bad
                } else {
                    theme.ok
                },
                theme,
            ),
            None => layer(
                "L1",
                "Window server (CGEventTap)",
                None,
                vec![not_seen(&status.tap)],
                theme.faint,
                theme,
            ),
        };

        let app = &chain.app_down;
        let mut app_lines = vec![format!(
            "keyDown · keyCode {} ({}) · characters {:?} · modifierFlags 0x{:X}",
            app.keycode,
            keymap::keycode_name(app.keycode).unwrap_or("?"),
            app.characters.as_deref().unwrap_or(""),
            app.modifier_flags,
        )];
        app_lines.push(format!(
            "window {} · repeat {}",
            app.window_number,
            if app.is_repeat { "yes" } else { "no" }
        ));
        let mut app_color = theme.ok;
        match &app.cg {
            Some(cg) => {
                app_lines.push(format!("backing CGEvent: {}", cg_lines(cg)));
                if suspicious(cg) {
                    app_color = theme.bad;
                }
            }
            // Only AppKit events have one to miss.
            None if cfg!(target_os = "macos") && !ios => {
                app_lines.push("no backing CGEvent".to_string())
            }
            None => {}
        }
        let app_layer = layer(
            "L2",
            if ios { L2_TITLE_IOS } else { L2_TITLE },
            Some(rel(app.match_ns())),
            app_lines,
            app_color,
            theme,
        );

        let gpui = match &record.gpui {
            Some(key) => layer(
                "L3",
                "UI toolkit (GPUI)",
                Some(rel(key.uptime_ns)),
                vec![format!(
                    "keystroke {:?} · key_char {}",
                    key.keystroke,
                    key.key_char
                        .as_ref()
                        .map_or("none".to_string(), |c| format!("{c:?}")),
                )],
                theme.ok,
                theme,
            ),
            None => layer(
                "L3",
                "UI toolkit (GPUI)",
                None,
                vec!["Consumed by the input method before key dispatch".to_string()],
                theme.faint,
                theme,
            ),
        };

        let editor = layer(
            "L4",
            "Editor",
            Some(rel(record.handled_uptime_ns)),
            vec![format!(
                "{} · text {:?}",
                record.action,
                preview(&record.text, 40)
            )],
            theme.ok,
            theme,
        );

        let mut release = Vec::new();
        if let Some(up) = &chain.hid_up {
            release.push(format!("device {}", rel(up.uptime_ns)));
        }
        if let Some(up) = &chain.tap_up {
            release.push(format!("window server {}", rel(up.uptime_ns())));
        }
        if let Some(up) = &chain.app_up {
            release.push(format!("application {}", rel(up.match_ns())));
        }

        // iOS shows an app nothing below its own key event, and the iOS app
        // is not built on GPUI: those layers were never there to report.
        let below = if ios {
            vec![layer(
                "L0",
                "Keyboard device",
                None,
                vec!["iOS does not let an app observe the keyboard below UIKit".to_string()],
                theme.faint,
                theme,
            )]
        } else {
            vec![hid, tap]
        };
        section(title, theme)
            .children(below)
            .child(app_layer)
            .children((!ios).then_some(gpui))
            .child(editor)
            .child(if release.is_empty() {
                layer(
                    "↑",
                    "Key release",
                    None,
                    vec!["Not seen yet".to_string()],
                    theme.faint,
                    theme,
                )
            } else {
                layer(
                    "↑",
                    "Key release",
                    None,
                    vec![release.join(" · ")],
                    theme.ok,
                    theme,
                )
            })
    }

    // ---- audio -------------------------------------------------------------

    /// What to say about a clip whose segment is not on disk (yet).
    fn missing_segment(&self, record: &Record, clip: ClipRef) -> String {
        if let Some(viewing) = &self.viewing {
            return if viewing.media_included {
                format!("Segment #{} is not in this export.", clip.segment)
            } else {
                "Media was not included in this export.".into()
            };
        }
        // A segment closes 250 ms after its last key press and is capped at
        // 30 s; well past that, it is not coming.
        let age_ns = clock::uptime_ns().saturating_sub(record.handled_uptime_ns);
        if age_ns < 40_000_000_000 {
            format!(
                "Segment #{} is still recording; it closes 250 ms after the last key press.",
                clip.segment
            )
        } else {
            format!(
                "Segment #{} was never written: capture stopped before it could be closed.",
                clip.segment
            )
        }
    }

    /// The slice of a segment that belongs to one keystroke: the pre-roll
    /// before it and the debounce window after it.
    fn clip_window(clip: ClipRef, duration_ms: u32) -> (u32, u32) {
        let config = Config::default();
        let from = clip
            .offset_ms
            .saturating_sub(config.pre_roll.as_millis() as u32);
        // The offset comes from the file: adding to it must not overflow.
        let to = clip
            .offset_ms
            .saturating_add(config.debounce.as_millis() as u32)
            .min(duration_ms);
        (from, to.max(from))
    }

    fn render_audio(&mut self, record: &Record, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let base = section("Audio", theme);
        let Some(clip) = record.media.audio else {
            return base.child(
                div()
                    .text_color(theme.muted)
                    .child(if is_key_press(record) {
                        "The microphone was off for this key press."
                    } else {
                        "Audio is recorded around key presses only."
                    }),
            );
        };
        let Some(segment) = self
            .segments
            .get(&(MediaKind::Audio, clip.segment))
            .cloned()
        else {
            return base.child(
                div()
                    .text_color(theme.muted)
                    .child(self.missing_segment(record, clip)),
            );
        };
        let Some(audio) = segment.audio.clone() else {
            return base.child(
                div()
                    .text_color(theme.warn)
                    .child("The segment has no audio description."),
            );
        };
        let (from, to) = Self::clip_window(clip, segment.duration_ms);
        let playing = self.playback.is_some();

        let peaks = audio.peaks;
        let duration = segment.duration_ms.max(1) as f32;
        let marks = segment.keystroke_offsets_ms.clone();
        let (bar, faint, accent, window_bg) = (
            theme.muted,
            theme.faint,
            theme.accent,
            theme.accent.opacity(0.12),
        );
        let waveform = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let x_at =
                    |ms: f32| bounds.left() + bounds.size.width * (ms / duration).clamp(0., 1.);
                // The part of the segment that belongs to this key press.
                window.paint_quad(fill(
                    Bounds::new(
                        point(x_at(from as f32), bounds.top()),
                        size(x_at(to as f32) - x_at(from as f32), bounds.size.height),
                    ),
                    window_bg,
                ));
                let columns = ((bounds.size.width / px(2.)) as usize).max(1);
                let loudest = peaks.iter().copied().fold(0.02_f32, f32::max);
                let mid = bounds.top() + bounds.size.height / 2.;
                for column in 0..columns {
                    let start = column * peaks.len() / columns;
                    let end = (((column + 1) * peaks.len()) / columns)
                        .max(start + 1)
                        .min(peaks.len());
                    let Some(slice) = peaks.get(start..end) else {
                        continue;
                    };
                    let peak = slice.iter().copied().fold(0_f32, f32::max) / loudest;
                    let half = (bounds.size.height / 2. - px(2.)) * peak.clamp(0., 1.) + px(0.5);
                    let x = bounds.left() + px(2.) * column as f32;
                    window.paint_quad(fill(
                        Bounds::new(point(x, mid - half), size(px(1.), half * 2.)),
                        bar,
                    ));
                }
                for mark in &marks {
                    let this_key = *mark == clip.offset_ms;
                    window.paint_quad(fill(
                        Bounds::new(
                            point(x_at(*mark as f32), bounds.top()),
                            size(px(if this_key { 2. } else { 1. }), bounds.size.height),
                        ),
                        if this_key { accent } else { faint },
                    ));
                }
            },
        )
        .w_full()
        .h(px(56.));

        let play =
            |this: &mut Self, segment: &Segment, from: u32, to: u32, cx: &mut Context<Self>| {
                match hte_media::play_audio(&this.media_root, segment, from, to) {
                    Ok(playback) => this.playback = Some(playback),
                    Err(error) => this.warn(format!("Could not play audio: {error}")),
                }
                cx.notify();
            };
        let (seg_a, seg_b) = (segment.clone(), segment.clone());
        let whole = segment.duration_ms;

        base.child(div().text_color(theme.muted).child(format!(
            "Segment #{} · {:.2} s · {} key presses · this one at {:.3} s",
            segment.id,
            segment.duration_ms as f32 / 1000.,
            segment.keystroke_offsets_ms.len(),
            clip.offset_ms as f32 / 1000.,
        )))
        .child(
            div()
                .rounded(px(6.))
                .bg(theme.raised)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .child(waveform),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(6.))
                .child(
                    small_button("audio-play-key", "▶ This key press", theme).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            play(this, &seg_a, from, to, cx)
                        }),
                    ),
                )
                .child(
                    small_button("audio-play-all", "▶ Whole segment", theme).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| play(this, &seg_b, 0, whole, cx),
                    )),
                )
                .children(playing.then(|| {
                    small_button("audio-stop", "■ Stop", theme).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.playback = None;
                            cx.notify();
                        },
                    ))
                })),
        )
        .child(
            div()
                .font_family(MONO)
                .text_size(px(10.))
                .text_color(theme.faint)
                .child(format!(
                    "{} · {} Hz · {} ch",
                    segment.path.display(),
                    audio.sample_rate,
                    audio.channels
                )),
        )
    }

    // ---- video -------------------------------------------------------------

    fn frame_image(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if let Some(cache) = &self.frame_cache
            && cache.path == path
        {
            return Some(cache.image.clone());
        }
        let bytes = std::fs::read(&path).ok()?;
        let mut rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .ok()?
            .into_rgba8();
        // The renderer wants BGRA.
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]));
        if let Some(old) = self.frame_cache.replace(FrameCache {
            path,
            image: image.clone(),
        }) {
            // Release the previous frame's texture.
            cx.drop_image(old.image, Some(window));
        }
        Some(image)
    }

    fn render_video(
        &mut self,
        record: &Record,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let base = section("Video", theme);
        let Some(clip) = record.media.video else {
            return base.child(
                div()
                    .text_color(theme.muted)
                    .child(if is_key_press(record) {
                        "The camera was off for this key press."
                    } else {
                        "Video is recorded around key presses only."
                    }),
            );
        };
        let Some(segment) = self
            .segments
            .get(&(MediaKind::Video, clip.segment))
            .cloned()
        else {
            return base.child(
                div()
                    .text_color(theme.muted)
                    .child(self.missing_segment(record, clip)),
            );
        };
        let Some(video) = segment.video.clone().filter(|v| !v.frames.is_empty()) else {
            return base.child(
                div()
                    .text_color(theme.warn)
                    .child("The segment has no frames."),
            );
        };

        // The frame showing the moment of the key press: the last one at or before it.
        let frame_at = |ms: u32| {
            video
                .frames
                .iter()
                .rposition(|f| f.offset_ms <= ms)
                .unwrap_or(0)
        };
        let key_frame = frame_at(clip.offset_ms);
        let index = if let Some(playing) = self
            .video_playback
            .as_ref()
            .filter(|p| p.segment == segment.id)
        {
            frame_at(playing.from_ms + playing.started.elapsed().as_millis() as u32)
        } else {
            match self.video_frame {
                Some((id, index)) if id == segment.id => index.min(video.frames.len() - 1),
                _ => key_frame,
            }
        };
        let frame = &video.frames[index];
        let path = self.media_root.join(&segment.path).join(&frame.file);
        let image = self.frame_image(path, window, cx);

        let inner = PANEL_WIDTH - PANEL_PAD * 2.;
        let height = inner * (video.height.max(1) as f32 / video.width.max(1) as f32);
        let picture = match image {
            Some(image) => div()
                .rounded(px(6.))
                .overflow_hidden()
                .child(img(image).w(inner).h(height).object_fit(ObjectFit::Contain)),
            None => div()
                .w(inner)
                .h(height)
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(theme.raised)
                .text_color(theme.warn)
                .child("Frame file could not be read"),
        };

        let (from, to) = Self::clip_window(clip, segment.duration_ms);
        let (id, last) = (segment.id, video.frames.len() - 1);
        let whole = segment.duration_ms;
        let step = move |this: &mut Self, to_index: usize, cx: &mut Context<Self>| {
            this.video_playback = None;
            this.video_frame = Some((id, to_index));
            cx.notify();
        };
        let play = move |this: &mut Self, from_ms: u32, to_ms: u32, cx: &mut Context<Self>| {
            this.video_frame = None;
            this.video_playback = Some(VideoPlayback {
                segment: id,
                from_ms,
                to_ms,
                started: Instant::now(),
            });
            cx.notify();
        };

        base.child(div().text_color(theme.muted).child(format!(
            "Segment #{} · {:.2} s · {} frames · key press at {:.3} s",
            segment.id,
            segment.duration_ms as f32 / 1000.,
            video.frames.len(),
            clip.offset_ms as f32 / 1000.,
        )))
        .child(picture)
        .child(
            div()
                .font_family(MONO)
                .text_size(px(11.))
                .text_color(theme.muted)
                .child(format!(
                    "frame {}/{} · {:.3} s{}",
                    index + 1,
                    video.frames.len(),
                    frame.offset_ms as f32 / 1000.,
                    if index == key_frame {
                        " · the key press"
                    } else {
                        ""
                    },
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(6.))
                .child(small_button("video-prev", "◀", theme).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| step(this, index.saturating_sub(1), cx),
                )))
                .child(small_button("video-next", "▶", theme).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| step(this, (index + 1).min(last), cx),
                )))
                .child(small_button("video-key", "Key press", theme).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| step(this, key_frame, cx)),
                ))
                .child(
                    small_button("video-play-key", "▶ Around key press", theme).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| play(this, from, to, cx)),
                    ),
                )
                .child(
                    small_button("video-play-all", "▶ Whole segment", theme).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| play(this, 0, whole, cx)),
                    ),
                ),
        )
        .child(
            div()
                .font_family(MONO)
                .text_size(px(10.))
                .text_color(theme.faint)
                .child(format!(
                    "{} · {}×{}",
                    segment.path.display(),
                    video.width,
                    video.height
                )),
        )
    }

    // ---- motion ------------------------------------------------------------

    /// Whether this is a view of an export recorded by the iOS app.
    fn recorded_on_ios(&self) -> bool {
        self.viewing
            .as_ref()
            .and_then(|viewing| viewing.recorded_on.as_ref())
            .is_some_and(crate::export::Source::is_ios)
    }

    fn motion_trace(&mut self, path: PathBuf) -> Option<Arc<Trace>> {
        if let Some(cache) = &self.motion_cache
            && cache.path == path
        {
            return cache.trace.clone();
        }
        let trace = motion::read(&path)
            .ok()
            .map(|samples| Arc::new(Trace::new(&samples)))
            .filter(|trace| !trace.is_empty());
        self.motion_cache = Some(MotionCache {
            path,
            trace: trace.clone(),
        });
        trace
    }

    /// How the phone moved around the key press: one row for the
    /// accelerometer, one for the gyroscope.
    fn render_motion(&mut self, record: &Record, theme: &Theme) -> Div {
        let base = section("Motion", theme);
        let Some(clip) = record.media.motion else {
            return base.child(
                div()
                    .text_color(theme.muted)
                    .child(if is_key_press(record) {
                        "Motion recording was off for this key press."
                    } else {
                        "Motion is recorded around key presses only."
                    }),
            );
        };
        let Some(segment) = self
            .segments
            .get(&(MediaKind::Motion, clip.segment))
            .cloned()
        else {
            return base.child(
                div()
                    .text_color(theme.muted)
                    .child(self.missing_segment(record, clip)),
            );
        };
        let Some(trace) = self.motion_trace(self.media_root.join(&segment.path)) else {
            return base.child(
                div()
                    .text_color(theme.warn)
                    .child("The motion samples could not be read."),
            );
        };

        let key_ms = clip.offset_ms as f32;
        let (near_movement, near_rotation) = trace.peak_near(key_ms);
        let (peak_movement, peak_rotation) = trace.peak_overall();
        let (from, to) = Self::clip_window(clip, segment.duration_ms);
        let duration = segment.duration_ms.max(1) as f32;
        let marks = segment.keystroke_offsets_ms.clone();
        let (faint, accent, window_bg, movement_bar, rotation_bar) = (
            theme.faint,
            theme.accent,
            theme.accent.opacity(0.12),
            theme.ok,
            theme.paste,
        );
        let plotted = trace.clone();
        let plot = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let x_at =
                    |ms: f32| bounds.left() + bounds.size.width * (ms / duration).clamp(0., 1.);
                window.paint_quad(fill(
                    Bounds::new(
                        point(x_at(from as f32), bounds.top()),
                        size(x_at(to as f32) - x_at(from as f32), bounds.size.height),
                    ),
                    window_bg,
                ));
                // Two rows, each scaled to its own largest value. The floors
                // keep sensor noise from filling a row when nothing moved.
                let row_height = (bounds.size.height - px(4.)) / 2.;
                let columns = ((bounds.size.width / px(2.)) as usize).max(1);
                let rows = [
                    (&plotted.movement, peak_movement.max(0.02), movement_bar),
                    (&plotted.rotation, peak_rotation.max(0.05), rotation_bar),
                ];
                for (row, (values, scale, color)) in rows.into_iter().enumerate() {
                    let bottom =
                        bounds.top() + row_height * (row as f32 + 1.) + px(4.) * row as f32;
                    let mut heights = vec![0f32; columns];
                    for (i, t) in plotted.offsets_ms.iter().enumerate() {
                        let column = ((t / duration).clamp(0., 1.) * (columns - 1) as f32) as usize;
                        heights[column] = heights[column].max(values[i] / scale);
                    }
                    for (column, height) in heights.into_iter().enumerate() {
                        let bar = (row_height - px(2.)) * height.clamp(0., 1.) + px(0.5);
                        let x = bounds.left() + px(2.) * column as f32;
                        window.paint_quad(fill(
                            Bounds::new(point(x, bottom - bar), size(px(1.), bar)),
                            color,
                        ));
                    }
                }
                for mark in &marks {
                    let this_key = *mark == clip.offset_ms;
                    window.paint_quad(fill(
                        Bounds::new(
                            point(x_at(*mark as f32), bounds.top()),
                            size(px(if this_key { 2. } else { 1. }), bounds.size.height),
                        ),
                        if this_key { accent } else { faint },
                    ));
                }
            },
        )
        .w_full()
        .h(px(84.));

        let legend = |color: gpui::Hsla, text: String| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(dot(color))
                .child(div().text_color(theme.muted).child(text))
        };

        base.child(div().text_color(theme.muted).child(format!(
            "Segment #{} · {:.2} s · {} samples · this key press at {:.3} s",
            segment.id,
            segment.duration_ms as f32 / 1000.,
            trace.len(),
            clip.offset_ms as f32 / 1000.,
        )))
        .child(
            div()
                .debug_selector(|| "motion-plot".into())
                .rounded(px(6.))
                .bg(theme.raised)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .child(plot),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(legend(
                    movement_bar,
                    format!(
                        "Movement (accelerometer, gravity removed) · peak {peak_movement:.3} g"
                    ),
                ))
                .child(legend(
                    rotation_bar,
                    format!("Rotation (gyroscope) · peak {peak_rotation:.3} rad/s"),
                )),
        )
        .child(row(
            "At the key press",
            format!(
                "{near_movement:.3} g · {near_rotation:.3} rad/s ({} ms before to {} ms after)",
                motion::BEFORE_KEY_MS as u32,
                motion::AFTER_KEY_MS as u32
            ),
            theme,
        ))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(10.))
                .text_color(theme.faint)
                .child(format!(
                    "{} · {} Hz",
                    segment.path.display(),
                    segment.motion.as_ref().map_or(0, |m| m.sample_rate),
                )),
        )
    }
}

// ---- small building blocks -------------------------------------------------

/// Whether the record is one press of a key: a keyboard's, or the on-screen
/// keyboard's. Media is recorded around these and nothing else.
fn is_key_press(record: &Record) -> bool {
    record.chain.is_some() || record.kind == InputKind::Touch
}

fn dot(color: gpui::Hsla) -> Div {
    div().size(px(8.)).flex_none().rounded_full().bg(color)
}

fn section(title: &'static str, theme: &Theme) -> Div {
    div().flex().flex_col().gap(px(8.)).child(
        div()
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted)
            .child(title.to_uppercase()),
    )
}

fn row(label: &'static str, value: String, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .gap(px(8.))
        .child(
            div()
                .w(px(130.))
                .flex_none()
                .text_color(theme.muted)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(MONO)
                .text_size(px(12.))
                .child(value),
        )
}

/// One layer of the stack: a tag, a name, when it saw the event relative to
/// the start of the key press, and what it reported.
fn layer(
    tag: &'static str,
    name: &'static str,
    offset: Option<String>,
    lines: Vec<String>,
    color: gpui::Hsla,
    theme: &Theme,
) -> Div {
    div()
        .flex()
        .flex_row()
        .gap(px(8.))
        .child(
            div()
                .w(px(24.))
                .h(px(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(color.opacity(0.18))
                .text_color(color)
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .child(tag),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .child(div().flex_1().min_w_0().child(name))
                        .children(offset.map(|offset| {
                            div()
                                .flex_none()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(theme.muted)
                                .child(offset)
                        })),
                )
                .children(lines.into_iter().map(|line| {
                    div()
                        .font_family(MONO)
                        .text_size(px(11.))
                        .text_color(theme.muted)
                        .child(line)
                })),
        )
}

fn mono_block(text: String, theme: &Theme) -> Div {
    div()
        .p(px(8.))
        .rounded(px(6.))
        .bg(theme.raised)
        .border_1()
        .border_color(theme.border)
        .font_family(MONO)
        .text_size(px(11.))
        .child(text)
}

fn small_button(id: &'static str, label: &'static str, theme: &Theme) -> Stateful<Div> {
    let hover = theme.hover;
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .h(px(24.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.raised)
        .hover(move |s| s.bg(hover))
        .cursor_pointer()
        .text_size(px(12.))
        .child(label)
}

fn preview(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

/// `2026-11-30 19:52:03.123` in the local time zone.
pub(super) fn format_local_time(unix_ms: u64) -> String {
    let seconds = (unix_ms / 1000) as libc::time_t;
    // SAFETY: `tm` is a plain C struct for which all-zero is valid, and
    // `localtime_r` only writes through the pointer we give it.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        unix_ms % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The offset comes out of an export that anyone may have signed.
    #[test]
    fn the_clip_window_of_an_offset_at_the_end_of_its_range_does_not_overflow() {
        let clip = |offset_ms| ClipRef {
            segment: 1,
            offset_ms,
        };
        assert_eq!(Editor::clip_window(clip(1440), 5000), (440, 1690));
        assert_eq!(Editor::clip_window(clip(300), 400), (0, 400));
        let (from, to) = Editor::clip_window(clip(u32::MAX), 10);
        assert!(from <= to);
        assert_eq!(Editor::clip_window(clip(0), 0), (0, 0));
    }
}
