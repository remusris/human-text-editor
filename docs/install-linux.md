# Installing on Linux

Human Text Editor is built from source. There is no package yet; the steps
below build one binary and put it on your `PATH`.

**What has been checked.** These steps were built and tested on Ubuntu 26.04
(x86_64) with Rust 1.100: the workspace builds, the binary links, and the
test suite passes. The editor has not yet been run on a Linux desktop with a
physical keyboard, so treat step 5's check as part of the installation, not
an optional extra.

## 1. What you need

- A Wayland or X11 desktop session. The editor uses Wayland when
  `WAYLAND_DISPLAY` is set and X11 otherwise; nothing needs configuring.
- A graphics driver with Vulkan support (GPUI renders with Vulkan). On
  Debian/Ubuntu that is `libvulkan1` plus the driver package for your GPU,
  e.g. `mesa-vulkan-drivers`.
- A current stable Rust toolchain (1.88 or newer), from <https://rustup.rs>.

## 2. Build dependencies

Debian / Ubuntu:

```sh
sudo apt install build-essential pkg-config libasound2-dev libfontconfig-dev \
  libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libx11-xcb-dev libxcb1-dev
```

On other distributions install the equivalents: a C compiler, `pkg-config`,
and the development files for ALSA, fontconfig, FreeType, the Wayland
client library, xkbcommon (including its X11 part), XCB and X11-xcb.

## 3. Build

From a checkout of this repository:

```sh
cargo build --release --locked
```

`--locked` matters: the lockfile holds `libc` at a version one of GPUI's
dependencies still compiles with on Linux (see the note in `Cargo.toml`).

The result is `target/release/human-text-editor`.

## 4. Install

```sh
install -Dm755 target/release/human-text-editor ~/.local/bin/human-text-editor
```

Make sure `~/.local/bin` is on your `PATH` (on most distributions it is
after the next login, once the directory exists).

The binary can be copied to another machine of the same architecture. There
it needs these libraries at run time, which a desktop installation normally
already has (Ubuntu package names): `libasound2t64`, `libxkbcommon0`,
`libxkbcommon-x11-0`, `libwayland-client0` (Wayland sessions) and
`libvulkan1` with a Vulkan driver.

Optionally, add it to the application menu, with its icon. The desktop file
must keep this name: the window identifies itself as `human-text-editor`, and
that is how the taskbar or dock finds its name and icon.

```sh
install -Dm644 resources/icon.png \
  ~/.local/share/icons/hicolor/512x512/apps/human-text-editor.png
mkdir -p ~/.local/share/applications
cat > ~/.local/share/applications/human-text-editor.desktop <<EOF
[Desktop Entry]
Type=Application
Name=Human Text Editor
Comment=A text editor that records how every character was typed
Exec=$HOME/.local/bin/human-text-editor
Icon=human-text-editor
StartupWMClass=human-text-editor
Terminal=false
Categories=Office;TextEditor;
EOF
```

Started some other way (from a terminal, say) while this file is not
installed, the window shows a generic icon.

## 5. Give it access to the keyboards (hardware verification)

Without this step the editor still works; typed text is marked
**Unverified** instead of **Hardware**.

The editor confirms a key press by reading the keyboard devices in
`/dev/input`, which ordinary users may not open. Linux has no permission
prompt for this, so access is given by hand. Pick one:

```sh
# Lasting. Takes effect after you log out and back in.
sudo usermod -aG input "$USER"

# Until the next reboot (or until a keyboard is replugged). No restart needed.
sudo setfacl -m "u:$USER:r" /dev/input/event*
```

**Understand what this grants before you run it.** It is not limited to this
editor, the way Input Monitoring is on macOS: every program running as your
user can then read every key typed on the machine. If that is not
acceptable, skip this step and accept Unverified.

Check that it worked:

```sh
cargo run --release -p hte-sysevents --example dump -- 10
```

Type a few keys while it runs. You should see `L0 hid: Active` at the top
and one `L0 hid` line per key press and release, naming your keyboard. If it
says `Inactive(...)` instead, the reason is in the parentheses. The editor
itself shows the same state in its top bar: **Hardware verification on**.

Hardware verification only reports itself on when *every* attached keyboard
is readable. If you used `setfacl` and later plug in another keyboard, run
it again.

## 6. Run

```sh
human-text-editor                      # opens the default document
human-text-editor path/to/My.htedoc    # or a document directory of your choice
```

Documents are directories. The default one is
`~/.local/share/Human Text Editor/Default.htedoc` (under `$XDG_DATA_HOME` if
you have set it). Everything stays in that directory.

## What is different from macOS

- The camera is not implemented; the microphone is (through ALSA).
- The keyboard shortcuts are still the macOS ones, so the ⌘ bindings are on
  the Super key.
- Keys remapped or injected through `/dev/uinput` (`keyd`, `kanata`,
  `ydotool`) are marked Unverified, because a remapper and an injector look
  the same to the kernel.
- See "Limits worth knowing" in the README for keyboard layouts, input
  methods and remote sessions.

## Updating

```sh
git pull
cargo build --release --locked
install -Dm755 target/release/human-text-editor ~/.local/bin/human-text-editor
```

## Uninstalling

```sh
rm ~/.local/bin/human-text-editor ~/.local/share/applications/human-text-editor.desktop
rm ~/.local/share/icons/hicolor/512x512/apps/human-text-editor.png
sudo gpasswd -d "$USER" input          # if you added yourself to the group
rm -r ~/.local/share/"Human Text Editor"   # your documents; only if you want them gone
```

## If something goes wrong

- **The build fails in `xattr` with `ENOATTR` not found.** The lockfile was
  not used or has been updated. Restore `Cargo.lock` from the repository and
  build with `--locked`.
- **The build fails in `alsa-sys`, or says `pkg-config` could not be
  found.** A package from step 2 is missing.
- **Nothing appears when you start it.** Started outside a graphical
  session (over SSH, on a console) the editor finds no display and waits
  without printing anything. Start it from the desktop session. If it still
  shows no window there, check that Vulkan works (`vulkaninfo --summary`,
  from `vulkan-tools`).
- **The top bar keeps saying "Enable hardware verification…".** Run the
  `dump` example from step 5 and read the reason it gives. After
  `usermod`, `id -nG` must list `input`; if it does not, you have not
  logged out and back in yet.
