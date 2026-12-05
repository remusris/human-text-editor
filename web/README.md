# Web probe

An experiment, not a product: can the Human Text Editor's idea (every
character carries the record of the input that produced it) work in a
browser? TanStack Start and React, plus a small native companion.

```sh
pnpm install
pnpm companion     # builds companion/ (Rust; reuses crates/sysevents)
pnpm dev           # http://localhost:4517
```

Open the page and type, paste, dictate, drop. Add `?dom-only` to the address
to see what the page can tell with nothing native behind it.

## What is here

- `src/lib/capture.ts` – the page's half. It watches the DOM events on a
  text area and gives every character an input record: a key press, a paste,
  text with no key press behind it, or a change a script made.
- `src/lib/companion.ts`, `src/server/companion.ts`, `companion/` – the
  native half. The page reports each key event it received; the companion
  links it to the window server's event and the keyboard's report with the
  desktop editor's own correlator, and answers Hardware, Synthetic or
  Unverified. It never tells the page about a key the page did not receive.
- `src/lib/forge.ts` – the ways a script can put text in without typing.
- `src/routes/index.tsx` – the page.

The companion takes Input Monitoring from whatever started the dev server
(your terminal), as `cargo run` does for the desktop editor.

## Tests

All of them drive real browsers against the running dev server
(`PROBE_URL`, default `http://localhost:4517/`).

```sh
node tests/dom.mjs               # the page alone: Chromium, Firefox, WebKit
swiftc -O tests/inject.swift -o tests/.bin/inject
node tests/native.mjs            # keys posted by a program, into real windows
node tests/webhid.mjs            # what Chrome offers a page through WebHID
cargo test --release --manifest-path companion/Cargo.toml
```

`tests/native.mjs` opens Chromium, Google Chrome and WebKit windows and types
into them with `CGEventPostToPid` and `CGEventPost`. The second posts to
whichever application is frontmost, so it runs only while the browser is,
and not at all while the screen is locked. Results land in `tests/results/`.
