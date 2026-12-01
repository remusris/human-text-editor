//! State shared between the public [`crate::Recorder`], the capture
//! callbacks (audio thread, camera dispatch queue) and the writer thread.

use crate::segmenter::{Chunk, Closed, Segmenter};
use crate::{CaptureState, ClipRef, Config, Segment};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One audio callback's worth of samples, downmixed to mono.
#[derive(Clone)]
pub(crate) struct AudioChunk {
    pub start_ns: u64,
    pub end_ns: u64,
    pub sample_rate: u32,
    pub samples: Arc<[i16]>,
}

impl Chunk for AudioChunk {
    fn start_ns(&self) -> u64 {
        self.start_ns
    }
    fn end_ns(&self) -> u64 {
        self.end_ns
    }
}

/// One camera frame, already JPEG-encoded.
#[derive(Clone)]
pub(crate) struct VideoFrame {
    pub pts_ns: u64,
    /// Nominal time until the next frame.
    pub duration_ns: u64,
    pub width: u32,
    pub height: u32,
    pub jpeg: Arc<[u8]>,
}

impl Chunk for VideoFrame {
    fn start_ns(&self) -> u64 {
        self.pts_ns
    }
    fn end_ns(&self) -> u64 {
        self.pts_ns + self.duration_ns
    }
}

pub(crate) enum Job {
    Audio(Closed<AudioChunk>),
    Video(Closed<VideoFrame>),
    Stop,
}

/// A keystroke is only tied to a capture stream that delivered data this
/// recently; otherwise the stream is stalled and there is no evidence to
/// point at.
const STALE_NS: u64 = 500_000_000;

/// One capture kind: its segmenter plus the device's lifecycle state.
pub(crate) struct Track<C> {
    seg: Segmenter<C>,
    pub state: CaptureState,
    pub device: Option<String>,
    /// Bumped on every on/off transition. Capture callbacks carry the
    /// generation they were started under, so a device that is slow to shut
    /// down cannot feed a later session.
    generation: u64,
    wanted: bool,
}

impl<C: Chunk> Track<C> {
    fn new(config: &Config, first_id: u64) -> Self {
        Self {
            seg: Segmenter::new(config.pre_roll, config.debounce, first_id),
            state: CaptureState::Off,
            device: None,
            generation: 0,
            wanted: false,
        }
    }

    /// Returns the new generation if a device should be started.
    pub fn turn_on(&mut self) -> Option<u64> {
        if self.wanted && !matches!(self.state, CaptureState::Failed(_)) {
            return None;
        }
        self.wanted = true;
        self.generation += 1;
        self.state = CaptureState::Starting;
        self.device = None;
        self.seg.clear_ring();
        Some(self.generation)
    }

    /// Returns `None` if it was already off, otherwise the open segment (if
    /// any) that turning off closed.
    pub fn turn_off(&mut self) -> Option<Option<Closed<C>>> {
        if !self.wanted {
            return None;
        }
        self.wanted = false;
        self.generation += 1;
        self.state = CaptureState::Off;
        self.device = None;
        let closed = self.seg.flush();
        self.seg.clear_ring();
        Some(closed)
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.wanted && self.generation == generation
    }

    /// Media arrived from the device started under `generation`.
    pub fn accept(&mut self, generation: u64, chunk: C) -> Option<Closed<C>> {
        if !self.is_current(generation) {
            return None;
        }
        match self.state {
            CaptureState::Starting => self.state = CaptureState::On,
            CaptureState::On => {}
            CaptureState::Off | CaptureState::Failed(_) => return None,
        }
        self.seg.push(chunk)
    }

    pub fn fail(&mut self, generation: u64, reason: String) -> Option<Closed<C>> {
        if !self.is_current(generation) {
            return None;
        }
        self.state = CaptureState::Failed(reason);
        let closed = self.seg.flush();
        self.seg.clear_ring();
        closed
    }

    pub fn set_device(&mut self, generation: u64, name: Option<String>) {
        if self.is_current(generation) {
            self.device = name;
        }
    }

    pub fn keystroke(&mut self, t_ns: u64) -> (Option<ClipRef>, Option<Closed<C>>) {
        let delivering = self.state == CaptureState::On
            && self
                .seg
                .newest_ns()
                .is_some_and(|newest| t_ns.saturating_sub(newest) <= STALE_NS);
        if !delivering {
            // Do not leave a segment hanging open on a stalled stream.
            return (None, self.seg.flush());
        }
        let outcome = self.seg.keystroke(t_ns);
        (Some(outcome.clip), outcome.closed)
    }

