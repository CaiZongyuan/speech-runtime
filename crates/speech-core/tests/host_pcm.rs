use speech_core::{
    AudioFault, AudioFormat, AudioFrame, ClockId, FrameError, FramePosition, HostAudioStream, Pcm,
    SampleFormat, StreamError, StreamState, SuspendReason,
};

fn position(clock: u64, first_frame: u64, timestamp_ns: u64, discontinuity: bool) -> FramePosition {
    FramePosition {
        clock: ClockId(clock),
        first_frame,
        timestamp_ns,
        discontinuity,
    }
}

fn capture(position: FramePosition) -> AudioFrame<'static> {
    AudioFrame::new(Pcm::I16(&[0; 160]), 16_000, 1, position).unwrap()
}

#[test]
fn stereo_counts_frames_and_releases_the_host_buffer_after_accept() {
    let mut samples = [-1234, 5678, -9012, 3456];
    let mut stream = HostAudioStream::new(ClockId(7));
    let start = position(7, 50, 0, false);
    let frame = AudioFrame::new(Pcm::I16(&samples), 48_000, 2, start).unwrap();
    assert_eq!(frame.position(), start);
    assert_eq!(frame.frame_count(), 2);
    assert_eq!(frame.end_frame(), 52);
    assert_eq!(
        frame.format(),
        AudioFormat {
            sample_rate: 48_000,
            channels: 2,
            sample_format: SampleFormat::I16,
        }
    );
    let Pcm::I16(borrowed) = frame.pcm() else {
        panic!("expected i16 PCM")
    };
    assert!(core::ptr::eq(borrowed, &samples[..]));
    assert!(!format!("{frame:?}").contains("-1234"));
    assert_eq!(stream.accept(frame), Ok(2));
    samples.fill(0);
    let next = AudioFrame::new(
        Pcm::I16(&samples),
        48_000,
        2,
        position(7, 52, 41_666, false),
    )
    .unwrap();
    assert_eq!(stream.accept(next), Ok(2));
    assert_eq!(stream.next_frame(), Some(54));
}

#[test]
fn invalid_rate_channels_and_lengths_are_rejected_before_submission() {
    let start = position(1, 0, 0, false);
    for (pcm, rate, channels, error) in [
        (Pcm::I16(&[0]), 0, 1, FrameError::ZeroSampleRate),
        (Pcm::F32(&[0.0]), 48_000, 0, FrameError::ZeroChannels),
        (Pcm::I16(&[]), 16_000, 1, FrameError::Empty),
        (Pcm::F32(&[]), 48_000, 2, FrameError::Empty),
        (Pcm::I16(&[0; 3]), 48_000, 2, FrameError::IncompleteFrame),
        (Pcm::F32(&[0.0]), 48_000, 2, FrameError::IncompleteFrame),
    ] {
        assert_eq!(AudioFrame::new(pcm, rate, channels, start), Err(error));
    }
}

#[test]
fn exclusive_frame_and_time_ends_must_fit_including_fractional_nanoseconds() {
    let pcm = Pcm::F32(&[0.25, -0.25, 0.0, 0.0]);
    let last = position(1, u64::MAX - 2, u64::MAX - 41_667, false);
    let frame = AudioFrame::new(pcm, 48_000, 2, last).unwrap();
    assert_eq!(frame.pcm(), pcm);
    assert_eq!(frame.format().sample_format, SampleFormat::F32);
    assert_eq!(frame.end_frame(), u64::MAX);
    let late = FramePosition {
        timestamp_ns: last.timestamp_ns + 1,
        ..last
    };
    assert_eq!(
        AudioFrame::new(pcm, 48_000, 2, late),
        Err(FrameError::TimestampOverflow)
    );
    let beyond = FramePosition {
        first_frame: last.first_frame + 1,
        ..last
    };
    assert_eq!(
        AudioFrame::new(pcm, 48_000, 2, beyond),
        Err(FrameError::OffsetOverflow)
    );
}

#[test]
fn rejection_preserves_the_cursor_and_only_marked_forward_gaps_can_skip_audio() {
    let mut mic = HostAudioStream::new(ClockId(1));
    let first = capture(position(1, 100, 10_000_000, false));
    assert_eq!(mic.accept(first), Ok(160));
    assert_eq!(mic.accept(first), Err(StreamError::OverlappingFrames));
    for (start, error) in [
        (
            position(1, 259, 20_000_000, true),
            StreamError::OverlappingFrames,
        ),
        (
            position(1, 260, 10_000_000, false),
            StreamError::NonMonotonicTimestamp,
        ),
        (
            position(1, 260, 9_999_999, true),
            StreamError::NonMonotonicTimestamp,
        ),
        (
            position(1, 420, 30_000_000, false),
            StreamError::MissingDiscontinuity,
        ),
        (position(2, 260, 40_000_000, true), StreamError::WrongClock),
    ] {
        assert_eq!(mic.accept(capture(start)), Err(error));
        assert_eq!(mic.next_frame(), Some(260));
    }
    assert_eq!(
        mic.accept(capture(position(1, 420, 30_000_000, true))),
        Ok(160)
    );
    assert_eq!(mic.next_frame(), Some(580));
}

