//! Drives the real editor view headlessly: real layout and text shaping,
//! simulated keys and mouse, and a capture log fed by hand so every
//! provenance outcome can be produced on demand.

use gpui::{
    ClipboardItem, Entity, EntityInputHandler, Modifiers, MouseButton, Pixels, Point,
    TestAppContext, VisualTestContext, point, px,
};
use hte_sysevents::correlate::HidLink;
use hte_sysevents::{AppKeyEvent, CgKeyFields, HidDevice, KeyPhase, clock, keymap};
use human_text_editor::doc::{Pos, Style};
use human_text_editor::editor::{self, Editor, Session};
use human_text_editor::provenance::{InputKind, Trust};
use human_text_editor::store::Store;
use std::sync::Arc;
use std::time::Duration;

fn open_with(
    cx: &mut TestAppContext,
    session: Session,
) -> (Entity<Editor>, &mut VisualTestContext) {
    cx.update(editor::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| Editor::new(session, window, cx));
    // Keys only ever reach the active window, and the editor only listens to
    // the hardware layers while its window is active.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (view, cx)
}

fn open(cx: &mut TestAppContext) -> (Entity<Editor>, &mut VisualTestContext) {
    open_with(cx, Session::in_memory())
}

fn p(block: usize, offset: usize) -> Pos {
    Pos::new(block, offset)
}

fn blocks(view: &Entity<Editor>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |editor, _| {
        editor.doc().blocks.iter().map(|b| b.text()).collect()
    })
}

fn caret(view: &Entity<Editor>, cx: &mut VisualTestContext) -> Pos {
    view.read_with(cx, |editor, _| {
        let sel = editor.selection();
        assert!(
            sel.is_empty(),
            "expected a caret, found a selection {sel:?}"
        );
        sel.head
    })
}

fn styled(view: &Entity<Editor>, cx: &mut VisualTestContext, flag: Style) -> Vec<bool> {
    view.read_with(cx, |editor, _| {
        editor.doc().blocks[0]
            .cells
            .iter()
            .map(|c| c.style.contains(flag))
            .collect()
    })
}

fn trust(view: &Entity<Editor>, cx: &mut VisualTestContext, pos: Pos) -> Trust {
    view.read_with(cx, |editor, _| {
        editor.trust_at(pos).expect("no character there")
    })
}

/// Run the editor's housekeeping now: re-read capture status and resolve
/// pending records against the capture log.
fn settle(view: &Entity<Editor>, cx: &mut VisualTestContext) {
    view.update(cx, |editor, cx| editor.poll(cx));
    cx.run_until_parked();
}

fn keycode_for(ch: char) -> u16 {
    let name = ch.to_ascii_uppercase().to_string();
    (0..128u16)
        .find(|code| keymap::keycode_name(*code) == Some(name.as_str()))
        .unwrap_or_else(|| panic!("no keycode for {ch:?}"))
}

#[derive(Clone, Copy)]
enum Source {
    /// The application saw the key; the lower layers were not observed.
    AppOnly,
    /// A keyboard reported it and the event tap saw it.
    Hardware,
    /// Posted by another process.
    Injected(i64),
}

fn keyboard() -> Arc<HidDevice> {
    Arc::new(HidDevice {
        registry_id: 7,
        vendor_id: 0x05AC,
        product_id: 0x0343,
        product: "Test Keyboard".into(),
        manufacturer: "Acme".into(),
        transport: "USB".into(),
        location_id: 1,
        built_in: false,
        virtual_device: false,
    })
}

/// Type one character the way the OS delivers it: a key event is being
/// dispatched (and already in the capture log) while the text arrives.
fn press(view: &Entity<Editor>, cx: &mut VisualTestContext, ch: char, source: Source) {
    let t = clock::uptime_ns();
    let keycode = keycode_for(ch);
    let cg = CgKeyFields {
        uptime_ns: t,
        flags: 0x100,
        keyboard_type: 40,
        source_state_id: if matches!(source, Source::Injected(_)) {
            0
        } else {
            1
        },
        source_pid: if let Source::Injected(pid) = source {
            pid
        } else {
            0
        },
        ..CgKeyFields::default()
    };
    view.read_with(cx, |editor, _| {
        let capture = editor.capture();
        if matches!(source, Source::Hardware) {
            let usage = keymap::usage_for_keycode(keycode).unwrap();
            capture
                .log()
                .record_hid(t, keymap::USAGE_PAGE_KEYBOARD, usage, true, keyboard());
            capture
                .log()
                .record_tap(KeyPhase::Down, keycode, cg.clone());
        }
        capture.set_current_for_test(Some(AppKeyEvent {
            seq: 0,
            phase: KeyPhase::Down,
            keycode,
            uptime_ns: t,
            modifier_flags: 0x100,
            characters: Some(ch.to_string()),
            characters_ignoring_modifiers: Some(ch.to_string()),
            is_repeat: false,
            window_number: 1,
            cg: Some(cg),
        }));
    });
    cx.simulate_keystrokes(&ch.to_string());
    // Dispatch of that key event is over.
    view.read_with(cx, |editor, _| {
        editor.capture().set_current_for_test(None);
    });
}

fn click_at(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector:?} was not rendered"));
    click_at(cx, bounds.center());
}

/// A point inside the glyph that follows caret position `pos`.
fn glyph_point(
    view: &Entity<Editor>,
    cx: &mut VisualTestContext,
    pos: Pos,
    dx: f32,
) -> Point<Pixels> {
    cx.run_until_parked();
    let (top, line_height) = view
        .read_with(cx, |editor, _| editor.caret_point(pos))
        .unwrap_or_else(|| panic!("{pos:?} has no layout"));
    point(top.x + px(dx), top.y + line_height / 2.)
}

// ---- editing ---------------------------------------------------------------

