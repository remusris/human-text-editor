# Human Text Editor

A local, block-based rich text editor (GPUI, Rust, macOS) in which every
character carries the record of the input that produced it: the key press at
each layer of the system, and optionally the audio and video around it.

## Run

```sh
cargo run                      # opens the default document
cargo run -- path/to/My.htedoc # or a document directory of your choice
scripts/bundle.sh              # builds dist/Human Text Editor.app
cargo test --workspace
```

Only the Command Line Tools are needed (no full Xcode).

## What gets recorded

For each key press the editor consumes, one ledger record links five layers:

| Layer | Source | Needs |
|-------|--------|-------|
| L0 | The keyboard's HID report (IOKit) — which device, which key, when | Input Monitoring |
| L1 | The window server's event (CGEventTap) — source process, source state | Input Monitoring |
| L2 | The `NSEvent` delivered to the app | nothing |
| L3 | The GPUI keystroke | nothing |
| L4 | What the editor did with it | nothing |

The link from text to key press is not a timing guess: text is attributed to
a key event only if that event is the one AppKit is dispatching at the moment
the text arrives. Each hardware report and each window-server event can vouch
for one key press only.

Each character is then one of:

- **Hardware** – a keyboard reported the key press and nothing marks the event as injected.
- **Unverified** – typed, nothing suspicious, but Input Monitoring is off so the keyboard layer was not observed.
- **Synthetic** – the event was posted by a process, or the keyboard layer was observed and no keyboard reported it.
- **Pasted** – came from the clipboard.
- **No key press** – text that arrived with no key event behind it (dictation, emoji picker, text replacement).

The hardware layers see every key on the machine, so the editor only keeps
what they report while its own window is active.

### Audio and video (optional)

Toggle **Microphone** / **Camera** in the top bar. While on, capture runs into
a 1-second ring buffer and nothing is kept. A key press opens a segment that
starts with that 1 s of pre-roll; each further key press extends it to 250 ms
past itself; 250 ms of silence on the keyboard closes it. Every key press
stores which segment it is in and its offset.

## Using it

- Type; **Enter** starts a block, **Shift-Enter** breaks a line inside one.
- Drag the `⋮⋮` handle left of a block to reorder.
- Select text for the floating toolbar: **B I U S** and **Metadata**.
  Shortcuts: ⌘B ⌘I ⌘U ⇧⌘X, ⇧⌘I for the metadata panel, ⇧⌘P to tint text by provenance.
- With the metadata panel open, select text or click a character to see its
  record: verdict, timing, the event at each layer, the audio waveform and the
  video frame at the key press, with playback.

## Where things live

Everything is local. A document is a directory
(default `~/Library/Application Support/Human Text Editor/Default.htedoc`):

```
document.json    blocks, text, styles, each character's record id
ledger.jsonl     one input record per line
segments.jsonl   one audio/video segment description per line
media/audio/*.wav
media/video/*/   JPEG frames
```

## Layout

- `crates/sysevents` – capture at L0–L2 and cross-layer correlation (no UI dependency).
- `crates/media` – pre-roll buffers, segmenting, audio/video capture, playback.
- `crates/app` – the editor.

## Limits worth knowing

- macOS only.
- "Hardware" means a HID keyboard device reported the key. A device that
  presents itself as a keyboard (a virtual HID driver, a programmable USB
  injector) is indistinguishable at this layer; the device identity in each
  record and the audio/video are the evidence against that.
- Video segments are JPEG frame sequences (about 15 fps, 640 px wide), not a movie file.
- Paragraph blocks only.
