//! Drives the main window headlessly: the sidebar's documents and imports,
//! with a real library folder on disk and capture disabled.

use gpui::{
    Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext,
};
use hte_sysevents::{Capture, clock};
use human_text_editor::doc::{Doc, Pos, Style};
use human_text_editor::editor;
use human_text_editor::export::{self, Identity, Payload};
use human_text_editor::library::{EntryKind, Library, remove_permanently};
use human_text_editor::provenance::{InputKind, Ledger};
use human_text_editor::store::Store;
use human_text_editor::workspace::{self, Workspace};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn library_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hte-workspace-test-{name}-{}-{}",
        std::process::id(),
        clock::uptime_ns()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn open_at<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
    initial: Option<PathBuf>,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        editor::bind_keys(cx);
        workspace::bind_keys(cx);
    });
    let library = Library::with_discard(dir, remove_permanently);
    let (ws, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(library, initial, Rc::new(Capture::disabled()), window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (ws, cx)
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    open_at(cx, dir, None)
}

/// (kind, name) of every sidebar entry.
fn entries(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(EntryKind, String)> {
    ws.read_with(cx, |ws, _| {
        ws.entries()
            .iter()
            .map(|e| (e.kind, e.name.clone()))
            .collect()
    })
}

fn current(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |ws, _| ws.current().expect("nothing open").name.clone())
}

/// The text of the open document.
fn text(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    let editor = ws.read_with(cx, |ws, _| ws.editor().expect("no editor").clone());
    editor.read_with(cx, |editor, _| editor.text())
}

/// The text saved in a document directory.
fn saved_text(path: &Path) -> String {
    let (_, loaded) = Store::open(path).unwrap();
    loaded.doc.text(loaded.doc.start(), loaded.doc.end())
}

fn click_entry(cx: &mut VisualTestContext, name: &str, clicks: usize) {
    let selector: &'static str = Box::leak(format!("entry-{name}").into_boxed_str());
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no sidebar row {name}"))
        .center();
    for click_count in 1..=clicks {
        cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
        });
    }
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing at {selector}"))
        .center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn rename_field(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Option<(String, Option<String>)> {
    ws.read_with(cx, |ws, cx| {
        ws.renaming(cx).map(|(_, text, error)| (text, error))
    })
}

#[gpui::test]
fn an_empty_library_starts_with_an_untitled_document(cx: &mut TestAppContext) {
    let dir = library_dir("empty");
    let (ws, cx) = open(cx, &dir);
    assert_eq!(entries(&ws, cx), [(EntryKind::Document, "Untitled".into())]);
    assert_eq!(current(&ws, cx), "Untitled");
    // Typing goes to the document.
    cx.simulate_input("hello");
    assert_eq!(text(&ws, cx), "hello");
    assert!(cx.debug_bounds("entry-Untitled").is_some());
    fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn new_documents_are_named_then_switching_keeps_each_ones_text(cx: &mut TestAppContext) {
    let dir = library_dir("switch");
    let (ws, cx) = open(cx, &dir);
    cx.simulate_input("first text");

    // ⌘N: a new document, its name selected for typing over.
    cx.simulate_keystrokes("cmd-n");
    assert_eq!(current(&ws, cx), "Untitled 2");
    assert_eq!(rename_field(&ws, cx), Some(("Untitled 2".into(), None)));
    // The previous document was saved when it was closed.
    assert_eq!(saved_text(&dir.join("Untitled.htedoc")), "first text");

    cx.simulate_input("Notes");
    cx.simulate_keystrokes("enter");
    assert_eq!(rename_field(&ws, cx), None);
    assert_eq!(
        entries(&ws, cx),
        [
            (EntryKind::Document, "Notes".into()),
            (EntryKind::Document, "Untitled".into())
        ]
    );
    assert_eq!(current(&ws, cx), "Notes");
    assert!(dir.join("Notes.htedoc").is_dir());
    assert!(!dir.join("Untitled 2.htedoc").exists());

    // Focus is back in the (reopened) document: typing lands there.
    cx.simulate_input("second text");
    assert_eq!(text(&ws, cx), "second text");

    click_entry(cx, "Untitled", 1);
    assert_eq!(current(&ws, cx), "Untitled");
    assert_eq!(text(&ws, cx), "first text");
    assert_eq!(saved_text(&dir.join("Notes.htedoc")), "second text");
    click_entry(cx, "Notes", 1);
    assert_eq!(text(&ws, cx), "second text");
    fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn renaming_the_open_document_keeps_its_text_and_records(cx: &mut TestAppContext) {
    let dir = library_dir("rename-open");
    let (ws, cx) = open(cx, &dir);
    cx.simulate_input("unsaved");
    let records = {
        let editor = ws.read_with(cx, |ws, _| ws.editor().unwrap().clone());
        editor.read_with(cx, |editor, _| editor.ledger().len())
    };

    // Double-click the row, type a name, confirm.
    click_entry(cx, "Untitled", 2);
    assert_eq!(rename_field(&ws, cx), Some(("Untitled".into(), None)));
    cx.simulate_input("Draft");
    cx.simulate_keystrokes("enter");
    assert_eq!(current(&ws, cx), "Draft");
    assert_eq!(text(&ws, cx), "unsaved");
    let editor = ws.read_with(cx, |ws, _| ws.editor().unwrap().clone());
    editor.read_with(cx, |editor, _| assert_eq!(editor.ledger().len(), records));

    // Edits after the rename are saved in the renamed directory.
    cx.simulate_input("!");
    ws.update(cx, |ws, cx| {
        ws.editor()
            .unwrap()
            .update(cx, |editor, _| editor.flush_to_disk())
    });
    assert_eq!(saved_text(&dir.join("Draft.htedoc")), "unsaved!");
    assert!(!dir.join("Untitled.htedoc").exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn bad_names_are_explained_and_escape_cancels(cx: &mut TestAppContext) {
    let dir = library_dir("rename-bad");
    let (ws, cx) = open(cx, &dir);
    cx.simulate_keystrokes("cmd-n");
    assert_eq!(current(&ws, cx), "Untitled 2");

    // Taken (ignoring case).
    cx.simulate_input("untitled");
    cx.simulate_keystrokes("enter");
    let (field, error) = rename_field(&ws, cx).expect("field stays open");
    assert_eq!(field, "untitled");
    assert!(error.unwrap().contains("already"));
    assert!(cx.debug_bounds("rename-error").is_some());

    // Not a file name; still open, still explained.
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("a/b");
    cx.simulate_keystrokes("enter");
    assert!(rename_field(&ws, cx).unwrap().1.unwrap().contains("“/”"));

    // Escape: nothing renamed, and typing goes back to the document.
    cx.simulate_keystrokes("escape");
    assert_eq!(rename_field(&ws, cx), None);
    assert_eq!(
        entries(&ws, cx),
        [
            (EntryKind::Document, "Untitled".into()),
            (EntryKind::Document, "Untitled 2".into())
        ]
    );
    cx.simulate_input("typed");
    assert_eq!(text(&ws, cx), "typed");
    fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn the_rename_field_edits_like_a_text_field(cx: &mut TestAppContext) {
    let dir = library_dir("field");
    let (ws, cx) = open(cx, &dir);
    ws.update_in(cx, |ws, window, cx| {
        let entry = ws.current().unwrap().clone();
        ws.start_rename(entry, window, cx);
    });
    // Everything selected: typing replaces it; then move and edit.
    cx.simulate_input("Chapter");
    cx.simulate_keystrokes("backspace backspace left");
    cx.simulate_input("X");
    cx.simulate_keystrokes("cmd-left");
    cx.simulate_input("[");
    cx.simulate_keystrokes("cmd-right");
    cx.simulate_input("]");
    assert_eq!(rename_field(&ws, cx).unwrap().0, "[ChapXt]");
    cx.simulate_keystrokes("enter");
    assert_eq!(current(&ws, cx), "[ChapXt]");
    fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn renaming_another_document_leaves_the_open_one_alone(cx: &mut TestAppContext) {
    let dir = library_dir("rename-other");
    let (ws, cx) = open(cx, &dir);
    cx.simulate_keystrokes("cmd-n escape");
    cx.simulate_input("in the second");
    let editor_before = ws.read_with(cx, |ws, _| ws.editor().unwrap().entity_id());

    // The pencil on the other row.
    let row = cx.debug_bounds("entry-Untitled").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.run_until_parked();
    click(cx, "rename-Untitled");
    cx.simulate_input("Other");
    cx.simulate_keystrokes("enter");
    assert_eq!(current(&ws, cx), "Untitled 2");
    let editor_after = ws.read_with(cx, |ws, _| ws.editor().unwrap().entity_id());
    assert_eq!(editor_before, editor_after);
    assert!(dir.join("Other.htedoc").is_dir());
    fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn moving_a_document_to_the_trash_asks_first(cx: &mut TestAppContext) {
    let dir = library_dir("trash");
    let (ws, cx) = open(cx, &dir);
    cx.simulate_input("keep me");
    cx.simulate_keystrokes("cmd-n escape");
    cx.simulate_input("bin me");

    // Cancel: nothing happens.
    cx.dispatch_action(workspace::TrashDocument);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(entries(&ws, cx).len(), 2);
    assert_eq!(text(&ws, cx), "bin me");

    cx.dispatch_action(workspace::TrashDocument);
    cx.simulate_prompt_answer("Move to Trash");
    cx.run_until_parked();
    assert_eq!(entries(&ws, cx), [(EntryKind::Document, "Untitled".into())]);
    assert!(!dir.join("Untitled 2.htedoc").exists());
    // The next document is opened.
    assert_eq!(current(&ws, cx), "Untitled");
    assert_eq!(text(&ws, cx), "keep me");

    // The last one: a fresh, empty document takes its place.
    cx.dispatch_action(workspace::TrashDocument);
    cx.simulate_prompt_answer("Move to Trash");
    cx.run_until_parked();
    assert_eq!(entries(&ws, cx), [(EntryKind::Document, "Untitled".into())]);
    assert_eq!(text(&ws, cx), "");
    fs::remove_dir_all(&dir).unwrap();
}

fn write_export(path: &Path, key: &Path, text: &str) -> String {
    let mut ledger = Ledger::new(Vec::new(), 0);
    let id = ledger.push_keyless(InputKind::Paste, "paste", 1);
    let mut doc = Doc::new();
    doc.insert(Pos::new(0, 0), text, Style::NONE, id);
    let payload = Payload {
        title: "Essay".into(),
        exported_unix_ms: 0,
        app_version: "test".into(),
        doc,
        records: ledger.records_by_id(),
        segments: Vec::new(),
        media_included: false,
        media: Vec::new(),
        source: None,
    };
    let identity = Identity::load_or_create(key).unwrap();
    export::write(path, &payload, &identity).unwrap();
    identity.fingerprint()
}

#[gpui::test]
fn opened_exports_are_kept_in_the_sidebar_read_only(cx: &mut TestAppContext) {
    let dir = library_dir("import");
    let outside = dir.with_extension("outside");
    fs::create_dir_all(&outside).unwrap();
    let source = outside.join("Essay.hte.json");
    let fingerprint = write_export(&source, &outside.join("key"), "signed words");

    let (ws, cx) = open(cx, &dir);
    cx.simulate_input("mine");
    ws.update_in(cx, |ws, window, cx| ws.import(source.clone(), window, cx));
    cx.run_until_parked();
    assert_eq!(
        entries(&ws, cx),
        [
            (EntryKind::Document, "Untitled".into()),
            (EntryKind::Imported, "Essay".into())
        ]
    );
    assert_eq!(current(&ws, cx), "Essay");
    assert_eq!(text(&ws, cx), "signed words");
    let editor = ws.read_with(cx, |ws, _| ws.editor().unwrap().clone());
    editor.read_with(cx, |editor, _| {
        assert!(editor.is_read_only());
        assert_eq!(editor.viewing().unwrap().fingerprint, fingerprint);
    });
    cx.simulate_input("x");
    assert_eq!(text(&ws, cx), "signed words");
    // The document left behind was saved.
    assert_eq!(saved_text(&dir.join("Untitled.htedoc")), "mine");

    // Back and forth: the import is re-checked and shown again.
    click_entry(cx, "Untitled", 1);
    assert_eq!(text(&ws, cx), "mine");
    click_entry(cx, "Essay", 1);
    assert_eq!(text(&ws, cx), "signed words");

    // Renaming an import renames the kept copy only.
    click_entry(cx, "Essay", 2);
    cx.simulate_input("Their essay");
    cx.simulate_keystrokes("enter");
    assert_eq!(current(&ws, cx), "Their essay");
    assert_eq!(text(&ws, cx), "signed words");
    assert!(source.exists());

    // Removing it leaves the original alone.
    cx.dispatch_action(workspace::TrashDocument);
    cx.simulate_prompt_answer("Move to Trash");
    cx.run_until_parked();
    assert_eq!(entries(&ws, cx), [(EntryKind::Document, "Untitled".into())]);
    assert!(source.exists());
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&outside).unwrap();
}

#[gpui::test]
fn long_paragraphs_wrap_in_documents_and_in_opened_exports(cx: &mut TestAppContext) {
    let dir = library_dir("wrap");
    let outside = dir.with_extension("outside");
    fs::create_dir_all(&outside).unwrap();
    let paragraph = "The quick brown fox jumps over the lazy dog. "
        .repeat(12)
        .trim_end()
        .to_string();
    let source = outside.join("Essay.hte.json");
    write_export(&source, &outside.join("key"), &paragraph);

    fn assert_wrapped(ws: &Entity<Workspace>, cx: &mut VisualTestContext, len: usize) {
        cx.run_until_parked();
        let page = cx.debug_bounds("page").unwrap();
        let row = cx.debug_bounds("block-0").unwrap();
        assert!(row.left() >= page.left() && row.right() <= page.right());
        let editor = ws.read_with(cx, |ws, _| ws.editor().unwrap().clone());
        let (start, line_height) = editor
            .read_with(cx, |editor, _| editor.caret_point(Pos::new(0, 0)))
            .unwrap();
        let (end, _) = editor
            .read_with(cx, |editor, _| editor.caret_point(Pos::new(0, len)))
            .unwrap();
        assert!(end.x <= row.right());
        assert!(end.y >= start.y + line_height * 2.);
        assert!(row.size.height >= end.y + line_height - start.y);
    }

    let (ws, cx) = open(cx, &dir);
    cx.simulate_input(&paragraph);
    assert_wrapped(&ws, cx, paragraph.chars().count());

    ws.update_in(cx, |ws, window, cx| ws.import(source.clone(), window, cx));
    cx.run_until_parked();
    assert_eq!(current(&ws, cx), "Essay");
    assert_wrapped(&ws, cx, paragraph.chars().count());

    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&outside).unwrap();
}

#[gpui::test]
fn a_modified_export_is_not_imported(cx: &mut TestAppContext) {
    let dir = library_dir("import-bad");
    let outside = dir.with_extension("outside");
    fs::create_dir_all(&outside).unwrap();
    let source = outside.join("Essay.hte.json");
    write_export(&source, &outside.join("key"), "signed words");
    let tampered = fs::read_to_string(&source)
        .unwrap()
        .replace("signed words", "forged words");
    fs::write(&source, tampered).unwrap();

    let (ws, cx) = open(cx, &dir);
    ws.update_in(cx, |ws, window, cx| ws.import(source.clone(), window, cx));
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Ok");
    assert_eq!(entries(&ws, cx), [(EntryKind::Document, "Untitled".into())]);
    assert_eq!(current(&ws, cx), "Untitled");
    let imported = dir.join("Imported");
    assert!(!imported.exists() || fs::read_dir(&imported).unwrap().count() == 0);

    // An import changed on disk after it was kept is refused when opened.
    let good = outside.join("Good.hte.json");
    write_export(&good, &outside.join("key"), "fine");
    ws.update_in(cx, |ws, window, cx| ws.import(good.clone(), window, cx));
    cx.run_until_parked();
    assert_eq!(current(&ws, cx), "Good");
    let kept = dir.join("Imported/Good.hte.json");
    let changed = fs::read_to_string(&kept).unwrap().replace("fine", "FINE");
    fs::write(&kept, changed).unwrap();
    click_entry(cx, "Untitled", 1);
    click_entry(cx, "Good", 1);
    ws.read_with(cx, |ws, _| {
        assert!(ws.editor().is_none());
        assert!(
            ws.failure()
                .unwrap()
                .contains("changed after it was signed")
        );
    });
    assert!(cx.debug_bounds("main-message").is_some());
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&outside).unwrap();
}

#[gpui::test]
fn the_last_open_document_is_reopened(cx: &mut TestAppContext) {
    let dir = library_dir("last");
    let library = Library::with_discard(&dir, remove_permanently);
    library.create_document("Alpha").unwrap();
    library.create_document("Beta").unwrap();
    library.set_last_opened("Beta");
    let (ws, cx) = open(cx, &dir);
    assert_eq!(current(&ws, cx), "Beta");
    click_entry(cx, "Alpha", 1);
    assert_eq!(library.last_opened().as_deref(), Some("Alpha"));
    fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_directory_given_on_the_command_line_is_shown_but_not_managed(cx: &mut TestAppContext) {
    let dir = library_dir("pinned");
    fs::create_dir_all(&dir).unwrap();
    let plain = dir.join("my-notes");
    let (ws, cx) = open_at(cx, &dir, Some(plain.clone()));
    assert_eq!(current(&ws, cx), "my-notes");
    assert_eq!(entries(&ws, cx), [(EntryKind::Document, "my-notes".into())]);
    cx.simulate_input("x");
    // No rename or trash for it.
    cx.dispatch_action(workspace::RenameDocument);
    assert_eq!(rename_field(&ws, cx), None);
    cx.dispatch_action(workspace::TrashDocument);
    assert!(!cx.has_pending_prompt());
    assert!(cx.debug_bounds("rename-my-notes").is_none());
    // Other documents can still be made next to it.
    cx.simulate_keystrokes("cmd-n escape");
    assert_eq!(
        entries(&ws, cx),
        [
            (EntryKind::Document, "my-notes".into()),
            (EntryKind::Document, "Untitled".into())
        ]
    );
    assert_eq!(saved_text(&plain), "x");
    fs::remove_dir_all(&dir).unwrap();
}
