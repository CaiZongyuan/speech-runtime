//! Streaming conversion and file ownership on the calling thread.
use std::fs::File;
use std::io::{self, BufWriter, Read};
use std::path::Path;
use std::time::Duration;

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use rubato::{
    Resampler, SincFixedOut, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use tempfile::NamedTempFile;

use crate::AudioError;

pub(crate) const RATE: u32 = 16_000;
pub(crate) const TEN_MS: usize = RATE as usize / 100;
pub(crate) const MAX_RATE: u32 = 192_000;
pub(crate) const BLOCK: usize = 512;

pub(crate) fn recording_frames(duration: Duration) -> Result<u64, AudioError> {
    let frames = (duration.as_nanos() * u128::from(RATE)).div_ceil(1_000_000_000);
    // Classic RIFF length includes the 36 header bytes after the size field.
    if frames == 0 || frames > u128::from((u32::MAX - 36) / 2) {
        return Err(AudioError::InvalidDuration);
    }
    Ok(frames as u64)
}

pub(crate) fn save<T>(
    path: &Path,
    write: impl FnOnce(&mut WavWriter<BufWriter<&File>>) -> Result<T, AudioError>,
) -> Result<T, AudioError> {
    if path.file_name().is_none() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "missing recording file name").into(),
        );
    }
    if path.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "recording path already exists",
        )
        .into());
    }
    let temp = NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    let spec = WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::new(BufWriter::new(temp.as_file()), spec)?;
    let result = write(&mut writer)?;
    writer.finalize()?;
    temp.persist_noclobber(path).map_err(|err| err.error)?;
    Ok(result)
}

pub(crate) fn validate(reader: &WavReader<impl Read>) -> Result<(), AudioError> {
    let spec = reader.spec();
    if reader.duration() == 0 {
        return Err(AudioError::InvalidPcm("empty WAV"));
    }
    if !valid_format(spec.channels, spec.sample_rate)
        || !matches!(
            (spec.sample_format, spec.bits_per_sample),
            (SampleFormat::Int, 8 | 16 | 24 | 32) | (SampleFormat::Float, 32)
        )
    {
        return Err(AudioError::InvalidPcm("unsupported WAV format"));
    }
    Ok(())
}

pub(crate) fn valid_format(channels: u16, rate: u32) -> bool {
    (1..=32).contains(&channels) && (8_000..=MAX_RATE).contains(&rate)
}

pub(crate) fn read_mono(
    reader: &mut WavReader<impl Read>,
    out: &mut [f32],
) -> Result<(), AudioError> {
    let spec = reader.spec();
    let channels = usize::from(spec.channels);
    match spec.sample_format {
        SampleFormat::Int => {
            let scale = (1_u32 << (spec.bits_per_sample - 1)) as f32;
            let samples = reader
                .samples::<i32>()
                .map(|sample| Ok(sample? as f32 / scale));
            downmix(out, channels, samples)
        }
        SampleFormat::Float => {
            let samples = reader
                .samples::<f32>()
                .map(|sample| sample.map_err(AudioError::from));
            downmix(out, channels, samples)
        }
    }
}

pub(crate) fn downmix(
    out: &mut [f32],
    channels: usize,
    mut samples: impl Iterator<Item = Result<f32, AudioError>>,
) -> Result<(), AudioError> {
    for frame in out {
        let mut sum = 0.0;
        for _ in 0..channels {
            sum += samples
                .next()
                .ok_or(AudioError::InvalidPcm("incomplete audio frame"))??;
        }
        if !sum.is_finite() {
            return Err(AudioError::InvalidPcm("non-finite audio sample"));
        }
        *frame = (sum / channels as f32).clamp(-1.0, 1.0);
    }
    Ok(())
}

pub(crate) fn resampler(
    input_rate: u32,
    output_rate: u32,
    block: usize,
) -> Result<SincFixedOut<f32>, AudioError> {
    let params = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.92,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let ratio = f64::from(output_rate) / f64::from(input_rate);
    Ok(SincFixedOut::new(ratio, 1.0, params, block, 1)?)
}

