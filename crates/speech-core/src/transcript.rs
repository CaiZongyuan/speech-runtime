use crate::SessionId;
use alloc::string::String;

/// Each update describes the complete new provisional suffix. Supplying it with
/// the stable delta prevents observers seeing duplicated words between events.
pub enum TranscriptUpdate<'a> {
    Partial(&'a str),
    Commit {
        append: &'a str,
        provisional: &'a str,
    },
    Replace(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionError {
    WrongSession,
    OutOfOrder,
    TextLimit,
}

/// Raw recognizer state. Advance this on a worker, outside the audio callback.
pub struct Transcript {
    session: SessionId,
    revision: u64,
    text: String,
    stable_bytes: usize,
    max_bytes: usize,
}

impl Transcript {
    pub fn new(session: SessionId, max_bytes: usize) -> Self {
        Self {
            session,
            max_bytes,
            revision: 0,
            text: String::new(),
            stable_bytes: 0,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn stable(&self) -> &str {
        &self.text[..self.stable_bytes]
    }

    pub fn provisional(&self) -> &str {
        &self.text[self.stable_bytes..]
    }

    /// Revisions start at 1 and are contiguous within the recognition session.
    /// On failure the same revision can be retried without losing the prior text.
    pub fn apply(
        &mut self,
        session: SessionId,
        revision: u64,
        update: TranscriptUpdate<'_>,
    ) -> Result<(), RevisionError> {
        if self.session != session {
            return Err(RevisionError::WrongSession);
        }
        if self.revision.checked_add(1) != Some(revision) {
            return Err(RevisionError::OutOfOrder);
        }
        let (retain, append, provisional) = match update {
            TranscriptUpdate::Partial(tail) => (self.stable_bytes, "", tail),
            TranscriptUpdate::Commit {
                append,
                provisional,
            } => (self.stable_bytes, append, provisional),
            TranscriptUpdate::Replace(text) => (0, text, ""),
        };
        let bytes = retain
            .checked_add(append.len())
            .and_then(|len| len.checked_add(provisional.len()))
            .ok_or(RevisionError::TextLimit)?;
        if bytes > self.max_bytes {
            return Err(RevisionError::TextLimit);
        }
        self.text.truncate(retain);
        self.text.push_str(append);
        self.stable_bytes = self.text.len();
        self.text.push_str(provisional);
        self.revision = revision;
        Ok(())
    }

    /// A detached draft keeps edits independent of late recognizer output.
    pub fn draft(&self) -> Draft {
        Draft {
            session: self.session,
            revision: self.revision,
            text: self.text.clone(),
        }
    }
}

pub struct Draft {
    session: SessionId,
    revision: u64,
    pub text: String,
}

impl Draft {
    /// Freeze the accepted wording and its recognition provenance for the host.
    pub fn submit(self) -> Submission {
        Submission(self)
    }
}

pub struct Submission(Draft);

impl Submission {
    pub fn session(&self) -> SessionId {
        self.0.session
    }
    pub fn source_revision(&self) -> u64 {
        self.0.revision
    }
    pub fn text(&self) -> &str {
        &self.0.text
    }
}
