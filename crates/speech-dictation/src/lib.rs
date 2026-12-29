//! Synchronous, bounded dictation for hosts that already receive ASR revisions.
//! Drive this API from a worker. All ranges are half-open UTF-8 byte offsets.

mod dictionary;
mod diff;
mod draft;

pub use dictionary::{Dictionary, Entry, MAX_DICTIONARY_BYTES};
use dictionary::{Purpose, Rules};
pub use diff::Change;
use draft::Draft;
pub use draft::MAX_PROTECTED_SPANS;
use speech_core::{RevisionError, SessionId, Submission, Transcript, TranscriptUpdate};
use std::{collections::VecDeque, fmt, ops::Range};

pub const MAX_TEXT_BYTES: usize = 64 * 1024;
pub const HISTORY_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Clean,
    Verbatim,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Active,
    Paused,
    Finished,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Recognition(RevisionError),
    InvalidState(State),
    StaleRevision,
    AlreadySubmitted,
    InvalidRange,
    TextLimit,
    SpanLimit,
    RevisionLimit,
    NoHistory,
    InvalidDictionary,
    DuplicateSpelling,
    DictionaryLimit,
    CompositionFailed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Recognition(reason) => {
                return write!(f, "recognition revision rejected: {reason:?}");
            }
            Self::InvalidState(state) => return write!(f, "operation unavailable while {state:?}"),
            Self::StaleRevision => "stale draft revision or preview",
            Self::AlreadySubmitted => "draft revision already submitted",
            Self::InvalidRange => "expected a valid UTF-8 byte range in the draft",
            Self::TextLimit => "dictation text exceeds the byte limit",
            Self::SpanLimit => "too many protected ranges",
            Self::RevisionLimit => "draft revision exhausted",
            Self::NoHistory => "no more history in this direction",
            Self::InvalidDictionary => "invalid dictionary format or field",
            Self::DuplicateSpelling => "duplicate dictionary spelling in one scope",
            Self::DictionaryLimit => "dictionary exceeds size or count limit",
            Self::CompositionFailed => "compose provider failed or returned empty text",
        })
    }
}

impl std::error::Error for Error {}

/// The host explicitly selects and invokes a provider. It owns transport,
/// consent, timeouts and any provider-specific diagnostics.
pub trait ComposeProvider {
    type Error;
    fn compose(&mut self, draft: &str) -> Result<String, Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    Conflict,
    Submitted,
    Compose,
}

/// A proposed edit bound to the session and the two revisions it was shown for.
/// Drop it to decline. Call Dictation::accept to create a new draft revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    session: SessionId,
    source_revision: u64,
    revision: u64,
    submitted: Option<u64>,
    kind: PreviewKind,
    range: Range<usize>,
    before: String,
    replacement: String,
}

impl Preview {
    pub fn kind(&self) -> PreviewKind {
        self.kind
    }
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }
    pub fn before(&self) -> &str {
        &self.before
    }
    pub fn replacement(&self) -> &str {
        &self.replacement
    }
    pub fn changes(&self) -> Vec<Change> {
        diff::changes(&self.before, &self.replacement)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Update {
    pub draft_revision: u64,
    /// The raw text was used because Clean would exceed the output limit.
    pub cleanup_fallback: bool,
    /// Current outstanding proposals, including any still awaiting a decision.
    pub suggestions: Vec<Preview>,
}

/// One recognition session and one editable document. Use a fresh session ID
/// for each new document. The dictionary is borrowed immutably for this session.
pub struct Dictation<'a> {
    session: SessionId,
    state: State,
    raw: Transcript,
    clean: Option<Rules<'a>>,
    source: String,
    revision: u64,
    draft: Draft,
    undo: VecDeque<Draft>,
    redo: Vec<Draft>,
    submitted: Option<u64>,
}

