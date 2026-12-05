//! Turns closed segments into files. Runs on its own thread so capture
//! callbacks never touch the disk.

use crate::segmenter::{Closed, ns_to_ms};
use crate::shared::{AudioChunk, Job, Shared, VideoFrame};
use crate::{AudioInfo, FrameInfo, MediaKind, Segment, VideoInfo, clock, wav};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;

pub(crate) fn run(shared: Arc<Shared>, jobs: Receiver<Job>) {
    for job in jobs {
        let result = match job {
            Job::Stop => break,
            Job::Audio(closed) => write_audio(&shared.root, &closed),
            Job::Video(closed) => write_video(&shared.root, &closed),
        };
        match result {
            Ok(segment) => shared.job_done(segment),
            Err(error) => {
                shared.set_error(format!("could not write media segment: {error}"));
                shared.job_done(None);
            }
        }
    }
}

/// Peak windows per second in [`AudioInfo::peaks`].
const PEAKS_PER_SECOND: u32 = 100;

/// Lay the chunks out on the segment's timeline: sample 0 of the result is
/// `closed.start_ns`, so keystroke offsets index straight into it.
pub(crate) fn assemble_audio(closed: &Closed<AudioChunk>) -> Option<(u32, Vec<i16>)> {
    let first = closed.chunks.first()?;
    let rate = first.sample_rate;
    if rate == 0 {
        return None;
    }
    let samples_in = |ns: u64| (ns as u128 * rate as u128 / 1_000_000_000) as usize;
    let wanted = samples_in(closed.end_ns.saturating_sub(closed.start_ns));

    let mut out: Vec<i16> = Vec::with_capacity(wanted);
    // Capture began after the nominal start: keep the timeline honest with silence.
    out.resize(
        samples_in(first.start_ns.saturating_sub(closed.start_ns)).min(wanted),
        0,
    );
    // The first chunk straddles the start: drop what precedes it.
    let mut skip = samples_in(closed.start_ns.saturating_sub(first.start_ns));
    for chunk in closed.chunks.iter().filter(|c| c.sample_rate == rate) {
        if skip >= chunk.samples.len() {
            skip -= chunk.samples.len();
            continue;
        }
        out.extend_from_slice(&chunk.samples[skip..]);
        skip = 0;
    }
    out.truncate(wanted);
    (!out.is_empty()).then_some((rate, out))
}

pub(crate) fn peaks(samples: &[i16], sample_rate: u32) -> Vec<f32> {
    let window = (sample_rate / PEAKS_PER_SECOND).max(1) as usize;
    samples
        .chunks(window)
        .map(|w| {
            let peak = w.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            (peak as f32 / 32768.0).min(1.0)
        })
        .collect()
}

fn write_audio(root: &Path, closed: &Closed<AudioChunk>) -> io::Result<Option<Segment>> {
    let Some((sample_rate, samples)) = assemble_audio(closed) else {
        return Ok(None);
    };
    let relative = PathBuf::from("audio").join(format!("{:06}.wav", closed.id));
    std::fs::create_dir_all(root.join("audio"))?;
    wav::write_mono16(&root.join(&relative), sample_rate, &samples)?;

    Ok(Some(Segment {
        id: closed.id,
        kind: MediaKind::Audio,
        start_uptime_ns: closed.start_ns,
        start_unix_ms: clock::unix_ms_for_uptime(closed.start_ns),
        duration_ms: (samples.len() as u64 * 1000 / sample_rate as u64) as u32,
        keystroke_offsets_ms: closed.keystroke_offsets_ms(),
        path: relative,
        audio: Some(AudioInfo {
            sample_rate,
            channels: 1,
            peaks: peaks(&samples, sample_rate),
        }),
        video: None,
        motion: None,
    }))
}

