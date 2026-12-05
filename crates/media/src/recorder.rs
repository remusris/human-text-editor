//! The public [`Recorder`]: device lifecycle around the shared segmenters.

use crate::shared::{Shared, lock};
use crate::{CaptureState, Config, KeystrokeMedia, MediaStatus, Segment, audio, video, writer};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

/// How long [`Recorder::flush`] waits for the writer before giving up.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// Owns the capture devices, their pre-roll buffers and the segment writer.
///
/// `Send + Sync`: every method takes `&self` and may be called from any
/// thread. Dropping it stops the devices, writes out whatever is open and
/// joins its threads.
pub struct Recorder {
    shared: Arc<Shared>,
    workers: Mutex<Workers>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Workers {
    audio: Option<Worker>,
    video: Option<Worker>,
    /// Workers told to stop whose threads have not been joined yet.
    retired: Vec<JoinHandle<()>>,
}

/// A device thread. It holds the device open until `stop` is set.
struct Worker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl Workers {
    fn retire(&mut self, worker: Option<Worker>) {
        if let Some(worker) = worker {
            worker.stop.store(true, Ordering::Relaxed);
            worker.handle.thread().unpark();
            self.retired.push(worker.handle);
        }
        // Reap the ones that are already done so the list stays short.
        let (done, running): (Vec<_>, Vec<_>) = self
            .retired
            .drain(..)
            .partition(|handle| handle.is_finished());
        self.retired = running;
        for handle in done {
            let _ = handle.join();
        }
    }
}

fn spawn_worker(
    name: &str,
    body: impl FnOnce(Arc<AtomicBool>) + Send + 'static,
) -> std::io::Result<Worker> {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let handle = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || body(thread_stop))?;
    Ok(Worker { stop, handle })
}

impl Recorder {
    /// Creates a recorder writing under `root` (`root/audio`, `root/video`).
    /// Opens no device and asks for no permission.
    pub fn new(root: impl Into<PathBuf>, config: Config) -> Self {
        let (jobs_tx, jobs_rx) = mpsc::channel();
        let shared = Shared::new(root.into(), &config, jobs_tx);
        let writer_shared = shared.clone();
        let writer = std::thread::Builder::new()
            .name("hte-media-writer".into())
            .spawn(move || writer::run(writer_shared, jobs_rx))
            .map_err(|e| shared.set_error(format!("could not start the media writer: {e}")))
            .ok();
        Self {
            shared,
            workers: Mutex::new(Workers::default()),
            writer: Mutex::new(writer),
        }
    }

    /// Turn microphone capture on or off. Returns immediately; progress and
    /// failures (including a denied permission prompt) show up in
    /// [`Recorder::status`]. Turning it off closes any open audio segment.
    ///
    /// Turning it on again after a failure retries.
    pub fn set_audio(&self, on: bool) {
        let mut workers = lock(&self.workers);
        if on {
            let Some(generation) = lock(&self.shared.audio).turn_on() else {
                return;
            };
            let previous = workers.audio.take();
            workers.retire(previous);
            let shared = self.shared.clone();
            match spawn_worker("hte-media-audio", move |stop| {
                audio::run(shared, generation, stop)
            }) {
                Ok(worker) => workers.audio = Some(worker),
                Err(e) => self.shared.fail_audio(
                    generation,
                    format!("Could not start the capture thread: {e}"),
                ),
            }
        } else {
            let closed = lock(&self.shared.audio).turn_off();
            let previous = workers.audio.take();
            workers.retire(previous);
            self.shared.reset_level();
            if let Some(closed) = closed {
                self.shared.submit_audio(closed);
            }
        }
    }

    /// Turn camera capture on or off. Same contract as [`Recorder::set_audio`].
    pub fn set_video(&self, on: bool) {
        let mut workers = lock(&self.workers);
        if on {
            let Some(generation) = lock(&self.shared.video).turn_on() else {
                return;
            };
            let previous = workers.video.take();
            workers.retire(previous);
            let shared = self.shared.clone();
            match spawn_worker("hte-media-video", move |stop| {
                video::run(shared, generation, stop)
            }) {
                Ok(worker) => workers.video = Some(worker),
                Err(e) => self.shared.fail_video(
                    generation,
                    format!("Could not start the capture thread: {e}"),
                ),
            }
        } else {
            let closed = lock(&self.shared.video).turn_off();
            let previous = workers.video.take();
            workers.retire(previous);
            if let Some(closed) = closed {
                self.shared.submit_video(closed);
            }
        }
    }

