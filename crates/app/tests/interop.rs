//! The desktop app and the iOS app read each other's exports.
//!
//! Each side keeps one export it made in `fixtures/`, and each side's tests
//! open the other's. `fixtures/desktop.hte.json` is written by this file;
//! `fixtures/ios.hte.json` by the iOS core's tests (`ios/HTECore`). To write
//! them again after a change to the format, run both test suites with
//! `HTE_WRITE_FIXTURES=1`.

use hte_media::{AudioInfo, ClipRef, FrameInfo, KeystrokeMedia, MediaKind, Segment, VideoInfo};
use hte_sysevents::correlate::{HidLink, KeyChain, Verdict};
use hte_sysevents::{AppKeyEvent, CgKeyFields, HidDevice, HidKeyEvent, KeyPhase, TapKeyEvent};
use human_text_editor::doc::{Doc, Pos, Style};
use human_text_editor::export::{self, Identity, MediaFile, Payload, Source};
use human_text_editor::motion;
use human_text_editor::provenance::{GpuiKey, InputKind, Record, Trust};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn writing_fixtures() -> bool {
    std::env::var_os("HTE_WRITE_FIXTURES").is_some()
}

/// A key that exists only to sign the fixture, so that its bytes and its
/// fingerprint never change.
fn fixture_identity() -> Identity {
    // Tests run side by side: each call gets a directory of its own.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hte-interop-key-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("signing.key");
    fs::write(&path, "07".repeat(32)).unwrap();
    let identity = Identity::load_or_create(&path).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    identity
}

/// A key press with every layer of the macOS stack behind it.
fn hardware_chain(t: u64) -> KeyChain {
    let cg = CgKeyFields {
        uptime_ns: t,
        flags: 0x100,
        autorepeat: false,
        keyboard_type: 106,
        source_state_id: 1,
        source_pid: 0,
        source_uid: 0,
        source_user_data: 0,
    };
    let device = Arc::new(HidDevice {
        registry_id: 0x1_0000_0A2B,
        vendor_id: 0x05AC,
        product_id: 0x0342,
        product: "Apple Internal Keyboard / Trackpad".into(),
        manufacturer: "Apple Inc.".into(),
        transport: "FIFO".into(),
        location_id: 0xFA,
        built_in: true,
        virtual_device: false,
    });
    let app = |phase, at| AppKeyEvent {
        seq: 3,
        phase,
        keycode: 0x04,
        uptime_ns: at + 900_000,
        modifier_flags: 0x100,
        characters: Some("h".into()),
        characters_ignoring_modifiers: Some("h".into()),
        is_repeat: false,
        window_number: 42,
        cg: Some(CgKeyFields {
            uptime_ns: at,
            ..cg.clone()
        }),
    };
    KeyChain {
        app_down: app(KeyPhase::Down, t),
        tap_down: Some(TapKeyEvent {
            seq: 2,
            phase: KeyPhase::Down,
            keycode: 0x04,
            cg: cg.clone(),
        }),
        hid_down: Some(HidKeyEvent {
            seq: 1,
            uptime_ns: t - 300_000,
            usage_page: 0x07,
            usage: 0x0B,
            pressed: true,
            device: device.clone(),
        }),
        hid_link: Some(HidLink::Exact),
        app_up: Some(app(KeyPhase::Up, t + 80_000_000)),
        tap_up: None,
        hid_up: Some(HidKeyEvent {
            seq: 4,
            uptime_ns: t + 79_700_000,
            usage_page: 0x07,
            usage: 0x0B,
            pressed: false,
            device,
        }),
    }
}

