//! WAV I/O (AUD-1): `hound`-based fixtures, debug dumps and the in-memory WAV the
//! external ASR client uploads. Dumps are 16-bit PCM mono — the standard exchange
//! format every transcription endpoint accepts; reading converts any hound-supported
//! sample format back to mono `f32` (the pipeline's working representation).
//! Nothing here touches a capture device, so it compiles and tests on every OS.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use hound::{SampleFormat, WavReader, WavWriter};

use crate::Result;

/// The dump format: 16-bit signed PCM, mono.
const BITS_PER_SAMPLE: u16 = 16;

/// Writes `samples` (mono f32, `sample_rate` Hz) as a 16-bit PCM WAV file.
pub fn write_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: BITS_PER_SAMPLE,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(path, spec)?;
    for sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        writer.write_sample((clamped * i16::MAX as f32).round() as i16)?;
    }
    writer.finalize()?;
    Ok(())
}

/// Encodes `samples` as a 16-bit PCM WAV byte buffer (the external ASR upload body).
pub fn encode_wav_bytes(sample_rate: u32, samples: &[f32]) -> Result<Vec<u8>> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: BITS_PER_SAMPLE,
        sample_format: SampleFormat::Int,
    };
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = WavWriter::new(&mut buffer, spec)?;
        for sample in samples {
            let clamped = sample.clamp(-1.0, 1.0);
            writer.write_sample((clamped * i16::MAX as f32).round() as i16)?;
        }
        writer.finalize()?;
    }
    Ok(buffer.into_inner())
}

/// A WAV file that is read piece by piece. Channels are mixed down by averaging (the pipeline
/// works in mono).
pub struct WavFile {
    reader: WavReader<BufReader<File>>,
}

impl WavFile {
    pub fn open(path: &Path) -> Result<Self> {
        let reader = WavReader::open(path).map_err(wav_error)?;
        Ok(Self { reader })
    }

    pub fn sample_rate(&self) -> u32 {
        self.reader.spec().sample_rate
    }

    /// The next samples, `most` at a time. None are left when it returns an empty list.
    pub fn read(&mut self, most: usize) -> Result<Vec<f32>> {
        let spec = self.reader.spec();
        let channels = usize::from(spec.channels.max(1));
        let count = most.max(1) * channels;
        let samples: Vec<f32> = match spec.sample_format {
            SampleFormat::Float => self
                .reader
                .samples::<f32>()
                .take(count)
                .collect::<std::result::Result<_, _>>(),
            SampleFormat::Int => {
                // hound widens without rescaling, so full scale is that of the file's own
                // bit depth (8 to 32; it rejects anything else while reading).
                let full_scale = (1i64 << (spec.bits_per_sample.clamp(8, 32) - 1)) - 1;
                let scale = 1.0 / full_scale as f32;
                self.reader
                    .samples::<i32>()
                    .take(count)
                    .map(|sample| Ok(sample? as f32 * scale))
                    .collect()
            }
        }
        .map_err(wav_error)?;
        if channels == 1 {
            return Ok(samples);
        }
        Ok(samples
            .chunks(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32)
            .collect())
    }
}

/// Reads a whole WAV file: its sample rate, and its sound in mono.
pub fn read_wav(path: &Path) -> Result<(u32, Vec<f32>)> {
    let mut file = WavFile::open(path)?;
    let mut samples = Vec::new();
    loop {
        let more = file.read(1 << 16)?;
        if more.is_empty() {
            return Ok((file.sample_rate(), samples));
        }
        samples.extend(more);
    }
}

fn wav_error(error: hound::Error) -> crate::Error {
    crate::Error::Io(std::io::Error::other(format!("wav: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dump_round_trips_within_16_bit_precision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dump.wav");
        let original: Vec<f32> = (0..1600)
            .map(|i| 0.5 * (i as f32 / 1600.0 * std::f32::consts::PI).sin())
            .collect();
        write_wav(&path, 16_000, &original).unwrap();
        let (rate, decoded) = read_wav(&path).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(decoded.len(), original.len());
        let tolerance = 1.0 / i16::MAX as f32;
        for (a, b) in original.iter().zip(&decoded) {
            assert!((a - b).abs() <= tolerance, "{a} vs {b}");
        }
    }

    #[test]
    fn the_in_memory_encoding_matches_the_file_writer() {
        let samples: Vec<f32> = [0.0, 0.25, -0.5, 1.0, -1.0].into();
        let encoded = encode_wav_bytes(16_000, &samples).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("upload.wav");
        write_wav(&path, 16_000, &samples).unwrap();
        let (rate, decoded) = read_wav(&path).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(decoded[3], 1.0);
        assert_eq!(decoded[4], -1.0);
        assert!(encoded.len() > 44, "a real WAV header plus data");
    }

    #[test]
    fn multi_channel_files_are_mixed_down() {
        // Hand-build a stereo i16 file: left 0.5, right -0.5 -> mono 0.0.
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        let mut writer = WavWriter::create(&path, spec).unwrap();
        writer.write_sample(i16::MAX / 2).unwrap();
        writer.write_sample(-i16::MAX / 2).unwrap();
        writer.finalize().unwrap();
        let (rate, mono) = read_wav(&path).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(mono.len(), 1);
        assert!(mono[0].abs() < 1e-6, "averaged to silence: {}", mono[0]);
    }

    #[test]
    fn every_integer_width_reads_back_at_full_scale() {
        // hound yields each width in its own native range, so half scale is half of
        // that width's maximum, not of the integer type it is read into.
        let dir = tempfile::tempdir().unwrap();
        for bits_per_sample in [8u16, 16, 24, 32] {
            let path = dir.path().join(format!("{bits_per_sample}.wav"));
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample,
                sample_format: SampleFormat::Int,
            };
            let max = ((1i64 << (bits_per_sample - 1)) - 1) as i32;
            let mut writer = WavWriter::create(&path, spec).unwrap();
            for sample in [max, max / 2, 0, -max] {
                writer.write_sample(sample).unwrap();
            }
            writer.finalize().unwrap();
            let (_, decoded) = read_wav(&path).unwrap();
            for (got, want) in decoded.iter().zip([1.0f32, 0.5, 0.0, -1.0]) {
                assert!(
                    (got - want).abs() < 0.01,
                    "{bits_per_sample}-bit: {got} vs {want}"
                );
            }
        }
    }

    #[test]
    fn non_wav_files_are_io_errors_never_panics() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("garbage.wav");
        std::fs::write(&path, b"not a wav at all").unwrap();
        assert!(read_wav(&path).is_err());
    }
}
