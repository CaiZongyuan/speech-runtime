//! Headless desktop capture and playback. Enable `native` on Windows, Linux or macOS.
#![cfg(all(
    feature = "native",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]

mod apm;
mod callback;
mod reference;
mod wav;

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    Device, FromSample, Sample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig,
    SupportedStreamConfigRange,
};
use hound::WavReader;
use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;
use thiserror::Error;

pub use apm::{APM_AVAILABLE, EchoCanceller};
use callback::{Monitor, TIMEOUT, stream_state};
pub use callback::{StreamStats, Timestamp};
pub use reference::{RenderBlock, RenderReference};

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("no matching {0} device")]
    NoDevice(&'static str),
    #[error("device setup failed: {0}")]
    Device(#[from] cpal::Error),
    #[error("stream interrupted, reopen the device to retry: {0}")]
    Stream(#[source] cpal::Error),
    #[error("device made no progress for five seconds")]
    Stalled,
    #[error(
        "capture queue overrun, lost {lost_frames} frames starting at device frame {first_frame}"
    )]
    Overrun { first_frame: u64, lost_frames: u64 },
    #[error("capture clock discontinuity before device frame {first_frame}, reopen the stream")]
    CaptureDiscontinuity { first_frame: u64 },
    #[error("recording duration must be positive and fit a 16 kHz mono PCM16 RIFF file")]
    InvalidDuration,
    #[error("{0}")]
    InvalidPcm(&'static str),
    #[error("audio visitor failed: {0}")]
    Visitor(String),
    #[error("playback cancelled")]
    Cancelled,
    #[error("playback failed previously, reopen the output device")]
    PlaybackFailed,
    #[error("echo cancellation requires the speech-audio/apm feature")]
    ApmUnavailable,
    #[error("audio processing failed: {0}")]
    Apm(String),
    #[error("render reference lost continuity at device frame {0}")]
    ReferenceLost(u64),
    #[error("file I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("WAV I/O failed: {0}")]
    Wav(#[from] hound::Error),
    #[error("resampler setup failed: {0}")]
    Resampler(#[from] rubato::ResamplerConstructionError),
    #[error("resampling failed: {0}")]
    Resample(#[from] rubato::ResampleError),
}

#[derive(Debug, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub input: bool,
    pub output: bool,
    pub default_input: bool,
    pub default_output: bool,
}

/// Device format and callback observations. The WAV fields also describe
/// worker-side PCM for in-memory capture and playback.
#[derive(Debug, Serialize)]
pub struct AudioReport {
    pub device_id: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
    pub wav_sample_rate: u32,
    pub wav_frames: u64,
    pub playback_time_estimated: bool,
    pub stats: StreamStats,
}

/// Enumerate the default CPAL host. Pass an opaque ID back to record or play.
pub fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let input = host.default_input_device().and_then(|dev| dev.id().ok());
    let output = host.default_output_device().and_then(|dev| dev.id().ok());
    host.devices()?
        .map(|device| {
            let id = device.id()?;
            Ok(DeviceInfo {
                id: id.to_string(),
                name: device.description()?.name().to_owned(),
                input: device.supports_input(),
                output: device.supports_output(),
                default_input: input.as_ref() == Some(&id),
                default_output: output.as_ref() == Some(&id),
            })
        })
        .collect()
}

enum Direction {
    Input,
    Output,
}

struct Endpoint {
    device: Device,
    id: String,
    config: SupportedStreamConfig,
}

fn negotiate<I: Iterator<Item = SupportedStreamConfigRange>>(
    default: Result<SupportedStreamConfig, cpal::Error>,
    supported: impl FnOnce() -> Result<I, cpal::Error>,
) -> Result<SupportedStreamConfig, AudioError> {
    let usable = |config: &SupportedStreamConfig| {
        wav::valid_format(config.channels(), config.sample_rate())
            && !config.sample_format().is_dsd()
    };
    match default {
        Ok(config) if usable(&config) => return Ok(config),
        Err(error) if error.kind() != cpal::ErrorKind::UnsupportedConfig => {
            return Err(error.into());
        }
        _ => {}
    }
    supported()?
        .filter_map(|range| {
            range
                .try_with_standard_sample_rate()
                .or_else(|| range.try_with_sample_rate(range.max_sample_rate().min(wav::MAX_RATE)))
        })
        .find(usable)
        .ok_or(AudioError::InvalidPcm("no supported PCM configuration"))
}

impl Endpoint {
    fn open(direction: Direction, id: Option<&str>) -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let device = match id {
            Some(id) => host.device_by_id(&id.parse()?),
            None => match direction {
                Direction::Input => host.default_input_device(),
                Direction::Output => host.default_output_device(),
            },
        }
        .ok_or(AudioError::NoDevice(match direction {
            Direction::Input => "input",
            Direction::Output => "output",
        }))?;
        let id = device.id()?.to_string();
        let config = match direction {
            Direction::Input => negotiate(device.default_input_config(), || {
                device.supported_input_configs()
            })?,
            Direction::Output => negotiate(device.default_output_config(), || {
                device.supported_output_configs()
            })?,
        };
        Ok(Self { device, id, config })
    }

    fn report(self, wav_rate: u32, frames: u64, playback: bool, stats: StreamStats) -> AudioReport {
        AudioReport {
            device_id: self.id,
            sample_rate: self.config.sample_rate(),
            channels: self.config.channels(),
            sample_format: self.config.sample_format().to_string(),
            wav_sample_rate: wav_rate,
            wav_frames: frames,
            playback_time_estimated: playback,
            stats,
        }
    }
}

// Select the native sample type once, before constructing either callback.
macro_rules! dispatch {
    ($endpoint:ident, $run:ident, $($arg:expr),+) => {
        match $endpoint.config.sample_format() {
            SampleFormat::F32 => $run::<f32>(&$endpoint, $($arg),+),
            SampleFormat::F64 => $run::<f64>(&$endpoint, $($arg),+),
            SampleFormat::I8 => $run::<i8>(&$endpoint, $($arg),+),
            SampleFormat::I16 => $run::<i16>(&$endpoint, $($arg),+),
            SampleFormat::I24 => $run::<cpal::I24>(&$endpoint, $($arg),+),
            SampleFormat::I32 => $run::<i32>(&$endpoint, $($arg),+),
            SampleFormat::I64 => $run::<i64>(&$endpoint, $($arg),+),
            SampleFormat::U8 => $run::<u8>(&$endpoint, $($arg),+),
            SampleFormat::U16 => $run::<u16>(&$endpoint, $($arg),+),
            SampleFormat::U24 => $run::<cpal::U24>(&$endpoint, $($arg),+),
            SampleFormat::U32 => $run::<u32>(&$endpoint, $($arg),+),
            SampleFormat::U64 => $run::<u64>(&$endpoint, $($arg),+),
            _ => Err(AudioError::InvalidPcm("unsupported device sample format")),
        }
    };
}

mod playback;
pub use playback::{PcmPlayer, PlaybackCancellation};

/// Record into a new 16 kHz mono PCM16 file. Blocks the caller through
/// finalization. A missing ID selects the system default input.
pub fn record(
    path: impl AsRef<Path>,
    duration: Duration,
    device_id: Option<&str>,
) -> Result<AudioReport, AudioError> {
    wav::recording_frames(duration)?;
    wav::save(path.as_ref(), |writer| {
        visit_mic_16k(duration, device_id, |mono| {
            for &sample in mono {
                writer.write_sample(i16::from_sample(sample.clamp(-1.0, 1.0)))?;
            }
            Ok(())
        })
    })
}

/// Downmix and resample a WAV on this worker. The visitor borrows 10 ms
/// of mono float PCM per call, with a possible short tail. Returns the
/// number of output frames. A visitor error stops reading immediately.
pub fn visit_wav_16k(
    path: impl AsRef<Path>,
    visit: impl FnMut(&[f32]) -> Result<(), AudioError>,
) -> Result<u64, AudioError> {
    let mut reader = WavReader::open(path)?;
    wav::validate(&reader)?;
    let rate = reader.spec().sample_rate;
    let frames = u64::from(reader.duration());
    let output_frames = (frames * u64::from(wav::RATE)).div_ceil(u64::from(rate));
    wav::convert::<{ wav::TEN_MS }>(
        rate,
        frames,
        wav::RATE,
        output_frames,
        |mono| wav::read_mono(&mut reader, mono),
        visit,
    )?;
    Ok(output_frames)
}

/// Capture directly into the same worker-side visitor as [visit_wav_16k].
/// The CPAL callback only enqueues native samples. Slow visitors can cause
/// [AudioError::Overrun]. Return an error to stop and release the stream.
pub fn visit_mic_16k(
    duration: Duration,
    device_id: Option<&str>,
    mut visit: impl FnMut(&[f32]) -> Result<(), AudioError>,
) -> Result<AudioReport, AudioError> {
    visit_mic_16k_timed(duration, device_id, |samples, _| visit(samples))
}

/// Like [visit_mic_16k], with the first sample's estimated capture instant
/// derived from the CPAL stream clock and the host callback timestamp.
pub fn visit_mic_16k_timed(
    duration: Duration,
    device_id: Option<&str>,
    visit: impl FnMut(&[f32], Instant) -> Result<(), AudioError>,
) -> Result<AudioReport, AudioError> {
    visit_mic_16k_until(duration, device_id, || false, visit)
}

/// Check for cancellation on the capture worker, even when a stalled device
/// supplies no input. The stop predicate never runs on the audio callback.
pub fn visit_mic_16k_until(
    duration: Duration,
    device_id: Option<&str>,
    stopped: impl Fn() -> bool,
    mut visit: impl FnMut(&[f32], Instant) -> Result<(), AudioError>,
) -> Result<AudioReport, AudioError> {
    let frames = wav::recording_frames(duration)?;
    if stopped() {
        return Err(AudioError::Cancelled);
    }
    let endpoint = Endpoint::open(Direction::Input, device_id)?;
    let stats = dispatch!(endpoint, capture, frames, &stopped, &mut visit)?;
    Ok(endpoint.report(wav::RATE, frames, false, stats))
}

fn capture<T>(
    endpoint: &Endpoint,
    wav_frames: u64,
    stopped: &impl Fn() -> bool,
    visit: &mut impl FnMut(&[f32], Instant) -> Result<(), AudioError>,
) -> Result<StreamStats, AudioError>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let config = endpoint.config.config();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let frames = (wav_frames * u64::from(rate)).div_ceil(u64::from(wav::RATE));
    let capacity = rate as usize / 4;
    let (mut tx, rx) = RingBuffer::new(capacity * channels);
    let (mut callback, errors, mut monitor) = stream_state(channels, rate, frames, capacity);
    let mut clock = callback.capture_clock();
    let stream = endpoint.device.build_input_stream::<T, _, _>(
        config,
        move |data, info| callback.capture(&mut tx, data, info.timestamp()),
        errors,
        Some(TIMEOUT),
    )?;
    stream.play()?;
    let mut first = 0;
    capture_queue(
        config,
        frames,
        wav_frames,
        rx,
        &mut monitor,
        stopped,
        |samples| {
            let captured = clock.at(first)?;
            first += samples.len() as u64;
            visit(samples, captured)
        },
    )?;
    monitor.finish(stream)
}

