//! Speaks JSON lines on stdin/stdout with the web app's server.
//!
//! The page is the application layer here, the way a UI toolkit is on Linux:
//! it reports each key event it received (`key`), and the companion links it
//! to the window server's event and the keyboard's report with the same
//! correlator the desktop editor uses. Nothing is volunteered: the companion
//! never says which keys were pressed, only what stands behind a key press
//! the page already knows about.
//!
//! ```text
//! -> {"id":1,"op":"status"}
//! <- {"id":1,"access":"Granted","hid":true,"tap":true,"uptime_us":...}
//! -> {"id":2,"op":"key","phase":"down","code":"KeyA","uptime_us":...,"repeat":false}
//! <- {"id":2,"seq":17}
//! -> {"id":3,"op":"resolve","seq":17}
//! <- {"id":3,"verdict":"Hardware","complete":true,"reasons":[...],"tap":{...},"hid":{...}}
//! ```

use hte_sysevents::correlate::{Correlator, Layers};
use hte_sysevents::{AppKeyEvent, Capture, KeyPhase, clock, keymap};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};

#[derive(Deserialize)]
struct Request {
    id: u64,
    op: String,
    #[serde(default)]
    phase: String,
    #[serde(default)]
    code: String,
    /// When the page's key event happened, on this machine's uptime clock.
    #[serde(default)]
    uptime_us: f64,
    /// How far off `uptime_us` may be (the page's clock is lined up with
    /// this one only to within a network round trip).
    #[serde(default)]
    slack_us: f64,
    #[serde(default)]
    repeat: bool,
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    on: bool,
}

fn main() {
    let capture = Capture::start();
    capture.set_listening(true);
    let mut state = State {
        correlator: Correlator::new(),
        slack_ns: HashMap::new(),
        unheard: HashSet::new(),
    };
    note_layers(&capture, &mut state.correlator);

    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = reply_to(&capture, &mut state, &line);
        if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}

/// The answer to one line from the server.
fn reply_to(capture: &Capture, state: &mut State, line: &str) -> Value {
    let value = match serde_json::from_str::<Value>(line) {
        Ok(value) => value,
        Err(error) => return json!({ "error": error.to_string() }),
    };
    // Read the id on its own first, so that an error about the rest of the
    // request still reaches whoever is waiting for it.
    let id = value.get("id").and_then(Value::as_u64);
    match serde_json::from_value::<Request>(value) {
        Ok(request) => handle(capture, state, request),
        Err(error) => match id {
            Some(id) => json!({ "id": id, "error": error.to_string() }),
            None => json!({ "error": error.to_string() }),
        },
    }
}

struct State {
    correlator: Correlator,
    /// Key-down seq -> the slack its timestamp was recorded with.
    slack_ns: HashMap<u64, u64>,
    /// Key-downs that arrived while nothing below the browser was being
    /// kept: what stood behind them was never seen, so cannot be judged.
    unheard: HashSet<u64>,
}

fn note_layers(capture: &Capture, correlator: &mut Correlator) -> Layers {
    let layers = Layers::from(&capture.status());
    correlator.note_layers(layers, clock::uptime_ns());
    layers
}

