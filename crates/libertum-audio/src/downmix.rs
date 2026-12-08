//! Playing music with more than two channels on systems whose output takes only mono or stereo
//! (Windows and macOS here): the channels are mixed down to a stereo pair before they reach the
//! device. Linux hands all channels to the sound server and does not use this.
//!
//! The decoder reports only how many channels a clip has, not which is which, so the usual
//! layouts are assumed by count (the order WAV, FLAC and the common AAC and Vorbis mappings use):
//! 3 = L R C, 4 = L R Ls Rs, 5 = L R C Ls Rs, 6 = L R C LFE Ls Rs, 7 = L R C LFE Cs Sl Sr,
//! 8 = L R C LFE Ls Rs Sl Sr. The centre and the rear and side channels go in at -3 dB; the LFE
//! (bass effects) is left out, as is usual for a stereo mix. The result is scaled so that every
//! channel at full scale together cannot go past full scale, which makes a mix a little quieter
//! than the front pair alone rather than letting it clip.

use crate::output::Sink;

/// -3 dB.
const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// How much of each input channel goes to the left and to the right output, or `None` for a
/// count this does not know (0, 1 and 2 need no mixing).
pub fn matrix(channels: u16) -> Option<Vec<(f32, f32)>> {
    let h = HALF_POWER;
    let weights: Vec<(f32, f32)> = match channels {
        3 => vec![(1.0, 0.0), (0.0, 1.0), (h, h)],
        4 => vec![(1.0, 0.0), (0.0, 1.0), (h, 0.0), (0.0, h)],
        5 => vec![(1.0, 0.0), (0.0, 1.0), (h, h), (h, 0.0), (0.0, h)],
        6 => vec![
            (1.0, 0.0),
            (0.0, 1.0),
            (h, h),
            (0.0, 0.0),
            (h, 0.0),
            (0.0, h),
        ],
        7 => vec![
            (1.0, 0.0),
            (0.0, 1.0),
            (h, h),
            (0.0, 0.0),
            (h, h),
            (h, 0.0),
            (0.0, h),
        ],
        8 => vec![
            (1.0, 0.0),
            (0.0, 1.0),
            (h, h),
            (0.0, 0.0),
            (h, 0.0),
            (0.0, h),
            (h, 0.0),
            (0.0, h),
        ],
        _ => return None,
    };
    let left: f32 = weights.iter().map(|w| w.0).sum();
    let right: f32 = weights.iter().map(|w| w.1).sum();
    let scale = 1.0 / left.max(right);
    Some(weights.iter().map(|w| (w.0 * scale, w.1 * scale)).collect())
}

/// A stereo device fed from a clip with more channels.
pub struct Downmix {
    inner: Box<dyn Sink>,
    matrix: Vec<(f32, f32)>,
    mixed: Vec<f32>,
}

impl Downmix {
    /// `inner` must be a stereo device. Errors for a channel count with no known layout.
    pub fn new(inner: Box<dyn Sink>, channels: u16) -> Result<Self, String> {
        let matrix = matrix(channels)
            .ok_or_else(|| format!("music with {channels} channels is not supported"))?;
        Ok(Self {
            inner,
            matrix,
            mixed: Vec::new(),
        })
    }
}

impl Sink for Downmix {
    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        let channels = self.matrix.len();
        self.mixed.clear();
        for frame in samples.chunks_exact(channels) {
            let (mut left, mut right) = (0.0, 0.0);
            for (sample, (to_left, to_right)) in frame.iter().zip(&self.matrix) {
                left += sample * to_left;
                right += sample * to_right;
            }
            self.mixed.push(left);
            self.mixed.push(right);
        }
        self.inner.write(&self.mixed)
    }

    // Counted in frames, which mixing does not change.
    fn latency_frames(&mut self) -> u64 {
        self.inner.latency_frames()
    }

    fn flush(&mut self) {
        self.inner.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Capture(Arc<Mutex<Vec<f32>>>);

    impl Sink for Capture {
        fn write(&mut self, samples: &[f32]) -> Result<(), String> {
            self.0.lock().unwrap().extend_from_slice(samples);
            Ok(())
        }
        fn latency_frames(&mut self) -> u64 {
            7
        }
        fn flush(&mut self) {}
    }

    fn mix(channels: u16, frame: &[f32]) -> (f32, f32) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut sink = Downmix::new(Box::new(Capture(seen.clone())), channels).unwrap();
        sink.write(frame).unwrap();
        let out = seen.lock().unwrap().clone();
        assert_eq!(out.len(), 2);
        (out[0], out[1])
    }

    #[test]
    fn every_known_layout_stays_within_full_scale() {
        for channels in 3..=8 {
            let (left, right) = mix(channels, &vec![1.0; usize::from(channels)]);
            assert!(left <= 1.0 + 1e-6 && right <= 1.0 + 1e-6, "{channels}");
            assert!(left > 0.0 && right > 0.0, "{channels}");
        }
    }

    #[test]
    fn the_centre_reaches_both_sides_equally() {
        let (left, right) = mix(6, &[0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        assert!(left > 0.0 && (left - right).abs() < 1e-6);
    }

    #[test]
    fn the_bass_channel_is_left_out() {
        assert_eq!(mix(6, &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]), (0.0, 0.0));
    }

    #[test]
    fn left_and_right_stay_on_their_own_sides() {
        let (left, right) = mix(6, &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(left > 0.0 && right == 0.0);
        let (left, right) = mix(6, &[0.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(left == 0.0 && right > 0.0);
    }

    #[test]
    fn latency_is_in_frames_and_passes_through() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut sink = Downmix::new(Box::new(Capture(seen)), 6).unwrap();
        assert_eq!(sink.latency_frames(), 7);
    }

    #[test]
    fn an_unknown_count_is_refused() {
        assert!(matrix(9).is_none());
        assert!(matrix(2).is_none());
    }
}
