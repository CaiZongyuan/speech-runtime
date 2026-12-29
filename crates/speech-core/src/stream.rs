use crate::{AudioFormat, AudioFrame, ClockId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspendReason {
    RouteChanged,
    Interruption,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFault {
    PermissionDenied,
    DeviceLost,
    DeviceFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Active,
    Suspended(SuspendReason),
    Faulted(AudioFault),
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    InvalidState(StreamState),
    /// A block must match the current clock. Resume requires a strictly newer one.
    WrongClock,
    MissingDiscontinuity,
    FormatChanged,
    OverlappingFrames,
    NonMonotonicTimestamp,
}

#[derive(Debug)]
enum Cursor {
    Initial,
    Restart,
    Next {
        format: AudioFormat,
        first_frame: u64,
    },
}

/// Synchronous continuity checks for one host-owned capture or playback stream.
/// Use independent instances for the two directions of a duplex session.
/// The host serializes lifecycle changes and submissions for each stream.
#[derive(Debug)]
pub struct HostAudioStream {
    state: StreamState,
    clock: ClockId,
    cursor: Cursor,
    last_timestamp_ns: Option<u64>,
}

impl HostAudioStream {
    /// Open an active stream after the host has obtained access to the device.
    pub fn new(clock: ClockId) -> Self {
        Self {
            state: StreamState::Active,
            clock,
            cursor: Cursor::Initial,
            last_timestamp_ns: None,
        }
    }

    pub fn state(&self) -> StreamState {
        self.state
    }

    /// Current or most recently opened clock, retained across resets.
    pub fn clock(&self) -> ClockId {
        self.clock
    }

    /// Next contiguous offset, known after the first block on an active clock.
    pub fn next_frame(&self) -> Option<u64> {
        match self.cursor {
            Cursor::Next { first_frame, .. } => Some(first_frame),
            _ => None,
        }
    }

    /// Stop accepting PCM immediately. The first cause stays visible until resume.
    pub fn suspend(&mut self, reason: SuspendReason) {
        if self.state == StreamState::Active {
            self.state = StreamState::Suspended(reason);
            self.cursor = Cursor::Restart;
        }
    }

    /// Latch the first device failure until the host explicitly resets the stream.
    pub fn fault(&mut self, fault: AudioFault) {
        if !matches!(self.state, StreamState::Faulted(_)) {
            self.state = StreamState::Faulted(fault);
            self.cursor = Cursor::Restart;
        }
    }

    /// Stop and clear format, offset and fault state. Preserve the clock and
    /// host time barriers so callbacks in flight cannot reopen an old timeline.
    pub fn reset(&mut self) {
        self.state = StreamState::Stopped;
        self.cursor = Cursor::Restart;
    }

    /// Resume after every host restriction has cleared. The first accepted
    /// block must mark a discontinuity and may establish a new format and offset.
    pub fn resume(&mut self, clock: ClockId) -> Result<(), StreamError> {
        if !matches!(self.state, StreamState::Suspended(_) | StreamState::Stopped) {
            return Err(StreamError::InvalidState(self.state));
        }
        if clock <= self.clock {
            return Err(StreamError::WrongClock);
        }
        self.clock = clock;
        self.state = StreamState::Active;
        Ok(())
    }

    /// Accept a whole capture block or actual playback reference and return its
    /// frame count. Errors leave the cursor intact for retry. No PCM is retained.
    /// Playback references include gain and silence. Delivery receipts for a
    /// particular request and segment are handled separately by the output owner.
    pub fn accept(&mut self, frame: AudioFrame<'_>) -> Result<u32, StreamError> {
        if self.state != StreamState::Active {
            return Err(StreamError::InvalidState(self.state));
        }
        let position = frame.position();
        if position.clock != self.clock {
            return Err(StreamError::WrongClock);
        }

        let needs_discontinuity = match self.cursor {
            Cursor::Initial => false,
            Cursor::Restart => true,
            Cursor::Next {
                format,
                first_frame,
            } => {
                if frame.format() != format {
                    return Err(StreamError::FormatChanged);
                }
                if position.first_frame < first_frame {
                    return Err(StreamError::OverlappingFrames);
                }
                position.first_frame > first_frame
            }
        };
        if needs_discontinuity && !position.discontinuity {
            return Err(StreamError::MissingDiscontinuity);
        }
        // Device drift can change the spacing between observed block starts.
        // Compare host times directly, including across sample clock resets.
        if self
            .last_timestamp_ns
            .is_some_and(|last| position.timestamp_ns <= last)
        {
            return Err(StreamError::NonMonotonicTimestamp);
        }

        self.cursor = Cursor::Next {
            format: frame.format(),
            first_frame: frame.end_frame(),
        };
        self.last_timestamp_ns = Some(position.timestamp_ns);
        Ok(frame.frame_count())
    }
}