fn capture_queue<T: Sample>(
    config: StreamConfig,
    frames: u64,
    wav_frames: u64,
    mut rx: Consumer<T>,
    monitor: &mut Monitor,
    stopped: &impl Fn() -> bool,
    visit: impl FnMut(&[f32]) -> Result<(), AudioError>,
) -> Result<(), AudioError>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let mut buffer = Vec::new();
    wav::convert::<{ wav::TEN_MS }>(
        config.sample_rate,
        frames,
        wav::RATE,
        wav_frames,
        |mono| {
            buffer.resize(mono.len() * channels, T::EQUILIBRIUM);
            monitor.wait_for(|_| {
                if stopped() {
                    return Some(Err(AudioError::Cancelled));
                }
                rx.pop_entire_slice(&mut buffer).ok().map(Ok)
            })??;
            let samples = buffer.iter().map(|&sample| Ok(f32::from_sample(sample)));
            wav::downmix(mono, channels, samples)
        },
        visit,
    )
}

/// Stream a WAV through the selected output (or the default). Blocks through
/// the backend's estimated playback time for the final submitted frame.
pub fn play(path: impl AsRef<Path>, device_id: Option<&str>) -> Result<AudioReport, AudioError> {
    let mut reader = WavReader::open(path)?;
    wav::validate(&reader)?;
    let endpoint = Endpoint::open(Direction::Output, device_id)?;
    let stats = dispatch!(endpoint, render, &mut reader)?;
    Ok(endpoint.report(
        reader.spec().sample_rate,
        u64::from(reader.duration()),
        true,
        stats,
    ))
}