/// An export as the desktop app writes one: a typed character with its full
/// chain and media, a paste, and text with no key press behind it.
fn desktop_payload() -> Payload {
    let t = 5_000_000_000u64;
    let record = |id, kind, action: &str, text: &str| Record {
        id,
        kind,
        action: action.into(),
        text: text.into(),
        unix_ms: 1_800_000_000_000 + id,
        handled_uptime_ns: t + id * 200_000_000,
        gpui: None,
        chain: None,
        verdict: Verdict::Unverified,
        reasons: Vec::new(),
        media: KeystrokeMedia::default(),
    };
    let records = vec![
        Record {
            gpui: Some(GpuiKey {
                keystroke: "h".into(),
                key_char: Some("h".into()),
                uptime_ns: t + 1_000_000,
            }),
            chain: Some(hardware_chain(t)),
            verdict: Verdict::Hardware,
            reasons: vec!["Reported by Apple Internal Keyboard / Trackpad".into()],
            media: KeystrokeMedia {
                audio: Some(ClipRef {
                    segment: 1,
                    offset_ms: 1000,
                }),
                video: Some(ClipRef {
                    segment: 1,
                    offset_ms: 1000,
                }),
                motion: None,
            },
            ..record(1, InputKind::Key, "insert", "h")
        },
        record(2, InputKind::Paste, "paste", "ello, wörld"),
        record(3, InputKind::NoKeyEvent, "insert", "🙂 e\u{301}"),
    ];

    let mut doc = Doc::new();
    let mut at = doc.insert(Pos::new(0, 0), "h", Style::BOLD, 1);
    at = doc.insert(at, "ello, wörld", Style::NONE, 2);
    at = doc.split(at, 3);
    // An emoji outside the BMP and a combining mark: offsets in the file
    // count characters, and each side has to count them the same way.
    doc.insert(
        at,
        "🙂 e\u{301}",
        Style::ITALIC.with(Style::UNDERLINE, true),
        3,
    );

    let segments = vec![
        Segment {
            id: 1,
            kind: MediaKind::Audio,
            start_uptime_ns: t - 1_000_000_000,
            start_unix_ms: 1_799_999_999_000,
            duration_ms: 1250,
            keystroke_offsets_ms: vec![1000],
            path: "audio/000001.wav".into(),
            audio: Some(AudioInfo {
                sample_rate: 8000,
                channels: 1,
                peaks: vec![0.0, 0.25, 0.5],
            }),
            video: None,
            motion: None,
        },
        Segment {
            id: 1,
            kind: MediaKind::Video,
            start_uptime_ns: t - 1_000_000_000,
            start_unix_ms: 1_799_999_999_000,
            duration_ms: 1250,
            keystroke_offsets_ms: vec![1000],
            path: "video/000001".into(),
            audio: None,
            video: Some(VideoInfo {
                width: 640,
                height: 360,
                frames: vec![
                    FrameInfo {
                        offset_ms: 0,
                        file: "0000.jpg".into(),
                    },
                    FrameInfo {
                        offset_ms: 990,
                        file: "0001.jpg".into(),
                    },
                ],
            }),
            motion: None,
        },
    ];
    let file = |path: &str, bytes: &[u8]| MediaFile {
        path: path.into(),
        data: base64(bytes),
    };
    Payload {
        title: "Desktop fixture".into(),
        exported_unix_ms: 1_800_000_001_000,
        app_version: "0.1.0".into(),
        doc,
        records,
        segments,
        media_included: true,
        media: vec![
            file("audio/000001.wav", b"RIFF-not-really-audio"),
            file("video/000001/0000.jpg", b"\xFF\xD8frame-0"),
            file("video/000001/0001.jpg", b"\xFF\xD8frame-1"),
        ],
        source: Some(Source {
            platform: "macos".into(),
            ..Source::default()
        }),
    }
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The desktop's fixture is exactly what this code writes today. If this
/// fails the format changed: check that the iOS app still reads it, then
/// write the fixture again.
#[test]
fn desktop_fixture_is_what_the_desktop_writes() {
    let bytes = export::to_bytes(&desktop_payload(), &fixture_identity()).unwrap();
    let path = fixtures().join("desktop.hte.json");
    if writing_fixtures() {
        fs::create_dir_all(fixtures()).unwrap();
        fs::write(&path, &bytes).unwrap();
    }
    let on_disk = fs::read(&path).expect("fixtures/desktop.hte.json (see the top of this file)");
    assert!(
        on_disk == bytes,
        "fixtures/desktop.hte.json is not what the desktop app writes any more"
    );
    let verified = export::from_bytes(&on_disk).unwrap();
    assert_eq!(verified.payload, desktop_payload());
    assert_eq!(verified.fingerprint, fixture_identity().fingerprint());
}

/// An export made by the iOS app's own code opens here, with everything in
/// it understood: on-screen keyboard records, motion, and the phone's audio
/// and video.
#[test]
fn an_ios_export_opens_on_the_desktop() {
    let path = fixtures().join("ios.hte.json");
    let verified = export::read(&path).expect("fixtures/ios.hte.json (see the top of this file)");
    let payload = &verified.payload;
    assert_eq!(payload.title, "iOS fixture");
    assert!(payload.source.as_ref().is_some_and(Source::is_ios));
    assert_eq!(
        payload.source.as_ref().unwrap().label(),
        "iPhone17,1 · iOS 27.0"
    );
    // The key the iOS tests sign with.
    assert_eq!(verified.fingerprint, "DBC2-9825-1C51-321B-7266");

    // The text, and which input each character came from.
    let text: Vec<String> = payload.doc.blocks.iter().map(|b| b.text()).collect();
    assert_eq!(text, ["Hi 🙂", "pasted"]);
    let trust = |block: usize, offset: usize| {
        let id = payload.doc.blocks[block].cells[offset].origin;
        payload
            .records
            .iter()
            .find(|r| r.id == id)
            .map_or(Trust::Unknown, Record::trust)
    };
    assert_eq!(trust(0, 0), Trust::Touch);
    assert_eq!(trust(0, 3), Trust::Touch);
    assert_eq!(trust(1, 0), Trust::Pasted);
    assert!(payload.doc.blocks[0].cells[0].style.contains(Style::BOLD));

    // A tap: no key event, and all three kinds of media around it.
    let tap = payload
        .records
        .iter()
        .find(|r| r.kind == InputKind::Touch && r.text == "H")
        .unwrap();
    assert!(tap.chain.is_none());
    assert_eq!(tap.action, "insert");
    let (audio, video, motion_clip) = (
        tap.media.audio.unwrap(),
        tap.media.video.unwrap(),
        tap.media.motion.unwrap(),
    );
    assert_eq!(audio.offset_ms, 1000);
    assert_eq!(video.offset_ms, 1000);
    assert_eq!(motion_clip.offset_ms, 1000);

    // A hardware keyboard on the phone: an application-level key event only.
    let key = payload
        .records
        .iter()
        .find(|r| r.kind == InputKind::Key)
        .unwrap();
    let chain = key.chain.as_ref().unwrap();
    assert_eq!(chain.app_down.keycode, 0x22); // I
    assert_eq!(chain.app_down.characters.as_deref(), Some("i"));
    assert!(chain.hid_down.is_none() && chain.tap_down.is_none());
    assert_eq!(chain.dwell_ns(), Some(70_000_000));
    assert_eq!(key.verdict, Verdict::Unverified);
    assert_eq!(key.trust(), Trust::Unverified);

    // The media: every segment's files are embedded and are what they say.
    assert!(payload.media_included);
    let kinds: Vec<MediaKind> = payload.segments.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [MediaKind::Audio, MediaKind::Video, MediaKind::Motion]
    );
    let extracted = export::ExtractedMedia::new(payload).unwrap();
    for segment in &payload.segments {
        match segment.kind {
            MediaKind::Audio => {
                let info = segment.audio.as_ref().unwrap();
                let wav = fs::read(extracted.dir().join(&segment.path)).unwrap();
                assert_eq!(&wav[..4], b"RIFF");
                // 16-bit mono: two bytes a sample after the 44-byte header.
                let samples = (wav.len() - 44) / 2;
                assert_eq!(
                    samples as u64 * 1000 / info.sample_rate as u64,
                    segment.duration_ms as u64
                );
                assert_eq!(
                    info.peaks.len(),
                    samples.div_ceil(info.sample_rate as usize / 100)
                );
            }
            MediaKind::Video => {
                let info = segment.video.as_ref().unwrap();
                assert!(!info.frames.is_empty());
                for frame in &info.frames {
                    let jpeg =
                        fs::read(extracted.dir().join(&segment.path).join(&frame.file)).unwrap();
                    assert_eq!(&jpeg[..2], b"\xFF\xD8");
                }
            }
            MediaKind::Motion => {
                let info = segment.motion.as_ref().unwrap();
                assert_eq!(info.sample_rate, 100);
                let samples = motion::read(&extracted.dir().join(&segment.path)).unwrap();
                assert_eq!(samples.len(), info.samples as usize);
                assert_eq!(samples.sample_rate, 100);
                // The fixture's phone lies still, then is tapped at the key
                // press: the trace has to show exactly that.
                let trace = motion::Trace::new(&samples);
                let (at_key, _) = trace.peak_near(motion_clip.offset_ms as f32);
                let (elsewhere, _) = trace.peak_near(300.);
                assert!(at_key > 0.15, "no jolt at the key press: {at_key}");
                assert!(
                    elsewhere < 0.02,
                    "movement where there was none: {elsewhere}"
                );
            }
        }
    }
}

/// Exports written before the iOS app existed have no `source` and no
/// motion: they still open, and still say nothing about either.
#[test]
fn exports_without_the_new_fields_still_open() {
    let mut old = desktop_payload();
    old.source = None;
    let bytes = export::to_bytes(&old, &fixture_identity()).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(!text.contains("\"source\""));
    assert!(!text.contains("motion"), "a desktop export mentions motion");
    assert_eq!(export::from_bytes(&bytes).unwrap().payload, old);
}
