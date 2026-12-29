//! Match segment-relative TTS timings to the scheduler's generation-wide 24 kHz receipts.
use crate::{
    Event, Receipt, RequestId, SegmentId, SpeechError, Ticket,
    tts::{GeneratedWord, SAMPLE_RATE},
};
use std::collections::VecDeque;

/// A word is confirmed only after its entire interval reached the device queue.
/// The end frame is exclusive, in the generation's source clock. An absent end
/// means the segment or output ended without evidence for the whole word.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordDelivery {
    pub request: RequestId,
    pub segment: SegmentId,
    pub index: u32,
    pub rendered_end_frame: Option<u64>,
}

struct Mark {
    segment: SegmentId,
    index: u32,
    end: u64,
}

/// One tracker per ticket. Keep generated text with the host if needed. Only
/// fixed-size positions are retained here. Drive on the control worker.
pub struct WordPlayback {
    ticket: Ticket,
    pending: VecDeque<Mark>,
    last_word: Option<(SegmentId, u32)>,
    cursor: u64,
    segment: Option<SegmentId>,
    segment_start: u64,
    closed: bool,
}

impl WordPlayback {
    pub const CAPACITY: usize = 256;

    pub fn new(ticket: Ticket) -> Self {
        Self {
            ticket,
            pending: VecDeque::new(),
            last_word: None,
            cursor: 0,
            segment: None,
            segment_start: 0,
            closed: false,
        }
    }

    /// Record each generated timing once, in segment and word order. Timing
    /// callbacks can precede or follow the corresponding audio. On pressure
    /// drain receipts and retry the same word before accepting more timings.
    pub fn generated(&mut self, word: &GeneratedWord) -> Result<Vec<WordDelivery>, SpeechError> {
        if self.closed
            || self.ticket.is_cancelled()
            || self.ticket.is_released()
            || word.request != self.ticket.id()
        {
            return Err(SpeechError::Stale);
        }
        let expected = match self.last_word {
            Some((segment, _)) if segment > word.segment => return Err(SpeechError::InvalidRange),
            Some((segment, index)) if segment == word.segment => {
                index.checked_add(1).ok_or(SpeechError::InvalidRange)?
            }
            _ => 0,
        };
        // A decimal such as 0.07 s may multiply to one ULP above the exact
        // frame boundary. Preserve it while rounding fractional frames up.
        let end = (word.end_s * f64::from(SAMPLE_RATE)).next_down().ceil();
        if word.index != expected
            || !word.start_s.is_finite()
            || word.start_s < 0.0
            || !end.is_finite()
            || end >= u64::MAX as f64
            || word.end_s < word.start_s
        {
            return Err(SpeechError::InvalidRange);
        }
        if self.pending.len() >= Self::CAPACITY {
            return Err(SpeechError::Backpressure);
        }
        self.last_word = Some((word.segment, word.index));
        self.pending.push_back(Mark {
            segment: word.segment,
            index: word.index,
            end: end as u64,
        });
        Ok(self.drain())
    }

    /// Forward accepted scheduler events for this output, including any prefix
    /// rendered between invalidation and cutoff. Engine release can precede
    /// playback and therefore does not close this tracker.
    pub fn observe(&mut self, event: Event) -> Result<Vec<WordDelivery>, SpeechError> {
        match event {
            Event::Rendered(receipt) => self.render(receipt),
            Event::Cancelled(id) | Event::OutputFault(id) if id == self.ticket.id() => {
                Ok(self.finish())
            }
            _ => Ok(Vec::new()),
        }
    }

    fn render(&mut self, receipt: Receipt) -> Result<Vec<WordDelivery>, SpeechError> {
        if self.closed || receipt.request != self.ticket.id() {
            return Err(SpeechError::Stale);
        }
        if receipt.first_frame != self.cursor
            || receipt.frames == 0
            || self
                .segment
                .is_some_and(|segment| receipt.segment < segment)
        {
            return Err(SpeechError::InvalidRange);
        }
        let end = self
            .cursor
            .checked_add(u64::from(receipt.frames))
            .ok_or(SpeechError::InvalidRange)?;
        if self.segment != Some(receipt.segment) {
            self.segment = Some(receipt.segment);
            self.segment_start = self.cursor;
        }
        self.cursor = end;
        Ok(self.drain())
    }

    /// Close after the last render receipt. Remaining words are unconfirmed,
    /// including a word cut short in the middle of playback.
    pub fn finish(&mut self) -> Vec<WordDelivery> {
        self.closed = true;
        self.drain()
    }

    fn drain(&mut self) -> Vec<WordDelivery> {
        let mut updates = Vec::new();
        while let Some(mark) = self.pending.front() {
            let end = match self.segment {
                Some(segment)
                    if segment == mark.segment && mark.end <= self.cursor - self.segment_start =>
                {
                    Some(self.segment_start + mark.end)
                }
                // The next segment's samples cannot complete a previous word.
                Some(segment) if segment > mark.segment => None,
                _ if self.closed => None,
                _ => break,
            };
            updates.push(WordDelivery {
                request: self.ticket.id(),
                segment: mark.segment,
                index: mark.index,
                rendered_end_frame: end,
            });
            self.pending.pop_front();
        }
        updates
    }
}