#[gpui::test]
fn typing_enter_and_backspace_shape_the_blocks(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("world");
    assert_eq!(blocks(&view, cx), ["hello", "world"]);
    assert_eq!(caret(&view, cx), p(1, 5));

    // Enter in the middle splits; backspace at a block start merges.
    view.update(cx, |editor, cx| editor.set_selection(p(1, 2), p(1, 2), cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(blocks(&view, cx), ["hello", "wo", "rld"]);
    assert_eq!(caret(&view, cx), p(2, 0));
    cx.simulate_keystrokes("backspace");
    assert_eq!(blocks(&view, cx), ["hello", "world"]);
    assert_eq!(caret(&view, cx), p(1, 2));

    cx.simulate_keystrokes("backspace backspace backspace");
    assert_eq!(blocks(&view, cx), ["hellorld"]);
    cx.simulate_keystrokes("delete");
    assert_eq!(blocks(&view, cx), ["hellold"]);

    // Shift-enter is a line break inside the block, not a new block.
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(blocks(&view, cx), ["hello\nld"]);
}

#[gpui::test]
fn typing_over_a_selection_spanning_blocks_replaces_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("one");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("two");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("three");
    view.update(cx, |editor, cx| editor.set_selection(p(0, 1), p(2, 3), cx));
    cx.simulate_input("X");
    assert_eq!(blocks(&view, cx), ["oXee"]);
    assert_eq!(caret(&view, cx), p(0, 2));

    cx.simulate_keystrokes("cmd-a backspace");
    assert_eq!(blocks(&view, cx), [""]);
}

#[gpui::test]
fn keyboard_navigation_and_selection(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("space");
    cx.simulate_input("big");
    cx.simulate_keystrokes("space");
    cx.simulate_input("world");
    assert_eq!(blocks(&view, cx), ["hello big world"]);

    cx.simulate_keystrokes("alt-left");
    assert_eq!(caret(&view, cx), p(0, 10));
    cx.simulate_keystrokes("cmd-left");
    assert_eq!(caret(&view, cx), p(0, 0));
    cx.simulate_keystrokes("cmd-right");
    assert_eq!(caret(&view, cx), p(0, 15));
    cx.simulate_keystrokes("left left");
    assert_eq!(caret(&view, cx), p(0, 13));

    cx.simulate_keystrokes("alt-shift-left");
    view.read_with(cx, |editor, _| assert_eq!(editor.selected_text(), "wor"));
    // A plain arrow collapses the selection to that side without moving on.
    cx.simulate_keystrokes("left");
    assert_eq!(caret(&view, cx), p(0, 10));

    cx.simulate_keystrokes("alt-backspace");
    assert_eq!(blocks(&view, cx), ["hello world"]);
}

#[gpui::test]
fn up_and_down_move_between_blocks_keeping_the_column(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("abcdefgh");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("ab");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("abcdefgh");
    view.update(cx, |editor, cx| editor.set_selection(p(0, 6), p(0, 6), cx));
    cx.run_until_parked();

    cx.simulate_keystrokes("down");
    assert_eq!(
        caret(&view, cx),
        p(1, 2),
        "short line: caret clamps to its end"
    );
    cx.simulate_keystrokes("down");
    assert_eq!(
        caret(&view, cx),
        p(2, 6),
        "the original column is remembered"
    );
    cx.simulate_keystrokes("up up");
    assert_eq!(caret(&view, cx), p(0, 6));
    cx.simulate_keystrokes("up");
    assert_eq!(
        caret(&view, cx),
        p(0, 0),
        "up on the first line goes to its start"
    );
    cx.simulate_keystrokes("cmd-down");
    assert_eq!(caret(&view, cx), p(2, 8));
    cx.simulate_keystrokes("shift-up");
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.selected_text(), "\nabcdefgh")
    });
}

#[gpui::test]
fn formatting_shortcuts_toggle_styles(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("shift-left shift-left shift-left cmd-b");
    assert_eq!(
        styled(&view, cx, Style::BOLD),
        [false, false, true, true, true]
    );
    view.read_with(cx, |editor, _| assert!(editor.style_active(Style::BOLD)));

    // Styles combine, and toggling a fully-styled selection removes the style.
    cx.simulate_keystrokes("cmd-i cmd-u cmd-shift-x cmd-b");
    assert_eq!(styled(&view, cx, Style::BOLD), [false; 5]);
    assert_eq!(
        styled(&view, cx, Style::ITALIC),
        [false, false, true, true, true]
    );
    assert_eq!(
        styled(&view, cx, Style::UNDERLINE),
        [false, false, true, true, true]
    );
    assert_eq!(
        styled(&view, cx, Style::STRIKE),
        [false, false, true, true, true]
    );

    // A partly bold selection becomes fully bold.
    view.update(cx, |editor, cx| {
        editor.set_selection(p(0, 3), p(0, 5), cx);
        editor.toggle_style(Style::BOLD, cx);
        editor.set_selection(p(0, 0), p(0, 5), cx);
        editor.toggle_style(Style::BOLD, cx);
    });
    assert_eq!(styled(&view, cx, Style::BOLD), [true; 5]);
}

#[gpui::test]
fn formatting_with_no_selection_applies_to_what_is_typed_next(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("ab");
    cx.simulate_keystrokes("cmd-b");
    cx.simulate_input("cd");
    cx.simulate_keystrokes("cmd-b");
    cx.simulate_input("e");
    assert_eq!(
        styled(&view, cx, Style::BOLD),
        [false, false, true, true, false]
    );

    // Typing after bold text continues it.
    view.update(cx, |editor, cx| editor.set_selection(p(0, 4), p(0, 4), cx));
    cx.simulate_input("x");
    assert_eq!(blocks(&view, cx), ["abcdxe"]);
    assert_eq!(
        styled(&view, cx, Style::BOLD),
        [false, false, true, true, true, false]
    );
}