/// Keep one filter across all blocks. SincFixedOut requests its lookahead in
/// the first read. Pad the last read and emit exactly the requested duration.
pub(crate) fn convert<const N: usize>(
    input_rate: u32,
    mut input_frames: u64,
    output_rate: u32,
    mut output_frames: u64,
    mut read: impl FnMut(&mut [f32]) -> Result<(), AudioError>,
    mut write: impl FnMut(&[f32]) -> Result<(), AudioError>,
) -> Result<(), AudioError> {
    let mut output = [0.0; N];
    if input_rate == output_rate {
        while output_frames > 0 {
            let len = output_frames.min(N as u64) as usize;
            read(&mut output[..len])?;
            write(&output[..len])?;
            output_frames -= len as u64;
        }
        return Ok(());
    }
    let mut resampler = resampler(input_rate, output_rate, N)?;
    let mut input = vec![0.0; resampler.input_frames_max()];
    while output_frames > 0 {
        let needed = resampler.input_frames_next();
        let len = input_frames.min(needed as u64) as usize;
        read(&mut input[..len])?;
        input_frames -= len as u64;
        input[len..needed].fill(0.0);
        resampler.process_into_buffer(&[&input[..needed]], &mut [&mut output[..]], None)?;
        let produced = output_frames.min(N as u64) as usize;
        // A band-limited step can overshoot even for normalized input.
        for sample in &mut output[..produced] {
            *sample = sample.clamp(-1.0, 1.0);
        }
        write(&output[..produced])?;
        output_frames -= produced as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;
    use std::io::Cursor;

    use super::*;

    fn tone(rate: u32, hz: f32, count: usize) -> Vec<f32> {
        (0..count)
            .map(|index| (TAU * hz * index as f32 / rate as f32).sin())
            .collect()
    }

    fn converted(rate: u32, output: u32, source: &[f32]) -> Vec<f32> {
        let frames = source.len() as u64;
        let target = (frames * u64::from(output)).div_ceil(u64::from(rate));
        let mut remaining = source;
        let mut result = Vec::new();
        convert::<BLOCK>(
            rate,
            frames,
            output,
            target,
            |block| {
                let (input, rest) = remaining.split_at(block.len());
                block.copy_from_slice(input);
                remaining = rest;
                Ok(())
            },
            |block| {
                result.extend_from_slice(block);
                Ok(())
            },
        )
        .unwrap();
        assert!(remaining.is_empty());
        assert_eq!(result.len() as u64, target);
        result
    }

    #[test]
    fn capture_filter_preserves_speech_band_and_rejects_aliasing() {
        let signal = converted(48_000, RATE, &tone(48_000, 1000.0, 4800));
        let noise = converted(48_000, RATE, &tone(48_000, 12_000.0, 4800));
        let rms = |samples: &[f32]| {
            let middle = &samples[64..samples.len() - 64];
            (middle.iter().map(|x| x * x).sum::<f32>() / middle.len() as f32).sqrt()
        };
        assert!((0.69..0.72).contains(&rms(&signal)));
        assert!(rms(&noise) < 0.005);
    }

    #[test]
    fn conversion_preserves_short_tails_and_fractional_frame_counts() {
        for (src, dst) in [
            (44_100, RATE),
            (24_000, 44_100),
            (24_000, 48_000),
            (8_000, 192_000),
            (192_000, 8_000),
            (RATE, RATE),
        ] {
            for len in [1, 511, 512, 513, 4097] {
                let result = converted(src, dst, &vec![0.5; len]);
                assert!(result.iter().all(|s| s.is_finite()));
                if result.len() > 200 && len > 100 {
                    assert!((result[result.len() / 2] - 0.5).abs() < 0.005);
                }
            }
        }
    }

    #[test]
    fn recording_publishes_finalized_pcm_and_keeps_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.wav");
        save(&path, |writer| {
            writer.write_sample(i16::MIN)?;
            writer.write_sample(16384_i16)?;
            Ok(())
        })
        .unwrap();
        assert!(
            matches!(crate::record(&path, Duration::from_secs(1), None), Err(AudioError::Io(err)) if err.kind() == io::ErrorKind::AlreadyExists)
        );
        let mut wav = WavReader::open(&path).unwrap();
        validate(&wav).unwrap();
        assert_eq!(wav.spec().sample_rate, RATE);
        assert_eq!(wav.spec().channels, 1);
        assert_eq!(wav.duration(), 2);
        let mut mono = [0.0; 2];
        read_mono(&mut wav, &mut mono).unwrap();
        assert_eq!(mono, [-1.0, 0.5]);
    }

    #[test]
    fn stereo_wav_downmixes_and_rejects_non_finite_samples() {
        let mut bytes = Cursor::new(Vec::new());
        let spec = WavSpec {
            channels: 2,
            sample_rate: 24_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let mut writer = WavWriter::new(&mut bytes, spec).unwrap();
        for sample in [1.0, -1.0, 0.5, 1.0, f32::NAN, 0.0] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        bytes.set_position(0);
        let mut reader = WavReader::new(bytes).unwrap();
        validate(&reader).unwrap();
        let mut out = [0.0; 2];
        read_mono(&mut reader, &mut out).unwrap();
        assert_eq!(out, [0.0, 0.75]);
        assert!(matches!(
            read_mono(&mut reader, &mut out[..1]),
            Err(AudioError::InvalidPcm(_))
        ));
    }

    #[test]
    fn invalid_requests_fail_before_device_setup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.wav");
        for duration in [Duration::ZERO, Duration::MAX] {
            assert!(matches!(
                crate::record(&path, duration, None),
                Err(AudioError::InvalidDuration)
            ));
        }
        assert!(!path.exists());
        save(&path, |_| Ok(())).unwrap();
        assert!(matches!(
            crate::play(&path, None),
            Err(AudioError::InvalidPcm("empty WAV"))
        ));
        std::fs::write(&path, b"invalid header").unwrap();
        assert!(matches!(crate::play(&path, None), Err(AudioError::Wav(_))));
    }
}
