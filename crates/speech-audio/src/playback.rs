//! One generated audio stream per playback owner. Only the producer waits.
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream};
use rtrb::{Producer, RingBuffer};
use rubato::{Resampler, SincFixedOut};

use crate::callback::{Monitor, TIMEOUT, stream_state};
use crate::reference::{RenderReference, Tap};
use crate::{AudioError, AudioReport, Direction, Endpoint, StreamStats, interleave, wav};

const SOURCE_RATE: u32 = 24_000;
const PLAYING: u8 = 0;
pub(crate) const PAUSED: u8 = 1;
pub(crate) const CANCELLED: u8 = 2;

struct Control {
    request: AtomicU8,
    device_rate: u32,
    submitted_frames: AtomicU64,
    paused_frames: AtomicU64,
    confirmed_frames: AtomicU64,
    // Publish both lengths before flushing the last, possibly rounded frame.
    source_frames: AtomicU64,
    total_frames: AtomicU64,
}

/// Cloneable, single-generation playback control. Only cancellation is final.
/// Progress reports count submissions to CPAL, before hardware buffering.
#[derive(Clone)]
pub struct PlaybackCancellation(Arc<Control>);

impl PlaybackCancellation {
    fn new(device_rate: u32) -> Self {
        Self(Arc::new(Control {
            request: AtomicU8::new(PLAYING),
            device_rate,
            submitted_frames: AtomicU64::new(0),
            paused_frames: AtomicU64::new(0),
            confirmed_frames: AtomicU64::new(u64::MAX),
            source_frames: AtomicU64::new(u64::MAX),
            total_frames: AtomicU64::new(u64::MAX),
        }))
    }

    /// Request provisional silence and retain the first unsubmitted sample.
    pub fn pause(&self) {
        let _ =
            self.0
                .request
                .compare_exchange(PLAYING, PAUSED, Ordering::Release, Ordering::Relaxed);
    }

    /// Continue from the frozen content cursor unless cancellation won.
    pub fn resume(&self) {
        let _ =
            self.0
                .request
                .compare_exchange(PAUSED, PLAYING, Ordering::Release, Ordering::Relaxed);
    }

    /// Requested state. [Self::paused_frames] tracks silence sent by the callback.
    pub fn is_paused(&self) -> bool {
        self.request() == PAUSED
    }

    /// Request silence starting with the next callback that observes this flag.
    pub fn cancel(&self) {
        self.0.request.store(CANCELLED, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.request() == CANCELLED
    }

    pub(crate) fn request(&self) -> u8 {
        self.0.request.load(Ordering::Acquire)
    }

    /// Device-rate silence inserted for provisional pauses only.
    pub fn paused_frames(&self) -> u64 {
        self.0.paused_frames.load(Ordering::Acquire)
    }

    /// Content frames submitted at the negotiated rate. Excludes pauses,
    /// underrun silence, final padding and cancellation silence.
    pub fn submitted_device_frames(&self) -> u64 {
        self.0.submitted_frames.load(Ordering::Acquire)
    }

    /// Nominal 24 kHz cursor derived from the actual device submissions.
    /// Round down fractional source frames and cap at the known input end.
    /// This is an estimate when resampling and does not measure audibility.
    pub fn submitted_source_frames(&self) -> u64 {
        let source = u128::from(self.submitted_device_frames()) * u128::from(SOURCE_RATE)
            / u128::from(self.0.device_rate);
        source.min(u128::from(self.0.source_frames.load(Ordering::Acquire))) as u64
    }

    pub(crate) fn report_pause(&self, frames: u64) {
        self.0.paused_frames.store(frames, Ordering::Release);
    }

    pub(crate) fn report_submission(&self, frames: u64) {
        self.0.submitted_frames.store(frames, Ordering::Release);
    }

    /// After output cutoff, read the final submitted device-frame count
    /// even if the synthesis worker is still inside the engine call.
    pub fn confirmed_frames(&self) -> Option<u64> {
        let frames = self.0.confirmed_frames.load(Ordering::Acquire);
        (frames != u64::MAX).then_some(frames)
    }

    pub(crate) fn confirm(&self, frames: u64) {
        self.0.confirmed_frames.store(frames, Ordering::Release);
    }

    pub(crate) fn total_frames(&self) -> u64 {
        self.0.total_frames.load(Ordering::Acquire)
    }
}

/// Bounded streaming output for 24 kHz mono float PCM. Keep one player per
/// generation on a producer worker. Call [Self::finish] to obtain the report.
pub struct PcmPlayer {
    endpoint: Endpoint,
    stream: Stream,
    worker: Worker,
}

impl PcmPlayer {
    /// Prepare the selected output. Start after the first converted block.
    pub fn open(device_id: Option<&str>) -> Result<Self, AudioError> {
        Self::prepare(device_id, false).map(|(player, _)| player)
    }

