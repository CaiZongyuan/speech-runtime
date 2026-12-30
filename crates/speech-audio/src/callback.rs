//! CPAL data callbacks and their completion path. Only the caller waits.
use std::thread;
use std::time::{Duration, Instant};

use cpal::{InputStreamTimestamp, OutputStreamTimestamp, Sample, StreamInstant};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;

use crate::playback::{CANCELLED, PAUSED};
use crate::reference::Tap;
use crate::{AudioError, PlaybackCancellation};

pub(crate) const TIMEOUT: Duration = Duration::from_secs(5);

/// Device and callback share the CPAL stream clock. Host time is monotonic
/// elapsed time since this stream was armed. All three refer to one callback.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Timestamp {
    pub first_frame: u64,
    pub frames: u64,
    pub device_ns: u64,
    pub callback_ns: u64,
    pub host_ns: u64,
}

/// Device-rate frames. Playback counts exclude final padding and drain callbacks.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct StreamStats {
    pub callbacks: u64,
    pub max_callback_ns: u64,
    pub audio_frames: u64,
    pub queue_capacity_frames: usize,
    pub peak_queued_frames: usize,
    pub underruns: u64,
    pub underrun_frames: u64,
    pub first_underrun_frame: Option<u64>,
    /// Intentional silence for a provisional pause, in device frames.
    pub paused_frames: u64,
    pub first_pause: Option<Timestamp>,
    /// The output owner invalidated this stream before completion.
    pub cancelled: bool,
    /// Device frames queued at the time the callback retired the stream.
    pub discarded_frames: u64,
    /// First fully silenced callback after cancellation, if playback started.
    pub cutoff: Option<Timestamp>,
    pub first: Timestamp,
    pub last: Timestamp,
    pub clock_discontinuities: u64,
    /// Device elapsed time minus the nominal duration up to the last block.
    pub drift_ns: i64,
}

fn frame_ns(frames: u64, rate: u32) -> u64 {
    (u128::from(frames) * 1_000_000_000 / u128::from(rate)) as u64
}

pub(crate) struct Callback {
    channels: usize,
    rate: u32,
    remaining: u64,
    origin: Instant,
    stats: StreamStats,
    output_frames: u64,
    drain_until: Option<u64>,
    result: Producer<Result<StreamStats, AudioError>>,
    capture_times: Option<Producer<(u64, Instant)>>,
}

/// Resampler lookahead can consume samples from several device callbacks.
/// Select the timestamp covering the first sample of each output block.
pub(crate) struct CaptureClock {
    timestamps: Consumer<(u64, Instant)>,
    anchor: Option<(u64, Instant)>,
    rate: u32,
}

impl CaptureClock {
    pub(crate) fn at(&mut self, frame_16k: u64) -> Result<Instant, AudioError> {
        let first_frame = frame_16k * u64::from(self.rate) / 16_000;
        while self
            .timestamps
            .peek()
            .is_ok_and(|&(frame, _)| frame <= first_frame)
        {
            self.anchor = self.timestamps.pop().ok();
        }
        let error = AudioError::CaptureDiscontinuity { first_frame };
        let Some((frame, when)) = self.anchor else {
            return Err(error);
        };
        when.checked_add(Duration::from_nanos(frame_ns(
            first_frame - frame,
            self.rate,
        )))
        .ok_or(error)
    }
}

pub(crate) struct Monitor {
    result: Consumer<Result<StreamStats, AudioError>>,
    errors: Consumer<cpal::Error>,
    completed: Option<StreamStats>,
    pub(crate) playback: Option<PlaybackCancellation>,
}

