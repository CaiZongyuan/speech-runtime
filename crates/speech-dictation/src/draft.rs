use crate::{Change, Error, MAX_TEXT_BYTES, dictionary::identifier};
use std::ops::Range;

pub const MAX_PROTECTED_SPANS: usize = 256;

/// Sorted pairs of ranges. Between pairs, the source and draft are identical.
/// A deletion protects an empty draft range. A user insertion can likewise have
/// an empty source range. These anchors survive later edits and recognition.
#[derive(Clone)]
pub(crate) struct Span {
    pub source: Range<usize>,
    pub draft: Range<usize>,
    pub conflict: bool,
}

#[derive(Default, Clone)]
pub(crate) struct Draft {
    pub text: String,
    pub spans: Vec<Span>,
}

#[derive(Clone, Copy)]
enum Side {
    Source,
    Draft,
}

impl Span {
    fn ranges(&self, side: Side) -> (&Range<usize>, &Range<usize>) {
        match side {
            Side::Source => (&self.source, &self.draft),
            Side::Draft => (&self.draft, &self.source),
        }
    }
}

// Touching spans are independent, except two insertions at the same position.
fn before(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.end <= right.start && left != right
}

fn shift(range: &mut Range<usize>, removed: usize, added: usize) {
    range.start = range.start - removed + added;
    range.end = range.end - removed + added;
}

impl Draft {
    /// Find all affected protections and map the union to both coordinate spaces.
    /// An edit inside an existing protection owns that protection as a unit.
    fn cover(&self, side: Side, range: Range<usize>) -> (Range<usize>, Span) {
        let first = self
            .spans
            .partition_point(|span| before(span.ranges(side).0, &range));
        let last = first
            + self.spans[first..].partition_point(|span| !before(&range, span.ranges(side).0));
        let (same, other) = if first == last {
            let start = if first == 0 {
                range.start
            } else {
                let (same, other) = self.spans[first - 1].ranges(side);
                other.end + (range.start - same.end)
            };
            let end = start + range.len();
            (range, start..end)
        } else {
            let (left, left_other) = self.spans[first].ranges(side);
            let (right, right_other) = self.spans[last - 1].ranges(side);
            let prefix = left.start.saturating_sub(range.start);
            let suffix = range.end.saturating_sub(right.end);
            (
                left.start - prefix..right.end + suffix,
                left_other.start - prefix..right_other.end + suffix,
            )
        };
        let (source, draft) = match side {
            Side::Source => (same, other),
            Side::Draft => (other, same),
        };
        (
            first..last,
            Span {
                source,
                draft,
                conflict: false,
            },
        )
    }

    pub fn edit(&mut self, range: Range<usize>, text: &str) -> Result<(), Error> {
        if self.text.get(range.clone()).is_none() {
            return Err(Error::InvalidRange);
        }
        if text.len() > MAX_TEXT_BYTES - (self.text.len() - range.len()) {
            return Err(Error::TextLimit);
        }
        let mut protected = range.clone();
        if range.is_empty() && !self.spans.iter().any(|span| span.draft == range) {
            // Typing a suffix (e.g. " 19" after "React") also protects its word.
            protected.start = self.text[..range.start].trim_end_matches(identifier).len();
        }
        let (affected, mut span) = self.cover(Side::Draft, protected);
        if affected.is_empty() && self.spans.len() == MAX_PROTECTED_SPANS {
            return Err(Error::SpanLimit);
        }
        span.draft.end = span.draft.end - range.len() + text.len();
        for later in &mut self.spans[affected.end..] {
            shift(&mut later.draft, range.len(), text.len());
        }
        self.spans.splice(affected, [span]);
        self.text.replace_range(range, text);
        // Consecutive deletions can share one caret. Present that location as
        // a single proposal so acceptance cannot resolve the wrong deletion.
        self.spans.dedup_by(|right, left| {
            if left.draft != right.draft {
                return false;
            }
            left.source.end = right.source.end;
            left.conflict |= right.conflict;
            true
        });
        Ok(())
    }

    pub fn protect_all(&mut self, source_len: usize, conflict: bool) {
        self.spans.clear();
        self.spans.push(Span {
            source: 0..source_len,
            draft: 0..self.text.len(),
            conflict,
        });
    }

    pub fn rebase(&mut self, changes: &[Change], source: &str) {
        if self.spans.is_empty() {
            source.clone_into(&mut self.text);
            return;
        }
        let mut next = self.clone();
        // Later changes cannot invalidate source offsets of earlier ones.
        for change in changes.iter().rev() {
            let (affected, mut span) = next.cover(Side::Source, change.old.clone());
            let removed = change.old.len();
            let added = change.new.len();
            for later in &mut next.spans[affected.end..] {
                shift(&mut later.source, removed, added);
                if affected.is_empty() {
                    shift(&mut later.draft, removed, added);
                }
            }
            if affected.is_empty() {
                next.text
                    .replace_range(span.draft, &source[change.new.clone()]);
            } else {
                span.source.end = span.source.end - removed + added;
                span.conflict = true;
                next.spans.splice(affected, [span]);
            }
        }
        if next.text.len() <= MAX_TEXT_BYTES {
            *self = next;
        } else {
            // The raw update fits but combining it with the user's edits would
            // overflow. Keep the draft intact and surface a whole-text proposal.
            self.protect_all(source.len(), true);
        }
    }
}
