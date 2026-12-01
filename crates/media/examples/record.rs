//! Exercise the recorder without an editor: turn devices on, fire simulated
//! keystroke bursts, print what gets recorded.
//!
//! ```text
//! cargo run -p hte-media --example record -- --audio --video --seconds 6
//! ```
//!
//! Flags: `--audio`, `--video`, `--seconds N` (default 6), `--out DIR`
//! (default: a fresh directory under the system temp dir), `--play` (play the
//! first audio segment back at the end).
//!
//! Exits on its own. If a permission prompt is never answered the device
//! simply stays in `Starting` and the run ends with nothing recorded for it.

use hte_media::{
    CaptureState, Config, MediaKind, MediaStatus, Recorder, Segment, clock, permission, play_audio,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Options {
    audio: bool,
    video: bool,
    seconds: u64,
    out: PathBuf,
    play: bool,
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        audio: false,
        video: false,
        seconds: 6,
        out: std::env::temp_dir().join(format!("hte-media-record-{}", std::process::id())),
        play: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--audio" => options.audio = true,
            "--video" => options.video = true,
            "--play" => options.play = true,
            "--seconds" => {
                let value = args.next().ok_or("--seconds needs a number")?;
                options.seconds = value
                    .parse()
                    .map_err(|_| format!("bad --seconds: {value}"))?;
            }
            "--out" => options.out = args.next().ok_or("--out needs a directory")?.into(),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if !options.audio && !options.video {
        return Err("nothing to record: pass --audio and/or --video".into());
    }
    Ok(options)
}

fn describe(state: &CaptureState) -> String {
    match state {
        CaptureState::Off => "off".into(),
        CaptureState::Starting => "starting".into(),
        CaptureState::On => "on".into(),
        CaptureState::Failed(reason) => format!("FAILED: {reason}"),
    }
}

fn print_status_changes(t0: Instant, previous: &mut Option<MediaStatus>, current: MediaStatus) {
    let stamp = t0.elapsed().as_secs_f32();
    let changed = |pick: fn(&MediaStatus) -> (&CaptureState, &Option<String>)| {
        previous.as_ref().is_none_or(|p| pick(p) != pick(&current))
    };
    if changed(|s| (&s.audio, &s.audio_device)) {
        let device = current.audio_device.as_deref().unwrap_or("-");
        println!(
            "[{stamp:6.2}s] audio: {} (device: {device})",
            describe(&current.audio)
        );
    }
    if changed(|s| (&s.video, &s.video_device)) {
        let device = current.video_device.as_deref().unwrap_or("-");
        println!(
            "[{stamp:6.2}s] video: {} (device: {device})",
            describe(&current.video)
        );
    }
    *previous = Some(current);
}

fn print_segment(t0: Instant, segment: &Segment) {
    let stamp = t0.elapsed().as_secs_f32();
    let detail = match (&segment.audio, &segment.video) {
        (Some(audio), _) => format!(
            "{} Hz, {} ch, {} peaks (max {:.3})",
            audio.sample_rate,
            audio.channels,
            audio.peaks.len(),
            audio.peaks.iter().copied().fold(0.0f32, f32::max),
        ),
        (_, Some(video)) => format!(
            "{}x{}, {} frames at {:?} ms",
            video.width,
            video.height,
            video.frames.len(),
            video.frames.iter().map(|f| f.offset_ms).collect::<Vec<_>>(),
        ),
        _ => "no media info".into(),
    };
    println!(
        "[{stamp:6.2}s] segment {:?} #{}: {} ms, keystrokes at {:?} ms, {} -- {detail}",
        segment.kind,
        segment.id,
        segment.duration_ms,
        segment.keystroke_offsets_ms,
        segment.path.display(),
    );
}

fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!(
                "{message}\nusage: record [--audio] [--video] [--seconds N] [--out DIR] [--play]"
            );
            std::process::exit(2);
        }
    };
    println!("writing to {}", options.out.display());
    println!(
        "permission: microphone {:?}, camera {:?}",
        permission(MediaKind::Audio),
        permission(MediaKind::Video)
    );

    let recorder = Recorder::new(&options.out, Config::default());
    recorder.set_audio(options.audio);
    recorder.set_video(options.video);

    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs(options.seconds);
    let mut status = None;
    let mut segments: Vec<Segment> = Vec::new();
    let mut keystrokes = 0u32;
    let mut with_audio = 0u32;
    let mut with_video = 0u32;

    // Give the devices a moment (and the ring buffers some pre-roll), then
    // type: bursts of 5 keys 80 ms apart with a 600 ms pause between bursts.
    let mut next_key = t0 + Duration::from_millis(1500);
    let mut key_in_burst = 0;
    while Instant::now() < deadline {
        print_status_changes(t0, &mut status, recorder.status());
        for segment in recorder.take_finished() {
            print_segment(t0, &segment);
            segments.push(segment);
        }
        if Instant::now() >= next_key {
            let media = recorder.keystroke(clock::uptime_ns());
            keystrokes += 1;
            with_audio += media.audio.is_some() as u32;
            with_video += media.video.is_some() as u32;
            println!(
                "[{:6.2}s] key {keystrokes}: audio {:?}, video {:?}, level {:.3}",
                t0.elapsed().as_secs_f32(),
                media.audio.map(|c| (c.segment, c.offset_ms)),
                media.video.map(|c| (c.segment, c.offset_ms)),
                recorder.audio_level(),
            );
            key_in_burst = (key_in_burst + 1) % 5;
            let gap = if key_in_burst == 0 { 600 } else { 80 };
            next_key += Duration::from_millis(gap);
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    recorder.flush();
    print_status_changes(t0, &mut status, recorder.status());
    for segment in recorder.take_finished() {
        print_segment(t0, &segment);
        segments.push(segment);
    }
    if let Some(error) = recorder.take_error() {
        println!("writer error: {error}");
    }
    println!(
        "{keystrokes} keystrokes ({with_audio} with audio, {with_video} with video), {} segments",
        segments.len()
    );

    if options.play {
        match segments.iter().find(|s| s.audio.is_some()) {
            Some(segment) => match play_audio(&options.out, segment, 0, segment.duration_ms) {
                Ok(playback) => {
                    println!(
                        "playing audio segment #{} ({} ms)...",
                        segment.id, segment.duration_ms
                    );
                    let started = Instant::now();
                    while !playback.is_finished() && started.elapsed() < Duration::from_secs(10) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    println!(
                        "playback finished after {} ms",
                        started.elapsed().as_millis()
                    );
                }
                Err(error) => println!("playback failed: {error}"),
            },
            None => println!("no audio segment to play"),
        }
    }

    let stopping = Instant::now();
    drop(recorder);
    println!("devices released in {} ms", stopping.elapsed().as_millis());
}
