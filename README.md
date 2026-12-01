# Human Text Editor

A local, block-based rich text editor (GPUI, Rust; macOS and Linux) in which every
character carries the record of the input that produced it: the key press at
each layer of the system, and optionally the audio and video around it.

A 90-second introduction: typing, pasting and dictating text, and what the
editor records for each.

https://github.com/user-attachments/assets/10e77c64-75da-455a-91f2-a91f2bd8b859

> **Platform:** macOS 12 Monterey or later, and Linux (Wayland or X11). Input
> capture uses IOKit, Quartz event taps and AppKit on macOS and evdev on
> Linux. There is no Windows build yet.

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
with an ad-hoc code signature. Open it from Finder or with:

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
cargo run                      # opens the default document
cargo run -- path/to/My.htedoc # or a document directory of your choice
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
(default `~/Library/Application Support/Human Text Editor/Default.htedoc`;
on Linux `$XDG_DATA_HOME/Human Text Editor/Default.htedoc`, i.e. under
`~/.local/share`):

```
document.json    blocks, text, styles, each character's record id
ledger.jsonl     one input record per line
segments.jsonl   one audio/video segment description per line
media/audio/*.wav
media/video/*/   JPEG frames
```

## Layout

- `crates/sysevents` – capture at L0–L2 and cross-layer correlation (no UI dependency);
  `src/macos` and `src/linux` are the two platform backends.
- `crates/media` – pre-roll buffers, segmenting, audio/video capture, playback.
- `crates/app` – the editor.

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