#[gpui::test]
fn undo_and_redo_restore_text_and_provenance(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    press(&view, cx, 'a', Source::AppOnly);
    cx.simulate_keystrokes("enter");
    press(&view, cx, 'b', Source::AppOnly);
    let origin_of_a = view.read_with(cx, |e, _| e.doc().blocks[0].cells[0].origin);
    assert_ne!(origin_of_a, 0);

    cx.simulate_keystrokes("cmd-a backspace");
    assert_eq!(blocks(&view, cx), [""]);
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(blocks(&view, cx), ["a", "b"]);
    // The restored character is the same character, with the same record.
    assert_eq!(
        view.read_with(cx, |e, _| e.doc().blocks[0].cells[0].origin),
        origin_of_a
    );

    cx.simulate_keystrokes("cmd-z cmd-z");
    assert_eq!(blocks(&view, cx), ["a"]);
    cx.simulate_keystrokes("cmd-shift-z");
    assert_eq!(blocks(&view, cx), ["a", ""]);
    cx.simulate_keystrokes("cmd-shift-z cmd-shift-z cmd-shift-z");
    assert_eq!(blocks(&view, cx), [""]);
}

#[gpui::test]
fn copy_cut_and_paste(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("shift-left shift-left cmd-x");
    assert_eq!(blocks(&view, cx), ["hel"]);
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("lo")
    );

    cx.simulate_keystrokes("cmd-left cmd-v");
    assert_eq!(blocks(&view, cx), ["lohel"]);
    assert_eq!(trust(&view, cx, p(0, 0)), Trust::Pasted);
    assert_eq!(trust(&view, cx, p(0, 1)), Trust::Pasted);
    assert_eq!(trust(&view, cx, p(0, 2)), Trust::NoKeyEvent);

    // A multi-line paste makes a block per line, all sharing one record.
    cx.write_to_clipboard(ClipboardItem::new_string("A\r\nB\nC".into()));
    view.update(cx, |editor, cx| editor.set_selection(p(0, 2), p(0, 2), cx));
    cx.simulate_keystrokes("cmd-v");
    assert_eq!(blocks(&view, cx), ["loA", "B", "Chel"]);
    assert_eq!(caret(&view, cx), p(2, 1));
    view.read_with(cx, |editor, _| {
        let record = editor.record_at(p(1, 0)).unwrap();
        assert_eq!(record.kind, InputKind::Paste);
        assert_eq!(record.text, "A\r\nB\nC");
        assert_eq!(editor.record_at(p(2, 0)).unwrap().id, record.id);
        assert_eq!(editor.record_at(p(0, 2)).unwrap().id, record.id);
    });
}

// ---- provenance ------------------------------------------------------------

#[gpui::test]
fn text_arriving_without_a_key_press_is_flagged(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    // No key event is being dispatched: this is what dictation, the emoji
    // picker or another program inserting text looks like.
    cx.simulate_input("hi");
    assert_eq!(trust(&view, cx, p(0, 0)), Trust::NoKeyEvent);
    view.read_with(cx, |editor, _| {
        let record = editor.record_at(p(0, 1)).unwrap();
        assert_eq!(record.kind, InputKind::NoKeyEvent);
        assert!(record.chain.is_none());
        assert_eq!(record.text, "i");
    });
}

#[gpui::test]
fn every_typed_character_points_at_its_own_key_press(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    press(&view, cx, 'h', Source::AppOnly);
    press(&view, cx, 'i', Source::AppOnly);
    assert_eq!(blocks(&view, cx), ["hi"]);

    view.read_with(cx, |editor, _| {
        let h = editor.record_at(p(0, 0)).unwrap();
        let i = editor.record_at(p(0, 1)).unwrap();
        assert_ne!(h.id, i.id);
        for (record, ch) in [(h, 'h'), (i, 'i')] {
            assert_eq!(record.kind, InputKind::Key);
            assert_eq!(record.action, "insert");
            assert_eq!(record.text, ch.to_string());
            let chain = record.chain.as_ref().expect("a key record has a chain");
            assert_eq!(chain.app_down.keycode, keycode_for(ch));
            // Layer 3: what the toolkit made of the same key press.
            assert_eq!(record.gpui.as_ref().unwrap().keystroke, ch.to_string());
        }
        // Two key presses, two ledger entries: nothing was created for the
        // insertions on top of the ones made when the keys were dispatched.
        assert_eq!(editor.ledger().len(), 2);
    });

    // Nobody was watching the hardware layer, so that is all that can be said.
    settle(&view, cx);
    assert_eq!(trust(&view, cx, p(0, 0)), Trust::Unverified);
    assert_eq!(trust(&view, cx, p(0, 1)), Trust::Unverified);
}

#[gpui::test]
fn a_key_press_seen_at_every_layer_is_hardware(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |editor, _| {
        editor.capture().set_layers_for_test(true, true)
    });
    settle(&view, cx); // the editor notices the layers are running
    view.read_with(cx, |editor, _| assert!(editor.hardware_verified()));

    press(&view, cx, 'a', Source::Hardware);
    settle(&view, cx);
    assert_eq!(trust(&view, cx, p(0, 0)), Trust::Hardware);
    view.read_with(cx, |editor, _| {
        let record = editor.record_at(p(0, 0)).unwrap();
        let chain = record.chain.as_ref().unwrap();
        assert_eq!(chain.hid_link, Some(HidLink::Exact));
        assert_eq!(
            chain.hid_down.as_ref().unwrap().device.product,
            "Test Keyboard"
        );
        assert_eq!(chain.tap_down.as_ref().unwrap().keycode, keycode_for('a'));
        assert_eq!(chain.app_down.keycode, keycode_for('a'));
        assert!(record.reasons[0].contains("Test Keyboard"));
    });
}