#[test]
fn a_discontinuity_alone_cannot_change_format_on_an_open_clock() {
    let mut mic = HostAudioStream::new(ClockId(1));
    mic.accept(capture(position(1, 0, 0, false))).unwrap();
    let next = position(1, 160, 10_000_000, true);
    for changed in [
        AudioFrame::new(Pcm::I16(&[0; 160]), 48_000, 1, next),
        AudioFrame::new(Pcm::I16(&[0; 320]), 16_000, 2, next),
        AudioFrame::new(Pcm::F32(&[0.0; 160]), 16_000, 1, next),
    ] {
        assert_eq!(
            mic.accept(changed.unwrap()),
            Err(StreamError::FormatChanged)
        );
    }
    assert_eq!(mic.accept(capture(next)), Ok(160));
}

#[test]
fn playback_route_change_preserves_capture_and_requires_a_new_clock_and_marker() {
    let mut mic = HostAudioStream::new(ClockId(1));
    let mut output = HostAudioStream::new(ClockId(2));
    let stereo = AudioFrame::new(
        Pcm::F32(&[0.25; 960]),
        48_000,
        2,
        position(2, 480, 0, false),
    )
    .unwrap();
    assert_eq!(output.accept(stereo), Ok(480));
    assert_eq!(mic.accept(capture(position(1, 0, 0, false))), Ok(160));
    output.suspend(SuspendReason::RouteChanged);
    let suspended = StreamState::Suspended(SuspendReason::RouteChanged);
    assert_eq!(
        output.accept(stereo),
        Err(StreamError::InvalidState(suspended))
    );
    assert_eq!(
        mic.accept(capture(position(1, 160, 10_000_000, false))),
        Ok(160)
    );
    assert_eq!(output.resume(ClockId(2)), Err(StreamError::WrongClock));
    assert_eq!(output.state(), suspended);
    output.resume(ClockId(3)).unwrap();
    assert_eq!(output.accept(stereo), Err(StreamError::WrongClock));
    assert_eq!(output.next_frame(), None);
    let silence = |marked| {
        AudioFrame::new(
            Pcm::I16(&[0; 240]),
            24_000,
            1,
            position(3, 0, 20_000_000, marked),
        )
        .unwrap()
    };
    assert_eq!(
        output.accept(silence(false)),
        Err(StreamError::MissingDiscontinuity)
    );
    assert_eq!(output.accept(silence(true)), Ok(240));
    assert_eq!(
        output.resume(ClockId(4)),
        Err(StreamError::InvalidState(StreamState::Active))
    );
    assert_eq!(output.clock(), ClockId(3));
    assert_eq!(output.next_frame(), Some(240));
    assert_eq!(mic.next_frame(), Some(320));
}

#[test]
fn interruption_and_background_require_explicit_resume_even_before_first_pcm() {
    let mut mic = HostAudioStream::new(ClockId(10));
    for reason in [SuspendReason::Interruption, SuspendReason::Background] {
        let previous = mic.clock().0;
        mic.suspend(reason);
        mic.suspend(SuspendReason::RouteChanged);
        let suspended = StreamState::Suspended(reason);
        let late = capture(position(previous, 0, 0, true));
        assert_eq!(mic.accept(late), Err(StreamError::InvalidState(suspended)));
        assert_eq!(mic.resume(ClockId(9)), Err(StreamError::WrongClock));
        let current = previous + 1;
        mic.resume(ClockId(current)).unwrap();
        assert_eq!(mic.accept(late), Err(StreamError::WrongClock));
        let time = current * 10_000_000;
        assert_eq!(
            mic.accept(capture(position(current, 0, time, false))),
            Err(StreamError::MissingDiscontinuity)
        );
        assert_eq!(
            mic.accept(capture(position(current, 0, time, true))),
            Ok(160)
        );
        assert_eq!(
            mic.accept(capture(position(current, 160, time + 9_999_999, false))),
            Ok(160)
        );
    }
}

#[test]
fn faults_latch_until_reset_and_host_time_survives_device_restarts() {
    let mut mic = HostAudioStream::new(ClockId(4));
    let old = capture(position(4, 320, 50_000_000, false));
    mic.accept(old).unwrap();
    mic.fault(AudioFault::PermissionDenied);
    mic.suspend(SuspendReason::Background);
    mic.fault(AudioFault::DeviceLost);
    let fault = StreamState::Faulted(AudioFault::PermissionDenied);
    assert_eq!(mic.accept(old), Err(StreamError::InvalidState(fault)));
    assert_eq!(
        mic.resume(ClockId(5)),
        Err(StreamError::InvalidState(fault))
    );
    mic.reset();
    assert_eq!(mic.next_frame(), None);
    assert_eq!(
        mic.accept(old),
        Err(StreamError::InvalidState(StreamState::Stopped))
    );
    assert_eq!(mic.resume(ClockId(4)), Err(StreamError::WrongClock));
    mic.resume(ClockId(5)).unwrap();
    assert_eq!(mic.accept(old), Err(StreamError::WrongClock));
    assert_eq!(
        mic.accept(capture(position(5, 0, 0, true))),
        Err(StreamError::NonMonotonicTimestamp)
    );
    assert_eq!(
        mic.accept(capture(position(5, 0, 60_000_000, false))),
        Err(StreamError::MissingDiscontinuity)
    );
    assert_eq!(
        mic.accept(capture(position(5, 0, 60_000_000, true))),
        Ok(160)
    );
    mic.reset();
    assert_eq!(mic.resume(ClockId(4)), Err(StreamError::WrongClock));
}
