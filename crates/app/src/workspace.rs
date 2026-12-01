//! The main window: a sidebar listing the library's documents and imported
//! exports, and the one that is open.
//!
//! Only one document is open at a time. Switching saves and closes the
//! current one ([`Editor::close`]) before opening the next, so a document's
//! directory is never renamed or removed while it is in use. System capture
//! is started once and shared; microphone and camera are per document and
//! start off.

use crate::editor::{Editor, Session};
use crate::export::{self, ReadError, Verified};
use crate::library::{Entry, EntryKind, Library};
use crate::text_field::{self, TextField, TextFieldEvent};
use crate::theme::Theme;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, FocusHandle, Focusable, KeyBinding,
    MouseButton, PathPromptOptions, PromptLevel, SharedString, Stateful, Subscription, Window,
    actions, div, prelude::*, px,
};
use hte_sysevents::Capture;
use std::path::{Path, PathBuf};
use std::rc::Rc;

actions!(
    workspace,
    [
        NewDocument,
        RenameDocument,
        TrashDocument,
        /// Check an export's signature, keep a copy in the library, open it.
        OpenExport,
    ]
);

const SIDEBAR_WIDTH: gpui::Pixels = px(232.);
const UNTITLED: &str = "Untitled";

pub fn bind_keys(cx: &mut App) {
    text_field::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-n", NewDocument, None),
        KeyBinding::new("cmd-o", OpenExport, None),
    ]);
}

struct Renaming {
    entry: Entry,
    field: Entity<TextField>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct Workspace {
    focus: FocusHandle,
    library: Library,
    capture: Rc<Capture>,
    entries: Vec<Entry>,
    /// A document directory given on the command line that is not one the
    /// library lists (no `.htedoc` extension). Shown, but not renamed or
    /// removed from here.
    pinned: Option<Entry>,
    current: Option<Entry>,
    editor: Option<Entity<Editor>>,
    /// Why the current entry is not shown.
    failure: Option<String>,
    /// An export's signature is being checked.
    loading: bool,
    /// Bumped on every open, so a slow open that was overtaken is dropped.
    generation: u64,
    renaming: Option<Renaming>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    /// Show `library`, opening `initial` if given, else the document open
    /// at last quit, else the first one (making one if there is none).
    pub fn new(
        library: Library,
        initial: Option<PathBuf>,
        capture: Rc<Capture>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            focus: cx.focus_handle(),
            library,
            capture,
            entries: Vec::new(),
            pinned: None,
            current: None,
            editor: None,
            failure: None,
            loading: false,
            generation: 0,
            renaming: None,
        };
        this.refresh();
        let first = match initial {
            Some(path) => Some(this.entry_for(path)),
            None => this
                .library
                .last_opened()
                .and_then(|name| {
                    this.entries
                        .iter()
                        .find(|e| e.kind == EntryKind::Document && e.name == name)
                        .cloned()
                })
                .or_else(|| this.first_document()),
        };
        match first {
            Some(entry) => this.open(entry, window, cx),
            None => {
                this.open_new_document(window, cx);
            }
        }
        this
    }

    // ---- read access (also used by tests) --------------------------------

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn current(&self) -> Option<&Entry> {
        self.current.as_ref()
    }