pub(crate) fn stream_state(
    channels: usize,
    rate: u32,
    frames: u64,
    queue_frames: usize,
) -> (Callback, impl FnMut(cpal::Error) + Send + 'static, Monitor) {
    // CPAL may call the error handler on a different thread. The first
    // failure terminates this operation. Keep each queue single-producer.
    let (result, results) = RingBuffer::new(1);
    let (mut errors, failures) = RingBuffer::new(1);
    let callback = Callback {
        channels,
        rate,
        remaining: frames,
        origin: Instant::now(),
        stats: StreamStats {
            queue_capacity_frames: queue_frames,
            ..StreamStats::default()
        },
        output_frames: 0,
        drain_until: None,
        result,
        capture_times: None,
    };
    let monitor = Monitor {
        result: results,
        errors: failures,
        completed: None,
        playback: None,
    };
    (
        callback,
        move |error| {
            let _ = errors.push(error);
        },
        monitor,
    )
}

impl Callback {
    pub(crate) fn capture_clock(&mut self) -> CaptureClock {
        let (tx, timestamps) = RingBuffer::new(256);
        self.capture_times = Some(tx);
        CaptureClock {
            timestamps,
            anchor: None,
            rate: self.rate,
        }
    }

    pub(crate) fn capture<T: Copy>(
        &mut self,
        queue: &mut Producer<T>,
        data: &[T],
        timestamp: InputStreamTimestamp,
    ) {
        if self.remaining == 0 || data.len() < self.channels {
            return;
        }
        let start = Instant::now();
        let frames = self.remaining.min((data.len() / self.channels) as u64);
        // Check the clock before publishing samples. A worker can consume an
        // enqueued block concurrently, well before the report is available.
        let stamp = self.timestamp(start, timestamp.capture, timestamp.callback, frames);
        let captured = start.checked_sub(timestamp.callback.duration_since(timestamp.capture));
        if self.clock_broke(stamp)
            || self.capture_times.as_mut().is_some_and(|tx| {
                captured.is_none_or(|when| tx.push((stamp.first_frame, when)).is_err())
            })
        {
            self.remaining = 0;
            let _ = self.result.push(Err(AudioError::CaptureDiscontinuity {
                first_frame: stamp.first_frame,
            }));
            return;
        }
        let input = &data[..frames as usize * self.channels];
        let (pushed, dropped) = queue.push_partial_slice(input);
        if !dropped.is_empty() {
            let _ = self.result.push(Err(AudioError::Overrun {
                first_frame: self.stats.audio_frames + (pushed.len() / self.channels) as u64,
                lost_frames: (dropped.len() / self.channels) as u64,
            }));
            self.remaining = 0;
            return;
        }
        let queued = (queue.buffer().capacity() - queue.slots()) / self.channels;
        self.record(start, stamp, queued);
        self.remaining -= frames;
        self.stats.audio_frames += frames;
        if self.remaining == 0 {
            let _ = self.result.push(Ok(self.stats));
        }
    }

    pub(crate) fn render_stream<T: Sample>(
        &mut self,
        queue: &mut Consumer<T>,
        data: &mut [T],
        timestamp: OutputStreamTimestamp,
        control: &PlaybackCancellation,
        tap: Option<&mut Tap<T>>,
    ) {
        if self.remaining == 0 && self.drain_until.is_none() {
            data.fill(T::EQUILIBRIUM);
            return;
        }
        let frames = (data.len() / self.channels) as u64;
        let start = Instant::now();
        // A single snapshot prevents a concurrent cancel/resume from turning
        // a paused buffer into a content submission.
        let request = control.request();
        if request == CANCELLED {
            data.fill(T::EQUILIBRIUM);
            if let Some(tap) = tap {
                tap.submit(data, start, timestamp, false);
            }
            // Retire this generation's entire ring in constant time. The
            // producer owns its storage through stream teardown. No later
            // callback can read it, even if a final enqueue was in flight.
            self.remaining = 0;
            self.drain_until = None;
            self.stats.cancelled = true;
            self.stats.discarded_frames = (queue.slots() / self.channels) as u64;
            self.stats.cutoff = Some(Timestamp {
                first_frame: self.output_frames,
                ..self.timestamp(start, timestamp.playback, timestamp.callback, frames)
            });
            control.confirm(self.stats.audio_frames);
            self.stats.max_callback_ns = self
                .stats
                .max_callback_ns
                .max(start.elapsed().as_nanos() as u64);
            let _ = self.result.push(Ok(self.stats));
            return;
        }
        self.output_frames += frames;
        self.remaining = control.total_frames() - self.stats.audio_frames;
        if request == PAUSED && self.remaining > 0 {
            data.fill(T::EQUILIBRIUM);
            if frames > 0 {
                let queued = queue.slots() / self.channels;
                self.observe(
                    start,
                    timestamp.playback,
                    timestamp.callback,
                    frames,
                    queued,
                );
                self.stats.paused_frames += frames;
                self.stats.first_pause.get_or_insert(self.stats.last);
                control.report_pause(self.stats.paused_frames);
            }
        } else {
            // Once all content has been submitted, let normal drain complete
            // even if a late pause request arrives before the final receipt.
            self.render(queue, data, timestamp);
            control.report_submission(self.stats.audio_frames);
        }
        if let Some(tap) = tap {
            tap.submit(
                data,
                start,
                timestamp,
                self.stats.clock_discontinuities != 0,
            );
            self.stats.max_callback_ns = self
                .stats
                .max_callback_ns
                .max(start.elapsed().as_nanos() as u64);
        }
    }