impl<'a> Dictation<'a> {
    pub fn new(
        session: SessionId,
        mode: Mode,
        dictionary: &'a Dictionary,
        project: Option<&str>,
    ) -> Result<Self, Error> {
        if let Some(name) = project {
            dictionary::validate_field(name)?;
        }
        Ok(Self {
            session,
            state: State::Active,
            raw: Transcript::new(session, MAX_TEXT_BYTES),
            clean: (mode == Mode::Clean).then(|| Rules::new(dictionary, project, Purpose::Display)),
            source: String::new(),
            revision: 0,
            draft: Draft::default(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            submitted: None,
        })
    }

    pub fn state(&self) -> State {
        self.state
    }
    pub fn raw(&self) -> &Transcript {
        &self.raw
    }
    pub fn text(&self) -> &str {
        &self.draft.text
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn protected_ranges(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.draft.spans.iter().map(|span| span.draft.clone())
    }

    /// Apply the next raw revision. Rebase user history too, so undoing an
    /// edit cannot resurrect obsolete recognizer output in an untouched clause.
    pub fn apply(
        &mut self,
        session: SessionId,
        revision: u64,
        update: TranscriptUpdate<'_>,
    ) -> Result<Update, Error> {
        if self.state != State::Active {
            return Err(Error::InvalidState(self.state));
        }
        let next = self.next_revision()?;
        self.raw
            .apply(session, revision, update)
            .map_err(Error::Recognition)?;
        let raw = self.raw.draft().text;
        let (source, cleanup_fallback) = match &self.clean {
            Some(rules) => match rules.apply(&raw) {
                Ok(text) => (text, false),
                Err(_) => (raw, true),
            },
            None => (raw, false),
        };
        if source != self.source {
            if self.submitted.is_some() {
                self.freeze(source.len(), true);
            } else {
                if self.draft.spans.is_empty() && self.undo.is_empty() && self.redo.is_empty() {
                    self.draft.text.clone_from(&source);
                } else {
                    let changes = diff::changes(&self.source, &source);
                    self.draft.rebase(&changes, &source);
                    for snapshot in self.undo.iter_mut().chain(&mut self.redo) {
                        snapshot.rebase(&changes, &source);
                    }
                }
                self.revision = next;
            }
            self.source = source;
        }
        Ok(Update {
            draft_revision: self.revision,
            cleanup_fallback,
            suggestions: self.suggestions(),
        })
    }

    fn next_revision(&self) -> Result<u64, Error> {
        self.revision.checked_add(1).ok_or(Error::RevisionLimit)
    }

    fn check(&self, expected: u64) -> Result<(), Error> {
        if self.state == State::Cancelled {
            return Err(Error::InvalidState(self.state));
        }
        if self.revision != expected {
            return Err(Error::StaleRevision);
        }
        Ok(())
    }

    /// Protect the replacement, even if it matches the current draft exactly.
    pub fn edit(&mut self, expected: u64, range: Range<usize>, text: &str) -> Result<(), Error> {
        self.check(expected)?;
        let next = self.next_revision()?;
        let mut draft = self.draft.clone();
        draft.edit(range, text)?;
        self.redo.clear();
        if self.undo.len() == HISTORY_LIMIT {
            self.undo.pop_front();
        }
        self.undo
            .push_back(std::mem::replace(&mut self.draft, draft));
        self.revision = next;
        Ok(())
    }

    pub fn undo(&mut self, expected: u64) -> Result<(), Error> {
        self.check(expected)?;
        let next = self.next_revision()?;
        let prior = self.undo.pop_back().ok_or(Error::NoHistory)?;
        self.redo.push(std::mem::replace(&mut self.draft, prior));
        self.revision = next;
        Ok(())
    }

    pub fn redo(&mut self, expected: u64) -> Result<(), Error> {
        self.check(expected)?;
        let next = self.next_revision()?;
        let later = self.redo.pop().ok_or(Error::NoHistory)?;
        self.undo
            .push_back(std::mem::replace(&mut self.draft, later));
        self.revision = next;
        Ok(())
    }

    fn preview(&self, kind: PreviewKind, range: Range<usize>, replacement: String) -> Preview {
        Preview {
            session: self.session,
            source_revision: self.raw.revision(),
            revision: self.revision,
            submitted: self.submitted,
            kind,
            before: self.text()[range.clone()].to_owned(),
            range,
            replacement,
        }
    }

    pub fn suggestions(&self) -> Vec<Preview> {
        if self.state == State::Cancelled {
            return Vec::new();
        }
        let kind = if self.submitted.is_some() {
            PreviewKind::Submitted
        } else {
            PreviewKind::Conflict
        };
        self.draft
            .spans
            .iter()
            .filter(|span| {
                span.conflict && self.source[span.source.clone()] != self.text()[span.draft.clone()]
            })
            .map(|span| {
                self.preview(
                    kind,
                    span.draft.clone(),
                    self.source[span.source.clone()].to_owned(),
                )
            })
            .collect()
    }

    /// Run a provider only on explicit request. The draft stays available on
    /// provider failure, oversized output, rejection or stale acceptance.
    pub fn compose<P: ComposeProvider + ?Sized>(
        &self,
        expected: u64,
        provider: &mut P,
    ) -> Result<Preview, Error> {
        self.check(expected)?;
        let replacement = provider
            .compose(self.text())
            .map_err(|_| Error::CompositionFailed)?;
        if replacement.len() > MAX_TEXT_BYTES {
            return Err(Error::TextLimit);
        }
        if replacement.trim().is_empty() {
            return Err(Error::CompositionFailed);
        }
        Ok(self.preview(PreviewKind::Compose, 0..self.text().len(), replacement))
    }

    pub fn accept(&mut self, preview: &Preview) -> Result<(), Error> {
        self.check(preview.revision)?;
        if preview.session != self.session
            || preview.source_revision != self.raw.revision()
            || preview.submitted != self.submitted
            || self.text().get(preview.range()) != Some(preview.before())
        {
            return Err(Error::StaleRevision);
        }
        self.edit(preview.revision, preview.range(), preview.replacement())
    }

    fn freeze(&mut self, source_len: usize, conflict: bool) {
        self.draft.protect_all(source_len, conflict);
        for snapshot in self.undo.iter_mut().chain(&mut self.redo) {
            snapshot.protect_all(source_len, conflict);
        }
    }

    /// Return the immutable host receipt once per draft revision. Subsequent
    /// recognizer changes require explicit review, including after undo/redo.
    pub fn submit(&mut self, expected: u64) -> Result<Submission, Error> {
        self.check(expected)?;
        if self.submitted == Some(expected) {
            return Err(Error::AlreadySubmitted);
        }
        let mut receipt = self.raw.draft();
        self.text().clone_into(&mut receipt.text);
        self.submitted = Some(expected);
        self.freeze(self.source.len(), false);
        Ok(receipt.submit())
    }

    pub fn pause(&mut self) -> Result<(), Error> {
        if !matches!(self.state, State::Active | State::Paused) {
            return Err(Error::InvalidState(self.state));
        }
        self.state = State::Paused;
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), Error> {
        if !matches!(self.state, State::Active | State::Paused) {
            return Err(Error::InvalidState(self.state));
        }
        self.state = State::Active;
        Ok(())
    }

    /// Close recognition after delivering the engine's final revision. The
    /// host can still edit, preview, undo and submit this document.
    pub fn finish(&mut self) -> Result<(), Error> {
        if self.state == State::Cancelled {
            return Err(Error::InvalidState(self.state));
        }
        self.state = State::Finished;
        Ok(())
    }

    /// Invalidate all further work. Retain the last text for inspection.
    pub fn cancel(&mut self) -> Result<(), Error> {
        self.state = State::Cancelled;
        self.undo.clear();
        self.redo.clear();
        Ok(())
    }
}