fn handle(capture: &Capture, state: &mut State, request: Request) -> Value {
    let id = request.id;
    let correlator = &mut state.correlator;
    match request.op.as_str() {
        "status" => {
            capture.ensure_started();
            let status = capture.status();
            note_layers(capture, correlator);
            json!({
                "id": id,
                "access": format!("{:?}", status.access),
                "hid": status.hid.is_active(),
                "tap": status.tap.is_active(),
                "hid_state": format!("{:?}", status.hid),
                "tap_state": format!("{:?}", status.tap),
                "listening": capture.is_listening(),
                "uptime_us": clock::uptime_ns() as f64 / 1e3,
            })
        }
        // For lining the page's clock up with this one.
        "now" => json!({ "id": id, "uptime_us": clock::uptime_ns() as f64 / 1e3 }),
        // The page is typed into / no longer typed into. While it is not,
        // nothing the keyboard reports is held.
        "listen" => {
            capture.set_listening(request.on);
            json!({ "id": id, "listening": capture.is_listening() })
        }
        "key" => {
            let phase = match request.phase.as_str() {
                "down" => KeyPhase::Down,
                "up" => KeyPhase::Up,
                other => return json!({ "id": id, "error": format!("unknown phase {other:?}") }),
            };
            let keycode = usage_for_code(&request.code)
                .and_then(keymap::keycode_for_usage)
                .unwrap_or(keymap::KEYCODE_UNKNOWN);
            // The event below this one happened first, and the correlator
            // holds it to that. Stamp ours at the latest it can have been,
            // so that an error in lining the clocks up cannot put it before
            // its own cause.
            let slack_ns = (request.slack_us * 1e3).clamp(0.0, 20e6) as u64;
            let seq = capture.log().record_app(AppKeyEvent {
                seq: 0,
                phase,
                keycode,
                uptime_ns: (request.uptime_us * 1e3).max(0.0) as u64 + slack_ns,
                modifier_flags: 0,
                characters: None,
                characters_ignoring_modifiers: None,
                is_repeat: request.repeat,
                window_number: 0,
                // The browser passes on nothing of the event's origin.
                cg: None,
            });
            if phase == KeyPhase::Down {
                if state.slack_ns.len() > 4096 {
                    state.slack_ns.clear();
                    state.unheard.clear();
                }
                state.slack_ns.insert(seq, slack_ns);
                if !capture.is_listening() {
                    // The page is being typed into after all. Listen from
                    // here on; this one key went by unseen.
                    state.unheard.insert(seq);
                    capture.set_listening(true);
                }
            }
            json!({ "id": id, "seq": seq, "keycode": keycode })
        }
        "resolve" => {
            if state.unheard.contains(&request.seq) {
                return json!({ "id": id, "verdict": "Unverified", "complete": true,
                    "reasons": ["The keyboard was not being listened to when this key was pressed"] });
            }
            let layers = note_layers(capture, correlator);
            let now = clock::uptime_ns();
            let resolution = capture
                .log()
                .read(|view| correlator.resolve(view, request.seq, layers, now));
            let Some(resolution) = resolution else {
                return json!({ "id": id, "verdict": "Unverified", "complete": true,
                    "reasons": ["The event left the capture log before it was correlated"] });
            };
            let chain = &resolution.chain;
            // The time the page gave, without the slack added to it.
            let slack_ns = state.slack_ns.get(&request.seq).copied().unwrap_or(0);
            let t_app = chain.app_down.uptime_ns as i128 - slack_ns as i128;
            let ms = |t: u64| (t as i128 - t_app) as f64 / 1e6;
            json!({
                "id": id,
                "verdict": format!("{:?}", resolution.verdict),
                "complete": resolution.complete,
                "reasons": resolution.reasons,
                "link": chain.hid_link.map(|link| format!("{link:?}")),
                "tap": chain.tap_down.as_ref().map(|tap| json!({
                    // Relative to the time the page gave for its key-down.
                    "dt_ms": ms(tap.uptime_ns()),
                    "source_pid": tap.cg.source_pid,
                    "source_state_id": tap.cg.source_state_id,
                    "autorepeat": tap.cg.autorepeat,
                })),
                "hid": chain.hid_down.as_ref().map(|hid| json!({
                    "dt_ms": ms(hid.uptime_ns),
                    "usage": hid.usage,
                    "product": hid.device.product,
                    "manufacturer": hid.device.manufacturer,
                    "transport": hid.device.transport,
                    "vendor_id": hid.device.vendor_id,
                    "product_id": hid.device.product_id,
                    "built_in": hid.device.built_in,
                    "virtual_device": hid.device.virtual_device,
                })),
                "dwell_ms": chain.dwell_ns().map(|ns| ns as f64 / 1e6),
            })
        }
        other => json!({ "id": id, "error": format!("unknown op {other:?}") }),
    }
}

