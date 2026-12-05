//! Audio/video evidence for keystrokes.
//!
//! While a capture device is enabled it runs continuously into a ring buffer
//! holding the last [`Config::pre_roll`] (1 s) of media. Nothing is kept until
//! a key is pressed. The first keystroke opens a *segment* that starts with
//! that pre-roll; every further keystroke pushes the segment's end out to
//! [`Config::debounce`] (250 ms) after it. When 250 ms pass with no keystroke
//! the segment is closed and written to disk, and the next keystroke opens a
//! new one (with its own pre-roll, which may overlap the previous segment).
//!
//! Each keystroke gets a [`ClipRef`]: which segment it is in and how far into
//! it, so the exact moment of the key press can be found again.
//!
//! All timestamps are nanoseconds of system uptime (see [`clock`]), the same
//! clock the keystroke events use.
//!
//! # Using it
//!
//! ```no_run
//! use hte_media::{Config, Recorder};
//! let recorder = Recorder::new("/path/to/document/media", Config::default());
//! recorder.set_audio(true); // returns at once; watch `status()`
//! // on every key press, with the key event's own timestamp:
//! let media = recorder.keystroke(hte_media::clock::uptime_ns());
//! // every so often (a UI tick): pick up segments that have been written
//! for segment in recorder.take_finished() { /* store it next to the keystrokes */ }
//! // before quitting:
//! recorder.flush();
//! ```
//!
//! [`Recorder`] is `Send + Sync` and never blocks the caller except in
//! [`Recorder::flush`] and on drop. Devices run on their own threads; a
//! device that is waiting on a permission prompt just stays
//! [`CaptureState::Starting`].
//!
//! # Platforms
//!
//! The microphone works wherever `cpal` does (CoreAudio on macOS, ALSA on
//! Linux). The camera is implemented for macOS only (AVFoundation); elsewhere
//! turning it on goes straight to [`CaptureState::Failed`].
//!
//! # Permissions
//!
//! macOS only prompts for the microphone/camera if the *responsible* process
//! has `NSMicrophoneUsageDescription` / `NSCameraUsageDescription` in its
//! Info.plist, and kills a process that asks without them. The recorder
//! therefore refuses to ask (the device goes to [`CaptureState::Failed`])
//! when the running executable has no such string, either in its bundle or
//! in an embedded `__TEXT,__info_plist` section (see this crate's `build.rs`
//! for how the examples embed one). [`permission`] reports the current state
//! without prompting. Linux has no such permission: a device that can be
//! opened may be used.
//!
//! # Layout
//!
//! * [`segmenter`] is the pre-roll/debounce state machine: pure, generic over
//!   timestamped chunks, shared by audio buffers and video frames.
//! * `audio` (cpal) and `video` (AVFoundation) each run a device on a worker
//!   thread and feed chunks to a segmenter.
//! * `writer` is a background thread that turns closed segments into files.
//! * [`Recorder`] ties them together; [`play_audio`] plays a slice back.

pub mod clock;
pub mod segmenter;

mod audio;
#[cfg_attr(not(target_os = "macos"), path = "permission_none.rs")]
mod permission;
mod playback;
mod recorder;
mod shared;
#[cfg_attr(not(target_os = "macos"), path = "video_unsupported.rs")]
mod video;
mod wav;
mod writer;

pub use permission::{Auth as Permission, status as permission};
pub use playback::{Playback, play_audio};
pub use recorder::Recorder;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Audio,
    Video,
    /// Accelerometer and gyroscope samples. Recorded by the iOS app only:
    /// this crate reads and describes them, it does not capture them.
    Motion,
}

/// Where one keystroke sits inside an evidence segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClipRef {
    /// [`Segment::id`]. Ids are unique per [`MediaKind`], not across kinds.
    pub segment: u64,
    /// Milliseconds from the start of the segment to the key press.
    pub offset_ms: u32,
}

/// The media evidence for one keystroke. A field is `None` when that kind of
/// capture was off (or not delivering data) at the time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeystrokeMedia {
    pub audio: Option<ClipRef>,
    pub video: Option<ClipRef>,
    /// Set by the iOS app, which records how the device moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<ClipRef>,
}

/// A finished segment, already written to disk.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub id: u64,
    pub kind: MediaKind,
    /// Uptime of the first sample/frame (keystroke time minus pre-roll).
    pub start_uptime_ns: u64,
    /// Wall-clock time of the first sample/frame, unix milliseconds.
    pub start_unix_ms: u64,
    pub duration_ms: u32,
    /// Offsets of every keystroke that fell in this segment, ascending.
    pub keystroke_offsets_ms: Vec<u32>,
    /// Relative to the recorder's root directory.
    /// Audio: a WAV file, `audio/000012.wav`. Video: a directory of JPEG
    /// frames, `video/000012`. Motion: a JSON file of samples
    /// ([`MotionSamples`]), `motion/000012.json`.
    pub path: PathBuf,
    pub audio: Option<AudioInfo>,
    pub video: Option<VideoInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<MotionInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// Peak amplitude (0.0..=1.0) per 10 ms window, for drawing a waveform
    /// without opening the file.
    pub peaks: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<FrameInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameInfo {
    /// Milliseconds from the start of the segment.
    pub offset_ms: u32,
    /// File name inside the segment directory, e.g. `0007.jpg`.
    pub file: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionInfo {
    /// Samples per second the sensors were asked for.
    pub sample_rate: u32,
    /// How many samples the file holds.
    pub samples: u32,
}

/// The contents of a motion segment's file: what the accelerometer and the
/// gyroscope reported, sample by sample. The three vectors are the same
/// length. Axes are the device's own (x to its right, y to its top, z out of
/// the screen).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MotionSamples {
    pub version: u32,
    pub sample_rate: u32,
    /// Milliseconds from the start of the segment to each sample.
    pub offsets_ms: Vec<f32>,
    /// Acceleration in g, gravity included: at rest its length is 1.
    pub accel: Vec<[f32; 3]>,
    /// Rotation rate in radians per second.
    pub gyro: Vec<[f32; 3]>,
}

impl MotionSamples {
    /// The number of complete samples, whatever the file claims.
    pub fn len(&self) -> usize {
        self.offsets_ms
            .len()
            .min(self.accel.len())
            .min(self.gyro.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureState {
    Off,
    /// Waiting for permission or for the device to deliver its first data.
    Starting,
    On,
    /// Could not start (permission denied, no device, ...), human-readable.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStatus {
    pub audio: CaptureState,
    pub video: CaptureState,
    pub audio_device: Option<String>,
    pub video_device: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Media kept from before the first keystroke of a segment.
    pub pre_roll: Duration,
    /// Quiet time after the last keystroke before the segment is closed.
    pub debounce: Duration,
    /// Ids for new segments start here (per kind), so a new session does not
    /// collide with segments already on disk.
    pub first_audio_segment: u64,
    pub first_video_segment: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pre_roll: Duration::from_millis(1000),
            debounce: Duration::from_millis(250),
            first_audio_segment: 1,
            first_video_segment: 1,
        }
    }
}
