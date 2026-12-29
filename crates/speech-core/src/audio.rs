use crate::ClockId;
use core::fmt;

/// Interleaved samples borrowed from the host for a synchronous call.
#[derive(Clone, Copy, PartialEq)]
pub enum Pcm<'a> {
    I16(&'a [i16]),
    F32(&'a [f32]),
}

impl Pcm<'_> {
    fn layout(self) -> (SampleFormat, usize) {
        match self {
            Self::I16(samples) => (SampleFormat::I16, samples.len()),
            Self::F32(samples) => (SampleFormat::F32, samples.len()),
        }
    }
}

// Keep recordings out of diagnostics, even for an entire AudioFrame.
impl fmt::Debug for Pcm<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (format, len) = self.layout();
        write!(f, "{format:?}({len} samples)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    I16,
    F32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    /// Frames per second, independent of channel count.
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramePosition {
    /// Device sample clock, assigned by the host when opening the stream.
    pub clock: ClockId,
    /// Offset in this clock domain. One frame includes all channels.
    pub first_frame: u64,
    /// Host monotonic time of the first frame, in nanoseconds.
    pub timestamp_ns: u64,
    /// Continuity was lost immediately before this block.
    pub discontinuity: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    ZeroSampleRate,
    ZeroChannels,
    Empty,
    IncompleteFrame,
    TooManyFrames,
    OffsetOverflow,
    TimestampOverflow,
}

/// A nonempty block of complete sample frames with checked, immutable metadata.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioFrame<'a> {
    pcm: Pcm<'a>,
    format: AudioFormat,
    position: FramePosition,
    frame_count: u32,
}

impl<'a> AudioFrame<'a> {
    /// Checks the layout and exclusive ends in constant time, without scanning PCM.
    /// [HostAudioStream](crate::HostAudioStream) checks ordering between blocks.
    pub fn new(
        pcm: Pcm<'a>,
        sample_rate: u32,
        channels: u16,
        position: FramePosition,
    ) -> Result<Self, FrameError> {
        if sample_rate == 0 {
            return Err(FrameError::ZeroSampleRate);
        }
        if channels == 0 {
            return Err(FrameError::ZeroChannels);
        }
        let (sample_format, len) = pcm.layout();
        if len == 0 {
            return Err(FrameError::Empty);
        }
        if !len.is_multiple_of(usize::from(channels)) {
            return Err(FrameError::IncompleteFrame);
        }
        let frame_count =
            u32::try_from(len / usize::from(channels)).map_err(|_| FrameError::TooManyFrames)?;
        position
            .first_frame
            .checked_add(u64::from(frame_count))
            .ok_or(FrameError::OffsetOverflow)?;

        // A u32 frame count times 10^9 fits in u64 even at the lowest rate.
        let duration_ns = (u64::from(frame_count) * 1_000_000_000).div_ceil(u64::from(sample_rate));
        position
            .timestamp_ns
            .checked_add(duration_ns)
            .ok_or(FrameError::TimestampOverflow)?;

        Ok(Self {
            pcm,
            format: AudioFormat {
                sample_rate,
                channels,
                sample_format,
            },
            position,
            frame_count,
        })
    }

    pub fn pcm(&self) -> Pcm<'a> {
        self.pcm
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    pub fn position(&self) -> FramePosition {
        self.position
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    /// Exclusive end in the device sample clock.
    pub fn end_frame(&self) -> u64 {
        self.position.first_frame + u64::from(self.frame_count)
    }
}
