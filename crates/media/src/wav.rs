//! Minimal mono 16-bit PCM WAV reading and writing.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Write `samples` as a mono, 16-bit PCM WAV file.
pub fn write_mono16(path: &Path, sample_rate: u32, samples: &[i16]) -> io::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + data_len).to_le_bytes())?;
    out.write_all(b"WAVE")?;
    out.write_all(b"fmt ")?;
    out.write_all(&16u32.to_le_bytes())?; // fmt chunk size
    out.write_all(&1u16.to_le_bytes())?; // PCM
    out.write_all(&1u16.to_le_bytes())?; // channels
    out.write_all(&sample_rate.to_le_bytes())?;
    out.write_all(&(sample_rate * 2).to_le_bytes())?; // byte rate
    out.write_all(&2u16.to_le_bytes())?; // block align
    out.write_all(&16u16.to_le_bytes())?; // bits per sample
    out.write_all(b"data")?;
    out.write_all(&data_len.to_le_bytes())?;
    for s in samples {
        out.write_all(&s.to_le_bytes())?;
    }
    out.flush()
}

/// Decoded audio, downmixed to mono, as `f32` in `-1.0..=1.0`.
pub struct Clip {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

/// Read `[from_ms, to_ms)` of a 16-bit PCM WAV file (any channel count).
/// The range is clamped to the file; an empty range yields an empty clip.
pub fn read_range(path: &Path, from_ms: u32, to_ms: u32) -> io::Result<Clip> {
    let mut file = File::open(path)?;
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff)?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(invalid("not a RIFF/WAVE file"));
    }

    let mut format: Option<(u16, u32, u16)> = None; // channels, rate, bits
    let (data_start, data_len) = loop {
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
        match &header[0..4] {
            b"fmt " => {
                if size < 16 {
                    return Err(invalid("short fmt chunk"));
                }
                let mut fmt = [0u8; 16];
                file.read_exact(&mut fmt)?;
                let tag = u16::from_le_bytes([fmt[0], fmt[1]]);
                let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                let rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
                let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                if tag != 1 || bits != 16 || channels == 0 || rate == 0 {
                    return Err(invalid("only 16-bit PCM WAV is supported"));
                }
                format = Some((channels, rate, bits));
                file.seek(SeekFrom::Current((size - 16 + (size & 1)) as i64))?;
            }
            b"data" => break (file.stream_position()?, size),
            _ => {
                file.seek(SeekFrom::Current((size + (size & 1)) as i64))?;
            }
        }
    };
    let (channels, sample_rate, _) = format.ok_or_else(|| invalid("no fmt chunk before data"))?;

    let frame_bytes = channels as u64 * 2;
    let total_frames = data_len / frame_bytes;
    let frame_at = |ms: u32| (ms as u64 * sample_rate as u64 / 1000).min(total_frames);
    let first = frame_at(from_ms);
    let last = frame_at(to_ms).max(first);

    file.seek(SeekFrom::Start(data_start + first * frame_bytes))?;
    let mut bytes = vec![0u8; ((last - first) * frame_bytes) as usize];
    file.read_exact(&mut bytes)?;

    let samples = bytes
        .chunks_exact(frame_bytes as usize)
        .map(|frame| {
            let sum: i32 = frame
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| i16::from_le_bytes(*s) as i32)
                .sum();
            sum as f32 / channels as f32 / 32768.0
        })
        .collect();
    Ok(Clip {
        sample_rate,
        samples,
    })
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file in a directory of its own: the tests run in parallel and each
    /// removes its directory when it is done.
    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("hte-media-wav-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn round_trip_and_range() {
        let path = temp("round_trip.wav");
        // One second at 8 kHz: sample i has value i.
        let samples: Vec<i16> = (0..8000).map(|i| i as i16).collect();
        write_mono16(&path, 8000, &samples).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 16000);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            36 + 16000
        );
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 8000);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 16000);

        let all = read_range(&path, 0, 1000).unwrap();
        assert_eq!(all.sample_rate, 8000);
        assert_eq!(all.samples.len(), 8000);
        assert!((all.samples[4000] - 4000.0 / 32768.0).abs() < 1e-6);

        let mid = read_range(&path, 250, 500).unwrap();
        assert_eq!(mid.samples.len(), 2000);
        assert!((mid.samples[0] - 2000.0 / 32768.0).abs() < 1e-6);

        // Clamped past the end, and empty when inverted.
        assert_eq!(read_range(&path, 900, 5000).unwrap().samples.len(), 800);
        assert_eq!(read_range(&path, 600, 100).unwrap().samples.len(), 0);
        std::fs::remove_file(&path).ok();
        let _ = std::fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn rejects_garbage() {
        let path = temp("garbage.wav");
        std::fs::write(&path, b"definitely not a wav file at all").unwrap();
        assert!(read_range(&path, 0, 10).is_err());
        let missing = temp("missing.wav");
        assert!(read_range(&missing, 0, 10).is_err());
        std::fs::remove_file(&path).ok();
        let _ = std::fs::remove_dir(path.parent().unwrap());
        let _ = std::fs::remove_dir(missing.parent().unwrap());
    }
}