    pub fn flush(&mut self) -> Option<Closed<C>> {
        self.seg.flush()
    }
}

pub(crate) struct Shared {
    pub root: PathBuf,
    pub audio: Mutex<Track<AudioChunk>>,
    pub video: Mutex<Track<VideoFrame>>,
    jobs: Mutex<Sender<Job>>,
    finished: Mutex<Vec<Segment>>,
    /// Segments handed to the writer that it has not finished with.
    pending: Mutex<usize>,
    drained: Condvar,
    level_bits: AtomicU32,
    last_error: Mutex<Option<String>>,
}

/// Capture callbacks must never panic, so a poisoned lock is simply taken:
/// every structure behind these locks stays valid if a holder panicked.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    pub fn new(root: PathBuf, config: &Config, jobs: Sender<Job>) -> Arc<Self> {
        Arc::new(Self {
            root,
            audio: Mutex::new(Track::new(config, config.first_audio_segment)),
            video: Mutex::new(Track::new(config, config.first_video_segment)),
            jobs: Mutex::new(jobs),
            finished: Mutex::new(Vec::new()),
            pending: Mutex::new(0),
            drained: Condvar::new(),
            level_bits: AtomicU32::new(0),
            last_error: Mutex::new(None),
        })
    }

    pub fn push_audio(&self, generation: u64, chunk: AudioChunk) {
        let closed = lock(&self.audio).accept(generation, chunk);
        self.submit_audio(closed);
    }

    // Only a platform with a camera implementation has frames to push.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn push_video(&self, generation: u64, frame: VideoFrame) {
        let closed = lock(&self.video).accept(generation, frame);
        self.submit_video(closed);
    }

    pub fn fail_audio(&self, generation: u64, reason: String) {
        let closed = lock(&self.audio).fail(generation, reason);
        self.submit_audio(closed);
    }

    pub fn fail_video(&self, generation: u64, reason: String) {
        let closed = lock(&self.video).fail(generation, reason);
        self.submit_video(closed);
    }

    pub fn submit_audio(&self, closed: Option<Closed<AudioChunk>>) {
        if let Some(closed) = closed {
            self.submit(Job::Audio(closed));
        }
    }

    pub fn submit_video(&self, closed: Option<Closed<VideoFrame>>) {
        if let Some(closed) = closed {
            self.submit(Job::Video(closed));
        }
    }

    fn submit(&self, job: Job) {
        *lock(&self.pending) += 1;
        if lock(&self.jobs).send(job).is_err() {
            // The writer is gone (shutting down); nothing will pick this up.
            self.job_done(None);
        }
    }

    pub fn stop_writer(&self) {
        let _ = lock(&self.jobs).send(Job::Stop);
    }

    /// Writer thread: one submitted segment has been dealt with.
    pub fn job_done(&self, segment: Option<Segment>) {
        if let Some(segment) = segment {
            lock(&self.finished).push(segment);
        }
        let mut pending = lock(&self.pending);
        *pending = pending.saturating_sub(1);
        if *pending == 0 {
            self.drained.notify_all();
        }
    }

    pub fn take_finished(&self) -> Vec<Segment> {
        std::mem::take(&mut *lock(&self.finished))
    }

    /// Block until the writer has nothing left, or `timeout` passes.
    /// Returns whether it drained.
    pub fn wait_drained(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut pending = lock(&self.pending);
        while *pending > 0 {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            pending = self
                .drained
                .wait_timeout(pending, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    pub fn set_level(&self, peak: f32) {
        // Fast attack, slow release, so a meter polled at UI rate still
        // catches the click of a single key.
        let previous = self.level();
        let level = peak.max(previous * 0.85).clamp(0.0, 1.0);
        self.level_bits.store(level.to_bits(), Ordering::Relaxed);
    }

    pub fn reset_level(&self) {
        self.level_bits.store(0, Ordering::Relaxed);
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level_bits.load(Ordering::Relaxed))
    }

    pub fn set_error(&self, error: String) {
        *lock(&self.last_error) = Some(error);
    }

    pub fn take_error(&self) -> Option<String> {
        lock(&self.last_error).take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const MS: u64 = 1_000_000;

    #[derive(Clone)]
    struct T(u64);
    impl Chunk for T {
        fn start_ns(&self) -> u64 {
            self.0
        }
        fn end_ns(&self) -> u64 {
            self.0 + 10 * MS
        }
    }

    fn track() -> Track<T> {
        Track::new(&Config::default(), 1)
    }

    #[test]
    fn lifecycle_and_generations() {
        let mut t = track();
        assert_eq!(t.state, CaptureState::Off);
        // Data from a device nobody asked for is ignored.
        assert!(t.accept(0, T(0)).is_none());
        assert_eq!(t.state, CaptureState::Off);

        let generation = t.turn_on().expect("starts");
        assert_eq!(t.state, CaptureState::Starting);
        assert!(t.turn_on().is_none(), "already on: no second device");

        // No clip while still starting.
        assert_eq!(t.keystroke(5 * MS).0, None);

        t.accept(generation, T(0));
        assert_eq!(t.state, CaptureState::On);
        let (clip, _) = t.keystroke(10 * MS);
        assert_eq!(
            clip,
            Some(ClipRef {
                segment: 1,
                offset_ms: 10
            })
        );

        // Turning off closes the open segment and invalidates the device.
        let closed = t.turn_off().expect("was on").expect("open segment closed");
        assert_eq!(closed.id, 1);
        assert_eq!(t.state, CaptureState::Off);
        assert!(t.turn_off().is_none());
        assert!(
            t.accept(generation, T(20 * MS)).is_none(),
            "stale generation"
        );
        assert_eq!(t.state, CaptureState::Off);

        // A new session does not see the old one's pre-roll.
        let next = t.turn_on().unwrap();
        assert_ne!(next, generation);
        t.accept(next, T(1000 * MS));
        let (clip, _) = t.keystroke(1005 * MS);
        assert_eq!(
            clip,
            Some(ClipRef {
                segment: 2,
                offset_ms: 5
            })
        );
    }

    #[test]
    fn failure_is_sticky_until_turned_on_again() {
        let mut t = track();
        let generation = t.turn_on().unwrap();
        t.accept(generation, T(0));
        t.keystroke(5 * MS);
        let closed = t.fail(generation, "unplugged".into());
        assert!(closed.is_some(), "failing closes the open segment");
        assert_eq!(t.state, CaptureState::Failed("unplugged".into()));
        assert!(t.accept(generation, T(10 * MS)).is_none());
        assert_eq!(t.keystroke(20 * MS).0, None);

        // Asking again retries with a fresh generation.
        let retry = t.turn_on().expect("retry after failure");
        assert_ne!(retry, generation);
        assert_eq!(t.state, CaptureState::Starting);
        // A late failure report from the old device does not clobber it.
        t.fail(generation, "old".into());
        assert_eq!(t.state, CaptureState::Starting);
    }

    #[test]
    fn stalled_stream_gives_no_clip_and_closes_what_was_open() {
        let mut t = track();
        let generation = t.turn_on().unwrap();
        t.accept(generation, T(0));
        assert!(t.keystroke(10 * MS).0.is_some());
        // Two seconds with no data.
        let (clip, closed) = t.keystroke(2_000 * MS);
        assert_eq!(clip, None);
        assert_eq!(closed.expect("stale segment closed").id, 1);
    }

    #[test]
    fn drained_accounting() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Shared::new("/nonexistent".into(), &Config::default(), tx);
        assert!(shared.wait_drained(Duration::from_millis(1)));
        shared.submit(Job::Stop);
        assert!(!shared.wait_drained(Duration::from_millis(20)));
        assert!(matches!(rx.try_recv(), Ok(Job::Stop)));
        shared.job_done(None);
        assert!(shared.wait_drained(Duration::from_millis(1)));

        // With the writer gone, submissions do not leave `flush` hanging.
        drop(rx);
        shared.submit(Job::Stop);
        assert!(shared.wait_drained(Duration::from_millis(1)));
    }

    #[test]
    fn level_meter_attacks_fast_and_releases_slowly() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let shared = Shared::new("/nonexistent".into(), &Config::default(), tx);
        shared.set_level(0.8);
        assert_eq!(shared.level(), 0.8);
        shared.set_level(0.0);
        assert!((shared.level() - 0.68).abs() < 1e-6);
        shared.set_level(2.0);
        assert_eq!(shared.level(), 1.0);
    }
}