    /// Also copy the final buffers sent to CPAL into a separate, bounded
    /// echo-reference queue. Drain it concurrently on a DSP worker.
    pub fn open_with_reference(
        device_id: Option<&str>,
    ) -> Result<(Self, RenderReference), AudioError> {
        let (player, reference) = Self::prepare(device_id, true)?;
        Ok((player, reference.ok_or(AudioError::ReferenceLost(0))?))
    }

    fn prepare(
        device_id: Option<&str>,
        with_reference: bool,
    ) -> Result<(Self, Option<RenderReference>), AudioError> {
        let endpoint = Endpoint::open(Direction::Output, device_id)?;
        let (stream, worker, reference) = dispatch!(endpoint, open_stream, with_reference)?;
        Ok((
            Self {
                endpoint,
                stream,
                worker,
            },
            reference,
        ))
    }

    /// Send this handle to an independent controller to interrupt a blocked push.
    pub fn cancellation(&self) -> PlaybackCancellation {
        self.worker.control.clone()
    }

    /// Consume borrowed generated PCM in order. Backpressure waits on this
    /// worker. Invalid samples reject the whole slice. Cancellation or a
    /// stream failure can interrupt a push after a prefix has been accepted.
    pub fn push(&mut self, samples: &[f32]) -> Result<(), AudioError> {
        self.worker.push(samples, || self.stream.play())
    }

    /// Invalidate queued PCM and wait for the output owner's cutoff report.
    pub fn cancel(self) -> Result<AudioReport, AudioError> {
        self.worker.control.cancel();
        self.finish()
    }