    pub fn editor(&self) -> Option<&Entity<Editor>> {
        self.editor.as_ref()
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    /// The name being edited, if a rename is in progress.
    pub fn renaming(&self, cx: &App) -> Option<(Entry, String, Option<String>)> {
        self.renaming.as_ref().map(|r| {
            (
                r.entry.clone(),
                r.field.read(cx).text().to_string(),
                r.error.clone(),
            )
        })
    }

    // ---- library -----------------------------------------------------------

    fn refresh(&mut self) {
        match self.library.list() {
            Ok(entries) => self.entries = entries,
            Err(error) => {
                self.failure = Some(format!(
                    "Could not list {}: {error}",
                    self.library.dir().display()
                ))
            }
        }
        if let Some(pinned) = &self.pinned
            && !self.entries.iter().any(|e| e.path == pinned.path)
        {
            self.entries.insert(0, pinned.clone());
        }
    }

    /// The entry for a document directory, pinning it if the library does
    /// not list it.
    fn entry_for(&mut self, path: PathBuf) -> Entry {
        if let Some(entry) = self.entries.iter().find(|e| e.path == path) {
            return entry.clone();
        }
        let entry = Entry {
            kind: EntryKind::Document,
            name: path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            path,
        };
        self.pinned = Some(entry.clone());
        self.refresh();
        entry
    }

    fn is_pinned(&self, entry: &Entry) -> bool {
        self.pinned.as_ref() == Some(entry)
    }

    fn first_document(&self) -> Option<Entry> {
        self.entries
            .iter()
            .find(|e| e.kind == EntryKind::Document)
            .cloned()
    }

    // ---- opening -----------------------------------------------------------

    /// Show an entry, saving and closing the one shown before.
    pub fn open(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.current.as_ref() == Some(&entry) && (self.editor.is_some() || self.loading) {
            return;
        }
        self.close_current(cx);
        self.current = Some(entry.clone());
        self.generation += 1;
        let suffix = match entry.kind {
            EntryKind::Document => "Human Text Editor",
            EntryKind::Imported => "read-only export",
        };
        window.set_window_title(&format!("{} — {suffix}", entry.name));

        match entry.kind {
            EntryKind::Document => {
                match Session::open_with(entry.path.clone(), self.capture.clone()) {
                    Ok(session) => {
                        self.editor = Some(cx.new(|cx| Editor::new(session, window, cx)));
                        if !self.is_pinned(&entry) {
                            self.library.set_last_opened(&entry.name);
                        }
                    }
                    Err(error) => {
                        self.failure = Some(format!("Could not open “{}”: {error}", entry.name))
                    }
                }
            }
            EntryKind::Imported => {
                // Large exports carry media: check them off the main thread.
                self.loading = true;
                let generation = self.generation;
                let path = entry.path.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { export::read(&path) });
                cx.spawn_in(window, async move |this, cx| {
                    let verified = read.await;
                    this.update_in(cx, |this, window, cx| {
                        if this.generation == generation {
                            this.show_export(entry.path, verified, window, cx);
                        }
                    })
                    .ok();
                })
                .detach();
            }
        }
        self.focus_main(window, cx);
        cx.notify();
    }

    fn show_export(
        &mut self,
        path: PathBuf,
        verified: Result<Verified, ReadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loading = false;
        let session = verified.map_err(|e| e.to_string()).and_then(|verified| {
            Session::view(path, verified)
                .map_err(|e| format!("Its media could not be unpacked: {e}"))
        });
        match session {
            Ok(session) => self.editor = Some(cx.new(|cx| Editor::new(session, window, cx))),
            Err(message) => self.failure = Some(message),
        }
        self.focus_main(window, cx);
        cx.notify();
    }

    /// Save and let go of what is shown.
    fn close_current(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.take() {
            editor.update(cx, |editor, _| editor.close());
        }
        self.failure = None;
        self.loading = false;
    }

    fn focus_main(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.editor {
            Some(editor) => window.focus(&editor.focus_handle(cx)),
            None => window.focus(&self.focus),
        }
    }

    fn open_new_document(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entry> {
        match self.library.create_document(UNTITLED) {
            Ok(entry) => {
                self.refresh();
                self.open(entry.clone(), window, cx);
                Some(entry)
            }
            Err(error) => {
                self.failure = Some(format!(
                    "Could not make a document in {}: {error}",
                    self.library.dir().display()
                ));
                cx.notify();
                None
            }
        }
    }

    /// Make a document, open it, and start naming it.
    pub fn new_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.open_new_document(window, cx) {
            self.start_rename(entry, window, cx);
        }
    }

    // ---- renaming ----------------------------------------------------------

