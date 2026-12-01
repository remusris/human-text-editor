//! Tests against the real microphone and camera.
//!
//! Ignored by default: they need devices and granted permissions, and they
//! turn the camera light on. Run them with
//!
//! ```text
//! cargo test -p hte-media --test devices -- --ignored --test-threads=1
//! ```
//!
//! A test binary has no Info.plist, so these cannot *request* permission;
//! they skip (and say so) when access has not been granted already.

use hte_media::{
    CaptureState, Config, MediaKind, MediaStatus, Permission, Recorder, clock, permission,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn root(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("hte-media-devices-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn wait_for(
    recorder: &Recorder,
    timeout: Duration,
    done: impl Fn(&MediaStatus) -> bool,
) -> MediaStatus {
    let deadline = Instant::now() + timeout;
    loop {
        let status = recorder.status();
        if done(&status) || Instant::now() >= deadline {
            return status;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn type_burst(recorder: &Recorder, keys: u32) -> Vec<hte_media::KeystrokeMedia> {
    (0..keys)
        .map(|_| {
            let media = recorder.keystroke(clock::uptime_ns());
            std::thread::sleep(Duration::from_millis(80));
            media
        })
        .collect()
}

#[test]
#[ignore = "needs a microphone with permission already granted"]
fn microphone_round_trip_and_restart() {
    if permission(MediaKind::Audio) != Permission::Authorized {
        eprintln!(
            "skipped: microphone permission is {:?}",
            permission(MediaKind::Audio)
        );
        return;
    }
    let root = root("audio");
    let recorder = Recorder::new(&root, Config::default());

    for round in 0..2u64 {
        recorder.set_audio(true);
        recorder.set_audio(true); // idempotent
        let status = wait_for(&recorder, Duration::from_secs(5), |s| {
            s.audio != CaptureState::Starting
        });
        assert_eq!(status.audio, CaptureState::On, "round {round}");
        assert!(status.audio_device.is_some());

        std::thread::sleep(Duration::from_millis(1200)); // fill the pre-roll
        let clips = type_burst(&recorder, 3);
        let first = clips[0].audio.expect("clip while on");
        assert_eq!(first.segment, round + 1);
        assert!(
            (900..=1000).contains(&first.offset_ms),
            "pre-roll was {} ms",
            first.offset_ms
        );
        assert!(
            clips
                .iter()
                .all(|c| c.audio.map(|a| a.segment) == Some(first.segment))
        );
        assert!(clips.iter().all(|c| c.video.is_none()));

        // Turning the device off closes the segment without waiting out the debounce.
        recorder.set_audio(false);
        assert_eq!(recorder.status().audio, CaptureState::Off);
        assert_eq!(recorder.keystroke(clock::uptime_ns()).audio, None);
        recorder.flush();
        let finished = recorder.take_finished();
        assert_eq!(finished.len(), 1, "round {round}");
        let segment = &finished[0];
        assert_eq!(segment.id, first.segment);
        assert_eq!(segment.keystroke_offsets_ms.len(), 3);
        assert!(segment.duration_ms >= 1100, "{} ms", segment.duration_ms);
        let wav = std::fs::metadata(root.join(&segment.path)).unwrap();
        let info = segment.audio.as_ref().unwrap();
        let expected = 44 + segment.duration_ms as u64 * info.sample_rate as u64 / 1000 * 2;
        assert!(
            wav.len().abs_diff(expected) <= info.sample_rate as u64 / 500,
            "{} vs {expected}",
            wav.len()
        );
    }
    assert!(recorder.take_error().is_none());
    drop(recorder);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
#[ignore = "needs a camera with permission already granted"]
fn camera_round_trip() {
    if permission(MediaKind::Video) != Permission::Authorized {
        eprintln!(
            "skipped: camera permission is {:?}",
            permission(MediaKind::Video)
        );
        return;
    }
    let root = root("video");
    let recorder = Recorder::new(&root, Config::default());
    recorder.set_video(true);
    let status = wait_for(&recorder, Duration::from_secs(15), |s| {
        s.video != CaptureState::Starting
    });
    assert_eq!(status.video, CaptureState::On);
    assert!(status.video_device.is_some());

    std::thread::sleep(Duration::from_millis(1200));
    let clips = type_burst(&recorder, 3);
    let first = clips[0].video.expect("clip while on");
    assert!(
        (900..=1000).contains(&first.offset_ms),
        "pre-roll was {} ms",
        first.offset_ms
    );

    // Let the debounce close the segment on its own this time.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut finished = Vec::new();
    while finished.is_empty() && Instant::now() < deadline {
        finished = recorder.take_finished();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(finished.len(), 1);
    let segment = &finished[0];
    assert_eq!(segment.kind, MediaKind::Video);
    // 1 s pre-roll + 160 ms of typing + 250 ms debounce.
    assert!(
        (1350..=1500).contains(&segment.duration_ms),
        "{} ms",
        segment.duration_ms
    );
    let info = segment.video.as_ref().unwrap();
    assert!(
        info.width.max(info.height) <= 640,
        "{}x{}",
        info.width,
        info.height
    );
    assert!(
        (15..=26).contains(&info.frames.len()),
        "{} frames",
        info.frames.len()
    );
    assert!(
        info.frames
            .windows(2)
            .all(|w| w[0].offset_ms <= w[1].offset_ms)
    );
    for frame in &info.frames {
        let jpeg = std::fs::read(root.join(&segment.path).join(&frame.file)).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    }

    recorder.set_video(false);
    assert_eq!(recorder.status().video, CaptureState::Off);
    drop(recorder);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
#[ignore = "needs a camera with permission already granted"]
fn dropping_while_devices_are_still_starting_does_not_hang() {
    let root = root("drop");
    let started = Instant::now();
    for _ in 0..3 {
        let recorder = Recorder::new(&root, Config::default());
        recorder.set_audio(true);
        recorder.set_video(true);
        std::thread::sleep(Duration::from_millis(50));
        recorder.set_video(false);
        recorder.set_video(true);
        drop(recorder);
    }
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    std::fs::remove_dir_all(&root).ok();
}