#[gpui::test]
fn a_key_event_with_no_keyboard_behind_it_is_synthetic(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |editor, _| {
        editor.capture().set_layers_for_test(true, true)
    });
    settle(&view, cx);

    // Carries the marks of an injected event.
    press(&view, cx, 'a', Source::Injected(4242));
    // Looks clean at the application layer, but no device reported it.
    press(&view, cx, 'b', Source::AppOnly);
    // A real one, for contrast.
    press(&view, cx, 'c', Source::Hardware);
    settle(&view, cx);
    // The missing device report is only conclusive once the hardware layer
    // has had time to deliver it (real time: the capture clock is the OS's).
    assert_eq!(trust(&view, cx, p(0, 1)), Trust::Pending);
    std::thread::sleep(Duration::from_millis(450));
    settle(&view, cx);

    assert_eq!(trust(&view, cx, p(0, 0)), Trust::Synthetic);
    assert_eq!(trust(&view, cx, p(0, 1)), Trust::Synthetic);
    assert_eq!(trust(&view, cx, p(0, 2)), Trust::Hardware);
    view.read_with(cx, |editor, _| {
        assert!(editor.record_at(p(0, 0)).unwrap().reasons[0].contains("4242"));
        assert!(editor.record_at(p(0, 1)).unwrap().reasons[0].contains("No keyboard"));
    });
}

#[gpui::test]
fn editing_commands_are_recorded_against_their_key_press(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    press(&view, cx, 'a', Source::AppOnly);

    // Backspace, as a dispatched key event.
    let t = clock::uptime_ns();
    view.read_with(cx, |editor, _| {
        editor.capture().set_current_for_test(Some(AppKeyEvent {
            seq: 0,
            phase: KeyPhase::Down,
            keycode: 0x33,
            uptime_ns: t,
            modifier_flags: 0,
            characters: Some("\u{7f}".into()),
            characters_ignoring_modifiers: Some("\u{7f}".into()),
            is_repeat: false,
            window_number: 1,
            cg: None,
        }));
    });
    cx.simulate_keystrokes("backspace");
    assert_eq!(blocks(&view, cx), [""]);
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.ledger().len(), 2);
        let record = editor.ledger().get(2).unwrap();
        assert_eq!(record.action, "backspace");
        assert_eq!(record.text, "");
        assert_eq!(record.gpui.as_ref().unwrap().keystroke, "backspace");
        assert_eq!(record.chain.as_ref().unwrap().app_down.keycode, 0x33);
    });
}

#[gpui::test]
fn input_method_composition_replaces_marked_text(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("x");
    view.update_in(cx, |editor, window, cx| {
        editor.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
        assert_eq!(editor.marked_text_range(window, cx), Some(1..2));
        editor.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
        assert_eq!(editor.marked_text_range(window, cx), Some(1..3));
        assert_eq!(editor.text(), "xni");
        // Committing replaces the composition.
        editor.replace_text_in_range(None, "你", window, cx);
        assert_eq!(editor.marked_text_range(window, cx), None);
        assert_eq!(editor.text(), "x你");
    });
    assert_eq!(caret(&view, cx), p(0, 2));

    // UTF-16 offsets: the emoji is two code units.
    view.update_in(cx, |editor, window, cx| {
        editor.replace_text_in_range(None, "😀!", window, cx);
        let selection = editor.selected_text_range(false, window, cx).unwrap();
        assert_eq!(selection.range, 5..5);
        let mut adjusted = None;
        assert_eq!(
            editor
                .text_for_range(2..4, &mut adjusted, window, cx)
                .as_deref(),
            Some("😀")
        );
        editor.replace_text_in_range(Some(2..4), "?", window, cx);
        assert_eq!(editor.text(), "x你?!");
    });
}

// ---- mouse, toolbar, inspector -----------------------------------------------

#[gpui::test]
fn click_places_the_caret_and_drag_selects(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("world");

    // Left part of the third glyph: caret goes before it.
    let at = glyph_point(&view, cx, p(0, 2), 1.5);
    click_at(cx, at);
    assert_eq!(caret(&view, cx), p(0, 2));

    // Drag from there into the second block.
    let to = glyph_point(&view, cx, p(1, 3), 0.5);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    assert!(
        cx.debug_bounds("selection-toolbar").is_none(),
        "no toolbar while still dragging"
    );
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.selected_text(), "llo\nwor")
    });
    assert!(cx.debug_bounds("selection-toolbar").is_some());

    // Double-click selects the word.
    let at = glyph_point(&view, cx, p(1, 2), 1.5);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        position: at,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    view.read_with(cx, |editor, _| assert_eq!(editor.selected_text(), "world"));
}

#[gpui::test]
fn floating_toolbar_formats_the_selection_and_opens_the_inspector(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    press(&view, cx, 'a', Source::AppOnly);
    cx.simulate_input("bc");
    assert!(cx.debug_bounds("selection-toolbar").is_none());

    cx.simulate_keystrokes("shift-left shift-left shift-left");
    cx.run_until_parked();
    let toolbar = cx
        .debug_bounds("selection-toolbar")
        .expect("toolbar appears over a selection");
    let (start, _) = view
        .read_with(cx, |editor, _| editor.caret_point(p(0, 0)))
        .unwrap();
    assert!(
        toolbar.bottom() <= start.y,
        "the toolbar floats above the selected text"
    );
    click(cx, "tb-bold");
    assert_eq!(styled(&view, cx, Style::BOLD), [true, true, true]);
    click(cx, "tb-strike");
    assert_eq!(styled(&view, cx, Style::STRIKE), [true, true, true]);
    click(cx, "tb-bold");
    assert_eq!(styled(&view, cx, Style::BOLD), [false, false, false]);
    // Using the toolbar leaves the selection alone.
    view.read_with(cx, |editor, _| assert_eq!(editor.selected_text(), "abc"));
    assert!(cx.debug_bounds("inspector").is_none());
    click(cx, "tb-inspect");
    assert!(view.read_with(cx, |editor, _| editor.inspector_is_open()));
    assert!(cx.debug_bounds("inspector").is_some());
    // One chip per selected character; clicking one shows that character.
    for chip in ["chip-0", "chip-1", "chip-2"] {
        assert!(cx.debug_bounds(chip).is_some(), "{chip} missing");
    }
    assert!(cx.debug_bounds("chip-3").is_none());
    click(cx, "chip-1");
    view.read_with(cx, |editor, _| assert_eq!(editor.selected_text(), "abc"));

    click(cx, "inspector-close");
    assert!(!view.read_with(cx, |editor, _| editor.inspector_is_open()));
}