    pub fn start_rename(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pinned(&entry) {
            return;
        }
        let field = cx.new(|cx| TextField::new(&entry.name, cx));
        let subscriptions = vec![
            cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
                TextFieldEvent::Confirmed => this.commit_rename(false, window, cx),
                TextFieldEvent::Cancelled => this.cancel_rename(window, cx),
            }),
            // Clicking elsewhere keeps the name, if it is a valid one.
            cx.on_blur(&field.focus_handle(cx), window, |this, window, cx| {
                let still_focused = this
                    .renaming
                    .as_ref()
                    .is_some_and(|r| r.field.focus_handle(cx).is_focused(window));
                if !still_focused {
                    this.commit_rename(true, window, cx);
                }
            }),
        ];
        field.read(cx).focus(window);
        self.renaming = Some(Renaming {
            entry,
            field,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            self.focus_main(window, cx);
            cx.notify();
        }
    }

    /// Apply the name being edited. A bad name keeps the field open with
    /// the reason, unless the field has lost focus: then it is dropped.
    fn commit_rename(&mut self, on_blur: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = &self.renaming else {
            return;
        };
        let entry = renaming.entry.clone();
        let name = renaming.field.read(cx).text().to_string();
        match self.library.plan_rename(&entry, &name) {
            Ok(Some(_)) => {}
            Ok(None) => return self.cancel_rename(window, cx),
            Err(message) => return self.rename_failed(message, on_blur, window, cx),
        }

        // The directory must not move under an open document.
        let was_current = self.current.as_ref() == Some(&entry);
        if was_current {
            self.close_current(cx);
            self.current = None;
        }
        let result = self.library.rename(&entry, &name);
        self.refresh();
        match result {
            Ok(renamed) => {
                self.renaming = None;
                if was_current {
                    self.open(renamed, window, cx);
                } else {
                    self.focus_main(window, cx);
                }
            }
            Err(message) => {
                if was_current {
                    self.open(entry, window, cx);
                }
                self.rename_failed(message, on_blur, window, cx);
            }
        }
        cx.notify();
    }

    fn rename_failed(
        &mut self,
        message: String,
        on_blur: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if on_blur {
            self.renaming = None;
        } else if let Some(renaming) = &mut self.renaming {
            renaming.error = Some(message);
            renaming.field.read(cx).focus(window);
        }
        cx.notify();
    }

    // ---- removing ----------------------------------------------------------

    /// Ask, then move an entry to the Trash.
    pub fn confirm_trash(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pinned(&entry) {
            return;
        }
        let detail = match entry.kind {
            EntryKind::Document => {
                "Its text, its key-press records and any recorded audio and video go with it."
            }
            EntryKind::Imported => "The file it was imported from is not affected.",
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Move “{}” to the Trash?", entry.name),
            Some(detail),
            &["Move to Trash", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() == Some(0) {
                this.update_in(cx, |this, window, cx| this.trash(entry, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn trash(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        let was_current = self.current.as_ref() == Some(&entry);
        if was_current {
            self.close_current(cx);
            self.current = None;
        }
        if self.renaming.as_ref().is_some_and(|r| r.entry == entry) {
            self.renaming = None;
        }
        let result = self.library.remove(&entry);
        self.refresh();
        match result {
            Ok(()) if was_current => match self.first_document() {
                Some(next) => self.open(next, window, cx),
                None => {
                    self.open_new_document(window, cx);
                }
            },
            Ok(()) => {}
            Err(error) => {
                if was_current {
                    self.open(entry.clone(), window, cx);
                }
                report(
                    &format!("Could not move “{}” to the Trash", entry.name),
                    &error.to_string(),
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    // ---- importing ---------------------------------------------------------

    fn import_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open Export".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                for path in paths {
                    this.update_in(cx, |this, window, cx| this.import(path, window, cx))
                        .ok();
                }
            }
        })
        .detach();
    }

    /// Check an export's signature; if it holds, keep a copy of exactly
    /// those bytes in the library and open it. A file that fails the check
    /// is not imported.
    pub fn import(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let read_path = path.clone();
        let read = cx.background_executor().spawn(async move {
            let bytes =
                std::fs::read(&read_path).map_err(|e| ReadError::Unreadable(e.to_string()))?;
            let verified = export::from_bytes(&bytes)?;
            Ok::<_, ReadError>((bytes, verified))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                this.finish_import(&path, result, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_import(
        &mut self,
        source: &Path,
        result: Result<(Vec<u8>, Verified), ReadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let headline = format!("Could not open {}", source.display());
        let (bytes, verified) = match result {
            Ok(read) => read,
            Err(error) => return report(&headline, &error.to_string(), window, cx),
        };
        let entry = match self.library.import_bytes(source, &bytes) {
            Ok(entry) => entry,
            Err(error) => return report(&headline, &error.to_string(), window, cx),
        };
        self.refresh();
        if self.current.as_ref() == Some(&entry) && self.editor.is_some() {
            return;
        }
        // Already checked: show it without reading it again.
        self.close_current(cx);
        self.current = Some(entry.clone());
        self.generation += 1;
        window.set_window_title(&format!("{} — read-only export", entry.name));
        self.show_export(entry.path, Ok(verified), window, cx);
    }

    // ---- rendering ---------------------------------------------------------

    fn render_sidebar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let hover = theme.hover;
        let add_button = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .text_size(px(15.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child("+")
        };
        let header = |title: &'static str, button: Stateful<Div>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .h(px(28.))
                .px(px(10.))
                .mt(px(10.))
                .text_size(px(11.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.muted)
                .child(div().flex_1().child(title))
                .child(button)
        };
        let new_button = add_button("new-document").on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| this.new_document(window, cx)),
        );
        let import_button = add_button("import-export").on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| this.import_dialog(window, cx)),
        );

        let mut documents = Vec::new();
        let mut imported = Vec::new();
        for (ix, entry) in self.entries.clone().into_iter().enumerate() {
            let row = self.render_entry(ix, entry.clone(), theme, cx);
            match entry.kind {
                EntryKind::Document => documents.push(row),
                EntryKind::Imported => imported.push(row),
            }
        }
        let no_imports = imported.is_empty();

        div()
            .id("sidebar")
            .w(SIDEBAR_WIDTH)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .pb(px(12.))
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .text_size(px(13.))
            .child(header("Documents", new_button))
            .child(
                div()
                    .px(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .children(documents),
            )
            .child(header("Imported", import_button))
            .child(
                div()
                    .px(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .children(imported)
                    .when(no_imports, |d| {
                        d.child(
                            div()
                                .px(px(6.))
                                .py(px(4.))
                                .text_size(px(12.))
                                .text_color(theme.faint)
                                .child("Exports you open are kept here, read-only."),
                        )
                    }),
            )
    }

    fn render_entry(
        &mut self,
        ix: usize,
        entry: Entry,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(renaming) = self.renaming.as_ref().filter(|r| r.entry == entry) {
            return div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .py(px(2.))
                .child(renaming.field.clone())
                .children(renaming.error.clone().map(|error| {
                    div()
                        .id("rename-error")
                        .debug_selector(|| "rename-error".into())
                        .px(px(2.))
                        .text_size(px(11.))
                        .text_color(theme.bad)
                        .child(error)
                }))
                .into_any_element();
        }

        let selected = self.current.as_ref() == Some(&entry);
        let editable = !self.is_pinned(&entry);
        let (hover, active) = (theme.hover, theme.active);
        let selector = format!("entry-{}", entry.name);
        let open_entry = entry.clone();
        let rename_entry = entry.clone();
        let trash_entry = entry.clone();

        let icon_button = |id: SharedString, label: &'static str, theme: &Theme| -> Stateful<Div> {
            let (hover, text) = (theme.raised, theme.text);
            let selector = id.to_string();
            div()
                .id(id)
                .debug_selector(move || selector.clone())
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .text_size(px(12.))
                .text_color(theme.muted)
                .invisible()
                .group_hover("entry-row", |s| s.visible())
                .hover(move |s| s.bg(hover).text_color(text))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };

        div()
            .id(("entry", ix))
            .debug_selector(move || selector.clone())
            .group("entry-row")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .h(px(28.))
            .pl(px(8.))
            .pr(px(4.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(selected, |d| d.bg(active))
            .when(!selected, |d| d.hover(move |s| s.bg(hover)))
            .text_color(if selected { theme.text } else { theme.muted })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() >= 2 && editable {
                    this.start_rename(open_entry.clone(), window, cx);
                } else {
                    this.open(open_entry.clone(), window, cx);
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(entry.name.clone()),
            )
            .when(editable, |row| {
                row.child(
                    icon_button(format!("rename-{}", entry.name).into(), "✎", theme).on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.start_rename(rename_entry.clone(), window, cx);
                        }),
                    ),
                )
                .child(
                    icon_button(format!("trash-{}", entry.name).into(), "✕", theme).on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.confirm_trash(trash_entry.clone(), window, cx);
                        }),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_main(&self, theme: &Theme) -> AnyElement {
        if let Some(editor) = &self.editor {
            return editor.clone().into_any_element();
        }
        let message = if let Some(failure) = &self.failure {
            failure.clone()
        } else if self.loading {
            "Checking the signature…".into()
        } else {
            String::new()
        };
        div()
            .id("main-message")
            .debug_selector(|| "main-message".into())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(40.))
            .bg(theme.bg)
            .text_color(if self.failure.is_some() {
                theme.bad
            } else {
                theme.muted
            })
            .child(message)
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let sidebar = self.render_sidebar(&theme, cx);
        div()
            .id("workspace")
            .key_context("Workspace")
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &NewDocument, window, cx| this.new_document(window, cx)),
            )
            .on_action(cx.listener(|this, _: &RenameDocument, window, cx| {
                if let Some(entry) = this.current.clone() {
                    this.start_rename(entry, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TrashDocument, window, cx| {
                if let Some(entry) = this.current.clone() {
                    this.confirm_trash(entry, window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &OpenExport, window, cx| this.import_dialog(window, cx)),
            )
            .size_full()
            .flex()
            .flex_row()
            .bg(theme.bg)
            .text_color(theme.text)
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_main(&theme)),
            )
    }
}

fn report(headline: &str, message: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    // The answer is not needed: there is only one button.
    drop(window.prompt(PromptLevel::Critical, headline, Some(message), &["OK"], cx));
}