    pub(crate) fn render<T: Sample>(
        &mut self,
        queue: &mut Consumer<T>,
        data: &mut [T],
        timestamp: OutputStreamTimestamp,
    ) {
        if self.remaining == 0 {
            data.fill(T::EQUILIBRIUM);
            // CPAL 0.18 drops buffered output on shutdown. Wait for a later
            // callback to pass the predicted end of the last submitted frame.
            if self
                .drain_until
                .is_some_and(|end| timestamp.callback.as_nanos() >= u128::from(end))
            {
                self.drain_until = None;
                let _ = self.result.push(Ok(self.stats));
            }
            return;
        }
        let start = Instant::now();
        let queued = queue.slots() / self.channels;
        let frames = (data.len() / self.channels) as u64;
        let wanted = frames.min(self.remaining) as usize * self.channels;
        let copied_samples = queue.pop_partial_slice(&mut data[..wanted]).0.len();
        data[copied_samples..].fill(T::EQUILIBRIUM);
        if frames == 0 {
            return;
        }
        let copied = (copied_samples / self.channels) as u64;
        self.remaining -= copied;
        self.stats.audio_frames += copied;
        let span = if self.remaining == 0 { copied } else { frames };
        self.observe(start, timestamp.playback, timestamp.callback, span, queued);
        // Streaming producers can announce EOF after the last data callback.
        // Keep the latest predicted end even while the final length is unknown.
        if copied > 0 {
            self.drain_until = Some(
                self.stats
                    .last
                    .device_ns
                    .saturating_add(frame_ns(copied, self.rate)),
            );
        }
        if self.remaining > 0 && copied < frames {
            self.stats.underruns += 1;
            self.stats.underrun_frames += frames - copied;
            self.stats
                .first_underrun_frame
                .get_or_insert(self.stats.last.first_frame + copied);
        }
    }

    fn timestamp(
        &self,
        start: Instant,
        device: StreamInstant,
        callback: StreamInstant,
        frames: u64,
    ) -> Timestamp {
        let last = self.stats.last;
        Timestamp {
            first_frame: last.first_frame + last.frames,
            frames,
            device_ns: device.as_nanos() as u64,
            callback_ns: callback.as_nanos() as u64,
            host_ns: start.duration_since(self.origin).as_nanos() as u64,
        }
    }

    fn observe(
        &mut self,
        start: Instant,
        device: StreamInstant,
        callback: StreamInstant,
        frames: u64,
        queued: usize,
    ) {
        let stamp = self.timestamp(start, device, callback, frames);
        if self.clock_broke(stamp) {
            self.stats.clock_discontinuities += 1;
        }
        self.record(start, stamp, queued);
    }