#[gpui::test]
fn inspector_follows_a_clicked_character(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    press(&view, cx, 'a', Source::AppOnly);
    cx.write_to_clipboard(ClipboardItem::new_string("ZZ".into()));
    cx.simulate_keystrokes("cmd-v cmd-shift-i");
    assert!(cx.debug_bounds("inspector").is_some());
    // The record offers its raw form.
    assert!(cx.debug_bounds("copy-json").is_some());

    // Click the typed 'a', then copy its record.
    let at = glyph_point(&view, cx, p(0, 0), 2.0);
    click_at(cx, at);
    click(cx, "copy-json");
    let json = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap();
    assert!(json.contains("\"kind\": \"Key\""), "{json}");
    assert!(json.contains("\"text\": \"a\""), "{json}");

    // Click a pasted character: a different record.
    let at = glyph_point(&view, cx, p(0, 2), 2.0);
    click_at(cx, at);
    click(cx, "copy-json");
    let json = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap();
    assert!(json.contains("\"kind\": \"Paste\""), "{json}");
}

#[gpui::test]
fn dragging_a_block_by_its_handle_reorders(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_input("first");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("second");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("third");
    cx.run_until_parked();

    // The handle only shows while its row is hovered.
    let row = cx.debug_bounds("block-0").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.run_until_parked();
    let handle = cx
        .debug_bounds("handle-0")
        .expect("handle appears on hover")
        .center();

    // Drag the first block below the last one.
    let last = cx.debug_bounds("block-2").unwrap();
    let target = point(handle.x, last.bottom() - px(2.));
    cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(handle.x, handle.y + px(12.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        point(handle.x, last.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(blocks(&view, cx), ["second", "third", "first"]);
    // The caret was at the end of "third" and stays with that block.
    assert_eq!(caret(&view, cx), p(1, 5));

    // Grabbing the handle did not move the caret or select anything.
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(blocks(&view, cx), ["first", "second", "third"]);
    assert_eq!(caret(&view, cx), p(2, 5));
}

#[gpui::test]
fn hardware_layers_are_ignored_while_the_window_is_inactive(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |editor, _| {
        editor.capture().set_layers_for_test(true, true);
        assert!(editor.capture().is_listening());
    });
    cx.deactivate_window();
    cx.run_until_parked();

    // A key pressed in some other application while we are in the background.
    view.read_with(cx, |editor, _| {
        let capture = editor.capture();
        assert!(!capture.is_listening());
        capture.log().record_hid(
            clock::uptime_ns(),
            keymap::USAGE_PAGE_KEYBOARD,
            0x04,
            true,
            keyboard(),
        );
        capture
            .log()
            .record_tap(KeyPhase::Down, 0, CgKeyFields::default());
        capture
            .log()
            .read(|log| assert!(log.hid.is_empty() && log.tap.is_empty()));
    });

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    settle(&view, cx);
    press(&view, cx, 'a', Source::Hardware);
    settle(&view, cx);
    assert_eq!(trust(&view, cx, p(0, 0)), Trust::Hardware);
}

// ---- persistence -------------------------------------------------------------

#[gpui::test]
fn document_and_ledger_survive_a_restart(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!(
        "hte-editor-test-{}-{}",
        std::process::id(),
        clock::uptime_ns()
    ));
    let session = |dir: &std::path::Path| {
        let (store, loaded) = Store::open(dir).unwrap();
        Session {
            store: Some(store),
            loaded,
            ..Session::in_memory()
        }
    };

    {
        let (view, cx) = open_with(cx, session(&dir));
        press(&view, cx, 'a', Source::AppOnly);
        cx.simulate_keystrokes("cmd-b");
        press(&view, cx, 'b', Source::Injected(99));
        cx.simulate_keystrokes("enter");
        cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
        cx.simulate_keystrokes("cmd-v");
        settle(&view, cx);
        view.update(cx, |editor, _| editor.flush_to_disk());
    }
    assert!(dir.join("document.json").exists());
    assert!(dir.join("ledger.jsonl").exists());

    let (view, cx) = open_with(cx, session(&dir));
    assert_eq!(blocks(&view, cx), ["ab", "pasted"]);
    assert_eq!(styled(&view, cx, Style::BOLD), [false, true]);
    assert_eq!(trust(&view, cx, p(0, 0)), Trust::Unverified);
    assert_eq!(trust(&view, cx, p(0, 1)), Trust::Synthetic);
    assert_eq!(trust(&view, cx, p(1, 0)), Trust::Pasted);
    view.read_with(cx, |editor, _| {
        let record = editor.record_at(p(0, 1)).unwrap();
        assert_eq!(record.text, "b");
        assert!(record.reasons[0].contains("99"));
        assert_eq!(
            record.chain.as_ref().unwrap().app_down.keycode,
            keycode_for('b')
        );
    });

    // New input after reloading gets fresh record ids.
    let before = view.read_with(cx, |editor, _| editor.ledger().len());
    press(&view, cx, 'c', Source::AppOnly);
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.ledger().len(), before + 1);
        let c = editor.record_at(p(1, 6)).unwrap();
        assert_eq!(c.text, "c");
        assert!(
            editor
                .doc()
                .blocks
                .iter()
                .flat_map(|b| &b.cells)
                .filter(|cell| cell.origin == c.id)
                .count()
                == 1
        );
    });
    drop(view);
    std::fs::remove_dir_all(&dir).ok();
}

// ---- the Linux application layer -------------------------------------------

