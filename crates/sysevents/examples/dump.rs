//! Print keystroke events from every capture layer as they arrive.
//!
//! ```text
//! cargo run -p hte-sysevents --example dump -- [SECONDS] [--selftest]
//! ```
//!
//! Runs for SECONDS (default 5) and exits. It never asks for permission: if
//! Input Monitoring is not already granted (macOS), or the keyboards in
//! `/dev/input` are not readable (Linux), the layers that need it simply
//! report why they are inactive.
//!
//! `--selftest` additionally checks the application layer.
//!
//! * macOS: creates an `NSApplication`, delivers one key event addressed to
//!   this process only (nothing is typed into any other app), and checks
//!   that the AppKit monitor logs it and that `Capture::current_key_event`
//!   resolves to that same log entry.
//! * Linux: reports one key event the way a UI toolkit would and checks the
//!   same thing, and that it stops being current when the dispatch is over.

use hte_sysevents::{Capture, KeyPhase, Seq, clock, keymap};
use std::time::{Duration, Instant};

fn main() {
    let mut seconds = 5.0f64;
    let mut selftest = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--selftest" => selftest = true,
            other => match other.parse::<f64>() {
                Ok(value) if value >= 0.0 => seconds = value,
                _ => {
                    eprintln!("usage: dump [SECONDS] [--selftest]");
                    std::process::exit(2);
                }
            },
        }
    }

    let capture = Capture::start();
    let status = capture.status();
    println!("access: {:?}", status.access);
    println!("  L0 hid: {:?}", status.hid);
    println!("  L1 tap: {:?}", status.tap);
    println!("  L2 app: {:?}", status.app);
    if let Some(instructions) = capture.access_instructions() {
        println!("  {instructions}");
    }

    let mut ok = true;
    if selftest {
        ok = selftest::run(&capture);
    }

    println!("listening for {seconds} s (type something) ...");
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let mut last_seen: Seq = 0;
    loop {
        last_seen = print_new(&capture, last_seen);
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let totals = capture.log().totals();
    println!(
        "totals: hid={} tap={} app={}",
        totals.hid, totals.tap, totals.app
    );
    if !ok {
        std::process::exit(1);
    }
}

/// Print every event newer than `last_seen`, in the order it was recorded.
fn print_new(capture: &Capture, last_seen: Seq) -> Seq {
    let now = clock::uptime_ns();
    let age_ms = |t: u64| (now as i128 - t as i128) as f64 / 1e6;
    let mut lines: Vec<(Seq, String)> = Vec::new();
    capture.log().read(|view| {
        for e in view.hid.iter().filter(|e| e.seq > last_seen) {
            lines.push((
                e.seq,
                format!(
                    "L0 hid  t={:>16} ns (age {:>7.2} ms) usage {:#04x} {:<12} {}  [{} {:04x}:{:04x} {} built_in={} virtual={} id={:#x}]",
                    e.uptime_ns,
                    age_ms(e.uptime_ns),
                    e.usage,
                    keymap::usage_name(e.usage).unwrap_or("?"),
                    if e.pressed { "down" } else { "up  " },
                    e.device.product,
                    e.device.vendor_id,
                    e.device.product_id,
                    e.device.transport,
                    e.device.built_in,
                    e.device.virtual_device,
                    e.device.registry_id,
                ),
            ));
        }
        for e in view.tap.iter().filter(|e| e.seq > last_seen) {
            lines.push((
                e.seq,
                format!(
                    "L1 tap  t={:>16} ns (age {:>7.2} ms) key   {:#04x} {:<12} {}  [state={} pid={} uid={} kbtype={} repeat={} flags={:#x}]",
                    e.cg.uptime_ns,
                    age_ms(e.cg.uptime_ns),
                    e.keycode,
                    keymap::keycode_name(e.keycode).unwrap_or("?"),
                    phase(e.phase),
                    e.cg.source_state_id,
                    e.cg.source_pid,
                    e.cg.source_uid,
                    e.cg.keyboard_type,
                    e.cg.autorepeat,
                    e.cg.flags,
                ),
            ));
        }
        for e in view.app.iter().filter(|e| e.seq > last_seen) {
            lines.push((
                e.seq,
                format!(
                    "L2 app  t={:>16} ns (age {:>7.2} ms) key   {:#04x} {:<12} {}  [chars={:?} cg_t={:?} pid={:?}]",
                    e.uptime_ns,
                    age_ms(e.uptime_ns),
                    e.keycode,
                    keymap::keycode_name(e.keycode).unwrap_or("?"),
                    phase(e.phase),
                    e.characters,
                    e.cg.as_ref().map(|c| c.uptime_ns),
                    e.cg.as_ref().map(|c| c.source_pid),
                ),
            ));
        }
    });
    lines.sort_by_key(|(seq, _)| *seq);
    let mut newest = last_seen;
    for (seq, line) in lines {
        println!("#{seq:<5} {line}");
        newest = newest.max(seq);
    }
    newest
}

