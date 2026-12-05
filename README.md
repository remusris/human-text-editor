# Human Text Editor

A local, block-based rich text editor (GPUI, Rust; macOS and Linux) in which every
character carries the record of the input that produced it: the key press at
each layer of the system, and optionally the audio and video around it.

A 90-second introduction: typing, pasting and dictating text, and what the
editor records for each.

https://github.com/user-attachments/assets/10e77c64-75da-455a-91f2-a91f2bd8b859

> **Platform:** macOS 12 Monterey or later, and Linux (Wayland or X11). Input
> capture uses IOKit, Quartz event taps and AppKit on macOS and evdev on
> Linux. There is no Windows build yet. An [iPhone app](#iphone) (iOS 17 or
> later) records with the phone's own sensors and opens the same exports.

## Install on macOS

For Linux, see [docs/install-linux.md](docs/install-linux.md).

### Prerequisites

- **macOS 12 or later.**
- **Xcode Command Line Tools** for the compiler, linker and `codesign`.
  The full Xcode app is not needed: Metal shaders are compiled at startup.
  ```sh
  xcode-select --install
  ```
- **Rust 1.89 or newer** (the workspace uses edition 2024, and some
  dependencies need 1.89). Install it with [rustup](https://rustup.rs):
  ```sh
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  rustup update stable   # if Rust is already installed
  ```

### Build the app

```sh
git clone https://github.com/remusris/human-text-editor.git
cd human-text-editor
scripts/bundle.sh
```

This builds a release binary and wraps it in `dist/Human Text Editor.app`,
with its icon and an ad-hoc code signature. Open it from Finder or with:

```sh
open "dist/Human Text Editor.app"
```

To keep it, drag it into `/Applications`. The first build takes a few
minutes.

### Grant permissions

All permissions are optional. Without them the editor still works and
labels typed text **Unverified** instead of **Hardware**.

| Permission | Enables | Where |
|------------|---------|-------|
| Input Monitoring | L0/L1 keyboard layers (Hardware vs. Synthetic verdicts) | Click **Enable hardware verification…** in the top bar |
| Microphone | Audio segments around key presses | Prompted when you first toggle **Microphone** |
| Camera | Video segments around key presses | Prompted when you first toggle **Camera** |

The first click on **Enable hardware verification…** shows the system
prompt. If you already answered it, the button opens System Settings →
Privacy & Security → Input Monitoring instead: switch **Human Text Editor**
on there, then come back to the editor window. It picks up the permission
when the window becomes active again, without a restart.

The ad-hoc signature changes on every rebuild, so macOS treats each new
build as a new app. After running `scripts/bundle.sh` again, grant the
permissions again (remove the old entry from the list first if it is
still there).

## Run from source

```sh
cargo run                      # opens your library (see "Documents" below)
cargo run -- path/to/My.htedoc # opens that document; the sidebar lists the ones next to it
cargo test --workspace
```

On macOS only the Command Line Tools are needed (no full Xcode). Run this
way, the editor borrows the terminal's privacy permissions, so Input
Monitoring, Microphone and Camera have to be granted to your terminal app
(Terminal, iTerm, etc.) instead. Use the bundled app if you don't want your
terminal to have those permissions.

On Linux the build needs a C toolchain, `pkg-config` and the development
files GPUI and ALSA link against. On Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config libasound2-dev libfontconfig-dev \
  libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libx11-xcb-dev libxcb1-dev
```

`scripts/bundle.sh` is macOS-only. To install on Linux, including giving the
editor access to the keyboards, follow [docs/install-linux.md](docs/install-linux.md).

## What gets recorded

For each key press the editor consumes, one ledger record links five layers:

| Layer | macOS | Linux |
|-------|-------|-------|
| L0 | The keyboard's HID report (IOKit) — which device, which key, when. Needs Input Monitoring | The keyboard's kernel input event (evdev) — which device, which key, when. Needs read access to `/dev/input/event*` |
| L1 | The window server's event (CGEventTap) — source process, source state. Needs Input Monitoring | Does not exist: a Wayland compositor lets no client watch another's keys |
| L2 | The `NSEvent` delivered to the app | The key event the compositor delivered, as GPUI reports it |
| L3 | The GPUI keystroke | The GPUI keystroke |
| L4 | What the editor did with it | What the editor did with it |

The link from text to key press is not a timing guess: text is attributed to
a key event only if that event is the one being dispatched at the moment the
text arrives. Each hardware report and each window-server event can vouch for
one key press only.

On Linux the lower half of the chain is thinner than on macOS. There is no
L1, and the event that reaches the application carries nothing about where it
came from, so the verdict rests on L0 alone: a key press is hardware if a
keyboard device reported that key just before the application received it.
That still separates typing from text posted to the compositor (a virtual
keyboard, a remote-desktop session, an on-screen keyboard): those never pass
through a keyboard device. Keys injected through `/dev/uinput` (`ydotool`,
key remappers such as `keyd` or `kanata`) do appear as a device, but the
kernel keeps such devices apart from real ones and the editor can tell.

Each character is then one of:

- **Hardware** – a keyboard reported the key press and nothing marks the event as injected.
- **Unverified** – typed, nothing suspicious, but a physical key press cannot be confirmed: the keyboard layer was not observed (Input Monitoring is off; on Linux, the keyboards are not readable), or the only device that reported the key is a software one (Linux, `uinput`).
- **Synthetic** – the event was posted by a process, or the keyboard layer was observed and no keyboard reported it.
- **Pasted** – came from the clipboard.
- **No key press** – text that arrived with no key event behind it (dictation, emoji picker, text replacement).
- **On-screen keyboard** – one character from a phone's on-screen keyboard. Only the [iPhone app](#iphone) records these; the desktop shows them when it opens an export from a phone.

The hardware layers see every key on the machine, so the editor only keeps
what they report while its own window is active.

### Hardware verification on Linux

Keyboards are read from `/dev/input/event*`, which ordinary users may not
open. There is no permission prompt to answer, so access has to be given by
hand, either way:

```sh
sudo usermod -aG input "$USER"          # lasting; log out and back in
sudo setfacl -m "u:$USER:r" /dev/input/event*   # until reboot or replug; no restart needed
```

Be aware of what this grants: read access to those devices is not tied to
one application, as Input Monitoring is on macOS. Every program running as
you can then read every key typed on the machine.

Until access is given the editor works as before and marks typed text
Unverified. It reads keyboards only, not the other devices in `/dev/input`,
and it reports hardware verification as on only when it can read every
keyboard attached: a key typed on one it cannot read would otherwise look
like it came from nowhere.

`cargo run -p hte-sysevents --example dump -- 10` prints what each layer
sees, and why a layer is inactive.

### Audio and video (optional)

Toggle **Microphone** / **Camera** in the top bar. While on, capture runs into
a 1-second ring buffer and nothing is kept. A key press opens a segment that
starts with that 1 s of pre-roll; each further key press extends it to 250 ms
past itself; 250 ms of silence on the keyboard closes it. Every key press
stores which segment it is in and its offset.

## iPhone

`ios/` holds an iPhone app for the same documents. It is a smaller editor
(typing, the four inline styles, paste, the metadata panel, export and
opening exports) written in Swift on UIKit, because GPUI does not run on
iOS. The text is a `UITextView` that tells the app about every change before
it makes it. What it
shares with the desktop is the file format, and that is checked: each app's
tests open an export made by the other (see [Tests](#tests)).

### What a phone can and cannot record

A phone is not typed on the way a keyboard is. The on-screen keyboard runs
in another process and hands the app text, never a key event or the touch
behind it, so none of the desktop's layers L0–L3 exist. What the phone has
instead is sensors that feel the typing:

| Evidence | From | On by default |
|----------|------|---------------|
| Motion | Accelerometer and gyroscope, 100 times a second. A finger landing on the glass jolts the phone | Yes (no permission needed) |
| Audio | Microphone | No; asks the first time |
| Video | Front camera, about 10 frames a second, 480 × 640 | No; asks the first time |

All three are kept the way the desktop keeps audio and video: nothing is
kept until text arrives, then a segment opens with 1 s of pre-roll and closes
250 ms after the last key press, and each input record stores which segment
it is in and its offset. Because the three are stamped on one clock, the
same moment can be looked at in all of them: the jolt in the motion trace,
the tap in the waveform, the thumb in the frame.

Each input is recorded as one of:

- **On-screen keyboard** – a single character (or a delete, or Return) from
  the keyboard. This is what a tap produces, but iOS does not say that a tap
  produced it: the record marks when the text arrived, and the motion, audio
  and video around that moment are the evidence.
- **No key press** – anything a single tap cannot have produced: a suggestion,
  a swiped word, a text replacement, an autocorrection, dictation. To keep
  these rare the editor turns autocorrection, predictive text, smart
  punctuation and Writing Tools off.
- **Pasted** – from the clipboard.
- **Keystroke, hardware not verified** – a key on a keyboard attached to the
  phone. The key event is recorded with its key, timing and release, but iOS
  shows an app nothing below its own key event, so the verdict can never be
  Hardware.

### Build and run

You need a Mac with a recent Xcode: one with the iOS 18 SDK or later (it
was built and tested with Xcode 27).

```sh
open ios/HumanTextEditor.xcodeproj
```

Pick your iPhone (or a simulator) as the destination and press Run. For a
phone, first select the *HumanTextEditor* target → *Signing & Capabilities*
and choose your team; a free Apple ID works, with the app expiring after a
week.

The project is generated by [XcodeGen](https://github.com/yonaskolb/XcodeGen)
from `ios/project.yml` and committed, so XcodeGen is only needed after adding
or removing source files (`brew install xcodegen && cd ios && xcodegen`).

A simulator has no camera and no motion sensors, so there the app can only
show typing and the files. Launching with the argument `-SimulatedMotion YES`
(*Product → Scheme → Edit Scheme → Arguments*) makes motion up so the rest of
the path can be seen; that code is not compiled into a build for a phone, and
an export made in a simulator names the simulator as its source.

### Using it

- The first screen is the library: **Documents**, and **Imported** exports.
  The pencil button makes a document. Press and hold a row (or swipe it) to
  rename or delete it.
- To rename the document you are in, tap its title and choose **Rename**, or
  use **⋯ → Rename…**. The document stays open, and keeps recording what it
  was recording. The same rules as on the desktop: no two documents with the
  same name (ignoring case), and no `/`, `\` or `:`.
- Type. The bar above the keyboard has **B I U S**; the tick dismisses the
  keyboard. The chips under the title switch the microphone, camera and
  motion on and off, and turn amber with the reason when one cannot run.
- Select text (double-tap a word, triple-tap a paragraph) and choose
  **Metadata** in the menu over it, or press **ⓘ** in the bar above the
  keyboard, to see how that text got there: a count by provenance, a chip
  for each character, and the record of the one you pick, with the waveform,
  the video frame and the motion trace at its key press. With only a caret,
  both show the character before it.
- **ⓘ** in the title bar opens the same panel without a selection. While the
  panel is open the text is for reading: tap any character, or select some
  text, to look at that instead. **Close** returns to writing.
- **⋯ → Show Provenance** tints the text by where it came from.

### Moving documents between the phone and the desktop

Both apps export and open the same signed `.hte.json` file (see
[Exporting and opening exports](#exporting-and-opening-exports)), so a
document written on either can be read on the other, with every record and
all the media.

- **Phone → desktop:** **⋯ → Export…** (or **Export Without Media…**) signs
  the document and opens the share sheet. AirDrop it to the Mac, or save it
  to Files/iCloud Drive, then on the desktop use **File → Open Export…**.
  The desktop's metadata panel shows the on-screen keyboard records and adds
  a **Motion** section with the accelerometer and gyroscope around the key
  press.
- **Desktop → phone:** **File → Export…** on the desktop, get the file onto
  the phone (AirDrop, iCloud Drive, Mail), then either tap it and choose
  *Human Text Editor* from the share sheet, or use **Open Export…** in the
  app's library. The phone's metadata panel shows the desktop's layers,
  device and all.

As on the desktop, an opened export is read-only, is kept under *Imported*,
and has its signature checked every time it is opened; a file that fails the
check is refused and not kept. The banner names the signer's fingerprint and
what recorded the document (`recorded on iPhone17,1 · iOS 27.0`).

The phone has its own signing key, made on its first export, so a document
exported from the phone and one exported from the Mac carry different
fingerprints. The library screen shows the phone's.

### Where things live on the phone

In the app's own container, under `Library/Application Support/Human Text
Editor/`, laid out exactly as on the desktop (see
[Where things live](#where-things-live)), plus `media/motion/*.json` in each
document. The folder is not visible in the Files app: documents leave the
phone only by being exported.

## Documents

The sidebar lists every document in the library, and the exports you have
opened.

![The editor with the sidebar: four documents under Documents, "Essay draft" open, and one read-only export under Imported](docs/images/sidebar.png)

Documents are the ones you write in. Exports under *Imported* are other
people's signed documents, kept read-only (see
[Exporting and opening exports](#exporting-and-opening-exports)).

- **+** next to *Documents*, or **File → New Document** (⌘N), makes a
  document and selects its name for you to type over. Press Enter to keep
  the name, Escape to keep "Untitled".
- Click a document to switch to it. The one you leave is saved first. The
  microphone and camera start off in each document you open.
- Double-click a name, click its ✎ (shown when you hover over the row), or
  use **File → Rename…** to rename it.
  Two documents can't share a name (ignoring case), and names can't contain
  `/`, `\` or `:`.
- Its ✕ (also on hover), or **File → Move to Trash…**, moves it to the system Trash after
  asking. When the last document goes, a new empty one takes its place.
- The app reopens the document you had open when you quit.

## Using it

- Type; **Enter** starts a block, **Shift-Enter** breaks a line inside one.
- Drag the `⋮⋮` handle left of a block to reorder.
- Select text for the floating toolbar: **B I U S** and **Metadata**.
  Shortcuts: ⌘B ⌘I ⌘U ⇧⌘X, ⇧⌘I for the metadata panel, ⇧⌘P to tint text by provenance.
- With the metadata panel open, select text or click a character to see its
  record: verdict, timing, the event at each layer, the audio waveform and the
  video frame at the key press, with playback.

## Exporting and opening exports

**File → Export…** (⇧⌘E) saves the document as one signed `.hte.json` file:
the text and styles, every input record, and the recorded audio and video.
**File → Export Without Media…** leaves the audio and video out; the records
still say which key presses had media.

The export also says what kind of machine recorded it (macOS, Linux, or an
iPhone model and iOS version), which decides how its records are to be read.

**File → Open Export…** (⌘O), or the **+** next to *Imported*, checks an
export's signature. If it holds, the app keeps a copy under *Imported* in the
sidebar and opens it read-only. An export that fails the check is not kept.
`human-text-editor path/to/file.hte.json` opens one in a window of its own
instead, without adding it to the library.

Nothing in an export can be typed, pasted, deleted, formatted or reordered.
Nothing is recorded and nothing is saved. Selecting, copying, the provenance
tint and the metadata panel all work. The signature is checked again every
time the export is opened, so a kept copy changed on disk is refused too.
Renaming or trashing an import touches only the kept copy, never the file
it came from.

The export can still be opened in a text editor and changed, as any file
can. The signature is what makes that visible:

- On the first export the app creates a signing key (Ed25519) and keeps the
  private half in its data directory (`signing.key`, next to
  `Default.htedoc`). It never goes into a document or an export.
- Each export carries the public key and a signature over the exact bytes of
  its content. Changing any of them (a character, a timestamp, a verdict, a
  media byte, even whitespace) breaks the signature, and the viewer refuses
  to open the file.
- Someone could edit an export and re-sign it with a key of their own. The
  viewer then opens it, but shows *their* key's fingerprint. So the
  fingerprint is what the reader checks: the viewer's top bar shows
  `Signature valid · signed by 3CD6-C3F7-…`, and the author's own
  fingerprint is shown after every export. Share it somewhere the file does
  not travel (your site, an email) for readers to compare.

A valid signature means the file is unchanged since that key signed it. It
does not prove the typing was human: the provenance in it is what the
author's machine recorded. Keep `signing.key` private. Back it up if readers
should keep recognizing your fingerprint, because a lost key means a new
fingerprint.

## Where things live

Everything is local. The library is a folder,
`~/Library/Application Support/Human Text Editor/` (on Linux
`$XDG_DATA_HOME/Human Text Editor/`, i.e. under `~/.local/share`):

```
Default.htedoc/    a document; one directory per document, named after it
Notes.htedoc/
Imported/          copies of the exports you opened
signing.key        this installation's export signing key
.last-open         the document to reopen at launch
```

Each document directory holds:

```
document.json    blocks, text, styles, each character's record id
ledger.jsonl     one input record per line
segments.jsonl   one audio/video segment description per line
media/audio/*.wav
media/video/*/   JPEG frames
media/motion/*.json   accelerometer and gyroscope samples (iPhone only)
```

## Tests

```sh
cargo test --workspace                 # the desktop app
cd ios/HTECore && swift test           # the iPhone app's core; needs Xcode
```

The two apps are held to one file format by `fixtures/`: it holds one export
written by the desktop's code and one written by the iPhone's, and each
side's tests open the other's and check everything in it (text, styles,
records, media, signature). They also fail if either app stops writing what
its fixture holds; after a deliberate change to the format, write both again
with `HTE_WRITE_FIXTURES=1` set on both commands.

The iPhone app has two more suites, both run in a simulator by the same
command:

- `ios/App/Tests` tests the app's own logic against a real text view: how
  each edit is classified and recorded (taps, attached keyboards, key repeat,
  paste, composed text, foreign line endings), saving and reopening, the
  metadata panel built for every character of both fixtures and of a
  deliberately hostile export, and what is done with a camera frame and an
  audio buffer once a device has delivered it.
- `ios/App/UITests` drives the app the way a person does: it types on the
  on-screen keyboard, pastes, styles and inspects a selection, renames and
  deletes, kills and relaunches the app, exports, and opens each fixture the
  way AirDrop hands a file over.

```sh
cd ios
xcodebuild test -project HumanTextEditor.xcodeproj -scheme HumanTextEditor \
  -destination 'platform=iOS Simulator,name=iPhone 17' \
  TEST_RUNNER_HTE_FIXTURES="$PWD/../fixtures"
```

What no simulator can test is the capture itself: a simulator has no camera
and no motion sensors. That has been checked once by hand, against the files
a phone wrote.

These need the simulator's on-screen keyboard to be showing. If it stays
hidden (a simulator booted without the Simulator app treats the Mac's
keyboard as attached), turn *I/O → Keyboard → Connect Hardware Keyboard*
off, or run
`xcrun simctl spawn booted defaults write com.apple.keyboard.preferences AutomaticMinimizationEnabled -bool NO`.

## Layout

- `resources/` – the bundle's `Info.plist` and the app icon
  (`AppIcon.icns` for macOS, `icon.png` for Linux and unbundled runs).
  `scripts/make-icon.sh` redraws both from `scripts/make-icon.swift`.

- `crates/sysevents` – capture at L0–L2 and cross-layer correlation (no UI dependency);
  `src/macos` and `src/linux` are the two platform backends.
- `crates/media` – pre-roll buffers, segmenting, audio/video capture, playback.
- `crates/app` – the editor.
- `ios/HTECore` – the iPhone app's core as a Swift package: the document
  model, the records, the segmenter, the on-disk layout and the signed
  export. No screen and no sensor in it, so it builds and is tested on the
  Mac.
- `ios/App` – the iPhone app, in UIKit throughout: the text view, capture
  (microphone, camera, motion), the metadata panel, the library.
- `fixtures/` – one export from each app, opened by the other's tests.

## Limits worth knowing

- macOS and Linux. On Linux the camera is not implemented (the microphone
  is), and the shortcuts are still the macOS ones: the ⌘ bindings are on the
  Super key.
- Linux, application layer: GPUI names a key by what it produced, not by
  where it sits, so matching it to the device's key assumes a US layout. Keys
  that differ on another layout (and the numeric keypad) are matched by
  timing instead and shown as "remapped".
- Linux, input methods: text an input method commits (IBus/Fcitx
  composition, dead keys handled by the compositor) arrives with no key event
  and is recorded as "No key press", even when it was typed.
- Linux, remote sessions: keys typed over remote desktop are delivered by
  software on this machine, with no keyboard device behind them (Synthetic)
  or through a software one (Unverified). They are judged by what they are
  here, not by the keyboard at the far end.
- "Hardware" means a HID keyboard device reported the key. A device that
  presents itself as a keyboard (a virtual HID driver, a programmable USB
  injector) is indistinguishable at this layer; the device identity in each
  record and the audio/video are the evidence against that.
- Video segments are JPEG frame sequences (about 15 fps, 640 px wide), not a movie file.
- Paragraph blocks only.
- iPhone: "On-screen keyboard" means one character arrived through the
  keyboard, not that a finger was seen. Another program driving the keyboard
  produces the same record; what tells them apart is the motion, audio and
  video around it, which the app records and shows but does not judge.
- iPhone: the record marks when text arrived, which is when the finger
  lifted. The jolt of it landing is a little earlier, so the metadata panel
  reports the movement from 200 ms before to 40 ms after.
- iPhone: a key on an attached keyboard is linked to its text by time (one
  character arriving within 300 ms of the press, or more of the same while
  the key is held), not by the exact link the desktop has: iOS does not say
  which key event text came from. Where the text is not what the key
  reports (the system capitalised it, or the layout differs) the record
  says so.
- iPhone: no undo, no block reordering, no soft line breaks from the
  keyboard, iPhone layout only. Text composed with an input method (dead
  keys, Chinese, Japanese, Korean) is recorded as "No key press" when the
  composition is committed.
- iPhone: recording stops while the app is in the background, and resumes
  with it.
- An export holds its media as text inside one JSON file. Video makes it
  large quickly (on a phone, roughly a quarter of a megabyte for every second
  of typing with the camera on), and the whole file is in memory while it is
  signed or checked.
