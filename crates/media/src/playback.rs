//! Playing a slice of an audio segment back through the default output.

use crate::{MediaKind, Segment, wav};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, OutputCallbackInfo, SampleFormat, SizedSample, StreamConfig};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// A playing audio clip. Playback stops when this is dropped.
///
/// A plain handle: the output stream lives on its own thread, so this can be
/// stored anywhere and moved between threads.
pub struct Playback {
    stop: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    thread: Option<std::thread::Thread>,
}

impl Playback {
    /// True once the clip has played to its end (or playback failed).
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    /// Stop now. Same as dropping the handle.
    pub fn stop(self) {}
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = &self.thread {
            thread.unpark();
        }
    }
}

/// Play `[from_ms, to_ms)` of an audio segment through the default output.
///
/// Returns once the output device has been opened (or failed to open); the
/// sound itself plays in the background until it ends or the returned
/// [`Playback`] is dropped.
pub fn play_audio(
    root: &Path,
    segment: &Segment,
    from_ms: u32,
    to_ms: u32,
) -> Result<Playback, String> {
    if segment.kind != MediaKind::Audio {
        return Err("not an audio segment".into());
    }
    let path = root.join(&segment.path);
    let clip = wav::read_range(&path, from_ms, to_ms)
        .map_err(|e| format!("could not read {}: {e}", path.display()))?;

    let stop = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    if clip.samples.is_empty() {
        finished.store(true, Ordering::Relaxed);
        return Ok(Playback {
            stop,
            finished,
            thread: None,
        });
    }

    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let (thread_stop, thread_finished) = (stop.clone(), finished.clone());
    let handle = std::thread::Builder::new()
        .name("hte-media-playback".into())
        .spawn(move || {
            // Set by the output callback once every sample has been handed
            // to the device.
            let drained = Arc::new(AtomicBool::new(false));
            let stream = match open(clip, drained.clone()) {
                Ok(stream) => {
                    let _ = ready_tx.send(Ok(()));
                    stream
                }
                Err(reason) => {
                    thread_finished.store(true, Ordering::Relaxed);
                    let _ = ready_tx.send(Err(reason));
                    return;
                }
            };
            let stopped = || thread_stop.load(Ordering::Relaxed);
            while !stopped() && !drained.load(Ordering::Relaxed) {
                std::thread::park_timeout(Duration::from_millis(20));
            }
            // The device still holds the tail of the clip in its buffer;
            // closing the stream immediately would clip the last few ms.
            let tail = std::time::Instant::now() + OUTPUT_TAIL;
            while !stopped() && std::time::Instant::now() < tail {
                std::thread::park_timeout(Duration::from_millis(20));
            }
            drop(stream);
            thread_finished.store(true, Ordering::Relaxed);
        })
        .map_err(|e| format!("could not start playback thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(Playback {
            stop,
            finished,
            thread: Some(handle.thread().clone()),
        }),
        Ok(Err(reason)) => Err(reason),
        Err(_) => {
            // Let the thread wind down on its own whenever the device answers.
            stop.store(true, Ordering::Relaxed);
            Err("audio output did not start".into())
        }
    }
}

/// How long to keep the output open after the last sample was queued.
const OUTPUT_TAIL: Duration = Duration::from_millis(150);