/// The HID usage a DOM `KeyboardEvent.code` names. `code` is the physical
/// key, defined by the UI Events specification from the USB HID usage
/// tables, so this is a fixed table and not a guess about layouts.
fn usage_for_code(code: &str) -> Option<u32> {
    if let Some(letter) = code.strip_prefix("Key") {
        let c = letter.bytes().next()?;
        return (letter.len() == 1 && c.is_ascii_uppercase()).then(|| 0x04 + (c - b'A') as u32);
    }
    if let Some(digit) = code.strip_prefix("Digit") {
        let c = digit.bytes().next()?;
        return match (digit.len(), c) {
            (1, b'1'..=b'9') => Some(0x1E + (c - b'1') as u32),
            (1, b'0') => Some(0x27),
            _ => None,
        };
    }
    if let Some(digit) = code.strip_prefix("Numpad") {
        let c = digit.bytes().next();
        if let (1, Some(c @ b'0'..=b'9')) = (digit.len(), c) {
            return Some(if c == b'0' {
                0x62
            } else {
                0x59 + (c - b'1') as u32
            });
        }
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return match n {
            1..=12 => Some(0x3A + n - 1),
            13..=24 => Some(0x68 + n - 13),
            _ => None,
        };
    }
    Some(match code {
        "Enter" => 0x28,
        "Escape" => 0x29,
        "Backspace" => 0x2A,
        "Tab" => 0x2B,
        "Space" => 0x2C,
        "Minus" => 0x2D,
        "Equal" => 0x2E,
        "BracketLeft" => 0x2F,
        "BracketRight" => 0x30,
        "Backslash" => 0x31,
        "Semicolon" => 0x33,
        "Quote" => 0x34,
        "Backquote" => 0x35,
        "Comma" => 0x36,
        "Period" => 0x37,
        "Slash" => 0x38,
        "CapsLock" => 0x39,
        "PrintScreen" => 0x46,
        "ScrollLock" => 0x47,
        "Pause" => 0x48,
        "Insert" => 0x49,
        "Home" => 0x4A,
        "PageUp" => 0x4B,
        "Delete" => 0x4C,
        "End" => 0x4D,
        "PageDown" => 0x4E,
        "ArrowRight" => 0x4F,
        "ArrowLeft" => 0x50,
        "ArrowDown" => 0x51,
        "ArrowUp" => 0x52,
        // A Mac keypad's Clear key has the code NumLock, as on a PC.
        "NumLock" => 0x53,
        "NumpadDivide" => 0x54,
        "NumpadMultiply" => 0x55,
        "NumpadSubtract" => 0x56,
        "NumpadAdd" => 0x57,
        "NumpadEnter" => 0x58,
        "NumpadDecimal" => 0x63,
        "IntlBackslash" => 0x64,
        "ContextMenu" => 0x65,
        "NumpadEqual" => 0x67,
        "NumpadComma" => 0x85,
        "IntlRo" => 0x87,
        "KanaMode" => 0x88,
        "IntlYen" => 0x89,
        "Convert" => 0x8A,
        "NonConvert" => 0x8B,
        "Lang1" => 0x90,
        "Lang2" => 0x91,
        "ControlLeft" => 0xE0,
        "ShiftLeft" => 0xE1,
        "AltLeft" => 0xE2,
        "MetaLeft" => 0xE3,
        "ControlRight" => 0xE4,
        "ShiftRight" => 0xE5,
        "AltRight" => 0xE6,
        "MetaRight" => 0xE7,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    //! The correlator was written for an application that receives the
    //! system's own key event. Here the application is a browser page, which
    //! passes on only a key and a time. These check that the chain still
    //! closes from that, on the stack where there is a window-server layer.

    use super::*;
    use hte_sysevents::{CgKeyFields, HidDevice};
    use std::sync::Arc;
    use std::time::Duration;

    const MS: u64 = 1_000_000;
    const USAGE_A: u32 = 0x04;
    const KEY_A: u16 = 0x00;

    fn keyboard() -> Arc<HidDevice> {
        Arc::new(HidDevice {
            registry_id: 42,
            vendor_id: 0x05AC,
            product_id: 0x0343,
            product: "Apple Internal Keyboard / Trackpad".into(),
            manufacturer: "Apple".into(),
            transport: "SPI".into(),
            location_id: 0,
            built_in: true,
            virtual_device: false,
        })
    }

    fn cg(t: u64, source_pid: i64) -> CgKeyFields {
        CgKeyFields {
            uptime_ns: t,
            source_state_id: 1,
            source_pid,
            ..CgKeyFields::default()
        }
    }

    /// A companion with both low layers running, and a moment in the recent
    /// past that they were already running at.
    fn started() -> (Capture, State, u64) {
        let capture = Capture::disabled();
        capture.set_layers_for_test(true, true);
        capture.set_listening(true);
        let mut state = State {
            correlator: Correlator::new(),
            slack_ns: HashMap::new(),
            unheard: HashSet::new(),
        };
        note_layers(&capture, &mut state.correlator);
        std::thread::sleep(Duration::from_millis(30));
        let t = clock::uptime_ns() - 10 * MS;
        (capture, state, t)
    }

    fn ask(capture: &Capture, state: &mut State, request: Value) -> Value {
        handle(capture, state, serde_json::from_value(request).unwrap())
    }

    /// The page reports a key-down for KeyA stamped `page_ns`; the verdict.
    fn page_key(capture: &Capture, state: &mut State, page_ns: u64, slack_us: f64) -> Value {
        let key = ask(
            capture,
            state,
            json!({ "id": 1, "op": "key", "phase": "down", "code": "KeyA",
                "uptime_us": page_ns as f64 / 1e3, "slack_us": slack_us }),
        );
        assert_eq!(key["keycode"], KEY_A);
        ask(
            capture,
            state,
            json!({ "id": 2, "op": "resolve", "seq": key["seq"] }),
        )
    }

    #[test]
    fn a_key_the_keyboard_reported_is_hardware() {
        let (capture, mut state, t) = started();
        capture.log().record_hid(t, 7, USAGE_A, true, keyboard());
        capture
            .log()
            .record_tap(KeyPhase::Down, KEY_A, cg(t + MS / 10, 0));
        // The browser stamps the event a millisecond or so after the tap saw it.
        let reply = page_key(&capture, &mut state, t + 12 * MS / 10, 2500.0);
        assert_eq!(reply["verdict"], "Hardware", "{reply}");
        assert_eq!(
            reply["hid"]["product"],
            "Apple Internal Keyboard / Trackpad"
        );
        assert_eq!(reply["tap"]["source_pid"], 0);
        let dt = reply["hid"]["dt_ms"].as_f64().unwrap();
        assert!(
            (dt + 1.2).abs() < 0.01,
            "report is 1.2 ms before the page's stamp, got {dt}"
        );
    }

    #[test]
    fn a_page_clock_running_early_still_finds_the_keyboard_within_the_slack() {
        let (capture, mut state, t) = started();
        capture.log().record_hid(t, 7, USAGE_A, true, keyboard());
        capture
            .log()
            .record_tap(KeyPhase::Down, KEY_A, cg(t + MS / 10, 0));
        // Lined up 1 ms wrong: the page's stamp is before the event's cause.
        let reply = page_key(&capture, &mut state, t - MS, 2500.0);
        assert_eq!(reply["verdict"], "Hardware", "{reply}");
    }

    #[test]
    fn without_slack_an_early_page_clock_loses_the_chain() {
        let (capture, mut state, t) = started();
        capture.log().record_hid(t, 7, USAGE_A, true, keyboard());
        capture
            .log()
            .record_tap(KeyPhase::Down, KEY_A, cg(t + MS / 10, 0));
        let reply = page_key(&capture, &mut state, t - MS, 0.0);
        assert_ne!(reply["verdict"], "Hardware", "{reply}");
    }

    #[test]
    fn a_key_posted_by_a_program_is_synthetic() {
        let (capture, mut state, t) = started();
        capture.log().record_tap(KeyPhase::Down, KEY_A, cg(t, 4242));
        let reply = page_key(&capture, &mut state, t + MS, 2500.0);
        assert_eq!(reply["verdict"], "Synthetic", "{reply}");
        assert_eq!(reply["tap"]["source_pid"], 4242);
        assert!(reply["hid"].is_null());
    }

    #[test]
    fn a_key_nothing_below_the_browser_saw_is_synthetic_once_they_had_time_to() {
        let (capture, mut state, t) = started();
        let key = ask(
            &capture,
            &mut state,
            json!({ "id": 1, "op": "key", "phase": "down", "code": "KeyA",
                "uptime_us": t as f64 / 1e3, "slack_us": 2500.0 }),
        );
        let early = ask(
            &capture,
            &mut state,
            json!({ "id": 2, "op": "resolve", "seq": key["seq"] }),
        );
        assert_eq!(early["verdict"], "Pending", "{early}");
        std::thread::sleep(Duration::from_millis(420));
        let late = ask(
            &capture,
            &mut state,
            json!({ "id": 3, "op": "resolve", "seq": key["seq"] }),
        );
        assert_eq!(late["verdict"], "Synthetic", "{late}");
    }

    #[test]
    fn a_key_pressed_while_not_listening_is_not_judged() {
        let (capture, mut state, t) = started();
        capture.set_listening(false);
        let reply = page_key(&capture, &mut state, t, 2500.0);
        assert_eq!(reply["verdict"], "Unverified", "{reply}");
        assert!(
            capture.is_listening(),
            "a reported key turns listening back on"
        );
    }

    /// The numeric keypad types text too, and a keyboard reports it like
    /// any other key.
    #[test]
    fn a_keypad_key_the_keyboard_reported_is_hardware() {
        let (capture, mut state, t) = started();
        capture.log().record_hid(t, 7, 0x59, true, keyboard());
        capture
            .log()
            .record_tap(KeyPhase::Down, 0x53, cg(t + MS / 10, 0));
        let key = ask(
            &capture,
            &mut state,
            json!({ "id": 1, "op": "key", "phase": "down", "code": "Numpad1",
                "uptime_us": (t + 12 * MS / 10) as f64 / 1e3, "slack_us": 2500.0 }),
        );
        assert_eq!(key["keycode"], 0x53, "{key}");
        let reply = ask(
            &capture,
            &mut state,
            json!({ "id": 2, "op": "resolve", "seq": key["seq"] }),
        );
        assert_eq!(reply["verdict"], "Hardware", "{reply}");
    }

    /// The server matches replies to requests by id, so a request that
    /// cannot be read still gets its error back under its id, at once,
    /// rather than leaving the server to wait it out.
    #[test]
    fn a_request_that_cannot_be_read_is_answered_under_its_id() {
        let (capture, mut state, _) = started();
        let reply = reply_to(&capture, &mut state, r#"{"id":5,"op":"resolve","seq":-1}"#);
        assert_eq!(reply["id"], 5, "{reply}");
        assert!(reply["error"].is_string(), "{reply}");
        let reply = reply_to(
            &capture,
            &mut state,
            r#"{"id":6,"op":"key","uptime_us":"soon"}"#,
        );
        assert_eq!(reply["id"], 6, "{reply}");
        // Without an id there is nothing to answer to; still no panic.
        let reply = reply_to(&capture, &mut state, "not json");
        assert!(
            reply["error"].is_string() && reply.get("id").is_none(),
            "{reply}"
        );
    }

    #[test]
    fn dom_codes_name_hid_usages() {
        assert_eq!(usage_for_code("KeyA"), Some(0x04));
        assert_eq!(usage_for_code("KeyZ"), Some(0x1D));
        assert_eq!(usage_for_code("Digit1"), Some(0x1E));
        assert_eq!(usage_for_code("Digit0"), Some(0x27));
        assert_eq!(usage_for_code("Space"), Some(0x2C));
        assert_eq!(usage_for_code("Numpad1"), Some(0x59));
        assert_eq!(usage_for_code("Numpad9"), Some(0x61));
        assert_eq!(usage_for_code("Numpad0"), Some(0x62));
        assert_eq!(usage_for_code("NumpadDecimal"), Some(0x63));
        assert_eq!(usage_for_code("NumpadEnter"), Some(0x58));
        assert_eq!(usage_for_code("IntlBackslash"), Some(0x64));
        assert_eq!(usage_for_code("IntlYen"), Some(0x89));
        assert_eq!(usage_for_code("Home"), Some(0x4A));
        assert_eq!(usage_for_code("F1"), Some(0x3A));
        assert_eq!(usage_for_code("F12"), Some(0x45));
        assert_eq!(usage_for_code("F13"), Some(0x68));
        assert_eq!(usage_for_code("Keyboard"), None);
        assert_eq!(usage_for_code("Numpad"), None);
        assert_eq!(usage_for_code("NumpadX"), None);
        assert_eq!(usage_for_code("F0"), None);
        assert_eq!(usage_for_code("F25"), None);
        assert_eq!(usage_for_code("Fn"), None);
    }
}