fn render<T>(
    endpoint: &Endpoint,
    reader: &mut WavReader<BufReader<File>>,
) -> Result<StreamStats, AudioError>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let config = endpoint.config.config();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let wav_rate = reader.spec().sample_rate;
    let wav_frames = u64::from(reader.duration());
    let frames = (wav_frames * u64::from(rate)).div_ceil(u64::from(wav_rate));
    let capacity = rate as usize / 4;
    let (tx, mut rx) = RingBuffer::new(capacity * channels);
    let (mut callback, errors, mut monitor) = stream_state(channels, rate, frames, capacity);
    let stream = endpoint.device.build_output_stream::<T, _, _>(
        config,
        move |data, info| callback.render(&mut rx, data, info.timestamp()),
        errors,
        Some(TIMEOUT),
    )?;
    play_queue(config, frames, tx, &mut monitor, reader, || stream.play())?;
    monitor.finish(stream)
}

fn play_queue<T: Sample + FromSample<f32>>(
    config: StreamConfig,
    frames: u64,
    mut tx: Producer<T>,
    monitor: &mut Monitor,
    reader: &mut WavReader<BufReader<File>>,
    start: impl Fn() -> Result<(), cpal::Error>,
) -> Result<(), AudioError> {
    let channels = usize::from(config.channels);
    let mut buffer = vec![T::EQUILIBRIUM; wav::BLOCK * channels];
    let mut started = false;
    wav::convert::<{ wav::BLOCK }>(
        reader.spec().sample_rate,
        u64::from(reader.duration()),
        config.sample_rate,
        frames,
        |out| wav::read_mono(reader, out),
        |mono| {
            let data = &mut buffer[..mono.len() * channels];
            interleave(mono, channels, data);
            // Pre-fill before starting. For a short file the entire clip fits.
            if !started && tx.slots() < data.len() {
                start()?;
                started = true;
            }
            monitor.wait_for(|_| tx.push_entire_slice(data).ok())
        },
    )?;
    if !started {
        start()?;
    }
    Ok(())
}

fn interleave<T: Sample + FromSample<f32>>(mono: &[f32], channels: usize, data: &mut [T]) {
    for (frame, &sample) in data.chunks_exact_mut(channels).zip(mono) {
        frame.fill(T::from_sample(sample.clamp(-1.0, 1.0_f32.next_down())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiation_prefers_the_default_and_falls_back_only_for_format_errors() {
        let pcm = SupportedStreamConfigRange::new(
            2,
            16_000,
            96_000,
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::I16,
        );
        let dsd = SupportedStreamConfigRange::new(
            2,
            48_000,
            48_000,
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::DsdU8,
        );
        let supported = || Ok([dsd, pcm].into_iter());
        let default = pcm.with_sample_rate(44_100);
        assert_eq!(negotiate(Ok(default), supported).unwrap(), default);
        let fallback = negotiate(Ok(dsd.with_max_sample_rate()), supported).unwrap();
        assert_eq!(fallback, pcm.with_sample_rate(48_000));
        let error = cpal::Error::new(cpal::ErrorKind::PermissionDenied);
        assert!(matches!(
            negotiate(Err(error), supported),
            Err(AudioError::Device(_))
        ));
    }
}
