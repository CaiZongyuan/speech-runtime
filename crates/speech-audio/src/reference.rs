//! Optional playback tap. Copy the final native buffer on the callback and
//! resample on the DSP worker, including underruns, padding and cutoff silence.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use cpal::{FromSample, OutputStreamTimestamp, Sample};
use rtrb::{Producer, RingBuffer};
use rubato::Resampler;

use crate::{AudioError, wav};

/// One 10 ms mono reference block on the playback stream's 16 kHz timeline.
#[derive(Debug)]
pub struct RenderBlock {
    pub first_frame: u64,
    pub predicted_playback: Instant,
    pub samples: [f32; wav::TEN_MS],
}

/// A bounded, independent reader for the actual CPAL output signal.
pub struct RenderReference {
    read: Box<dyn FnMut() -> Result<Poll<Option<RenderBlock>>, AudioError> + Send>,
}

impl RenderReference {
    /// Poll synchronously from the DSP worker. Pending means more callback
    /// data is needed. Ready(None) means the stream closed and was drained.
    /// A lost reference requires realignment and a fresh stream.
    pub fn try_next_16k(&mut self) -> Result<Poll<Option<RenderBlock>>, AudioError> {
        (self.read)()
    }
}

#[derive(Clone, Copy)]
struct Anchor {
    device_frame: u64,
    playback: Instant,
}

pub(crate) struct Tap<T> {
    samples: Producer<T>,
    anchors: Producer<Anchor>,
    lost_at: Arc<AtomicU64>,
    channels: usize,
    frames: u64,
}

impl<T: Sample + Send + 'static> Tap<T>
where
    f32: FromSample<T>,
{
    pub(crate) fn new(rate: u32, channels: usize) -> Result<(Self, RenderReference), AudioError> {
        let (samples, mut rx) = RingBuffer::new(rate as usize / 4 * channels);
        let (anchors, mut timestamps) = RingBuffer::<Anchor>::new(256);
        let lost_at = Arc::new(AtomicU64::new(u64::MAX));
        let tap = Self {
            samples,
            anchors,
            lost_at: lost_at.clone(),
            channels,
            frames: 0,
        };
        let mut filter = (rate != wav::RATE)
            .then(|| wav::resampler(rate, wav::RATE, wav::TEN_MS))
            .transpose()?;
        let max_input = filter
            .as_ref()
            .map_or(wav::TEN_MS, Resampler::input_frames_max);
        let mut native = vec![T::EQUILIBRIUM; max_input * channels];
        let mut mono = vec![0.0; max_input];
        let mut consumed = 0;
        let mut first_frame = 0;
        let mut anchor = None;
        let read = Box::new(move || {
            let closed = rx.is_abandoned();
            let gap = lost_at.load(Ordering::Acquire);
            if gap != u64::MAX {
                return Err(AudioError::ReferenceLost(gap));
            }
            let needed = filter
                .as_ref()
                .map_or(wav::TEN_MS, Resampler::input_frames_next);
            let available = rx.slots() / channels;
            if !closed && available < needed {
                return Ok(Poll::Pending);
            }
            let device_frame = first_frame * u64::from(rate) / u64::from(wav::RATE);
            if device_frame >= consumed + available as u64 {
                return Ok(Poll::Ready(None));
            }
            // Lookahead belongs to a later output block. Retain its clock
            // anchor until that block's actual first sample reaches us.
            while timestamps
                .peek()
                .is_ok_and(|a| a.device_frame <= device_frame)
            {
                anchor = timestamps.pop().ok();
            }
            let clock = anchor.ok_or(AudioError::ReferenceLost(device_frame))?;
            let offset = (device_frame - clock.device_frame) * 1_000_000_000 / u64::from(rate);
            let predicted_playback = clock
                .playback
                .checked_add(Duration::from_nanos(offset))
                .ok_or(AudioError::ReferenceLost(device_frame))?;
            let count = available.min(needed);
            let data = &mut native[..count * channels];
            rx.pop_entire_slice(data)
                .map_err(|_| AudioError::ReferenceLost(device_frame))?;
            consumed += count as u64;
            // Every output channel carries the same quantized mono signal.
            for (out, frame) in mono.iter_mut().zip(data.chunks_exact(channels)) {
                *out = f32::from_sample(frame[0]);
            }
            mono[count..needed].fill(0.0);
            let mut samples = [0.0; wav::TEN_MS];
            if let Some(filter) = &mut filter {
                filter.process_into_buffer(&[&mono[..needed]], &mut [&mut samples], None)?;
                samples.iter_mut().for_each(|x| *x = x.clamp(-1.0, 1.0));
            } else {
                samples.copy_from_slice(&mono);
            }
            let block = RenderBlock {
                first_frame,
                predicted_playback,
                samples,
            };
            first_frame += wav::TEN_MS as u64;
            Ok(Poll::Ready(Some(block)))
        });
        Ok((tap, RenderReference { read }))
    }
}

