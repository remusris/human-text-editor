//! Reading the motion (accelerometer and gyroscope) recorded around a key
//! press by the iOS app.
//!
//! The file holds what the sensors reported. What a reader wants to see is
//! whether the device was jolted when the text arrived, so the two streams
//! are reduced to one number each per sample: how hard the device was being
//! moved, and how fast it was turning.

use hte_media::MotionSamples;
use std::io;
use std::path::Path;

/// Gravity and slow drift are taken out of the accelerometer by subtracting
/// its average over this long either side of each sample. A tap lasts a few
/// tens of milliseconds, so it survives.
const BASELINE_HALF_WINDOW_MS: f32 = 250.;

/// How long before a key press a jolt still counts as belonging to it. The
/// on-screen keyboard delivers a character when the finger lifts, so the
/// moment the text arrived (which is what the record knows) trails the
/// finger landing by however long the key was held.
pub const BEFORE_KEY_MS: f32 = 200.;
/// And how long after: only enough to cover the finger lifting.
pub const AFTER_KEY_MS: f32 = 40.;

/// More than a phone's accelerometer can report (they top out at 16 g).
/// Readings beyond it are clamped, so the running sums cannot overflow.
const MAX_G: f32 = 64.;

/// One motion segment, reduced for display.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trace {
    /// Milliseconds from the start of the segment.
    pub offsets_ms: Vec<f32>,
    /// Acceleration with gravity removed, in g.
    pub movement: Vec<f32>,
    /// Rotation rate, in radians per second.
    pub rotation: Vec<f32>,
}

impl Trace {
    pub fn new(samples: &MotionSamples) -> Trace {
        let n = samples.len();
        let offsets_ms = samples.offsets_ms[..n].to_vec();
        // One bad reading must not poison the running sums below: an
        // infinite sum stays infinite when the reading leaves the window.
        let accel: Vec<[f32; 3]> = samples.accel[..n]
            .iter()
            .map(|a| a.map(|g| finite(g).clamp(-MAX_G, MAX_G)))
            .collect();
        let mut movement = Vec::with_capacity(n);
        let (mut lo, mut hi) = (0, 0);
        let mut sum = [0f32; 3];
        for i in 0..n {
            let t = offsets_ms[i];
            // Slide the window `lo..hi` so it covers t ± the half window.
            while hi < n && offsets_ms[hi] <= t + BASELINE_HALF_WINDOW_MS {
                for (axis, total) in sum.iter_mut().enumerate() {
                    *total += accel[hi][axis];
                }
                hi += 1;
            }
            while lo < hi && offsets_ms[lo] < t - BASELINE_HALF_WINDOW_MS {
                for (axis, total) in sum.iter_mut().enumerate() {
                    *total -= accel[lo][axis];
                }
                lo += 1;
            }
            let count = (hi - lo).max(1) as f32;
            let mut squared = 0.;
            for (axis, total) in sum.iter().enumerate() {
                let moved = accel[i][axis] - total / count;
                squared += moved * moved;
            }
            movement.push(finite(squared.sqrt()));
        }
        let rotation = samples.gyro[..n]
            .iter()
            .map(|g| finite((g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt()))
            .collect();
        Trace {
            offsets_ms,
            movement,
            rotation,
        }
    }

    pub fn len(&self) -> usize {
        self.offsets_ms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.offsets_ms.is_empty()
    }

    /// The largest movement and rotation around a key press at `at_ms`:
    /// from [`BEFORE_KEY_MS`] before it to [`AFTER_KEY_MS`] after.
    pub fn peak_near(&self, at_ms: f32) -> (f32, f32) {
        self.peak(|t| t >= at_ms - BEFORE_KEY_MS && t <= at_ms + AFTER_KEY_MS)
    }

    /// The largest movement and rotation anywhere in the segment.
    pub fn peak_overall(&self) -> (f32, f32) {
        self.peak(|_| true)
    }

    fn peak(&self, wanted: impl Fn(f32) -> bool) -> (f32, f32) {
        let mut peak = (0f32, 0f32);
        for (i, t) in self.offsets_ms.iter().enumerate() {
            if wanted(*t) {
                peak.0 = peak.0.max(self.movement[i]);
                peak.1 = peak.1.max(self.rotation[i]);
            }
        }
        peak
    }
}

fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0. }
}

