//! The editor: document state, selection, editing commands, and the plumbing
//! that ties every input to a provenance record.
//!
//! Submodules add the system text-input protocol ([`input`]), rendering
//! ([`view`]) and the metadata side panel ([`inspector`]).
//!
//! An editor opened on an export ([`Session::view`]) is read-only: every
//! command that would change the document, the ledger or the disk is
//! refused, and nothing is captured.

mod input;
mod inspector;
mod view;

use crate::doc::{Block, BlockId, Doc, Pos, RecordId, Style};
use crate::export::{self, ExtractedMedia, Verified};
use crate::provenance::{GpuiKey, InputKind, Ledger, Trust};
use crate::store::{Loaded, Store};
use gpui::{
    App, Bounds, ClipboardItem, Context, DragMoveEvent, FocusHandle, Focusable, KeyBinding,
    KeystrokeEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollHandle, SharedString, Subscription, Task, TextLayout, Window, actions, point, px,
};
use hte_media::{CaptureState, MediaKind, MediaStatus, Playback, Recorder, Segment};
use hte_sysevents::correlate::Layers;
use hte_sysevents::{Access, Capture, CaptureStatus, KeyPhase, LayerState, Seq, clock};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

actions!(
    editor,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        Newline,
        SoftBreak,
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        MoveWordLeft,
        MoveWordRight,
        MoveLineStart,
        MoveLineEnd,
        MoveDocStart,
        MoveDocEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectLineStart,
        SelectLineEnd,
        SelectDocStart,
        SelectDocEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        ToggleBold,
        ToggleItalic,
        ToggleUnderline,
        ToggleStrike,
        ToggleInspector,
        ToggleProvenance,
        Cancel,
        /// Save a signed export, media included.
        ExportDocument,
        /// Save a signed export of the text and its records only.
        ExportWithoutMedia,
    ]
);

pub const KEY_CONTEXT: &str = "Editor";