fn open(clip: wav::Clip, drained: Arc<AtomicBool>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or("No audio output device found")?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("Audio output has no usable format: {e}"))?;
    let config = supported.config();
    if config.channels == 0 || config.sample_rate == 0 {
        return Err("Audio output reported an empty format".into());
    }
    let samples: Arc<[f32]> = resample(&clip.samples, clip.sample_rate, config.sample_rate).into();

    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, samples, drained.clone()),
        SampleFormat::F64 => build::<f64>(&device, config, samples, drained.clone()),
        SampleFormat::I8 => build::<i8>(&device, config, samples, drained.clone()),
        SampleFormat::I16 => build::<i16>(&device, config, samples, drained.clone()),
        SampleFormat::I24 => build::<cpal::I24>(&device, config, samples, drained.clone()),
        SampleFormat::I32 => build::<i32>(&device, config, samples, drained.clone()),
        SampleFormat::I64 => build::<i64>(&device, config, samples, drained.clone()),
        SampleFormat::U8 => build::<u8>(&device, config, samples, drained.clone()),
        SampleFormat::U16 => build::<u16>(&device, config, samples, drained.clone()),
        SampleFormat::U24 => build::<cpal::U24>(&device, config, samples, drained.clone()),
        SampleFormat::U32 => build::<u32>(&device, config, samples, drained.clone()),
        SampleFormat::U64 => build::<u64>(&device, config, samples, drained.clone()),
        other => return Err(format!("Unsupported output sample format: {other}")),
    }
    .map_err(|e| format!("Could not open the audio output: {e}"))?;
    stream
        .play()
        .map_err(|e| format!("Could not start the audio output: {e}"))?;
    Ok(stream)
}

fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    samples: Arc<[f32]>,
    drained: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let position = AtomicUsize::new(0);
    let error_drained = drained.clone();

    let on_data = move |out: &mut [T], _: &OutputCallbackInfo| {
        let mut at = position.load(Ordering::Relaxed);
        for frame in out.chunks_mut(channels) {
            let value = samples.get(at).copied().unwrap_or(0.0);
            at += 1;
            frame.fill(T::from_sample(value));
        }
        position.store(at, Ordering::Relaxed);
        if at >= samples.len() {
            drained.store(true, Ordering::Relaxed);
        }
    };
    let on_error = move |error: cpal::Error| match error.kind() {
        cpal::ErrorKind::Xrun
        | cpal::ErrorKind::DeviceChanged
        | cpal::ErrorKind::RealtimeDenied => {}
        _ => error_drained.store(true, Ordering::Relaxed),
    };
    device.build_output_stream(config, on_data, on_error, None)
}

/// Naive linear-interpolation resampler. Keyboard clicks do not need better.
pub(crate) fn resample(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || input.is_empty() || from_rate == 0 || to_rate == 0 {
        return input.to_vec();
    }
    let out_len = (input.len() as u64 * to_rate as u64 / from_rate as u64) as usize;
    let step = from_rate as f64 / to_rate as f64;
    (0..out_len)
        .map(|i| {
            let position = i as f64 * step;
            let index = position as usize;
            let fraction = (position - index as f64) as f32;
            let a = input[index.min(input.len() - 1)];
            let b = input[(index + 1).min(input.len() - 1)];
            a + (b - a) * fraction
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_preserves_duration_and_shape() {
        let input: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        assert_eq!(resample(&input, 44_100, 44_100), input);

        let up = resample(&input, 24_000, 48_000);
        assert_eq!(up.len(), 2000);
        assert!((up[1000] - 0.5).abs() < 1e-3);
        assert!((up[1001] - 0.5005).abs() < 1e-3, "interpolated midpoint");

        let down = resample(&input, 48_000, 16_000);
        assert_eq!(down.len(), 333);
        assert!((down[100] - 0.3).abs() < 1e-3);

        assert!(resample(&[], 48_000, 44_100).is_empty());
    }

    #[test]
    fn handle_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Playback>();
    }

    #[test]
    fn rejects_video_segments_and_missing_files() {
        let mut segment = Segment {
            id: 1,
            kind: MediaKind::Video,
            start_uptime_ns: 0,
            start_unix_ms: 0,
            duration_ms: 0,
            keystroke_offsets_ms: vec![],
            path: "video/000001".into(),
            audio: None,
            video: None,
            motion: None,
        };
        assert!(play_audio(Path::new("/nonexistent"), &segment, 0, 10).is_err());
        segment.kind = MediaKind::Audio;
        segment.path = "audio/000001.wav".into();
        let error = play_audio(Path::new("/nonexistent"), &segment, 0, 10)
            .err()
            .unwrap();
        assert!(error.contains("could not read"), "{error}");
    }
}