fn phase(phase: KeyPhase) -> &'static str {
    match phase {
        KeyPhase::Down => "down",
        KeyPhase::Up => "up  ",
        KeyPhase::FlagsChanged => "flag",
    }
}

#[cfg(target_os = "linux")]
mod selftest {
    use hte_sysevents::{Capture, KeyPhase, keymap};

    pub fn run(capture: &Capture) -> bool {
        let before = capture.log().totals().app;
        if capture.current_key_event().is_some() {
            println!("selftest: FAIL a key event is current before any was reported");
            return false;
        }

        // What a toolkit says when it is about to dispatch the F5 key.
        let wants_end = capture.toolkit_key_down("f5", None);
        let current = capture.current_key_event();
        let again = capture.current_key_event();
        let recorded_once = capture.log().totals().app == before + 1;
        capture.toolkit_dispatch_finished();
        let after_dispatch = capture.current_key_event();
        capture.toolkit_key_up("f5");

        match (&current, &again) {
            (Some(a), Some(b))
                if wants_end
                    && recorded_once
                    && a.seq != 0
                    && a.seq == b.seq
                    && a.phase == KeyPhase::Down
                    && keymap::keycode_name(a.keycode) == Some("F5")
                    && after_dispatch.is_none() =>
            {
                println!(
                    "selftest: OK   reported key logged as seq {} once; current_key_event \
                     resolved to it, and to nothing once the dispatch was over",
                    a.seq
                );
                true
            }
            _ => {
                println!(
                    "selftest: FAIL wants_end={wants_end} recorded_once={recorded_once} \
                     current={current:?} after_dispatch={after_dispatch:?}"
                );
                false
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod selftest {
    use hte_sysevents::{Capture, KeyPhase, clock};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEventMask};
    use objc2_core_graphics::CGEvent;
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};

    unsafe extern "C" {
        fn CGEventPostToPid(pid: i32, event: &CGEvent);
    }

    /// F20: a key with no text and no default meaning.
    const KEYCODE: u16 = 0x5A;

    pub fn run(capture: &Capture) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            println!("selftest: FAIL not on the main thread");
            return false;
        };
        let app = NSApplication::sharedApplication(mtm);
        let before = capture.log().totals().app;

        // Addressed to this pid only: it never enters the session event
        // stream, so no other application (and no event tap) sees it.
        let Some(event) = CGEvent::new_keyboard_event(None, KEYCODE, true) else {
            println!("selftest: FAIL could not create a keyboard CGEvent");
            return false;
        };
        let posted_at = clock::uptime_ns();
        // SAFETY: `event` is a valid CGEvent; the pid is our own.
        unsafe { CGEventPostToPid(std::process::id() as i32, &event) };

        // Pump the queue the way an application run loop does.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut delivered = false;
        while !delivered && std::time::Instant::now() < deadline {
            let until = NSDate::dateWithTimeIntervalSinceNow(0.1);
            // SAFETY: reading an immutable Foundation constant.
            let mode = unsafe { NSDefaultRunLoopMode };
            let Some(ns_event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                mode,
                true,
            ) else {
                continue;
            };
            let is_ours = ns_event.r#type() == objc2_app_kit::NSEventType::KeyDown
                && ns_event.keyCode() == KEYCODE;
            app.sendEvent(&ns_event); // local monitors run inside sendEvent
            delivered = is_ours;
        }
        if !delivered {
            println!("selftest: FAIL the key event never reached the application queue");
            return false;
        }

        // `NSApp.currentEvent` is still the event we just dequeued.
        let after = capture.log().totals().app;
        let current = capture.current_key_event();
        let again = capture.current_key_event();
        let recorded_once = after == before + 1 && capture.log().totals().app == after;
        match (&current, &again) {
            (Some(a), Some(b))
                if recorded_once
                    && a.seq != 0
                    && a.seq == b.seq
                    && a.phase == KeyPhase::Down
                    && a.keycode == KEYCODE =>
            {
                let cg = a.cg.as_ref();
                println!(
                    "selftest: OK   monitor logged seq {} once; current_key_event resolved to it",
                    a.seq
                );
                println!(
                    "selftest:      NSEvent t={} ns, CGEvent t={:?} ns, posted at ~{} ns (delta {:+.3} ms)",
                    a.uptime_ns,
                    cg.map(|c| c.uptime_ns),
                    posted_at,
                    (a.uptime_ns as i128 - posted_at as i128) as f64 / 1e6,
                );
                println!(
                    "selftest:      source pid={:?} (ours is {}), state={:?}  <- how an injected event looks",
                    cg.map(|c| c.source_pid),
                    std::process::id(),
                    cg.map(|c| c.source_state_id),
                );
                true
            }
            _ => {
                println!(
                    "selftest: FAIL app events before={before} after={after}; current={current:?}"
                );
                false
            }
        }
    }
}