    pub fn status(&self) -> MediaStatus {
        let (audio, audio_device) = {
            let track = lock(&self.shared.audio);
            (track.state.clone(), track.device.clone())
        };
        let (video, video_device) = {
            let track = lock(&self.shared.video);
            (track.state.clone(), track.device.clone())
        };
        MediaStatus {
            audio,
            video,
            audio_device,
            video_device,
        }
    }

    /// Report a keystroke at `uptime_ns`. Opens a segment (with pre-roll) for
    /// each active capture kind, or extends the open one, and says where the
    /// keystroke sits in it. Cheap and non-blocking; call it for every key.
    ///
    /// A kind only yields a [`crate::ClipRef`] while its state is
    /// [`CaptureState::On`] and data is actually flowing.
    pub fn keystroke(&self, uptime_ns: u64) -> KeystrokeMedia {
        let (audio, closed) = lock(&self.shared.audio).keystroke(uptime_ns);
        self.shared.submit_audio(closed);
        let (video, closed) = lock(&self.shared.video).keystroke(uptime_ns);
        self.shared.submit_video(closed);
        KeystrokeMedia {
            audio,
            video,
            motion: None,
        }
    }

    /// Segments that finished being written since the last call.
    ///
    /// A segment closes 250 ms after its last keystroke and shows up here a
    /// few milliseconds later. A [`crate::ClipRef`] whose segment never shows
    /// up belongs to a segment that ended with no media in it (the device
    /// stopped delivering right after the keystroke).
    pub fn take_finished(&self) -> Vec<Segment> {
        self.shared.take_finished()
    }

    /// Close any open segments now and block until everything is on disk.
    /// Call before quitting.
    pub fn flush(&self) {
        let closed = lock(&self.shared.audio).flush();
        self.shared.submit_audio(closed);
        let closed = lock(&self.shared.video).flush();
        self.shared.submit_video(closed);
        if lock(&self.writer).is_some() && !self.shared.wait_drained(FLUSH_TIMEOUT) {
            self.shared
                .set_error("timed out waiting for media segments to be written".into());
        }
    }

    /// Most recent microphone peak level, 0.0..=1.0 (for a level meter).
    pub fn audio_level(&self) -> f32 {
        match lock(&self.shared.audio).state {
            CaptureState::On => self.shared.level(),
            _ => 0.0,
        }
    }