    fn clock_broke(&self, stamp: Timestamp) -> bool {
        if self.stats.callbacks == 0 {
            return false;
        }
        let last = self.stats.last;
        let expected = last
            .device_ns
            .saturating_add(frame_ns(last.frames, self.rate));
        stamp.device_ns < last.device_ns
            || stamp.callback_ns < last.callback_ns
            || stamp.device_ns.abs_diff(expected) > 20_000_000
    }

    fn record(&mut self, start: Instant, stamp: Timestamp, queued: usize) {
        let stats = &mut self.stats;
        if stats.callbacks == 0 {
            stats.first = stamp;
        }
        stats.last = stamp;
        stats.callbacks += 1;
        stats.peak_queued_frames = stats.peak_queued_frames.max(queued);
        stats.drift_ns = (stamp.device_ns as i64)
            .saturating_sub(stats.first.device_ns as i64)
            .saturating_sub(frame_ns(stamp.first_frame, self.rate) as i64);
        stats.max_callback_ns = stats.max_callback_ns.max(start.elapsed().as_nanos() as u64);
    }
}

impl Monitor {
    pub(crate) fn poll(&mut self) -> Result<(), AudioError> {
        if let Ok(error) = self.errors.pop() {
            return Err(AudioError::Stream(error));
        }
        if let Ok(result) = self.result.pop() {
            self.completed = Some(result?);
        }
        Ok(())
    }

    pub(crate) fn wait_for<T>(
        &mut self,
        attempt: impl FnMut(&Self) -> Option<T>,
    ) -> Result<T, AudioError> {
        self.wait_for_timeout(TIMEOUT, attempt)
    }