fn write_video(root: &Path, closed: &Closed<VideoFrame>) -> io::Result<Option<Segment>> {
    let Some(first) = closed.chunks.first() else {
        return Ok(None);
    };
    let relative = PathBuf::from("video").join(format!("{:06}", closed.id));
    let dir = root.join(&relative);
    std::fs::create_dir_all(&dir)?;

    let mut frames = Vec::with_capacity(closed.chunks.len());
    for (index, frame) in closed.chunks.iter().enumerate() {
        let file = format!("{index:04}.jpg");
        std::fs::write(dir.join(&file), &frame.jpeg[..])?;
        frames.push(FrameInfo {
            // A frame that straddles the start is what was on screen at 0.
            offset_ms: ns_to_ms(frame.pts_ns.saturating_sub(closed.start_ns)),
            file,
        });
    }

    Ok(Some(Segment {
        id: closed.id,
        kind: MediaKind::Video,
        start_uptime_ns: closed.start_ns,
        start_unix_ms: clock::unix_ms_for_uptime(closed.start_ns),
        duration_ms: closed.duration_ms(),
        keystroke_offsets_ms: closed.keystroke_offsets_ms(),
        path: relative,
        audio: None,
        video: Some(VideoInfo {
            width: first.width,
            height: first.height,
            frames,
        }),
        motion: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn chunk(start_ms: u64, len_ms: u64, value: i16) -> AudioChunk {
        // 1 kHz: one sample per millisecond keeps the arithmetic readable.
        AudioChunk {
            start_ns: start_ms * MS,
            end_ns: (start_ms + len_ms) * MS,
            sample_rate: 1000,
            samples: vec![value; len_ms as usize].into(),
        }
    }

    fn closed(start_ms: u64, end_ms: u64, chunks: Vec<AudioChunk>) -> Closed<AudioChunk> {
        Closed {
            id: 3,
            start_ns: start_ms * MS,
            end_ns: end_ms * MS,
            keystrokes_ns: vec![(start_ms + 5) * MS],
            chunks,
        }
    }

    #[test]
    fn audio_is_trimmed_to_the_segment_at_both_ends() {
        // Chunks cover 90..130; the segment is 100..125.
        let c = closed(100, 125, vec![chunk(90, 20, 1), chunk(110, 20, 2)]);
        let (rate, samples) = assemble_audio(&c).unwrap();
        assert_eq!(rate, 1000);
        assert_eq!(samples.len(), 25);
        assert_eq!(&samples[..10], &[1; 10]);
        assert_eq!(&samples[10..], &[2; 15]);
    }

    #[test]
    fn leading_chunks_wholly_before_the_start_are_skipped() {
        let c = closed(
            100,
            120,
            vec![
                chunk(70, 10, 9),
                chunk(80, 10, 9),
                chunk(90, 20, 1),
                chunk(110, 20, 2),
            ],
        );
        let (_, samples) = assemble_audio(&c).unwrap();
        // Chunk timestamps here are contiguous from 70, so 30 samples precede the start.
        assert_eq!(samples, [[1; 10], [2; 10]].concat());
    }

    #[test]
    fn late_starting_capture_is_padded_with_silence() {
        // The key was pressed at 100 but data only exists from 110.
        let c = closed(100, 130, vec![chunk(110, 20, 5)]);
        let (_, samples) = assemble_audio(&c).unwrap();
        assert_eq!(samples, [vec![0; 10], vec![5; 20]].concat());
    }

    #[test]
    fn short_data_gives_a_short_clip_and_no_data_gives_none() {
        let c = closed(100, 200, vec![chunk(100, 30, 5)]);
        assert_eq!(assemble_audio(&c).unwrap().1.len(), 30);
        assert!(assemble_audio(&closed(100, 200, vec![])).is_none());
        assert!(assemble_audio(&closed(100, 100, vec![chunk(100, 30, 5)])).is_none());
    }

    #[test]
    fn peaks_are_per_10ms_window() {
        let mut samples = vec![0i16; 480 * 3];
        samples[10] = 16384;
        samples[480 + 5] = -32768;
        let p = peaks(&samples, 48_000);
        assert_eq!(p.len(), 3);
        assert!((p[0] - 0.5).abs() < 1e-6);
        assert_eq!(p[1], 1.0);
        assert_eq!(p[2], 0.0);
    }

    #[test]
    fn files_land_on_disk_with_matching_metadata() {
        let root = std::env::temp_dir().join(format!("hte-media-writer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        let audio = closed(100, 125, vec![chunk(90, 20, 1000), chunk(110, 20, 2000)]);
        let segment = write_audio(&root, &audio).unwrap().unwrap();
        assert_eq!(segment.id, 3);
        assert_eq!(segment.kind, MediaKind::Audio);
        assert_eq!(segment.path, PathBuf::from("audio/000003.wav"));
        assert_eq!(segment.duration_ms, 25);
        assert_eq!(segment.keystroke_offsets_ms, vec![5]);
        let info = segment.audio.as_ref().unwrap();
        assert_eq!((info.sample_rate, info.channels), (1000, 1));
        assert_eq!(info.peaks.len(), 3);
        let clip = wav::read_range(&root.join(&segment.path), 0, 1000).unwrap();
        assert_eq!(clip.samples.len(), 25);

        let frame = |pts_ms: u64, byte: u8| VideoFrame {
            pts_ns: pts_ms * MS,
            duration_ns: 66 * MS,
            width: 640,
            height: 480,
            jpeg: vec![byte; 4].into(),
        };
        let video = Closed {
            id: 12,
            start_ns: 1000 * MS,
            end_ns: 1400 * MS,
            keystrokes_ns: vec![1150 * MS],
            chunks: vec![frame(980, 1), frame(1046, 2), frame(1112, 3)],
        };
        let segment = write_video(&root, &video).unwrap().unwrap();
        assert_eq!(segment.path, PathBuf::from("video/000012"));
        assert_eq!(segment.duration_ms, 400);
        assert_eq!(segment.keystroke_offsets_ms, vec![150]);
        let info = segment.video.as_ref().unwrap();
        assert_eq!((info.width, info.height), (640, 480));
        let offsets: Vec<u32> = info.frames.iter().map(|f| f.offset_ms).collect();
        assert_eq!(offsets, vec![0, 46, 112]);
        assert_eq!(info.frames[2].file, "0002.jpg");
        assert_eq!(
            std::fs::read(root.join("video/000012/0001.jpg")).unwrap(),
            vec![2; 4]
        );

        // Segments serialise (the editor stores them in its ledger).
        let json = serde_json::to_string(&segment).unwrap();
        assert_eq!(serde_json::from_str::<Segment>(&json).unwrap(), segment);

        assert!(
            write_video(
                &root,
                &Closed {
                    chunks: vec![],
                    ..video
                }
            )
            .unwrap()
            .is_none()
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