/// Read a motion segment's file.
pub fn read(path: &Path) -> io::Result<MotionSamples> {
    let bytes = std::fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phone lying still for a second, sampled at 100 Hz, tapped at `tap_ms`.
    fn tapped(tap_ms: usize) -> MotionSamples {
        let mut samples = MotionSamples {
            version: 1,
            sample_rate: 100,
            ..MotionSamples::default()
        };
        for i in 0..100 {
            samples.offsets_ms.push(i as f32 * 10.);
            let jolt = if i * 10 == tap_ms { 0.3 } else { 0. };
            samples.accel.push([0., 0., -1. - jolt]);
            samples.gyro.push([jolt * 2., 0., 0.]);
        }
        samples
    }

    #[test]
    fn gravity_is_removed_and_a_tap_stands_out() {
        let trace = Trace::new(&tapped(500));
        assert_eq!(trace.len(), 100);
        // Lying still reads as no movement, though the accelerometer says 1 g.
        assert!(trace.movement[10] < 0.01, "{}", trace.movement[10]);
        // The tap keeps nearly all of its 0.3 g.
        assert!(trace.movement[50] > 0.28, "{}", trace.movement[50]);
        assert!((trace.rotation[50] - 0.6).abs() < 1e-5);
    }

    #[test]
    fn the_peak_near_a_key_press_ignores_what_happened_elsewhere() {
        let trace = Trace::new(&tapped(500));
        let (movement, rotation) = trace.peak_near(520.);
        assert!(movement > 0.28 && rotation > 0.59);
        let (movement, rotation) = trace.peak_near(900.);
        assert!(movement < 0.02 && rotation == 0., "{movement} {rotation}");
        assert_eq!(trace.peak_overall(), trace.peak_near(500.));
    }

    /// A motion file comes out of an export that anyone may have signed.
    #[test]
    fn nonsense_in_a_motion_file_is_still_only_numbers() {
        let json = r#"{"version":1,"sample_rate":0,
            "offsets_ms":[50,10,10,3e38,-5,20],
            "accel":[[0,0,-1],[3e38,1,0],[0,0,0],[1,2,3],[-3e38,3e38,0]],
            "gyro":[[1,1,1],[3e38,3e38,3e38],[0,0,0],[0,0,0],[0,0,0],[9,9,9]]}"#;
        let samples: MotionSamples = serde_json::from_str(json).unwrap();
        let trace = Trace::new(&samples);
        assert_eq!(trace.len(), 5);
        // Sums of numbers this large overflow; what comes out is zero, not
        // infinity and not NaN.
        assert!(trace.movement.iter().all(|m| m.is_finite()));
        assert!(trace.rotation.iter().all(|r| r.is_finite()));
        let _ = trace.peak_near(f32::INFINITY);
        let _ = trace.peak_overall();
        // A number too large to be one is refused when the file is read.
        assert!(
            serde_json::from_str::<MotionSamples>(
                r#"{"version":1,"sample_rate":1,"offsets_ms":[1e999],"accel":[[0,0,0]],"gyro":[[0,0,0]]}"#
            )
            .is_err()
        );
        // A vector of the wrong length is not a motion file at all.
        assert!(
            serde_json::from_str::<MotionSamples>(
                r#"{"version":1,"sample_rate":1,"offsets_ms":[0],"accel":[[1,2]],"gyro":[[0,0,0]]}"#
            )
            .is_err()
        );
    }

    /// Two absurd readings close together overflow a running sum, and an
    /// infinite sum stays infinite once they leave the window: that must not
    /// blank the rest of the segment, the tap included.
    #[test]
    fn absurd_readings_do_not_hide_a_later_tap() {
        let mut samples = tapped(500);
        samples.accel[0] = [3e38, 0., 0.];
        samples.accel[1] = [3e38, 0., 0.];
        let trace = Trace::new(&samples);
        // Clear of their window, lying still reads as still again.
        assert!(trace.movement[40] < 0.01, "{}", trace.movement[40]);
        assert!(trace.movement[50] > 0.28, "{}", trace.movement[50]);
    }

    #[test]
    fn ragged_and_empty_files_do_not_panic() {
        let mut samples = tapped(500);
        samples.gyro.truncate(40);
        samples.accel[3] = [f32::NAN, 0., 0.];
        let trace = Trace::new(&samples);
        assert_eq!(trace.len(), 40);
        assert!(trace.movement.iter().all(|m| m.is_finite()));
        assert!(trace.movement[30] < 0.01, "a bad reading leaked");
        assert!(Trace::new(&MotionSamples::default()).is_empty());
        assert_eq!(Trace::default().peak_near(0.), (0., 0.));
    }
}