impl<T: Copy> Tap<T> {
    pub(crate) fn submit(
        &mut self,
        data: &[T],
        start: Instant,
        timestamp: OutputStreamTimestamp,
        discontinuity: bool,
    ) {
        if data.is_empty()
            || self.samples.is_abandoned()
            || self.lost_at.load(Ordering::Relaxed) != u64::MAX
        {
            return;
        }
        let delay = timestamp.playback.duration_since(timestamp.callback);
        let Some(playback) = start.checked_add(delay) else {
            self.lost_at.store(self.frames, Ordering::Release);
            return;
        };
        let anchor = Anchor {
            device_frame: self.frames,
            playback,
        };
        if discontinuity
            || self.anchors.push(anchor).is_err()
            || self.samples.push_entire_slice(data).is_err()
        {
            self.lost_at.store(self.frames, Ordering::Release);
            return;
        }
        self.frames += (data.len() / self.channels) as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::StreamInstant;

    fn stamp() -> OutputStreamTimestamp {
        OutputStreamTimestamp {
            callback: StreamInstant::ZERO,
            playback: StreamInstant::from_millis(20),
        }
    }

    #[test]
    fn lookahead_keeps_the_correct_render_clock_and_flushes_the_last_block() {
        let (mut tap, mut reference) = Tap::new(44_100, 2).unwrap();
        let start = Instant::now();
        tap.submit(&[16384_i16; 1764], start, stamp(), false);
        tap.submit(
            &[-8192_i16; 1764],
            start + Duration::from_millis(21),
            stamp(),
            false,
        );
        drop(tap);
        for (ms, level) in [(20, 0.5), (30, 0.5), (41, -0.25), (51, -0.25)] {
            let Poll::Ready(Some(block)) = reference.try_next_16k().unwrap() else {
                panic!()
            };
            assert_eq!(block.predicted_playback, start + Duration::from_millis(ms));
            assert!((block.samples[80] - level).abs() < 0.001);
        }
        assert!(matches!(
            reference.try_next_16k().unwrap(),
            Poll::Ready(None)
        ));
    }

    #[test]
    fn reference_loss_is_terminal_and_never_waits_on_the_reader() {
        let (mut tap, mut reference) = Tap::new(16_000, 1).unwrap();
        tap.submit(&[0.0_f32; 4000], Instant::now(), stamp(), false);
        tap.submit(&[0.0; 1], Instant::now(), stamp(), false);
        assert!(matches!(
            reference.try_next_16k(),
            Err(AudioError::ReferenceLost(4000))
        ));
        let (mut tap, mut reference) = Tap::new(16_000, 1).unwrap();
        tap.submit(&[0.0_f32; 160], Instant::now(), stamp(), true);
        assert!(matches!(
            reference.try_next_16k(),
            Err(AudioError::ReferenceLost(0))
        ));
    }
}