    /// Flush the filter and wait through estimated playout. A concurrent
    /// cancellation skips the drain. Previously submitted frames may still
    /// reside in hardware. The report counts accepted input in wav_frames.
    pub fn finish(mut self) -> Result<AudioReport, AudioError> {
        self.worker.flush(|| self.stream.play())?;
        let stats = if self.worker.started {
            self.worker.monitor.finish(self.stream)?
        } else {
            let cancelled = self.worker.control.is_cancelled();
            if cancelled {
                self.worker.control.confirm(0);
            }
            StreamStats {
                queue_capacity_frames: self.worker.capacity,
                cancelled,
                ..StreamStats::default()
            }
        };
        Ok(self
            .endpoint
            .report(SOURCE_RATE, self.worker.source_frames, true, stats))
    }
}

fn open_stream<T>(
    endpoint: &Endpoint,
    with_reference: bool,
) -> Result<(Stream, Worker, Option<RenderReference>), AudioError>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
    f32: FromSample<T>,
{
    let config = endpoint.config.config();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let capacity = rate as usize / 10;
    let control = PlaybackCancellation::new(rate);
    let (mut tap, reference) = with_reference
        .then(|| Tap::new(rate, channels))
        .transpose()?
        .unzip();
    let (tx, mut rx) = RingBuffer::new(capacity * channels);
    let (mut callback, errors, monitor) = stream_state(channels, rate, u64::MAX, capacity);
    let worker = Worker::new(rate, channels, tx, monitor, control.clone())?;
    let stream = endpoint.device.build_output_stream::<T, _, _>(
        config,
        move |data, info| {
            callback.render_stream(&mut rx, data, info.timestamp(), &control, tap.as_mut());
        },
        errors,
        Some(TIMEOUT),
    )?;
    Ok((stream, worker, reference))
}

// Erase the negotiated sample type on the worker side. The callback retains
// its concrete native queue, ready for a single copy into the device buffer.
type TryEnqueue = Box<dyn FnMut(&[f32]) -> bool + Send>;

struct Worker {
    rate: u32,
    capacity: usize,
    control: PlaybackCancellation,
    monitor: Monitor,
    enqueue: TryEnqueue,
    filter: Option<SincFixedOut<f32>>,
    input: Vec<f32>,
    output: Vec<f32>,
    source_frames: u64,
    queued_frames: u64,
    started: bool,
    failed: bool,
}

impl Worker {
    fn new<T: Sample + FromSample<f32> + Send + 'static>(
        rate: u32,
        channels: usize,
        mut tx: Producer<T>,
        mut monitor: Monitor,
        control: PlaybackCancellation,
    ) -> Result<Self, AudioError> {
        monitor.playback = Some(control.clone());
        // Five ms plus 64 input frames of sinc lookahead fits within a
        // single 10 ms synthesis chunk even at fractional device rates.
        let block = rate as usize / 200;
        let filter = (rate != SOURCE_RATE)
            .then(|| wav::resampler(SOURCE_RATE, rate, block))
            .transpose()?;
        let input_size = filter.as_ref().map_or(block, Resampler::input_frames_max);
        let mut native = vec![T::EQUILIBRIUM; block * channels];
        Ok(Self {
            rate,
            capacity: tx.buffer().capacity() / channels,
            control,
            monitor,
            enqueue: Box::new(move |mono| {
                let data = &mut native[..mono.len() * channels];
                if tx.slots() < data.len() {
                    return false;
                }
                interleave(mono, channels, data);
                tx.push_entire_slice(data).is_ok()
            }),
            filter,
            input: Vec::with_capacity(input_size),
            output: vec![0.0; block],
            source_frames: 0,
            queued_frames: 0,
            started: false,
            failed: false,
        })
    }

    fn needed(&self) -> usize {
        self.filter
            .as_ref()
            .map_or(self.output.len(), Resampler::input_frames_next)
    }

    fn push(
        &mut self,
        mut samples: &[f32],
        start: impl Fn() -> Result<(), cpal::Error>,
    ) -> Result<(), AudioError> {
        if self.failed {
            return Err(AudioError::PlaybackFailed);
        }
        if self.control.is_cancelled() {
            return Err(AudioError::Cancelled);
        }
        if !samples.iter().all(|x| x.is_finite()) {
            return Err(AudioError::InvalidPcm("non-finite audio sample"));
        }
        let result = self.monitor.poll().and_then(|()| {
            while !samples.is_empty() {
                let needed = self.needed();
                let take = (needed - self.input.len()).min(samples.len());
                self.input
                    .extend(samples[..take].iter().map(|x| x.clamp(-1.0, 1.0)));
                samples = &samples[take..];
                self.source_frames += take as u64;
                if self.input.len() == needed {
                    self.emit(self.output.len(), &start)?;
                }
            }
            Ok(())
        });
        if let Err(error) = &result
            && !matches!(error, AudioError::Cancelled)
        {
            self.failed = true;
            self.control.cancel();
        }
        result
    }

    fn emit(
        &mut self,
        frames: usize,
        start: impl Fn() -> Result<(), cpal::Error>,
    ) -> Result<(), AudioError> {
        let mono = match &mut self.filter {
            Some(filter) => {
                filter.process_into_buffer(&[&self.input], &mut [&mut self.output], None)?;
                &self.output[..frames]
            }
            None => &self.input[..frames],
        };
        self.monitor.wait_for(|_| {
            if self.control.is_cancelled() {
                return Some(Err(AudioError::Cancelled));
            }
            (self.enqueue)(mono).then_some(Ok(()))
        })??;
        self.queued_frames += frames as u64;
        self.input.clear();
        if !self.started {
            start()?;
            self.started = true;
        }
        Ok(())
    }