/// On Linux nothing below the toolkit can show the capture a key event
/// reaching the application, so the editor reports each keystroke itself.
/// This runs the real capture (reading whatever keyboards this machine lets
/// it read) and types through the toolkit's own dispatch: the key must be
/// the one text is attributed to for exactly as long as it is dispatched.
#[cfg(target_os = "linux")]
#[gpui::test]
fn on_linux_the_dispatched_keystroke_is_the_key_press_behind_the_text(cx: &mut TestAppContext) {
    let session = Session {
        capture: hte_sysevents::Capture::start(),
        ..Session::in_memory()
    };
    let (view, cx) = open_with(cx, session);
    let app_events = |view: &Entity<Editor>, cx: &mut VisualTestContext| {
        view.read_with(cx, |editor, _| editor.capture().log().totals().app)
    };

    // A typed character: the toolkit dispatches the keystroke, then inserts
    // its text. Both belong to one record, anchored on that key-down.
    cx.simulate_keystrokes("h");
    assert_eq!(blocks(&view, cx), ["h"]);
    view.read_with(cx, |editor, _| {
        let record = editor.record_at(p(0, 0)).unwrap();
        assert_eq!(record.kind, InputKind::Key);
        assert_eq!(
            (record.action.as_str(), record.text.as_str()),
            ("insert", "h")
        );
        assert_eq!(record.gpui.as_ref().unwrap().keystroke, "h");
        let key = &record.chain.as_ref().expect("a key press").app_down;
        assert_eq!(key.phase, KeyPhase::Down);
        assert_eq!(keymap::keycode_name(key.keycode), Some("H"));
        assert_eq!(key.characters.as_deref(), Some("h"));
        assert_eq!(key.cg, None, "nothing like a CGEvent exists here");
        assert!(!key.is_repeat);
        // No event tap on this platform, ever.
        assert!(record.chain.as_ref().unwrap().tap_down.is_none());
    });
    assert_eq!(app_events(&view, cx), 1);

    // The release is reported too, which is what lets the chain be closed
    // without waiting out the timeout.
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("h").unwrap(),
    });
    view.read_with(cx, |editor, _| {
        let released = editor.capture().log().read(|log| log.app.back().cloned());
        let released = released.unwrap();
        assert_eq!(released.phase, KeyPhase::Up);
        assert_eq!(keymap::keycode_name(released.keycode), Some("H"));
    });
    assert_eq!(app_events(&view, cx), 2);

    // Once that dispatch is over the key is no longer "being dispatched":
    // text that arrives on its own (an input method, dictation) has no key
    // press behind it, although the last key event is only moments old.
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.capture().current_key_event(), None);
    });
    view.update_in(cx, |editor, window, cx| {
        editor.replace_text_in_range(None, "i", window, cx);
    });
    assert_eq!(blocks(&view, cx), ["hi"]);
    view.read_with(cx, |editor, _| {
        let record = editor.record_at(p(0, 1)).unwrap();
        assert_eq!(record.kind, InputKind::NoKeyEvent);
        assert!(record.chain.is_none());
    });
    assert_eq!(app_events(&view, cx), 2);

    // A key bound to a command is a key press too, and each key its own.
    cx.simulate_keystrokes("! backspace");
    assert_eq!(blocks(&view, cx), ["hi"]);
    assert_eq!(app_events(&view, cx), 4);
    view.read_with(cx, |editor, _| {
        let newest = editor.capture().log().read(|log| log.app.back().cloned());
        let newest = newest.unwrap();
        assert_eq!(keymap::keycode_name(newest.keycode), Some("Backspace"));
        // "!" is the shifted "1" key.
        let bang = editor.capture().log().read(|log| log.app[2].clone());
        assert_eq!(keymap::keycode_name(bang.keycode), Some("1"));
        assert_eq!(bang.characters.as_deref(), Some("!"));
    });
}

// ---- export and read-only view ---------------------------------------------

fn export_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hte-export-view-{name}-{}-{}",
        std::process::id(),
        clock::uptime_ns()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[gpui::test]
