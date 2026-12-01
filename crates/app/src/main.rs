use gpui::{
    App, Application, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, actions, prelude::*, px, size,
};
use human_text_editor::editor::{self, Editor, Session};
use human_text_editor::store::Store;
use std::path::PathBuf;

actions!(app, [Quit]);

fn main() {
    // Optional argument: the document directory to open.
    let dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(Store::default_dir);

    Application::new().run(move |cx: &mut App| {
        editor::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![
            Menu {
                name: "Human Text Editor".into(),
                items: vec![MenuItem::action("Quit Human Text Editor", Quit)],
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

        // Starts system-event capture, so it must happen once the
        // application object exists, on the main thread.
        let session = match Session::open(dir.clone()) {
            Ok(session) => session,
            Err(error) => {
                eprintln!("Could not open {}: {error}", dir.display());
                cx.quit();
                return;
            }
        };

        let bounds = Bounds::centered(None, size(px(1180.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Human Text Editor".into()),
                ..TitlebarOptions::default()
            }),
            ..WindowOptions::default()
        };
        if let Err(error) = cx.open_window(options, |window, cx| {
            cx.new(|cx| Editor::new(session, window, cx))
        }) {
            eprintln!("Could not open a window: {error}");
            cx.quit();
            return;
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        // Development aid: `HTE_NO_ACTIVATE=1` opens the window without
        // taking keyboard focus from whatever is in front.
        if std::env::var_os("HTE_NO_ACTIVATE").is_none() {
            cx.activate(true);
        }
    });
}
