//! Microphone capture: default input device -> mono 16-bit chunks stamped on
//! the uptime clock.

use crate::shared::{AudioChunk, Shared};
use crate::{MediaKind, clock, permission};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    ErrorKind, FromSample, InputCallbackInfo, Sample, SampleFormat, SizedSample, StreamConfig,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Body of the audio worker thread. Owns the input stream for as long as
/// capture is wanted; returns once `stop` is set.
pub(crate) fn run(shared: Arc<Shared>, generation: u64, stop: Arc<AtomicBool>) {
    let cancelled = || stop.load(Ordering::Relaxed);
    if let Err(reason) = permission::ensure(MediaKind::Audio, &cancelled) {
        shared.fail_audio(generation, reason);
        return;
    }
    if cancelled() {
        return;
    }
    let _stream = match open(&shared, generation) {
        Ok(stream) => stream,
        Err(reason) => {
            shared.fail_audio(generation, reason);
            return;
        }
    };
    while !cancelled() {
        std::thread::park_timeout(Duration::from_millis(100));
    }
    shared.reset_level();
    // `_stream` drops here, releasing the device.
}

fn open(shared: &Arc<Shared>, generation: u64) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("No microphone found")?;
    let name = device.description().ok().map(|d| d.name().to_string());
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Microphone has no usable input format: {e}"))?;
    let config = supported.config();
    if config.channels == 0 || config.sample_rate == 0 {
        return Err("Microphone reported an empty input format".into());
    }

    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, shared, generation),
        SampleFormat::F64 => build::<f64>(&device, config, shared, generation),
        SampleFormat::I8 => build::<i8>(&device, config, shared, generation),
        SampleFormat::I16 => build::<i16>(&device, config, shared, generation),
        SampleFormat::I24 => build::<cpal::I24>(&device, config, shared, generation),
        SampleFormat::I32 => build::<i32>(&device, config, shared, generation),
        SampleFormat::I64 => build::<i64>(&device, config, shared, generation),
        SampleFormat::U8 => build::<u8>(&device, config, shared, generation),
        SampleFormat::U16 => build::<u16>(&device, config, shared, generation),
        SampleFormat::U24 => build::<cpal::U24>(&device, config, shared, generation),
        SampleFormat::U32 => build::<u32>(&device, config, shared, generation),
        SampleFormat::U64 => build::<u64>(&device, config, shared, generation),
        other => return Err(format!("Unsupported microphone sample format: {other}")),
    }
    .map_err(|e| format!("Could not open the microphone: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Could not start the microphone: {e}"))?;
    crate::shared::lock(&shared.audio).set_device(generation, name);
    Ok(stream)
}

fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: &Arc<Shared>,
    generation: u64,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let sample_rate = config.sample_rate;
    let mut timeline = Timeline::new(sample_rate);

    let data_shared = shared.clone();
    let on_data = move |data: &[T], info: &InputCallbackInfo| {
        let now = clock::uptime_ns();
        let frames = data.len() / channels;
        if frames == 0 {
            return;
        }

        let mut peak = 0f32;
        let samples: Arc<[i16]> = data
            .chunks_exact(channels)
            .map(|frame| {
                let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                let mono = sum / channels as f32;
                peak = peak.max(mono.abs());
                (mono.clamp(-1.0, 1.0) * 32767.0) as i16
            })
            .collect();
        data_shared.set_level(peak);

        // CoreAudio stamps the buffer with the host time its first sample
        // was captured, which is the uptime clock. Trust it only if it looks
        // like that clock; otherwise assume the buffer ended just now.
        let duration_ns = frames as u64 * 1_000_000_000 / sample_rate as u64;
        let captured = info.timestamp().capture.as_nanos().min(u64::MAX as u128) as u64;
        let measured = clock::plausible_or(
            captured,
            now,
            2_000_000_000,
            now.saturating_sub(duration_ns),
        );
        let (start_ns, end_ns) = timeline.place(measured, frames);
        data_shared.push_audio(
            generation,
            AudioChunk {
                start_ns,
                end_ns,
                sample_rate,
                samples,
            },
        );
    };

    let error_shared = shared.clone();
    let on_error = move |error: cpal::Error| match error.kind() {
        // Glitches and default-device rerouting are survivable.
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {}
        _ => error_shared.fail_audio(generation, format!("Microphone stopped: {error}")),
    };

    device.build_input_stream(config, on_data, on_error, None)
}

/// Places consecutive buffers on the uptime clock.
///
/// The sample count is the precise measure of elapsed time and the device
/// timestamp the precise measure of *when*; this follows the sample count
/// from buffer to buffer and leans gently toward the timestamps, so jitter in
/// callback scheduling does not tear the timeline while clock drift cannot
/// accumulate. A real discontinuity (overrun, device switch) re-anchors.
pub(crate) struct Timeline {
    sample_rate: u32,
    next_ns: Option<u64>,
}

const RESYNC_NS: i128 = 50_000_000;

impl Timeline {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            next_ns: None,
        }
    }

    pub(crate) fn place(&mut self, measured_start_ns: u64, frames: usize) -> (u64, u64) {
        let start = match self.next_ns {
            Some(expected) => {
                let error = measured_start_ns as i128 - expected as i128;
                if error.abs() > RESYNC_NS {
                    measured_start_ns
                } else {
                    (expected as i128 + error / 16).max(0) as u64
                }
            }
            None => measured_start_ns,
        };
        let end = start + frames as u64 * 1_000_000_000 / self.sample_rate as u64;
        self.next_ns = Some(end);
        (start, end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn steady_buffers_are_contiguous() {
        let mut t = Timeline::new(48_000);
        let mut measured = 1_000 * MS;
        let mut previous_end = None;
        for _ in 0..100 {
            let (start, end) = t.place(measured, 480);
            assert_eq!(end - start, 10 * MS);
            if let Some(previous_end) = previous_end {
                assert_eq!(start, previous_end);
            }
            previous_end = Some(end);
            measured += 10 * MS;
        }
    }

    #[test]
    fn scheduling_jitter_is_smoothed() {
        let mut t = Timeline::new(48_000);
        t.place(1_000 * MS, 480);
        // This buffer's timestamp is 3 ms late; the timeline barely moves.
        let (start, _) = t.place(1_013 * MS, 480);
        assert!(
            (1_010 * MS..1_010 * MS + MS / 4).contains(&start),
            "{start}"
        );
    }

    #[test]
    fn steady_drift_is_followed() {
        // The device clock runs 1% slow relative to the sample count.
        let mut t = Timeline::new(48_000);
        let mut measured = 0u64;
        let mut last = (0, 0);
        for _ in 0..2_000 {
            last = t.place(measured, 480);
            measured += 10 * MS + MS / 10;
        }
        let truth = measured - (10 * MS + MS / 10);
        assert!(last.0.abs_diff(truth) < 3 * MS, "{} vs {truth}", last.0);
    }

    #[test]
    fn a_gap_re_anchors() {
        let mut t = Timeline::new(48_000);
        t.place(1_000 * MS, 480);
        let (start, _) = t.place(1_500 * MS, 480);
        assert_eq!(start, 1_500 * MS);
    }
}