    /// The most recent background failure (a segment that could not be
    /// written, ...), if any since the last call. Device failures are
    /// reported through [`Recorder::status`] instead.
    pub fn take_error(&self) -> Option<String> {
        self.shared.take_error()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.set_audio(false);
        self.set_video(false);
        self.flush();
        self.shared.stop_writer();
        if let Some(writer) = lock(&self.writer).take() {
            let _ = writer.join();
        }
        let retired = std::mem::take(&mut lock(&self.workers).retired);
        for handle in retired {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::AudioChunk;
    use crate::{ClipRef, MediaKind};

    const MS: u64 = 1_000_000;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hte-media-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn recorder_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Recorder>();
    }

    #[test]
    fn idle_recorder_does_nothing_and_shuts_down_cleanly() {
        let root = temp_root("idle");
        let recorder = Recorder::new(&root, Config::default());
        assert_eq!(
            recorder.status(),
            MediaStatus {
                audio: CaptureState::Off,
                video: CaptureState::Off,
                audio_device: None,
                video_device: None
            }
        );
        assert_eq!(
            recorder.keystroke(crate::clock::uptime_ns()),
            KeystrokeMedia::default()
        );
        assert!(recorder.take_finished().is_empty());
        assert_eq!(recorder.audio_level(), 0.0);
        recorder.set_audio(false);
        recorder.set_video(false);
        recorder.flush();
        drop(recorder);
        assert!(!root.exists(), "nothing is written without capture");
    }

    /// Drives the whole pipeline behind the public API with synthetic audio
    /// in place of a microphone: keystrokes -> segments -> files on disk.
    #[test]
    fn end_to_end_with_injected_audio() {
        let root = temp_root("e2e");
        let config = Config {
            first_audio_segment: 7,
            ..Config::default()
        };
        let recorder = Recorder::new(&root, config);

        // Stand in for `set_audio(true)` + a device delivering data.
        let generation = lock(&recorder.shared.audio).turn_on().unwrap();
        assert_eq!(recorder.status().audio, CaptureState::Starting);
        let rate = 8_000u32;
        let feed = |from_ms: u64, to_ms: u64| {
            let mut t = from_ms;
            while t < to_ms {
                recorder.shared.push_audio(
                    generation,
                    AudioChunk {
                        start_ns: t * MS,
                        end_ns: (t + 10) * MS,
                        sample_rate: rate,
                        samples: vec![(t % 100) as i16 * 100; 80].into(),
                    },
                );
                t += 10;
            }
        };

        feed(0, 3_000);
        assert_eq!(recorder.status().audio, CaptureState::On);
        let a = recorder.keystroke(3_000 * MS);
        feed(3_000, 3_100);
        let b = recorder.keystroke(3_100 * MS);
        feed(3_100, 4_000); // > 250 ms of quiet: the segment closes
        let c = recorder.keystroke(4_000 * MS);
        feed(4_000, 4_100);

        assert_eq!(
            a.audio,
            Some(ClipRef {
                segment: 7,
                offset_ms: 1000
            })
        );
        assert_eq!(
            b.audio,
            Some(ClipRef {
                segment: 7,
                offset_ms: 1100
            })
        );
        assert_eq!(
            c.audio,
            Some(ClipRef {
                segment: 8,
                offset_ms: 1000
            })
        );
        assert_eq!((a.video, b.video, c.video), (None, None, None));

        // `flush` closes the second segment early and waits for the writer.
        recorder.flush();
        let mut finished = recorder.take_finished();
        finished.sort_by_key(|s| s.id);
        assert_eq!(finished.len(), 2);
        assert!(recorder.take_finished().is_empty());

        let first = &finished[0];
        assert_eq!((first.id, first.kind), (7, MediaKind::Audio));
        assert_eq!(first.start_uptime_ns, 2_000 * MS);
        assert_eq!(first.duration_ms, 1_350); // 1 s pre-roll + 100 ms + 250 ms
        assert_eq!(first.keystroke_offsets_ms, vec![1000, 1100]);
        assert_eq!(first.path, PathBuf::from("audio/000007.wav"));
        let info = first.audio.as_ref().unwrap();
        assert_eq!(
            (info.sample_rate, info.channels, info.peaks.len()),
            (rate, 1, 135)
        );
        let wav = std::fs::read(root.join(&first.path)).unwrap();
        assert_eq!(wav.len(), 44 + 1_350 * 8 * 2);

        let second = &finished[1];
        assert_eq!(second.id, 8);
        assert_eq!(second.start_uptime_ns, 3_000 * MS);
        assert_eq!(second.duration_ms, 1_100); // cut short by flush
        assert_eq!(second.keystroke_offsets_ms, vec![1000]);

        // Playback of a slice of what was just recorded reads back the range.
        let clip = crate::wav::read_range(&root.join(&second.path), 1000, 1100).unwrap();
        assert_eq!(clip.samples.len(), 800);

        // Turning capture off stops clips being handed out.
        recorder.set_audio(false);
        assert_eq!(recorder.status().audio, CaptureState::Off);
        assert_eq!(recorder.keystroke(4_200 * MS).audio, None);
        assert!(recorder.take_error().is_none());
        drop(recorder);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn unwritable_root_reports_an_error_instead_of_hanging() {
        // A root that is a file: creating `root/audio` must fail.
        let root = temp_root("unwritable");
        std::fs::write(&root, b"not a directory").unwrap();
        let recorder = Recorder::new(&root, Config::default());
        let generation = lock(&recorder.shared.audio).turn_on().unwrap();
        recorder.shared.push_audio(
            generation,
            AudioChunk {
                start_ns: 0,
                end_ns: 10 * MS,
                sample_rate: 8_000,
                samples: vec![1; 80].into(),
            },
        );
        assert!(recorder.keystroke(10 * MS).audio.is_some());
        recorder.flush();
        assert!(recorder.take_finished().is_empty());
        let error = recorder.take_error().expect("write failure is reported");
        assert!(error.contains("could not write"), "{error}");
        drop(recorder);
        std::fs::remove_file(&root).ok();
    }
}