    pub(crate) fn wait_for_timeout<T>(
        &mut self,
        timeout: Duration,
        mut attempt: impl FnMut(&Self) -> Option<T>,
    ) -> Result<T, AudioError> {
        let paused_frames = |monitor: &Self| {
            monitor
                .playback
                .as_ref()
                .map_or(0, PlaybackCancellation::paused_frames)
        };
        let mut last_pause = paused_frames(self);
        let mut start = Instant::now();
        loop {
            self.poll()?;
            if let Some(value) = attempt(self) {
                return Ok(value);
            }
            // Paused callbacks make device progress without freeing queue
            // slots. A stalled device still times out while paused.
            let pause = paused_frames(self);
            if pause != last_pause {
                last_pause = pause;
                start = Instant::now();
            } else if start.elapsed() >= timeout {
                return Err(AudioError::Stalled);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn wait_completed(&mut self) -> Result<StreamStats, AudioError> {
        self.wait_for(|monitor| monitor.completed)
    }

    pub(crate) fn finish(mut self, stream: cpal::Stream) -> Result<StreamStats, AudioError> {
        let stats = self.wait_completed()?;
        drop(stream);
        self.poll()?;
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(ms: u64) -> InputStreamTimestamp {
        InputStreamTimestamp {
            capture: StreamInstant::from_millis(ms),
            callback: StreamInstant::from_millis(ms + 10),
        }
    }

    fn output(ms: u64) -> OutputStreamTimestamp {
        OutputStreamTimestamp {
            callback: StreamInstant::from_millis(ms),
            playback: StreamInstant::from_millis(ms + 20),
        }
    }

    #[test]
    fn worker_maps_resampled_offsets_to_their_own_capture_callback() {
        let (mut callback, _, _) = stream_state(1, 48_000, 1440, 1440);
        let mut clock = callback.capture_clock();
        let (mut tx, _rx) = RingBuffer::new(1440);
        let before = Instant::now();
        callback.capture(&mut tx, &[0; 960], input(100));
        callback.capture(&mut tx, &[0; 480], input(120));
        let after = Instant::now();
        let first = clock.at(0).unwrap();
        let second = clock.at(160).unwrap();
        let third = clock.at(320).unwrap();
        assert_eq!(second.duration_since(first), Duration::from_millis(10));
        let window = before..=after;
        assert!(window.contains(&(first + Duration::from_millis(10))));
        assert!(window.contains(&(third + Duration::from_millis(10))));
    }

    #[test]
    fn clock_reset_stops_capture_before_any_new_clock_samples_reach_the_worker() {
        let (mut capture, _, mut monitor) = stream_state(2, 16_000, 400, 400);
        let (mut tx, mut rx) = RingBuffer::new(800);
        for ms in [100, 110, 20, 30] {
            capture.capture(&mut tx, &[ms; 320], input(ms));
        }
        assert!(matches!(
            monitor.poll(),
            Err(AudioError::CaptureDiscontinuity { first_frame: 320 })
        ));
        assert_eq!(rx.slots(), 640);
        let mut samples = [0; 640];
        rx.pop_entire_slice(&mut samples).unwrap();
        assert_eq!(&samples[320..], &[110; 320]);
    }

    #[test]
    fn capture_clips_final_block_on_a_continuous_clock() {
        let (mut capture, _, mut monitor) = stream_state(2, 16_000, 400, 400);
        let (mut tx, mut rx) = RingBuffer::new(800);
        for ms in [100, 110, 120, 130] {
            capture.capture(&mut tx, &[ms; 320], input(ms));
        }
        let stats = monitor.wait_for(|m| m.completed).unwrap();
        assert_eq!(stats.callbacks, 3);
        assert_eq!(stats.audio_frames, 400);
        assert_eq!(stats.peak_queued_frames, 400);
        assert_eq!(stats.first.device_ns, 100_000_000);
        assert_eq!(stats.first.callback_ns, 110_000_000);
        assert_eq!(stats.last.first_frame, 320);
        assert_eq!(stats.last.frames, 80);
        assert_eq!(stats.clock_discontinuities, 0);
        assert_eq!(stats.drift_ns, 0);
        let mut samples = [0; 800];
        rx.pop_entire_slice(&mut samples).unwrap();
        assert_eq!(&samples[640..], &[120; 160]);
    }

    #[test]
    fn overrun_reports_first_lost_range_in_whole_frames() {
        let (mut capture, _, mut monitor) = stream_state(2, 48_000, 12, 4);
        let (mut tx, rx) = RingBuffer::new(8);
        capture.capture(&mut tx, &[1; 6], input(0));
        capture.capture(&mut tx, &[2; 8], input(1));
        capture.capture(&mut tx, &[3; 8], input(2));
        assert_eq!(rx.slots(), 8);
        assert!(matches!(
            monitor.poll(),
            Err(AudioError::Overrun {
                first_frame: 4,
                lost_frames: 3
            })
        ));
        monitor.poll().unwrap();
        assert!(monitor.completed.is_none());
    }

    #[test]
    fn output_distinguishes_starvation_from_final_padding_and_waits_for_drain() {
        let (mut render, _, mut monitor) = stream_state(2, 8_000, 100, 160);
        let (mut tx, mut rx) = RingBuffer::new(320);
        let mut block = [1u16; 160];
        tx.push_entire_slice(&[100; 120]).unwrap();
        render.render(&mut rx, &mut block, output(0));
        assert_eq!(&block[..120], &[100; 120]);
        assert_eq!(&block[120..], &[32768; 40]);
        tx.push_entire_slice(&[200; 80]).unwrap();
        render.render(&mut rx, &mut block, output(10));
        assert_eq!(&block[..80], &[200; 80]);
        assert_eq!(&block[80..], &[32768; 80]);
        render.render(&mut rx, &mut block, output(34));
        assert_eq!(block, [32768; 160]);
        monitor.poll().unwrap();
        assert!(monitor.completed.is_none());
        render.render(&mut rx, &mut block, output(35));
        let stats = monitor.wait_for(|m| m.completed).unwrap();
        assert_eq!(stats.callbacks, 2);
        assert_eq!(stats.audio_frames, 100);
        assert_eq!(stats.underruns, 1);
        assert_eq!(stats.underrun_frames, 20);
        assert_eq!(stats.first_underrun_frame, Some(60));
        assert_eq!(stats.last.first_frame, 80);
        assert_eq!(stats.last.frames, 40);
        assert_eq!(stats.drift_ns, 0);
    }

    #[test]
    fn disconnect_aborts_wait_and_discards_partial_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("failed.wav");
        let (_callback, mut error, mut monitor) = stream_state(1, 16_000, 2, 4);
        let result = crate::wav::save(&path, |writer| {
            writer.write_sample(1_i16)?;
            error(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
            error(cpal::Error::new(cpal::ErrorKind::BackendError));
            monitor.wait_for(|m| m.completed)
        });
        assert!(
            matches!(result, Err(AudioError::Stream(err)) if err.kind() == cpal::ErrorKind::DeviceNotAvailable)
        );
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn stop_during_a_stalled_capture_does_not_need_another_callback() {
        let config = cpal::StreamConfig {
            channels: 1,
            sample_rate: 16_000,
            buffer_size: cpal::BufferSize::Default,
        };
        let (_capture, _, mut monitor) = stream_state(1, 16_000, 160, 160);
        let (_tx, rx) = RingBuffer::<f32>::new(160);
        let polls = std::cell::Cell::new(0);
        let stopped = || {
            polls.set(polls.get() + 1);
            polls.get() == 2
        };
        let result = crate::capture_queue(
            config,
            160,
            160,
            rx,
            &mut monitor,
            &stopped,
            |_| unreachable!(),
        );
        assert!(matches!(result, Err(AudioError::Cancelled)));
    }

    #[test]
    fn stereo_capture_to_mono_wav_to_stereo_render() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roundtrip.wav");
        let config = cpal::StreamConfig {
            channels: 2,
            sample_rate: 48_000,
            buffer_size: cpal::BufferSize::Default,
        };
        let (mut capture, _, mut input_monitor) = stream_state(2, 48_000, 4800, 4800);
        let (mut tx, rx) = RingBuffer::new(9600);
        let block = [16384_i16, -8192].repeat(480);
        for i in 0..10 {
            capture.capture(&mut tx, &block, input(i * 10));
        }
        crate::wav::save(&path, |writer| {
            crate::capture_queue(
                config,
                4800,
                1600,
                rx,
                &mut input_monitor,
                &|| false,
                |mono| {
                    assert_eq!(mono.len(), 160);
                    for &sample in mono {
                        writer.write_sample(i16::from_sample(sample))?;
                    }
                    Ok(())
                },
            )
        })
        .unwrap();
        assert_eq!(input_monitor.completed.unwrap().audio_frames, 4800);
        let mut reader = hound::WavReader::open(path).unwrap();
        assert_eq!(reader.duration(), 1600);
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.spec().channels, 1);

        let config = cpal::StreamConfig {
            sample_rate: 44_100,
            ..config
        };
        let (mut render, _, mut output_monitor) = stream_state(2, 44_100, 4410, 4410);
        let (tx, mut rx) = RingBuffer::new(8820);
        crate::play_queue(config, 4410, tx, &mut output_monitor, &mut reader, || {
            assert_eq!(rx.slots(), 8820, "a short clip must be primed before start");
            Ok(())
        })
        .unwrap();
        let mut block = [0.0f32; 882];
        for i in 0..10 {
            render.render(&mut rx, &mut block, output(i * 10));
            assert!(
                block
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|[left, right]| left == right)
            );
            assert!((block[440] - 0.125).abs() < 0.001);
        }
        render.render(&mut rx, &mut block, output(120));
        let stats = output_monitor.wait_for(|m| m.completed).unwrap();
        assert_eq!(stats.callbacks, 10);
        assert_eq!(stats.audio_frames, 4410);
        assert_eq!(stats.underruns, 0);
        assert_eq!(stats.clock_discontinuities, 0);
        assert_eq!(stats.drift_ns, 0);
    }
}
