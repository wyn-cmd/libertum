//! Decoding a clip held in memory.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_MP3, Decoder, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("this is not audio Libertum can play")]
    Unsupported,
    #[error("the audio is damaged")]
    Damaged,
}

/// The bytes of the file, shared with whoever else holds them.
struct Bytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// Recognises the file's format. `extension` only helps the guess.
fn probe(bytes: &Arc<Vec<u8>>, extension: &str) -> Result<Box<dyn FormatReader>, Error> {
    let source = Cursor::new(Bytes(Arc::clone(bytes)));
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let probed = symphonia::default::get_probe().format(
        &hint,
        MediaSourceStream::new(Box::new(source), Default::default()),
        &FormatOptions::default(),
        &MetadataOptions::default(),
    )?;
    Ok(probed.format)
}

fn to_duration(time: Time) -> Duration {
    Duration::from_secs_f64(time.seconds as f64 + time.frac)
}

/// The length of the default track found by reading every packet header, without decoding any
/// audio (a few milliseconds for a long file held in memory). `None` if nothing could be read.
fn measure(bytes: &Arc<Vec<u8>>, extension: &str) -> Option<Duration> {
    let mut format = probe(bytes, extension).ok()?;
    let track = format.default_track()?;
    let id = track.id;
    let sample_rate = track.codec_params.sample_rate?;
    let time_base = track
        .codec_params
        .time_base
        .unwrap_or_else(|| TimeBase::new(1, sample_rate));
    let mut total: u64 = 0;
    // The end of the file ends the loop as an error; a damaged stretch stops the count there.
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() == id {
            total += packet.dur;
        }
    }
    (total > 0).then(|| to_duration(time_base.calc_time(total)))
}

/// An open clip, read a chunk of interleaved samples at a time.
pub struct Clip {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    pub sample_rate: u32,
    pub channels: u16,
    /// How long it is, when the file says (an MP3 without a length header does not).
    pub duration: Option<Duration>,
    time_base: Option<TimeBase>,
    buffer: Option<SampleBuffer<f32>>,
}

impl Clip {
    /// Opens the file. `extension` (`mp3`, `ogg`...) only helps the format guess.
    pub fn open(bytes: Arc<Vec<u8>>, extension: &str) -> Result<Self, DecodeError> {
        let format = probe(&bytes, extension).map_err(|_| DecodeError::Unsupported)?;
        let track = format.default_track().ok_or(DecodeError::Unsupported)?;
        let params = track.codec_params.clone();
        let id = track.id;
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|_| DecodeError::Unsupported)?;
        let sample_rate = params.sample_rate.ok_or(DecodeError::Unsupported)?;
        let channels = params
            .channels
            .map(|c| c.count() as u16)
            .ok_or(DecodeError::Unsupported)?;
        // An MP3 gets its length by reading it through: a file with no Xing/Info header has no
        // length to read, and the reader's estimate from the bitrate is wrong for variable
        // bitrate. A file whose format gives no length at all is measured the same way.
        let counted = if params.n_frames.is_none() || params.codec == CODEC_TYPE_MP3 {
            measure(&bytes, extension)
        } else {
            None
        };
        let duration = counted.or_else(|| {
            params
                .n_frames
                .map(|frames| Duration::from_secs_f64(frames as f64 / f64::from(sample_rate)))
        });
        Ok(Self {
            format,
            decoder,
            track: id,
            sample_rate,
            channels,
            duration,
            time_base: params.time_base,
            buffer: None,
        })
    }

    /// The next stretch of interleaved samples, or `None` at the end. A packet that cannot
    /// be decoded is skipped. A damaged file ends the clip rather than stopping the app.
    pub fn next_chunk(&mut self) -> Option<Vec<f32>> {
        loop {
            let packet = self.format.next_packet().ok()?;
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    let needed = decoded.capacity() as u64;
                    let buffer = match &mut self.buffer {
                        Some(buffer)
                            if buffer.capacity() as u64
                                >= needed * u64::from(spec.channels.count() as u32) =>
                        {
                            buffer
                        }
                        slot => slot.insert(SampleBuffer::<f32>::new(needed, spec)),
                    };
                    buffer.copy_interleaved_ref(decoded);
                    let samples = buffer.samples();
                    if samples.is_empty() {
                        continue;
                    }
                    return Some(samples.to_vec());
                }
                Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
                Err(_) => return None,
            }
        }
    }

    /// Moves to `to`. Returns where it actually landed.
    pub fn seek(&mut self, to: Duration) -> Duration {
        let target = self.duration.map_or(to, |total| to.min(total));
        let Ok(done) = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(target.as_secs_f64()),
                track_id: Some(self.track),
            },
        ) else {
            return Duration::ZERO;
        };
        self.decoder.reset();
        // `actual_ts` is in the track's time base (the sample rate when it has none).
        match self.time_base {
            Some(base) => to_duration(base.calc_time(done.actual_ts)),
            None => Duration::from_secs_f64(done.actual_ts as f64 / f64::from(self.sample_rate)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An MP3 of `frames` silent MPEG-1 Layer III frames (128 kbps, 44.1 kHz, stereo, 417 bytes
    /// each, 1152 samples each) with no Xing or Info header, so the file states no length.
    fn bare_mp3(frames: usize) -> Arc<Vec<u8>> {
        let mut bytes = Vec::new();
        for _ in 0..frames {
            bytes.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            bytes.extend(std::iter::repeat_n(0_u8, 417 - 4));
        }
        Arc::new(bytes)
    }

    fn seconds(frames: usize) -> f64 {
        frames as f64 * 1152.0 / 44_100.0
    }

    #[test]
    fn a_short_mp3_with_no_length_header_still_has_a_total() {
        // Fewer than 17 frames: the reader cannot even estimate a length from the bitrate.
        let clip = Clip::open(bare_mp3(10), "mp3").expect("opens");
        let total = clip.duration.expect("a total").as_secs_f64();
        assert!((total - seconds(10)).abs() < 0.001, "{total}");
    }

    #[test]
    fn a_longer_mp3_gets_its_exact_total_too() {
        let clip = Clip::open(bare_mp3(200), "mp3").expect("opens");
        let total = clip.duration.expect("a total").as_secs_f64();
        assert!((total - seconds(200)).abs() < 0.001, "{total}");
    }

    #[test]
    fn an_mp3_read_to_its_end_can_start_again() {
        let mut clip = Clip::open(bare_mp3(100), "mp3").expect("opens");
        let chunks = std::iter::from_fn(|| clip.next_chunk().map(|_| ())).count();
        assert!(clip.seek(Duration::ZERO).as_secs_f64() < 0.05);
        let again = std::iter::from_fn(|| clip.next_chunk().map(|_| ())).count();
        assert!(again + 2 >= chunks, "{again} of {chunks} chunks");
    }

    #[test]
    fn an_mp3_with_no_length_header_can_seek() {
        let mut clip = Clip::open(bare_mp3(100), "mp3").expect("opens");
        let landed = clip
            .seek(Duration::from_secs_f64(seconds(50)))
            .as_secs_f64();
        assert!((landed - seconds(50)).abs() < 0.05, "{landed}");
        assert!(clip.next_chunk().is_some(), "plays on after the seek");
        // Back to the start works as well.
        assert!(clip.seek(Duration::ZERO).as_secs_f64() < 0.05);
    }

    #[test]
    fn nonsense_is_still_refused() {
        assert_eq!(
            Clip::open(Arc::new(vec![1, 2, 3, 4]), "mp3").err(),
            Some(DecodeError::Unsupported)
        );
    }
}