    fn flush(&mut self, start: impl Fn() -> Result<(), cpal::Error>) -> Result<(), AudioError> {
        if self.failed {
            return Err(AudioError::PlaybackFailed);
        }
        self.monitor.poll()?;
        let total = (u128::from(self.source_frames) * u128::from(self.rate))
            .div_ceil(u128::from(SOURCE_RATE)) as u64;
        self.control
            .0
            .source_frames
            .store(self.source_frames, Ordering::Release);
        self.control.0.total_frames.store(total, Ordering::Release);
        while self.queued_frames < total && !self.control.is_cancelled() {
            self.input.resize(self.needed(), 0.0);
            let frames = (total - self.queued_frames).min(self.output.len() as u64);
            match self.emit(frames as usize, &start) {
                Err(AudioError::Cancelled) => break,
                result => result?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::mpsc;
    use std::task::Poll;
    use std::time::Duration;

    use cpal::{OutputStreamTimestamp, StreamInstant};
    use rtrb::Consumer;

    use super::*;
    use crate::callback::Callback;

    fn fake_output<T: Sample + FromSample<f32> + Send + 'static>(
        rate: u32,
        channels: usize,
        capacity: usize,
    ) -> (Worker, Callback, Consumer<T>) {
        let (tx, rx) = RingBuffer::new(capacity * channels);
        let (callback, _, monitor) = stream_state(channels, rate, u64::MAX, capacity);
        let worker =
            Worker::new(rate, channels, tx, monitor, PlaybackCancellation::new(rate)).unwrap();
        (worker, callback, rx)
    }

    fn stamp(ms: u64) -> OutputStreamTimestamp {
        OutputStreamTimestamp {
            callback: StreamInstant::from_millis(ms),
            playback: StreamInstant::from_millis(ms + 20),
        }
    }

    fn notify_on_pressure(mut worker: Worker) -> (Worker, mpsc::Receiver<()>) {
        let (blocked, ready) = mpsc::sync_channel(1);
        let mut enqueue = worker.enqueue;
        worker.enqueue = Box::new(move |samples| {
            let written = enqueue(samples);
            if !written {
                let _ = blocked.try_send(());
            }
            written
        });
        (worker, ready)
    }

    #[test]
    fn starts_with_one_chunk_and_flushes_fractional_tails_across_rates() {
        let source: Vec<f32> = (0..2161).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        for rate in [8_000, 24_000, 44_100, 48_000, 192_000] {
            let (mut worker, mut callback, mut rx) =
                fake_output::<f32>(rate, 2, rate as usize / 10);
            let starts = Cell::new(0);
            let start = || {
                starts.set(starts.get() + 1);
                Ok(())
            };
            worker.push(&source[..240], start).unwrap();
            assert_eq!(starts.get(), 1);
            assert!(rx.slots() > 0 && rx.slots() <= 2 * rate as usize / 100);
            for chunk in source[240..].chunks(37) {
                worker.push(chunk, start).unwrap();
            }
            worker.flush(start).unwrap();
            assert_eq!(starts.get(), 1);
            assert_eq!(worker.control.submitted_source_frames(), 0);
            let expected = (source.len() as u64 * u64::from(rate)).div_ceil(24_000);
            assert_eq!(rx.slots() as u64, expected * 2);
            let mut data = vec![0.0; 2 * rate as usize / 100];
            let mut played = Vec::new();
            for i in 0..10 {
                callback.render_stream(&mut rx, &mut data, stamp(i * 10), &worker.control, None);
                let submitted = ((i + 1) * u64::from(rate) / 100).min(expected);
                assert_eq!(worker.control.submitted_device_frames(), submitted);
                assert_eq!(
                    worker.control.submitted_source_frames(),
                    (submitted * 24_000 / u64::from(rate)).min(source.len() as u64)
                );
                for frame in data.as_chunks::<2>().0 {
                    assert_eq!(frame[0], frame[1]);
                    played.push(frame[0]);
                }
            }
            callback.render_stream(&mut rx, &mut data, stamp(120), &worker.control, None);
            let stats = worker.monitor.wait_completed().unwrap();
            assert_eq!(stats.audio_frames, expected);
            assert_eq!(stats.underruns, 0);
            assert!(!stats.cancelled);
            assert!(played[expected as usize..].iter().all(|&x| x == 0.0));

            let mut remaining = source.as_slice();
            let mut cursor = 0;
            wav::convert::<{ wav::BLOCK }>(
                SOURCE_RATE,
                source.len() as u64,
                rate,
                expected,
                |input| {
                    input.copy_from_slice(remaining.split_off(..input.len()).unwrap());
                    Ok(())
                },
                |output| {
                    for &sample in output {
                        assert!((sample - played[cursor]).abs() < 0.0001);
                        cursor += 1;
                    }
                    Ok(())
                },
            )
            .unwrap();
        }
    }

    #[test]
    fn reference_contains_submitted_native_pcm_underrun_and_cutoff_silence() {
        let (mut worker, mut callback, mut rx) = fake_output::<u16>(16_000, 2, 1600);
        let (mut tap, mut reference) = Tap::new(16_000, 2).unwrap();
        let mut data = [0; 320];
        worker.push(&[0.25; 240], || Ok(())).unwrap();
        assert!(reference.try_next_16k().unwrap().is_pending());
        callback.render_stream(
            &mut rx,
            &mut data,
            stamp(0),
            &worker.control,
            Some(&mut tap),
        );
        let Poll::Ready(Some(first)) = reference.try_next_16k().unwrap() else {
            panic!()
        };
        assert_eq!(first.first_frame, 0);
        for (&sample, frame) in first.samples.iter().zip(data.as_chunks::<2>().0) {
            assert_eq!(sample, f32::from_sample(frame[0]));
        }
        assert!(first.samples[40] > 0.24);
        assert_eq!(first.samples[80..], [0.0; 80]);
        worker.push(&[0.5; 480], || Ok(())).unwrap();
        worker.control.cancel();
        callback.render_stream(
            &mut rx,
            &mut data,
            stamp(10),
            &worker.control,
            Some(&mut tap),
        );
        drop(tap);
        let Poll::Ready(Some(last)) = reference.try_next_16k().unwrap() else {
            panic!()
        };
        assert_eq!(last.first_frame, 160);
        assert_eq!(last.samples, [0.0; 160]);
        assert!(matches!(
            reference.try_next_16k().unwrap(),
            Poll::Ready(None)
        ));
        let stats = worker.monitor.wait_completed().unwrap();
        assert_eq!(stats.audio_frames, 80);
        assert_eq!(stats.underrun_frames, 80);
        assert_eq!(worker.control.submitted_source_frames(), 120);
    }

    #[test]
    fn pause_preserves_the_exact_cursor_under_backpressure() {
        let (mut worker, mut callback, mut rx) = fake_output::<f32>(SOURCE_RATE, 1, 360);
        let source: [f32; 480] = std::array::from_fn(|i| (i + 1) as f32 / 512.0);
        worker.push(&source[..360], || Ok(())).unwrap();
        let handle = worker.control.clone();
        let mut first = [0.0; 72];
        callback.render_stream(&mut rx, &mut first, stamp(0), &handle, None);
        assert_eq!(first, source[..72]);
        handle.pause();
        handle.pause();
        assert!(handle.is_paused());
        assert_eq!(handle.paused_frames(), 0);
        let (mut worker, blocked) = notify_on_pressure(worker);
        let producer = std::thread::spawn(move || {
            worker.push(&source[360..], || Ok(())).unwrap();
            worker.flush(|| Ok(())).unwrap();
            worker
        });
        blocked.recv_timeout(TIMEOUT).unwrap();
        let mut data = [1.0; 120];
        for ms in [3, 8, 13] {
            callback.render_stream(&mut rx, &mut data, stamp(ms), &handle, None);
            assert_eq!(data, [0.0; 120]);
            assert_eq!(rx.slots(), 288);
            assert_eq!(handle.submitted_source_frames(), 72);
        }
        assert_eq!(handle.paused_frames(), 360);
        handle.resume();
        handle.resume();
        assert!(!handle.is_paused());
        callback.render_stream(&mut rx, &mut data, stamp(18), &handle, None);
        assert_eq!(data, source[72..192]);
        let mut worker = producer.join().unwrap();
        for (ms, expected) in [23, 28, 33].into_iter().zip(source[192..].chunks(120)) {
            callback.render_stream(&mut rx, &mut data, stamp(ms), &handle, None);
            assert_eq!(&data[..expected.len()], expected);
            assert!(data[expected.len()..].iter().all(|&v| v == 0.0));
        }
        assert_eq!(handle.submitted_source_frames(), 480);
        handle.pause(); // A late pause cannot hold up the final hardware drain.
        callback.render_stream(&mut rx, &mut data, stamp(60), &handle, None);
        let stats = worker.monitor.wait_completed().unwrap();
        assert_eq!(stats.audio_frames, 480);
        assert_eq!(stats.paused_frames, 360);
        assert_eq!(stats.first_pause.unwrap().first_frame, 72);
        assert_eq!(stats.first_pause.unwrap().device_ns, 23_000_000);
        assert_eq!(stats.last.first_frame, 792);
        assert_eq!(stats.clock_discontinuities, 0);
        assert_eq!(stats.drift_ns, 0);
        assert_eq!(stats.underruns, 0);
        assert!(!stats.cancelled);
    }

    #[test]
    fn paused_callbacks_advance_reference_time_and_keep_the_worker_alive() {
        let (mut worker, mut callback, mut rx) = fake_output::<u16>(16_000, 2, 1600);
        let (mut tap, mut reference) = Tap::new(16_000, 2).unwrap();
        let token = worker.control.clone();
        token.pause();
        worker.push(&[0.25; 480], || Ok(())).unwrap();
        worker.flush(|| Ok(())).unwrap();
        let mut data = [0; 320];
        // An immediate deadline distinguishes a live pause from a dead device
        // without sleeping through the production five-second watchdog.
        worker
            .monitor
            .wait_for_timeout(Duration::ZERO, |_| {
                let offset = token.paused_frames();
                if offset == 320 {
                    return Some(());
                }
                callback.render_stream(
                    &mut rx,
                    &mut data,
                    stamp(offset / 16),
                    &token,
                    Some(&mut tap),
                );
                assert_eq!(data, [32768; 320]);
                assert_eq!(rx.slots(), 640);
                let Poll::Ready(Some(block)) = reference.try_next_16k().unwrap() else {
                    panic!()
                };
                assert_eq!(block.first_frame, offset);
                assert_eq!(block.samples, [0.0; 160]);
                assert_eq!(token.submitted_device_frames(), 0);
                None
            })
            .unwrap();
        assert!(matches!(
            worker
                .monitor
                .wait_for_timeout(Duration::ZERO, |_| None::<()>),
            Err(AudioError::Stalled)
        ));
        token.resume();
        callback.render_stream(&mut rx, &mut data, stamp(20), &token, Some(&mut tap));
        let Poll::Ready(Some(block)) = reference.try_next_16k().unwrap() else {
            panic!()
        };
        assert_eq!(block.first_frame, 320);
        assert!((block.samples[80] - 0.25).abs() < 0.001);
        assert_eq!(token.submitted_device_frames(), 160);
        assert_eq!(token.submitted_source_frames(), 240);
    }

    #[test]
    fn cancellation_unblocks_full_queue_and_silences_all_later_callbacks() {
        let (mut worker, mut callback, mut rx) = fake_output::<u16>(SOURCE_RATE, 1, 360);
        worker.push(&[0.25; 360], || Ok(())).unwrap();
        let token = worker.control.clone();
        let mut data = [0; 120];
        callback.render_stream(&mut rx, &mut data, stamp(0), &token, None);
        assert_eq!(data, [40960; 120]);

        let (mut worker, ready) = notify_on_pressure(worker);
        let producer = std::thread::spawn(move || {
            assert!(matches!(
                worker.push(&[0.5; 480], || Ok(())),
                Err(AudioError::Cancelled)
            ));
            worker
        });
        ready.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(rx.slots(), 360);
        token.pause();
        callback.render_stream(&mut rx, &mut data, stamp(5), &token, None);
        assert_eq!(data, [32768; 120]);
        assert_eq!(rx.slots(), 360);
        token.cancel();
        token.cancel();
        token.resume();
        token.pause();
        assert!(token.is_cancelled());
        assert!(!token.is_paused());
        assert_eq!(token.confirmed_frames(), None);
        callback.render_stream(&mut rx, &mut data, stamp(10), &token, None);
        assert_eq!(token.confirmed_frames(), Some(120));
        assert_eq!(data, [32768; 120]);
        let mut worker = producer.join().unwrap();
        assert!(matches!(
            worker.push(&[0.5; 240], || Ok(())),
            Err(AudioError::Cancelled)
        ));
        worker
            .flush(|| panic!("cancelled playback restarted"))
            .unwrap();
        let stats = worker.monitor.wait_completed().unwrap();
        assert!(stats.cancelled);
        assert_eq!(stats.audio_frames, 120);
        assert_eq!(stats.discarded_frames, 360);
        assert_eq!(stats.paused_frames, 120);
        assert_eq!(stats.cutoff.unwrap().first_frame, 240);
        assert_eq!(stats.cutoff.unwrap().device_ns, 30_000_000);
        data.fill(0);
        callback.render_stream(&mut rx, &mut data, stamp(15), &token, None);
        assert_eq!(data, [32768; 120]);
        assert_eq!(token.confirmed_frames(), Some(120));
        assert_eq!(token.submitted_source_frames(), 120);
    }

    #[test]
    fn eof_after_last_render_still_waits_for_predicted_playback() {
        let (mut worker, mut callback, mut rx) = fake_output::<f32>(SOURCE_RATE, 1, 240);
        worker.push(&[0.25; 120], || Ok(())).unwrap();
        let mut data = [0.0; 120];
        callback.render_stream(&mut rx, &mut data, stamp(0), &worker.control, None);
        worker.flush(|| Ok(())).unwrap();
        callback.render_stream(&mut rx, &mut data, stamp(24), &worker.control, None);
        worker.control.cancel();
        callback.render_stream(&mut rx, &mut data, stamp(25), &worker.control, None);
        let stats = worker.monitor.wait_completed().unwrap();
        assert!(stats.cancelled);
        assert_eq!(stats.audio_frames, 120);
        assert_eq!(stats.cutoff.unwrap().first_frame, 240);
        assert_eq!(stats.underruns, 0);
    }

    #[test]
    fn rejects_invalid_samples_before_mutation_and_stops_on_start_failure() {
        let (mut worker, _, rx) = fake_output::<f32>(SOURCE_RATE, 1, 240);
        assert!(matches!(
            worker.push(&[0.25, f32::NAN], || Ok(())),
            Err(AudioError::InvalidPcm(_))
        ));
        assert_eq!(worker.source_frames, 0);
        worker.push(&[0.25; 119], || panic!("short block")).unwrap();
        worker.control.cancel();
        worker.flush(|| panic!("cancelled before start")).unwrap();
        assert_eq!(rx.slots(), 0);
        assert!(!worker.started);

        let (mut worker, _, _rx) = fake_output::<f32>(SOURCE_RATE, 1, 240);
        let result = worker.push(&[0.25; 120], || {
            Err(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable))
        });
        assert!(matches!(result, Err(AudioError::Device(_))));
        assert!(matches!(
            worker.flush(|| Ok(())),
            Err(AudioError::PlaybackFailed)
        ));
    }
}
