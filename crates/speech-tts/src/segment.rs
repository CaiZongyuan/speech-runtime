use crate::TtsError;
use speech_core::SegmentId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    Sentence,
    Phrase,
    Length,
    Timeout,
    End,
}

pub struct Segment {
    pub id: SegmentId,
    pub text: String,
    pub reason: Boundary,
}

/// Construct one per generation. The caller supplies monotonic milliseconds.
/// A hard length or waiting limit can force a split even inside a code span.
/// Only segments containing a Unicode alphanumeric character receive an ID
/// and reach synthesis. Symbols within those segments are preserved.
pub struct Segmenter {
    max_chars: usize,
    max_wait_ms: u64,
    early_start: bool,
    last_ms: u64,
    started_ms: u64,
    next_id: u64,
    finished: bool,
    pending: String,
    chars: usize,
    preferred_split: usize,
    code_delimiter: usize,
    ticks: usize,
}

impl Default for Segmenter {
    fn default() -> Self {
        Self::new(96, 500).expect("valid default segment limits")
    }
}

impl Segmenter {
    /// `max_chars` counts Unicode scalars. 600 is the upstream run limit.
    pub fn new(max_chars: usize, max_wait_ms: u64) -> Result<Self, TtsError> {
        if !(1..=600).contains(&max_chars) || max_wait_ms == 0 {
            return Err(TtsError::InvalidInput("invalid segment limits"));
        }
        Ok(Self {
            max_chars,
            max_wait_ms,
            early_start: false,
            last_ms: 0,
            started_ms: 0,
            next_id: 1,
            finished: false,
            pending: String::new(),
            chars: 0,
            preferred_split: 0,
            code_delimiter: 0,
            ticks: 0,
        })
    }

    /// Reduce initial silence in live replies. Keep the usual 500 ms budget
    /// for later segments and avoid cutting Latin words, numbers and code early.
    pub fn live() -> Self {
        Self {
            early_start: true,
            ..Self::default()
        }
    }

    fn first_phrase_ready(&self, waited_ms: u64) -> bool {
        self.early_start
            && self.next_id == 1
            && waited_ms >= 180
            && self.code_delimiter == 0
            && self.ticks == 0
            && self
                .pending
                .chars()
                .filter(|c| c.is_alphanumeric())
                .nth(7)
                .is_some()
            && self
                .pending
                .ends_with(|c: char| c.is_whitespace() || matches!(c, '\u{3400}'..='\u{9fff}'))
    }

    /// Accept the entire UTF-8 delta or leave state untouched. Send an empty
    /// delta to expire a waiting segment without waiting for the next token.
    pub fn push(&mut self, delta: &str, now_ms: u64) -> Result<Vec<Segment>, TtsError> {
        if self.finished {
            return Err(TtsError::Closed);
        }
        if now_ms < self.last_ms {
            return Err(TtsError::ClockRegression);
        }
        if delta.len() > 64 * 1024 {
            return Err(TtsError::InputTooLarge);
        }
        if delta.contains('\0') {
            return Err(TtsError::InvalidInput("embedded NUL"));
        }
        self.last_ms = now_ms;
        let mut ready = Vec::new();
        let waited_ms = now_ms - self.started_ms;
        if !self.pending.is_empty()
            && (waited_ms >= self.max_wait_ms || self.first_phrase_ready(waited_ms))
        {
            ready.extend(self.take(Boundary::Timeout));
        }
        for ch in delta.chars() {
            // Resolve a run of backticks only once its width is known, even
            // when the caller split the delimiter across multiple deltas.
            if ch != '`' && self.ticks != 0 {
                if self.code_delimiter == 0 {
                    self.code_delimiter = self.ticks;
                } else if self.ticks == self.code_delimiter {
                    self.code_delimiter = 0;
                }
                self.ticks = 0;
            }
            if self.code_delimiter == 0
                && let Some(reason) = before(&self.pending, ch)
            {
                ready.extend(self.take(reason));
            }
            if self.chars == self.max_chars {
                if self.preferred_split != 0 && !ch.is_whitespace() {
                    let suffix = self.pending.split_off(self.preferred_split);
                    ready.extend(self.take(Boundary::Length));
                    self.pending = suffix.trim_start().to_owned();
                    self.chars = self.pending.chars().count();
                } else {
                    ready.extend(self.take(Boundary::Length));
                }
            }
            if self.pending.is_empty() {
                if ch.is_whitespace() {
                    continue;
                }
                self.started_ms = now_ms;
            }
            if self.code_delimiter == 0 && (ch.is_whitespace() || (ch == '`' && self.ticks == 0)) {
                self.preferred_split = self.pending.len();
            }
            self.pending.push(ch);
            self.chars += 1;
            if ch == '`' {
                self.ticks = self.ticks.saturating_add(1);
            } else if self.code_delimiter == 0 {
                match ch {
                    '。' | '！' | '？' | '!' | '?' | '\n' | '\r' => {
                        ready.extend(self.take(Boundary::Sentence))
                    }
                    '，' | '；' | '：' | ';' => ready.extend(self.take(Boundary::Phrase)),
                    _ => {}
                }
            }
        }
        Ok(ready)
    }

    /// End this generation and return the pending tail at most once.
    pub fn finish(&mut self) -> Option<Segment> {
        self.finished = true;
        self.take(Boundary::End)
    }

    fn take(&mut self, reason: Boundary) -> Option<Segment> {
        let text = self.pending.trim_end();
        let segment = text.chars().any(char::is_alphanumeric).then(|| {
            let id = SegmentId(self.next_id);
            self.next_id += 1;
            Segment {
                id,
                text: text.to_owned(),
                reason,
            }
        });
        self.pending.clear();
        self.chars = 0;
        self.preferred_split = 0;
        segment
    }
}

// An ASCII stop needs one character of lookahead. Keep adjacent identifier
// characters, decimals, dotted acronyms and common abbreviations together.
fn before(text: &str, next: char) -> Option<Boundary> {
    match text.as_bytes().last()? {
        b'.' if !next.is_ascii_alphanumeric() && !matches!(next, '_' | '.') => {
            let word = text
                .trim_end_matches('.')
                .rsplit(|c: char| !c.is_ascii_alphabetic() && c != '.')
                .next()?;
            let initialism = !word.is_empty()
                && word
                    .split('.')
                    .all(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_uppercase());
            let abbreviation = [
                "dr", "mr", "mrs", "ms", "prof", "sr", "jr", "st", "vs", "etc", "e.g", "i.e",
                "fig", "no",
            ]
            .iter()
            .any(|abbr| word.eq_ignore_ascii_case(abbr));
            (!initialism && !abbreviation).then_some(Boundary::Sentence)
        }
        b',' if !next.is_ascii_digit() => Some(Boundary::Phrase),
        b':' if !next.is_ascii_digit() && !matches!(next, ':' | '/') && !text.ends_with("::") => {
            Some(Boundary::Phrase)
        }
        _ => None,
    }
}