/// Register the editor's key bindings. Call once at startup.
pub fn bind_keys(cx: &mut App) {
    let c = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("alt-delete", DeleteWordRight, c),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("shift-enter", SoftBreak, c),
        KeyBinding::new("left", MoveLeft, c),
        KeyBinding::new("right", MoveRight, c),
        KeyBinding::new("up", MoveUp, c),
        KeyBinding::new("down", MoveDown, c),
        KeyBinding::new("alt-left", MoveWordLeft, c),
        KeyBinding::new("alt-right", MoveWordRight, c),
        KeyBinding::new("cmd-left", MoveLineStart, c),
        KeyBinding::new("cmd-right", MoveLineEnd, c),
        KeyBinding::new("home", MoveLineStart, c),
        KeyBinding::new("end", MoveLineEnd, c),
        KeyBinding::new("cmd-up", MoveDocStart, c),
        KeyBinding::new("cmd-down", MoveDocEnd, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("cmd-shift-left", SelectLineStart, c),
        KeyBinding::new("cmd-shift-right", SelectLineEnd, c),
        KeyBinding::new("shift-home", SelectLineStart, c),
        KeyBinding::new("shift-end", SelectLineEnd, c),
        KeyBinding::new("cmd-shift-up", SelectDocStart, c),
        KeyBinding::new("cmd-shift-down", SelectDocEnd, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("cmd-b", ToggleBold, c),
        KeyBinding::new("cmd-i", ToggleItalic, c),
        KeyBinding::new("cmd-u", ToggleUnderline, c),
        KeyBinding::new("cmd-shift-x", ToggleStrike, c),
        KeyBinding::new("cmd-shift-i", ToggleInspector, c),
        KeyBinding::new("cmd-shift-p", ToggleProvenance, c),
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("cmd-shift-e", ExportDocument, c),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    /// Where the selection started; stays put while it is extended.
    pub anchor: Pos,
    /// The end that moves: where the caret is.
    pub head: Pos,
}

impl Selection {
    pub fn caret(pos: Pos) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// `(start, end)` in document order.
    pub fn range(&self) -> (Pos, Pos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
}

/// Where a block's text ended up on screen in the last painted frame.
struct BlockLayout {
    text: TextLayout,
    /// Bounds of the block's text column.
    row: Bounds<Pixels>,
}

type Layouts = Rc<RefCell<HashMap<BlockId, BlockLayout>>>;

/// A caret position in one block, in the terms its laid-out text needs.
#[derive(Clone, Copy)]
struct CaretAt {
    byte: usize,
    /// The character after the caret is a line break typed with Shift-Enter.
    before_break: bool,
}

impl CaretAt {
    fn new(block: &Block, offset: usize) -> Self {
        Self {
            byte: block.byte_of(offset),
            before_break: block.cells.get(offset).is_some_and(|cell| cell.ch == '\n'),
        }
    }

    /// Window position of the top of the caret.
    ///
    /// Where a paragraph wraps, one offset is both the end of the upper row
    /// and the start of the lower one. The layout reports the upper; the
    /// caret belongs on the lower, where the next typed character will go.
    /// Otherwise the first column of a wrapped row could not be reached, and
    /// Up and Down would stall there.
    fn top(self, text: &TextLayout) -> Option<Point<Pixels>> {
        let at = text.position_for_index(self.byte)?;
        if !self.before_break
            && let Some(next) = text.position_for_index(self.byte + 1)
            && next.y > at.y
        {
            return Some(point(text.bounds().left(), next.y));
        }
        Some(at)
    }
}

#[derive(Clone)]
struct Snapshot {
    doc: Doc,
    sel: Selection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Deleting,
    Other,
}

/// The key press currently being handled and the record made for it.
struct ActiveKey {
    app_seq: Seq,
    record: RecordId,
}

/// The payload of a block being dragged by its handle; also renders the
/// drag preview.
#[derive(Clone)]
pub struct DraggedBlock {
    id: BlockId,
    preview: SharedString,
    theme: crate::theme::Theme,
}

struct VideoPlayback {
    segment: u64,
    from_ms: u32,
    to_ms: u32,
    started: Instant,
}

/// An export ready to be written off the main thread.
struct ExportJob {
    payload: export::Payload,
    segments: Vec<Segment>,
    media_root: PathBuf,
}

impl ExportJob {
    fn write(
        mut self,
        path: &std::path::Path,
        key_path: &std::path::Path,
    ) -> std::io::Result<String> {
        let mut skipped = Vec::new();
        if self.payload.media_included {
            let collected = export::collect_media(&self.media_root, &self.segments);
            self.payload.segments = collected.segments;
            self.payload.media = collected.files;
            skipped = collected.skipped;
        }
        let identity = export::Identity::load_or_create(key_path)?;
        export::write(path, &self.payload, &identity)?;
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let media = if !self.payload.media_included {
            " · without media".to_string()
        } else if skipped.is_empty() {
            String::new()
        } else {
            format!(
                " · {} media segment(s) missing on disk, left out",
                skipped.len()
            )
        };
        Ok(format!(
            "Exported {name}{media} · signed by {}",
            identity.fingerprint()
        ))
    }
}

/// Where the export dialog starts: Documents if there is one.
/// The order segments are listed in an export: by kind, then by id.
fn media_order(kind: MediaKind) -> u8 {
    match kind {
        MediaKind::Audio => 0,
        MediaKind::Video => 1,
        MediaKind::Motion => 2,
    }
}

fn export_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let documents = home.join("Documents");
    if documents.is_dir() { documents } else { home }
}

/// Everything the editor needs from the outside world.
pub struct Session {
    pub store: Option<Store>,
    pub loaded: Loaded,
    /// Shared by every document opened in the app: capture is started once.
    pub capture: Rc<Capture>,
    pub recorder: Recorder,
    /// Directory the recorder writes under (segment paths are relative to it).
    pub media_root: PathBuf,
    /// Set when this is a read-only view of an export.
    pub viewing: Option<Viewing>,
}

/// What a read-only view of an export shows about where it came from.
pub struct Viewing {
    pub title: String,
    /// Of the key that signed the export (checked, not taken from the file).
    pub fingerprint: String,
    pub exported_unix_ms: u64,
    pub media_included: bool,
    /// What recorded it, when the export says.
    pub recorded_on: Option<export::Source>,
    /// The export file.
    pub source: PathBuf,
    /// The embedded media, unpacked for the inspector; removed on close.
    _media: Option<ExtractedMedia>,
}

impl Session {
    /// Open (or create) the document directory and start system capture.
    /// Main thread only.
    pub fn open(dir: PathBuf) -> std::io::Result<Self> {
        Self::open_with(dir, Rc::new(Capture::start()))
    }

    /// Open (or create) the document directory, using capture that is
    /// already running.
    pub fn open_with(dir: PathBuf, capture: Rc<Capture>) -> std::io::Result<Self> {
        let (store, loaded) = Store::open(dir)?;
        let media_root = store.media_dir();
        let next = |kind: MediaKind| {
            loaded
                .segments
                .iter()
                .filter(|s| s.kind == kind)
                .map(|s| s.id)
                .max()
                .unwrap_or(0)
                + 1
        };
        let config = hte_media::Config {
            first_audio_segment: next(MediaKind::Audio),
            first_video_segment: next(MediaKind::Video),
            ..hte_media::Config::default()
        };
        let recorder = Recorder::new(media_root.clone(), config);
        Ok(Self {
            store: Some(store),
            loaded,
            capture,
            recorder,
            media_root,
            viewing: None,
        })
    }

    /// A read-only view of an export whose signature has been checked. No
    /// document directory, no capture; embedded media is unpacked to a
    /// temporary directory for as long as the view is open.
    pub fn view(source: PathBuf, verified: Verified) -> std::io::Result<Self> {
        let Verified {
            payload,
            fingerprint,
        } = verified;
        let media = if payload.media.is_empty() {
            None
        } else {
            Some(ExtractedMedia::new(&payload)?)
        };
        let media_root = media.as_ref().map_or_else(
            || std::env::temp_dir().join("hte-view-no-media"),
            |m| m.dir().to_path_buf(),
        );
        Ok(Self {
            store: None,
            loaded: Loaded {
                doc: payload.doc,
                records: payload.records,
                segments: payload.segments,
                warnings: Vec::new(),
            },
            capture: Rc::new(Capture::disabled()),
            recorder: Recorder::new(media_root.clone(), hte_media::Config::default()),
            media_root,
            viewing: Some(Viewing {
                title: payload.title,
                fingerprint,
                exported_unix_ms: payload.exported_unix_ms,
                media_included: payload.media_included,
                recorded_on: payload.source,
                source,
                _media: media,
            }),
        })
    }

    /// Nothing on disk, no system capture. For tests.
    pub fn in_memory() -> Self {
        let media_root = std::env::temp_dir().join("hte-in-memory-session");
        Self {
            store: None,
            loaded: Loaded::default(),
            capture: Rc::new(Capture::disabled()),
            recorder: Recorder::new(media_root.clone(), hte_media::Config::default()),
            media_root,
            viewing: None,
        }
    }
}

const SAVE_DELAY: Duration = Duration::from_millis(800);
const STATUS_POLL: Duration = Duration::from_millis(1000);
const UNDO_COALESCE: Duration = Duration::from_millis(900);
const UNDO_LIMIT: usize = 300;
const BLINK_MS: u128 = 530;

pub struct Editor {
    focus: FocusHandle,
    doc: Doc,
    sel: Selection,
    /// Column the caret tries to keep while moving up and down.
    goal_x: Option<Pixels>,
    /// Text being composed by an input method: (block index, cell range).
    marked: Option<(usize, Range<usize>)>,
    /// Formatting toggled with no selection, applied to the next typed text.
    pending_style: Option<Style>,
    layouts: Layouts,
    scroll: ScrollHandle,
    selecting: bool,
    /// The character under the last click, if the click landed on one.
    clicked: Option<Pos>,
    reveal_caret: bool,
    last_activity: Instant,
    caret_on: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: Option<(EditKind, Instant)>,
    /// While a block is dragged: the index it would be inserted before.
    drop_before: Option<usize>,

    capture: Rc<Capture>,
    capture_status: CaptureStatus,
    ledger: Ledger,
    active_key: Option<ActiveKey>,
    recorder: Recorder,
    media_status: MediaStatus,
    media_root: PathBuf,
    segments: HashMap<(MediaKind, u64), Segment>,
    status_checked: Instant,
    /// The user asked for hardware verification and the system could not
    /// simply be asked for it: show what they have to do instead.
    show_access_help: bool,

    store: Option<Store>,
    dirty_since: Option<Instant>,
    warnings: Vec<String>,
    /// Set when this editor is a read-only view of an export.
    viewing: Option<Viewing>,
    /// Outcome of the last export, shown in the status bar.
    notice: Option<String>,
    exporting: bool,
    /// Set by [`Editor::close`]: the document is saved and closed, and this
    /// editor records and writes nothing more.
    closed: bool,

    inspector_open: bool,
    inspect_index: usize,
    inspect_key: (Selection, Option<Pos>),
    show_trust: bool,
    trust_counts: Option<Vec<(Trust, usize)>>,
    playback: Option<Playback>,
    video_playback: Option<VideoPlayback>,
    /// Frame chosen by stepping through a video segment: (segment, frame index).
    video_frame: Option<(u64, usize)>,
    frame_cache: Option<inspector::FrameCache>,
    motion_cache: Option<inspector::MotionCache>,

    _subscriptions: Vec<Subscription>,
    _tick: Task<()>,
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Editor {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Session {
            store,
            loaded,
            capture,
            recorder,
            media_root,
            viewing,
        } = session;
        let Loaded {
            doc,
            records,
            segments,
            warnings,
        } = loaded;

        let focus = cx.focus_handle();
        window.focus(&focus);

        // Never hand out a record id the document already refers to.
        let max_origin = doc
            .blocks
            .iter()
            .flat_map(|b| b.cells.iter().map(|c| c.origin).chain([b.origin]))
            .max()
            .unwrap_or(0);
        let mut ledger = Ledger::new(records, max_origin.saturating_add(1));
        // The hardware layers see every key on the machine; only keep what
        // they report while this window is the one being typed into.
        capture.set_listening(window.is_window_active());
        let capture_status = capture.status();
        ledger.note_layers(
            Self::observed_layers(&capture, &capture_status),
            clock::uptime_ns(),
        );

        let this = cx.weak_entity();
        let subscriptions = vec![
            // Layer 3: every keystroke the toolkit dispatches, before bindings run.
            cx.intercept_keystrokes(move |event, window, cx| {
                this.update(cx, |this, cx| this.on_keystroke(event, window, cx))
                    .ok();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.capture.set_listening(window.is_window_active());
                // A permission granted in System Settings (macOS), or a
                // keyboard that has become readable (Linux), is picked up here.
                this.capture.ensure_started();
                this.refresh_status();
                cx.notify();
            }),
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            cx.on_app_quit(|this, _| {
                this.flush_to_disk();
                async {}
            }),
        ];

        let tick = cx.spawn(async move |this, cx| {
            loop {
                let Ok(delay) = this.update(cx, |this, cx| this.tick(cx)) else {
                    break;
                };
                cx.background_executor().timer(delay).await;
            }
        });

        let end = doc.end();
        Self {
            focus,
            doc,
            sel: Selection::caret(end),
            goal_x: None,
            marked: None,
            pending_style: None,
            layouts: Layouts::default(),
            scroll: ScrollHandle::new(),
            selecting: false,
            clicked: None,
            reveal_caret: true,
            last_activity: Instant::now(),
            caret_on: true,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            drop_before: None,
            capture,
            capture_status,
            ledger,
            active_key: None,
            media_status: recorder.status(),
            recorder,
            media_root,
            segments: segments.into_iter().map(|s| ((s.kind, s.id), s)).collect(),
            status_checked: Instant::now(),
            show_access_help: false,
            store,
            dirty_since: None,
            warnings,
            viewing,
            notice: None,
            exporting: false,
            closed: false,
            inspector_open: false,
            inspect_index: 0,
            inspect_key: (Selection::caret(end), None),
            show_trust: false,
            trust_counts: None,
            playback: None,
            video_playback: None,
            video_frame: None,
            frame_cache: None,
            motion_cache: None,
            _subscriptions: subscriptions,
            _tick: tick,
        }
    }

    // ---- read access (also used by tests) --------------------------------

    pub fn doc(&self) -> &Doc {
        &self.doc
    }

    pub fn selection(&self) -> Selection {
        self.sel
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    pub fn capture(&self) -> &Capture {
        &self.capture
    }

    pub fn text(&self) -> String {
        self.doc.text(self.doc.start(), self.doc.end())
    }

    pub fn inspector_is_open(&self) -> bool {
        self.inspector_open
    }

    /// True for a view of an export: nothing can change the document.
    pub fn is_read_only(&self) -> bool {
        self.viewing.is_some()
    }

    pub fn viewing(&self) -> Option<&Viewing> {
        self.viewing.as_ref()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The provenance judgement for the character at `pos`.
    pub fn trust_at(&self, pos: Pos) -> Option<Trust> {
        let cell = self.doc.blocks.get(pos.block)?.cells.get(pos.offset)?;
        Some(self.ledger.trust(cell.origin))
    }

    /// The input record behind the character at `pos`.
    pub fn record_at(&self, pos: Pos) -> Option<&crate::provenance::Record> {
        let cell = self.doc.blocks.get(pos.block)?.cells.get(pos.offset)?;
        self.ledger.get(cell.origin)
    }

    pub fn set_selection(&mut self, anchor: Pos, head: Pos, cx: &mut Context<Self>) {
        self.sel = Selection {
            anchor: self.doc.clamp(anchor),
            head: self.doc.clamp(head),
        };
        self.after_move(cx);
    }

    // ---- provenance plumbing ---------------------------------------------

    /// Layer 3 hook: the toolkit is about to dispatch a keystroke.
    fn on_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A read-only view records nothing, nor does a closed document.
        if self.is_read_only() || self.closed {
            return;
        }
        // Where the capture cannot watch key events reach the application
        // itself (Linux), this keystroke is also its layer 2. It stays "the
        // key being dispatched" while the toolkit hands it to bindings and
        // then inserts its text, all before this event-loop callback
        // returns; a task queued now cannot run until it has.
        let keystroke = &event.keystroke;
        if self
            .capture
            .toolkit_key_down(&keystroke.key, keystroke.key_char.as_deref())
        {
            cx.spawn(async move |this, cx| {
                this.update(cx, |this, _| this.capture.toolkit_dispatch_finished())
                    .ok();
            })
            .detach();
        }
        if !self.focus.is_focused(window) {
            return;
        }
        // Make sure the key press has a record even if the editor ends up
        // doing nothing with it, and note what the toolkit made of it.
        if let Some(id) = self.key_record()
            && let Some(record) = self.ledger.get_mut(id)
            && record.gpui.is_none()
        {
            record.gpui = Some(GpuiKey {
                keystroke: event.keystroke.unparse(),
                key_char: event.keystroke.key_char.clone(),
                uptime_ns: clock::uptime_ns(),
            });
        }
    }

    /// The record for the key press being dispatched right now, created on
    /// first use. `None` when no key press is being dispatched.
    fn key_record(&mut self) -> Option<RecordId> {
        if self.is_read_only() || self.closed {
            return None;
        }
        let event = self
            .capture
            .current_key_event()
            .filter(|e| e.phase == KeyPhase::Down)?;
        if let Some(active) = &self.active_key
            && active.app_seq == event.seq
        {
            return Some(active.record);
        }
        let app_seq = event.seq;
        // The same key press that anchors the event chain also anchors the
        // audio/video evidence.
        let media = self.recorder.keystroke(event.match_ns());
        let id = self
            .ledger
            .push_key(event, InputKind::Key, "key", clock::uptime_ns(), media);
        self.active_key = Some(ActiveKey {
            app_seq,
            record: id,
        });
        Some(id)
    }

    /// The record an input should be attributed to: the key press being
    /// dispatched if there is one, otherwise a new key-less record.
    fn input_record(&mut self, kind: InputKind, action: &str) -> RecordId {
        if let Some(id) = self.key_record() {
            if let Some(record) = self.ledger.get_mut(id) {
                // The moment the editor acts on the key press.
                record.handled_uptime_ns = clock::uptime_ns();
                if kind == InputKind::Paste {
                    record.kind = InputKind::Paste;
                }
                if record.action == "key" {
                    record.action = action.to_string();
                }
            }
            return id;
        }
        let kind = if kind == InputKind::Key {
            InputKind::NoKeyEvent
        } else {
            kind
        };
        self.ledger.push_keyless(kind, action, clock::uptime_ns())
    }

    /// Name what the current key press did, when it inserted no text.
    fn note_action(&mut self, action: &str) {
        if let Some(id) = self.key_record()
            && let Some(record) = self.ledger.get_mut(id)
            && record.action == "key"
        {
            record.action = action.to_string();
            record.handled_uptime_ns = clock::uptime_ns();
        }
    }

    fn append_record_text(&mut self, id: RecordId, text: &str, replace: bool) {
        // Bound what one record can hold; a huge paste is still identified.
        const MAX_RECORD_TEXT: usize = 20_000;
        if let Some(record) = self.ledger.get_mut(id) {
            if replace {
                record.text.clear();
            }
            let room = MAX_RECORD_TEXT.saturating_sub(record.text.chars().count());
            record.text.extend(text.chars().take(room));
        }
        self.ledger.touch(id);
    }

    /// The hardware layers that are both running and being listened to.
    fn observed_layers(capture: &Capture, status: &CaptureStatus) -> Layers {
        if capture.is_listening() {
            Layers::from(status)
        } else {
            Layers::default()
        }
    }

    /// Re-read capture status and run housekeeping now, rather than on the
    /// next timer tick.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        if self.refresh_status() {
            cx.notify();
        }
        self.tick(cx);
    }

    fn refresh_status(&mut self) -> bool {
        self.status_checked = Instant::now();
        let capture_status = self.capture.status();
        let media_status = self.recorder.status();
        self.ledger.note_layers(
            Self::observed_layers(&self.capture, &capture_status),
            clock::uptime_ns(),
        );
        let changed = capture_status != self.capture_status || media_status != self.media_status;
        self.capture_status = capture_status;
        self.media_status = media_status;
        changed
    }

    /// Periodic housekeeping. Returns how long to wait before the next call.
    fn tick(&mut self, cx: &mut Context<Self>) -> Duration {
        if self.closed {
            return Duration::from_secs(3600);
        }
        let mut changed = self
            .ledger
            .resolve_pending(&self.capture, clock::uptime_ns());

        let finished = self.recorder.take_finished();
        if !finished.is_empty() {
            if let Some(store) = &self.store
                && let Err(error) = store.append_segments(&finished)
            {
                self.warn(format!("Could not save media segments: {error}"));
            }
            for segment in finished {
                self.segments.insert((segment.kind, segment.id), segment);
            }
            changed = true;
        }

        let unsaved = self.ledger.take_unsaved(false);
        if !unsaved.is_empty()
            && let Some(store) = &self.store
            && let Err(error) = store.append_records(&unsaved)
        {
            self.warn(format!("Could not save the ledger: {error}"));
        }
        if self
            .dirty_since
            .is_some_and(|since| since.elapsed() >= SAVE_DELAY)
        {
            self.save_doc();
            changed = true;
        }

        let starting = matches!(self.media_status.audio, CaptureState::Starting)
            || matches!(self.media_status.video, CaptureState::Starting);
        let poll = if starting {
            Duration::from_millis(150)
        } else {
            STATUS_POLL
        };
        if self.status_checked.elapsed() >= poll {
            changed |= self.refresh_status();
        }

        if self.playback.as_ref().is_some_and(Playback::is_finished) {
            self.playback = None;
            changed = true;
        }
        if let Some(video) = &self.video_playback {
            let elapsed = video.started.elapsed().as_millis() as u32;
            if video.from_ms + elapsed > video.to_ms {
                self.video_playback = None;
            }
            changed = true;
        }

        let caret_on = (self.last_activity.elapsed().as_millis() / BLINK_MS).is_multiple_of(2);
        if caret_on != self.caret_on {
            self.caret_on = caret_on;
            changed |= self.sel.is_empty();
        }

        if changed {
            self.trust_counts = None;
            cx.notify();
        }
        let busy = self.ledger.has_pending() || self.video_playback.is_some() || starting;
        Duration::from_millis(if busy { 33 } else { 100 })
    }

    fn warn(&mut self, message: String) {
        if !self.warnings.contains(&message) {
            self.warnings.push(message);
        }
    }

    fn save_doc(&mut self) {
        self.dirty_since = None;
        if let Some(store) = &self.store
            && let Err(error) = store.save_doc(&self.doc)
        {
            self.warn(format!("Could not save the document: {error}"));
        }
    }

    /// Save everything and let go of the document: microphone and camera
    /// off, every record and segment written. Afterwards this editor
    /// records and writes nothing, so its directory may be renamed or
    /// removed. Call before dropping it while the app keeps running.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.recorder.set_audio(false);
        self.recorder.set_video(false);
        self.flush_to_disk();
        self.store = None;
        self.closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Write everything out now (quit).
    pub fn flush_to_disk(&mut self) {
        self.recorder.flush();
        let finished = self.recorder.take_finished();
        for segment in &finished {
            self.segments
                .insert((segment.kind, segment.id), segment.clone());
        }
        self.ledger
            .resolve_pending(&self.capture, clock::uptime_ns());
        let records = self.ledger.take_unsaved(true);
        if let Some(store) = &self.store {
            let _ = store.append_segments(&finished);
            let _ = store.append_records(&records);
            let _ = store.save_doc(&self.doc);
        }
        self.dirty_since = None;
    }

    // ---- export ------------------------------------------------------------

    /// Ask where to save a signed export, then write it in the background.
    pub fn export(&mut self, include_media: bool, cx: &mut Context<Self>) {
        if self.is_read_only() {
            // Re-exporting would put this installation's signature on
            // someone else's document.
            self.notice = Some("An opened export can't be exported again.".into());
            cx.notify();
            return;
        }
        if self.exporting {
            return;
        }
        let job = self.export_job(include_media);
        let suggested = format!("{}.{}", job.payload.title, export::EXTENSION);
        let path = cx.prompt_for_new_path(&export_dir(), Some(&suggested));
        self.exporting = true;
        cx.spawn(async move |this, cx| {
            let result = match path.await {
                Ok(Ok(Some(path))) => {
                    let key = Store::signing_key_path();
                    Some(
                        cx.background_executor()
                            .spawn(async move { job.write(&path, &key) })
                            .await,
                    )
                }
                Ok(Err(error)) => Some(Err(std::io::Error::other(error))),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => None,
            };
            this.update(cx, |this, cx| {
                this.exporting = false;
                if let Some(result) = result {
                    this.notice = Some(match result {
                        Ok(done) => done,
                        Err(error) => format!("Export failed: {error}"),
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Export to `path` now, signing with the key at `key_path`. Returns
    /// what to tell the user. (The dialog-free path, for tests and scripts.)
    pub fn export_to(
        &mut self,
        path: &std::path::Path,
        include_media: bool,
        key_path: &std::path::Path,
    ) -> std::io::Result<String> {
        if self.is_read_only() {
            return Err(std::io::Error::other(
                "an opened export can't be exported again",
            ));
        }
        self.export_job(include_media).write(path, key_path)
    }

    /// Everything an export needs from the editor, taken on the main thread.
    fn export_job(&mut self, include_media: bool) -> ExportJob {
        // Everything recorded so far goes in: close open media segments,
        // resolve what can be resolved, and save.
        self.flush_to_disk();
        let title = self
            .store
            .as_ref()
            .and_then(|store| store.dir().file_stem())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into());
        let mut segments: Vec<Segment> = self.segments.values().cloned().collect();
        segments.sort_by_key(|s| (media_order(s.kind), s.id));
        ExportJob {
            payload: export::Payload {
                title,
                exported_unix_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64),
                app_version: env!("CARGO_PKG_VERSION").into(),
                doc: self.doc.clone(),
                records: self.ledger.records_by_id(),
                segments: Vec::new(),
                media_included: include_media,
                media: Vec::new(),
                source: Some(export::Source::here()),
            },
            segments,
            media_root: self.media_root.clone(),
        }
    }

    // ---- capture controls --------------------------------------------------

    pub fn hardware_verified(&self) -> bool {
        self.capture_status.hid.is_active()
    }

    fn enable_hardware_verification(&mut self, cx: &mut Context<Self>) {
        let access = self.capture.request_access();
        if access != Access::Granted {
            // Already asked once (or denied): the prompt will not show again,
            // so take the user to the switch. Where there is neither prompt
            // nor switch, say what to do.
            self.capture.open_privacy_settings();
            self.show_access_help = true;
        }
        self.refresh_status();
        cx.notify();
    }

    fn toggle_audio(&mut self, cx: &mut Context<Self>) {
        let on = matches!(
            self.media_status.audio,
            CaptureState::Off | CaptureState::Failed(_)
        );
        self.recorder.set_audio(on);
        self.refresh_status();
        cx.notify();
    }

    fn toggle_video(&mut self, cx: &mut Context<Self>) {
        let on = matches!(
            self.media_status.video,
            CaptureState::Off | CaptureState::Failed(_)
        );
        self.recorder.set_video(on);
        self.refresh_status();
        cx.notify();
    }

    /// Why a layer is not running, if it is not.
    fn layer_note(state: &LayerState) -> Option<&str> {
        match state {
            LayerState::Active => None,
            LayerState::Inactive(reason) | LayerState::Unsupported(reason) => Some(reason.as_str()),
        }
    }

    /// What the user has to do to get hardware verification, once they have
    /// asked for it and for as long as it still applies.
    fn access_help(&self) -> Option<String> {
        self.show_access_help
            .then(|| self.capture.access_instructions())
            .flatten()
    }

    // ---- undo --------------------------------------------------------------

    fn begin_edit(&mut self, kind: EditKind) {
        let coalesce = kind != EditKind::Other
            && self
                .last_edit
                .is_some_and(|(last, at)| last == kind && at.elapsed() < UNDO_COALESCE);
        if !coalesce {
            self.undo.push(Snapshot {
                doc: self.doc.clone(),
                sel: self.sel,
            });
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = Some((kind, Instant::now()));
    }

    fn finish_edit(&mut self, cx: &mut Context<Self>) {
        self.sel = Selection {
            anchor: self.doc.clamp(self.sel.anchor),
            head: self.doc.clamp(self.sel.head),
        };
        self.goal_x = None;
        self.clicked = None;
        self.trust_counts = None;
        self.dirty_since.get_or_insert_with(Instant::now);
        self.touch(cx);
    }

    /// Something happened at the caret: show it, solid, and in view.
    fn touch(&mut self, cx: &mut Context<Self>) {
        self.last_activity = Instant::now();
        self.caret_on = true;
        self.reveal_caret = true;
        cx.notify();
    }

    fn after_move(&mut self, cx: &mut Context<Self>) {
        self.pending_style = None;
        self.last_edit = None;
        self.marked = None;
        self.touch(cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.note_action("undo");
        let Some(snapshot) = self.undo.pop() else {
            return;
        };
        self.redo.push(Snapshot {
            doc: std::mem::replace(&mut self.doc, snapshot.doc),
            sel: self.sel,
        });
        self.sel = snapshot.sel;
        self.restored(cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.note_action("redo");
        let Some(snapshot) = self.redo.pop() else {
            return;
        };
        self.undo.push(Snapshot {
            doc: std::mem::replace(&mut self.doc, snapshot.doc),
            sel: self.sel,
        });
        self.sel = snapshot.sel;
        self.restored(cx);
    }

    fn restored(&mut self, cx: &mut Context<Self>) {
        self.last_edit = None;
        self.marked = None;
        self.pending_style = None;
        self.finish_edit(cx);
    }

    // ---- editing -----------------------------------------------------------

    /// Replace `from..to` with `text` attributed to the current input.
    /// Returns where the inserted text starts and ends.
    fn type_text(
        &mut self,
        from: Pos,
        to: Pos,
        text: &str,
        composing: bool,
        cx: &mut Context<Self>,
    ) -> (Pos, Pos) {
        if self.is_read_only() {
            return (from, from);
        }
        let record =
            self.input_record(InputKind::Key, if composing { "compose" } else { "insert" });
        self.append_record_text(record, text, composing);
        let style = self
            .pending_style
            .unwrap_or_else(|| self.style_for_insert(from, to));
        self.begin_edit(EditKind::Typing);
        let start = self.doc.delete(from, to);
        let end = self.doc.insert(start, text, style, record);
        self.sel = Selection::caret(end);
        self.finish_edit(cx);
        (start, end)
    }

    fn style_for_insert(&self, from: Pos, to: Pos) -> Style {
        if from != to
            && let Some((_, cell)) = self.doc.cells(from, to).next()
        {
            return cell.style;
        }
        self.doc.style_at(from.min(to))
    }

    /// Insert text as if typed (used by tests and by the input handler).
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let (from, to) = self.sel.range();
        self.type_text(from, to, text, false, cx);
    }

    fn delete_range(&mut self, action: &str, from: Pos, to: Pos, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.note_action(action);
        if from == to {
            return;
        }
        self.begin_edit(EditKind::Deleting);
        let caret = self.doc.delete(from, to);
        self.sel = Selection::caret(caret);
        self.marked = None;
        self.finish_edit(cx);
    }

    /// Delete the selection, or from the caret to wherever `target` puts it.
    fn delete_to(
        &mut self,
        action: &str,
        target: impl FnOnce(&Self, Pos) -> Pos,
        cx: &mut Context<Self>,
    ) {
        let (from, to) = if self.sel.is_empty() {
            (self.sel.head, target(self, self.sel.head))
        } else {
            self.sel.range()
        };
        self.delete_range(action, from, to, cx);
    }

    pub fn backspace(&mut self, cx: &mut Context<Self>) {
        self.delete_to("backspace", |this, head| this.doc.prev_pos(head), cx);
    }

    pub fn delete_forward(&mut self, cx: &mut Context<Self>) {
        self.delete_to("delete", |this, head| this.doc.next_pos(head), cx);
    }

    pub fn newline(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let record = self.input_record(InputKind::Key, "newline");
        let (from, to) = self.sel.range();
        self.begin_edit(EditKind::Other);
        let at = self.doc.delete(from, to);
        let start = self.doc.split(at, record);
        self.sel = Selection::caret(start);
        self.marked = None;
        self.pending_style = None;
        self.finish_edit(cx);
    }

    pub fn soft_break(&mut self, cx: &mut Context<Self>) {
        let (from, to) = self.sel.range();
        self.type_text(from, to, "\n", false, cx);
    }

    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() || self.is_read_only() {
            return;
        }
        let record = self.input_record(InputKind::Paste, "paste");
        self.append_record_text(record, text, false);
        let (from, to) = self.sel.range();
        self.begin_edit(EditKind::Other);
        let at = self.doc.delete(from, to);
        let end = self.doc.insert_lines(at, text, Style::NONE, record);
        self.sel = Selection::caret(end);
        self.marked = None;
        self.finish_edit(cx);
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    pub fn selected_text(&self) -> String {
        let (from, to) = self.sel.range();
        self.doc.text(from, to)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        self.note_action("copy");
        if !self.sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text()));
        }
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        if self.sel.is_empty() || self.is_read_only() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text()));
        let (from, to) = self.sel.range();
        self.delete_range("cut", from, to, cx);
    }

    pub fn toggle_style(&mut self, flag: Style, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.note_action("format");
        if self.sel.is_empty() {
            let base = self
                .pending_style
                .unwrap_or_else(|| self.doc.style_at(self.sel.head));
            self.pending_style = Some(base.with(flag, !base.contains(flag)));
            cx.notify();
            return;
        }
        let (from, to) = self.sel.range();
        let on = !self.doc.all_styled(from, to, flag);
        self.begin_edit(EditKind::Other);
        self.doc.set_style(from, to, flag, on);
        let sel = self.sel;
        self.finish_edit(cx);
        self.sel = sel;
    }

    /// Is `flag` in effect for the selection (or for the next typed character)?
    pub fn style_active(&self, flag: Style) -> bool {
        if self.sel.is_empty() {
            return self
                .pending_style
                .unwrap_or_else(|| self.doc.style_at(self.sel.head))
                .contains(flag);
        }
        let (from, to) = self.sel.range();
        self.doc.all_styled(from, to, flag)
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.sel = Selection {
            anchor: self.doc.start(),
            head: self.doc.end(),
        };
        self.after_move(cx);
        self.reveal_caret = false;
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.sel.is_empty() {
            self.sel = Selection::caret(self.sel.head);
        } else if self.inspector_open {
            self.inspector_open = false;
        }
        self.after_move(cx);
    }

    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = !self.inspector_open;
        cx.notify();
    }

    /// Move a block so it sits before the block currently at `before`.
    pub fn move_block(&mut self, id: BlockId, before: usize, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let Some(from) = self.doc.index_of(id) else {
            return;
        };
        // The selection stays with the blocks it was in.
        let anchor_id = self.doc.blocks[self.sel.anchor.block].id;
        let head_id = self.doc.blocks[self.sel.head.block].id;
        self.begin_edit(EditKind::Other);
        self.doc.move_block(from, before);
        if let (Some(anchor), Some(head)) =
            (self.doc.index_of(anchor_id), self.doc.index_of(head_id))
        {
            self.sel.anchor.block = anchor;
            self.sel.head.block = head;
        }
        self.marked = None;
        self.finish_edit(cx);
        self.reveal_caret = false;
    }

    // ---- caret movement ----------------------------------------------------

    pub fn move_caret(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        self.note_action("navigate");
        let head = self.sel.head;
        let collapsing = !extend && !self.sel.is_empty();
        let vertical = matches!(motion, Motion::Up | Motion::Down);
        let target = match motion {
            Motion::Left if collapsing => self.sel.range().0,
            Motion::Right if collapsing => self.sel.range().1,
            Motion::Left => self.doc.prev_pos(head),
            Motion::Right => self.doc.next_pos(head),
            Motion::WordLeft => self.doc.prev_word(head),
            Motion::WordRight => self.doc.next_word(head),
            Motion::LineStart => self.line_edge(head, false),
            Motion::LineEnd => self.line_edge(head, true),
            Motion::DocStart => self.doc.start(),
            Motion::DocEnd => self.doc.end(),
            Motion::Up | Motion::Down => self.vertical_target(head, motion == Motion::Down),
        };
        let goal_x = self.goal_x;
        self.sel.head = target;
        if !extend {
            self.sel.anchor = target;
        }
        self.clicked = None;
        self.after_move(cx);
        if vertical {
            // Keep the column across consecutive vertical moves.
            self.goal_x = goal_x.or_else(|| self.caret_point(head).map(|(p, _)| p.x));
        } else {
            self.goal_x = None;
        }
    }

    // ---- geometry (from the last painted frame) ----------------------------

    /// Window position of the top of the caret at `pos`, and the line height,
    /// as of the last painted frame.
    pub fn caret_point(&self, pos: Pos) -> Option<(Point<Pixels>, Pixels)> {
        let block = self.doc.blocks.get(pos.block)?;
        let layouts = self.layouts.borrow();
        let layout = layouts.get(&block.id)?;
        let point = CaretAt::new(block, pos.offset).top(&layout.text)?;
        Some((point, layout.text.line_height()))
    }

    /// The caret offset in `block_ix` nearest to a window position, and the
    /// character under that position if it is on one.
    fn offset_at(
        &self,
        block_ix: usize,
        layout: &BlockLayout,
        at: Point<Pixels>,
    ) -> (usize, Option<usize>) {
        let block = &self.doc.blocks[block_ix];
        let top = |offset: usize| CaretAt::new(block, offset).top(&layout.text);
        match layout.text.index_for_position(at) {
            Ok(byte) => {
                let hit = block.snap(block.offset_of_byte(byte));
                let next = block.next_boundary(hit);
                let caret = match (top(hit), top(next)) {
                    // Past the middle of the glyph: the caret goes after it.
                    // (When the glyph ends a wrapped row, the position after
                    // it is on the next row, and the caret stays before it.)
                    (Some(l), Some(r)) if r.y == l.y && at.x > (l.x + r.x) / 2. => next,
                    _ => hit,
                };
                (caret, (hit < block.len()).then_some(hit))
            }
            Err(byte) => {
                // Beside the text. Past the end of a wrapped row the layout
                // answers with the start of the next row; stay on this one,
                // before the character the row ends with.
                let offset = block.snap(block.offset_of_byte(byte));
                let row_below = at.y + layout.text.line_height();
                match top(offset) {
                    Some(caret) if caret.y > at.y && caret.y <= row_below => {
                        (block.prev_boundary(offset), None)
                    }
                    _ => (offset, None),
                }
            }
        }
    }

    /// Map a window position to a document position.
    fn pos_for_point(&self, at: Point<Pixels>) -> Option<(Pos, Option<Pos>)> {
        let layouts = self.layouts.borrow();
        let mut chosen = None;
        for (ix, block) in self.doc.blocks.iter().enumerate() {
            let Some(layout) = layouts.get(&block.id) else {
                continue;
            };
            chosen = Some((ix, layout));
            if at.y < layout.row.bottom() {
                break;
            }
        }
        let (ix, layout) = chosen?;
        let (offset, hit) = self.offset_at(ix, layout, at);
        Some((Pos::new(ix, offset), hit.map(|h| Pos::new(ix, h))))
    }

    fn vertical_target(&self, from: Pos, down: bool) -> Pos {
        let fallback = if down {
            self.doc.block_end(from.block)
        } else {
            Pos::new(from.block, 0)
        };
        let Some((caret, line_height)) = self.caret_point(from) else {
            return fallback;
        };
        let x = self.goal_x.unwrap_or(caret.x);
        let layouts = self.layouts.borrow();
        let Some(layout) = layouts.get(&self.doc.blocks[from.block].id) else {
            return fallback;
        };

        // Aim at the middle of the row above/below the caret's row.
        let y = if down {
            caret.y + line_height * 1.5
        } else {
            caret.y - line_height * 0.5
        };
        let bounds = layout.text.bounds();
        if y > bounds.top() && y < bounds.bottom() {
            return Pos::new(
                from.block,
                self.offset_at(from.block, layout, point(x, y)).0,
            );
        }

        let neighbour = if down {
            from.block + 1
        } else {
            from.block.wrapping_sub(1)
        };
        let Some(block) = self.doc.blocks.get(neighbour) else {
            return fallback;
        };
        let Some(layout) = layouts.get(&block.id) else {
            return fallback;
        };
        let bounds = layout.text.bounds();
        let half = layout.text.line_height() * 0.5;
        let y = if down {
            bounds.top() + half
        } else {
            bounds.bottom() - half
        };
        Pos::new(neighbour, self.offset_at(neighbour, layout, point(x, y)).0)
    }

    /// Start or end of the visual (wrapped) line the caret is on.
    fn line_edge(&self, from: Pos, end: bool) -> Pos {
        let fallback = if end {
            self.doc.block_end(from.block)
        } else {
            Pos::new(from.block, 0)
        };
        let Some((caret, line_height)) = self.caret_point(from) else {
            return fallback;
        };
        let layouts = self.layouts.borrow();
        let Some(layout) = layouts.get(&self.doc.blocks[from.block].id) else {
            return fallback;
        };
        let bounds = layout.text.bounds();
        let x = if end {
            bounds.right() + px(100_000.)
        } else {
            bounds.left() - px(1.)
        };
        let (offset, _) = self.offset_at(from.block, layout, point(x, caret.y + line_height * 0.5));
        Pos::new(from.block, offset)
    }

    // ---- mouse -------------------------------------------------------------

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus);
        let Some((pos, hit)) = self.pos_for_point(event.position) else {
            return;
        };
        match event.click_count {
            1 => {
                if event.modifiers.shift {
                    self.sel.head = pos;
                } else {
                    self.sel = Selection::caret(pos);
                }
                self.clicked = hit;
            }
            2 => {
                let word = self.doc.blocks[pos.block].word_at(hit.map_or(pos.offset, |h| h.offset));
                self.sel = Selection {
                    anchor: Pos::new(pos.block, word.start),
                    head: Pos::new(pos.block, word.end),
                };
                self.clicked = None;
            }
            _ => {
                self.sel = Selection {
                    anchor: Pos::new(pos.block, 0),
                    head: self.doc.block_end(pos.block),
                };
                self.clicked = None;
            }
        }
        self.selecting = event.click_count == 1;
        self.goal_x = None;
        self.after_move(cx);
        self.reveal_caret = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // The button was released somewhere we did not see.
            self.selecting = false;
            cx.notify();
            return;
        }
        if let Some((pos, _)) = self.pos_for_point(event.position)
            && pos != self.sel.head
        {
            self.sel.head = pos;
            self.clicked = None;
            self.last_activity = Instant::now();
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            cx.notify();
        }
    }

    // ---- block drag and drop -----------------------------------------------

    fn on_block_drag_move(
        &mut self,
        event: &DragMoveEvent<DraggedBlock>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let y = event.event.position.y;
        let before = {
            let layouts = self.layouts.borrow();
            self.doc
                .blocks
                .iter()
                .position(|block| layouts.get(&block.id).is_some_and(|l| y < l.row.center().y))
                .unwrap_or(self.doc.blocks.len())
        };
        if self.drop_before != Some(before) {
            self.drop_before = Some(before);
            cx.notify();
        }
    }

    fn on_block_drop(&mut self, dragged: &DraggedBlock, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(before) = self.drop_before.take() {
            self.move_block(dragged.id, before, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_lists_audio_then_video_then_motion() {
        let mut kinds = [MediaKind::Motion, MediaKind::Video, MediaKind::Audio];
        kinds.sort_by_key(|k| media_order(*k));
        assert_eq!(
            kinds,
            [MediaKind::Audio, MediaKind::Video, MediaKind::Motion]
        );
    }
}