fn an_export_opens_read_only_with_its_text_and_provenance(cx: &mut TestAppContext) {
    let dir = export_dir("roundtrip");
    let file = dir.join("essay.hte.json");
    let key = dir.join("signing.key");

    // The author writes something with mixed provenance and formatting.
    let (author, acx) = open(cx);
    acx.simulate_input("hi ");
    acx.write_to_clipboard(ClipboardItem::new_string("there".into()));
    acx.simulate_keystrokes("cmd-v enter");
    acx.simulate_input("second");
    author.update(acx, |editor, cx| editor.set_selection(p(0, 0), p(0, 2), cx));
    acx.simulate_keystrokes("cmd-b");
    let notice = author
        .update(acx, |editor, _| editor.export_to(&file, false, &key))
        .unwrap();
    let fingerprint = human_text_editor::export::Identity::load_or_create(&key)
        .unwrap()
        .fingerprint();
    assert!(notice.contains("without media"), "{notice}");
    assert!(notice.contains(&fingerprint), "{notice}");
    let (author_text, author_trust, author_records) = author.read_with(acx, |editor, _| {
        let blocks: Vec<String> = editor.doc().blocks.iter().map(|b| b.text()).collect();
        let trust: Vec<Trust> = (0..8).map(|i| editor.trust_at(p(0, i)).unwrap()).collect();
        (blocks, trust, editor.ledger().len())
    });
    let on_disk = std::fs::read(&file).unwrap();

    // Someone else opens it.
    let verified = human_text_editor::export::read(&file).unwrap();
    assert_eq!(verified.fingerprint, fingerprint);
    assert!(!verified.payload.media_included);
    let session = Session::view(file.clone(), verified).unwrap();
    let (view, cx) = open_with(acx, session);

    view.read_with(cx, |editor, _| {
        assert!(editor.is_read_only());
        let viewing = editor.viewing().unwrap();
        assert_eq!(viewing.fingerprint, fingerprint);
        assert!(!viewing.media_included);
        assert_eq!(editor.ledger().len(), author_records);
        let trust: Vec<Trust> = (0..8).map(|i| editor.trust_at(p(0, i)).unwrap()).collect();
        assert_eq!(trust, author_trust);
    });
    assert_eq!(blocks(&view, cx), author_text);
    assert_eq!(styled(&view, cx, Style::BOLD)[..3], [true, true, false]);
    assert!(cx.debug_bounds("viewing-banner").is_some());

    // Nothing changes the document: typing, input methods, deleting,
    // newlines, pasting, formatting, cutting, undo.
    cx.simulate_input("x");
    cx.simulate_keystrokes("backspace delete enter shift-enter cmd-v cmd-z");
    view.update_in(cx, |editor, window, cx| {
        editor.replace_and_mark_text_in_range(None, "´", None, window, cx);
        editor.replace_text_in_range(None, "é", window, cx);
    });
    cx.simulate_keystrokes("cmd-a cmd-b cmd-i cmd-x");
    assert_eq!(blocks(&view, cx), author_text);
    assert_eq!(styled(&view, cx, Style::BOLD)[..3], [true, true, false]);
    assert!(!styled(&view, cx, Style::ITALIC).contains(&true));
    view.read_with(cx, |editor, _| {
        // Not even key presses were recorded.
        assert_eq!(editor.ledger().len(), author_records);
    });

    // Reading still works: the selection survived, copy and the inspector.
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("hi there\nsecond")
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("tb-inspect").is_some());
    assert!(cx.debug_bounds("tb-bold").is_none());

    // It cannot be re-signed from here, and the file was never touched.
    view.update(cx, |editor, _| {
        assert!(
            editor
                .export_to(&dir.join("again.hte.json"), true, &key)
                .is_err()
        );
    });
    assert!(!dir.join("again.hte.json").exists());
    assert_eq!(std::fs::read(&file).unwrap(), on_disk);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An export made by the iOS app (`fixtures/ios.hte.json`, written by the
/// iOS core's tests) opens in the viewer, and the inspector shows what a
/// phone records and a desktop does not: the on-screen keyboard and motion.
#[gpui::test]
fn an_export_from_the_ios_app_shows_its_taps_and_its_motion(acx: &mut TestAppContext) {
    let file =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ios.hte.json");
    let verified = human_text_editor::export::read(&file).unwrap();
    let (view, cx) = open_with(acx, Session::view(file, verified).unwrap());
    assert_eq!(blocks(&view, cx), ["Hi 🙂", "pasted"]);
    assert!(view.read_with(cx, |editor, _| editor.is_read_only()));
    assert_eq!(trust(&view, cx, p(0, 0)), Trust::Touch);
    assert_eq!(trust(&view, cx, p(0, 1)), Trust::Unverified);
    assert_eq!(trust(&view, cx, p(1, 0)), Trust::Pasted);
    let recorded_on = view.read_with(cx, |editor, _| {
        editor
            .viewing()
            .unwrap()
            .recorded_on
            .as_ref()
            .unwrap()
            .label()
    });
    assert_eq!(recorded_on, "iPhone17,1 · iOS 27.0");

    // The H was tapped on the glass: no key event, but the phone felt it.
    cx.simulate_keystrokes("cmd-shift-i");
    let at = glyph_point(&view, cx, p(0, 0), 2.0);
    click_at(cx, at);
    assert!(cx.debug_bounds("motion-plot").is_some(), "no motion plot");
    // Its audio and its video are there to play, as a desktop recording's are.
    assert!(cx.debug_bounds("audio-play-key").is_some());
    assert!(cx.debug_bounds("video-play-key").is_some());

    // The i came from a keyboard attached to the phone, and the last line
    // was pasted: the inspector draws those records too.
    for pos in [p(0, 1), p(1, 0)] {
        let at = glyph_point(&view, cx, pos, 2.0);
        click_at(cx, at);
        assert!(cx.debug_bounds("inspector").is_some());
    }
}

#[gpui::test]
fn a_block_cannot_be_dragged_in_a_read_only_view(cx: &mut TestAppContext) {
    let dir = export_dir("drag");
    let file = dir.join("doc.hte.json");
    let (author, acx) = open(cx);
    acx.simulate_input("first");
    acx.simulate_keystrokes("enter");
    acx.simulate_input("second");
    author
        .update(acx, |editor, _| {
            editor.export_to(&file, true, &dir.join("key"))
        })
        .unwrap();
    let verified = human_text_editor::export::read(&file).unwrap();
    assert!(verified.payload.media_included);
    let (view, cx) = open_with(acx, Session::view(file, verified).unwrap());

    let row = cx.debug_bounds("block-0").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.run_until_parked();
    let handle = cx.debug_bounds("handle-0").unwrap().center();
    let last = cx.debug_bounds("block-1").unwrap();
    let target = point(handle.x, last.bottom() - px(2.));
    cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(handle.x, handle.y + px(12.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(blocks(&view, cx), ["first", "second"]);
    // A direct call is refused too.
    view.update(cx, |editor, cx| {
        let id = editor.doc().blocks[0].id;
        editor.move_block(id, 2, cx);
    });
    assert_eq!(blocks(&view, cx), ["first", "second"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_long_paragraph_wraps_inside_the_page(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let paragraph = "The quick brown fox jumps over the lazy dog. "
        .repeat(12)
        .trim_end()
        .to_string();
    let len = paragraph.chars().count();
    cx.simulate_input(&paragraph);
    cx.simulate_keystrokes("enter");
    cx.simulate_input("next");
    cx.run_until_parked();

    let at = |view: &Entity<Editor>, cx: &mut VisualTestContext, pos: Pos| {
        view.read_with(cx, |editor, _| editor.caret_point(pos))
            .unwrap()
    };
    let page = cx.debug_bounds("page").unwrap();
    let row = cx.debug_bounds("block-0").unwrap();
    let (start, line_height) = at(&view, cx, p(0, 0));
    let (end, _) = at(&view, cx, p(0, len));

    // The text stays inside the page, on several rows.
    assert!(row.left() >= page.left() && row.right() <= page.right());
    assert!(end.x <= row.right(), "text runs past its row: {end:?}");
    let rows = ((end.y - start.y) / line_height).round() as usize + 1;
    assert!(rows >= 3, "expected several rows, found {rows}");
    // The block is as tall as its rows, and the next block starts below it.
    assert!(row.size.height >= line_height * rows as f32);
    let (next, _) = at(&view, cx, p(1, 0));
    assert!(next.y >= end.y + line_height);
    assert!(cx.debug_bounds("block-1").unwrap().top() >= row.bottom());

    // Up and Down move between the rows of the one paragraph.
    view.update(cx, |editor, cx| editor.set_selection(p(0, 0), p(0, 0), cx));
    cx.simulate_keystrokes("down");
    let down = caret(&view, cx);
    assert!(down.block == 0 && down.offset > 0 && down.offset < len);
    assert_eq!(at(&view, cx, down).0.y, start.y + line_height);
    cx.simulate_keystrokes("up");
    assert_eq!(caret(&view, cx), p(0, 0));

    // A narrower page wraps into more rows.
    view.update(cx, |editor, cx| editor.toggle_inspector(cx));
    cx.run_until_parked();
    let narrow = cx.debug_bounds("block-0").unwrap();
    let (end, _) = at(&view, cx, p(0, len));
    assert!(narrow.right() <= cx.debug_bounds("page").unwrap().right());
    assert!(end.x <= narrow.right());
}

#[gpui::test]
fn the_caret_keeps_to_its_row_where_a_paragraph_wraps(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let paragraph = "The quick brown fox jumps over the lazy dog. "
        .repeat(12)
        .trim_end()
        .to_string();
    let len = paragraph.chars().count();
    cx.simulate_input(&paragraph);
    cx.simulate_keystrokes("enter");
    cx.simulate_input("next");
    cx.run_until_parked();

    let top = |view: &Entity<Editor>, cx: &mut VisualTestContext, pos: Pos| {
        view.read_with(cx, |editor, _| editor.caret_point(pos))
            .unwrap()
            .0
    };
    let (start, line_height) = view
        .read_with(cx, |editor, _| editor.caret_point(p(0, 0)))
        .unwrap();
    let rows = ((top(&view, cx, p(0, len)).y - start.y) / line_height).round() as usize + 1;

    // Down from the first column visits the first column of every row, then
    // leaves the paragraph.
    view.update(cx, |editor, cx| editor.set_selection(p(0, 0), p(0, 0), cx));
    let mut row_starts = vec![0];
    for row in 1..rows {
        cx.simulate_keystrokes("down");
        let at = caret(&view, cx);
        assert_eq!(at.block, 0);
        assert_eq!(
            top(&view, cx, at),
            point(start.x, start.y + line_height * row as f32)
        );
        row_starts.push(at.offset);
    }
    cx.simulate_keystrokes("down");
    assert_eq!(caret(&view, cx), p(1, 0));
    // And back up the same way.
    for row in (0..rows).rev() {
        cx.simulate_keystrokes("up");
        assert_eq!(caret(&view, cx), p(0, row_starts[row]));
    }

    // Home and End stay on the caret's row, however often they are pressed.
    let second = row_starts[1];
    view.update(cx, |editor, cx| {
        editor.set_selection(p(0, second + 5), p(0, second + 5), cx)
    });
    cx.simulate_keystrokes("home home");
    assert_eq!(caret(&view, cx), p(0, second));
    cx.simulate_keystrokes("end end");
    let end = caret(&view, cx);
    assert!(end.offset > second + 5 && end.offset < row_starts[2]);
    assert_eq!(top(&view, cx, end).y, start.y + line_height);

    // A click on the first glyph of a row, or beside the end of a row, puts
    // the caret on that row.
    let page = cx.debug_bounds("page").unwrap();
    let second_row_y = start.y + line_height * 1.5;
    click_at(cx, point(start.x + px(1.), second_row_y));
    assert_eq!(caret(&view, cx), p(0, second));
    click_at(cx, point(page.right() - px(20.), second_row_y));
    assert_eq!(caret(&view, cx), end);

    // Typing at the start of a row puts the character there.
    view.update(cx, |editor, cx| {
        editor.set_selection(p(0, second), p(0, second), cx)
    });
    cx.simulate_input("X");
    cx.run_until_parked();
    assert_eq!(caret(&view, cx), p(0, second + 1));
    assert_eq!(
        top(&view, cx, p(0, second)),
        point(start.x, start.y + line_height)
    );

    // A Shift-Enter break is not a wrap: the caret before it ends its line.
    cx.simulate_keystrokes("cmd-down enter");
    cx.simulate_input("ab");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("cd");
    cx.run_until_parked();
    let first = top(&view, cx, p(2, 0));
    assert_eq!(top(&view, cx, p(2, 2)).y, first.y);
    assert!(top(&view, cx, p(2, 2)).x > first.x);
    assert_eq!(
        top(&view, cx, p(2, 3)),
        point(first.x, first.y + line_height)
    );
}

/// Exports come from anyone who has a signing key, so the ids in them can be
/// anything. One as large as ids go must not take the viewer down.
#[gpui::test]
fn an_export_whose_document_names_the_largest_record_id_opens(acx: &mut TestAppContext) {
    let file =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ios.hte.json");
    let mut verified = human_text_editor::export::read(&file).unwrap();
    verified.payload.doc.blocks[0].origin = u64::MAX;
    let (view, cx) = open_with(acx, Session::view(file, verified).unwrap());
    assert_eq!(blocks(&view, cx), ["Hi 🙂", "pasted"]);
}
