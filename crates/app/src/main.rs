use gpui::{
    App, Application, Bounds, Entity, KeyBinding, Menu, MenuItem, PathPromptOptions, PromptLevel,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, prelude::*, px, size,
};
use hte_sysevents::Capture;
use human_text_editor::editor::{self, Editor, Session};
use human_text_editor::export;
use human_text_editor::library::Library;
use human_text_editor::store::Store;
use human_text_editor::workspace::{self, OpenExport, Workspace};
use std::path::PathBuf;
use std::rc::Rc;

actions!(app, [Quit]);

fn main() {
    // Optional argument: a document directory to open (the sidebar then
    // lists the documents next to it), or an export file to view on its own
    // (read-only, with nothing captured or saved).
    let arg = std::env::args_os().nth(1).map(PathBuf::from);
    // Document directories never end in .json; a missing export file must
    // not be mistaken for a new, empty document.
    let export_file = arg
        .as_ref()
        .filter(|path| path.is_file() || path.extension().is_some_and(|e| e == "json"))
        .cloned();
    let (library_dir, initial) = match arg {
        Some(dir) if export_file.is_none() => {
            let dir = std::path::absolute(&dir).unwrap_or(dir);
            let parent = dir.parent().map_or_else(|| dir.clone(), PathBuf::from);
            (parent, Some(dir))
        }
        _ => (Store::app_dir(), None),
    };

    Application::new().run(move |cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_dock_icon();
        editor::bind_keys(cx);
        workspace::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // The main window imports exports into its sidebar; this is for
        // when only a viewer window is open.
        cx.on_action(|_: &OpenExport, cx| prompt_open_export(cx));
        cx.set_menus(vec![
            Menu {
                name: "Human Text Editor".into(),
                items: vec![MenuItem::action("Quit Human Text Editor", Quit)],
            },
            Menu {
                name: "File".into(),
                items: vec![
                    MenuItem::action("New Document", workspace::NewDocument),
                    MenuItem::action("Open Export…", OpenExport),
                    MenuItem::separator(),
                    MenuItem::action("Rename…", workspace::RenameDocument),
                    MenuItem::action("Move to Trash…", workspace::TrashDocument),
                    MenuItem::separator(),
                    MenuItem::action("Export…", editor::ExportDocument),
                    MenuItem::action("Export Without Media…", editor::ExportWithoutMedia),
                ],
            },
            Menu {
                name: "Edit".into(),
                items: vec![
                    MenuItem::action("Undo", editor::Undo),
                    MenuItem::action("Redo", editor::Redo),
                    MenuItem::separator(),
                    MenuItem::action("Cut", editor::Cut),
                    MenuItem::action("Copy", editor::Copy),
                    MenuItem::action("Paste", editor::Paste),
                    MenuItem::action("Select All", editor::SelectAll),
                ],
            },
            Menu {
                name: "Format".into(),
                items: vec![
                    MenuItem::action("Bold", editor::ToggleBold),
                    MenuItem::action("Italic", editor::ToggleItalic),
                    MenuItem::action("Underline", editor::ToggleUnderline),
                    MenuItem::action("Strikethrough", editor::ToggleStrike),
                ],
            },
            Menu {
                name: "View".into(),
                items: vec![
                    MenuItem::action("Keystroke Metadata", editor::ToggleInspector),
                    MenuItem::action("Show Provenance", editor::ToggleProvenance),
                ],
            },
        ]);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        if let Some(file) = export_file.clone() {
            // Viewing only: no document directory, no system capture.
            open_export(file, cx);
            return;
        }

        // Started once for every document, once the application object
        // exists, on the main thread.
        let capture = Rc::new(Capture::start());
        let library = Library::new(library_dir.clone());
        if !open_window("Human Text Editor".into(), cx, move |window, cx| {
            cx.new(|cx| Workspace::new(library, initial, capture, window, cx))
        }) {
            cx.quit();
            return;
        }
        // Development aid: `HTE_NO_ACTIVATE=1` opens the window without
        // taking keyboard focus from whatever is in front.
        if std::env::var_os("HTE_NO_ACTIVATE").is_none() {
            cx.activate(true);
        }
    });
}

fn open_window<V: Render>(
    title: String,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> bool {
    let bounds = Bounds::centered(None, size(px(1180.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..TitlebarOptions::default()
        }),
        // Linux: what the desktop matches to human-text-editor.desktop, and
        // so to its name and icon in the taskbar.
        app_id: Some("human-text-editor".into()),
        ..WindowOptions::default()
    };
    match cx.open_window(options, build) {
        Ok(_) => true,
        Err(error) => {
            eprintln!("Could not open a window: {error}");
            false
        }
    }
}

fn prompt_open_export(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Open Export".into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = paths.await
            && let Some(path) = paths.into_iter().next()
        {
            cx.update(|cx| open_export(path, cx)).ok();
        }
    })
    .detach();
}

/// Read and verify an export off the main thread, then open it read-only.
/// A file whose signature does not check out is not opened.
fn open_export(path: PathBuf, cx: &mut App) {
    let read_path = path.clone();
    let verified = cx
        .background_executor()
        .spawn(async move { export::read(&read_path) });
    cx.spawn(async move |cx| {
        let verified = verified.await;
        cx.update(|cx| {
            let session = verified.map_err(|e| e.to_string()).and_then(|verified| {
                Session::view(path.clone(), verified)
                    .map_err(|e| format!("Its media could not be unpacked: {e}"))
            });
            let opened = match session {
                Ok(session) => {
                    let title = session
                        .viewing
                        .as_ref()
                        .map_or_else(String::new, |v| v.title.clone());
                    open_window(format!("{title} — read-only export"), cx, |window, cx| {
                        cx.new(|cx| Editor::new(session, window, cx))
                    })
                }
                Err(message) => {
                    report_error(&path, &message, cx);
                    false
                }
            };
            if opened {
                cx.activate(true);
            } else if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .ok();
    })
    .detach();
}

fn report_error(path: &std::path::Path, message: &str, cx: &mut App) {
    let headline = format!("Could not open {}", path.display());
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        eprintln!("{headline}: {message}");
        return;
    };
    window
        .update(cx, |_, window, cx| {
            // The answer is not needed: there is only one button.
            drop(window.prompt(PromptLevel::Critical, &headline, Some(message), &["OK"], cx));
        })
        .ok();
}

/// Run from an app bundle, the Dock shows the bundle's icon. Run as a bare
/// binary (`cargo run`), it would show a generic one: give it ours.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    static ICON_PNG: &[u8] = include_bytes!("../../../resources/icon.png");
    let bundled = std::env::current_exe()
        .is_ok_and(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"));
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    if bundled {
        return;
    }
    let data = NSData::with_bytes(ICON_PNG);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(main_thread);
        // SAFETY: on the main thread, with an image that stays retained by
        // the application once set.
        unsafe { app.setApplicationIconImage(Some(&image)) };
    }
}
