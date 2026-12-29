use crate::dictionary::identifier;
use std::ops::Range;

/// Byte offsets into a preview's before and replacement strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

// A technical identifier and a following version number form one edit unit.
// Han, punctuation and spaces remain independent anchors between clauses.
fn tokens(mut text: &str) -> Vec<&str> {
    let mut result = Vec::new();
    while let Some(ch) = text.chars().next() {
        let mut len = ch.len_utf8();
        if identifier(ch) {
            let tail = text.trim_start_matches(identifier);
            len = text.len() - tail.len();
            if ch.is_alphabetic()
                && let Some(version) = tail.strip_prefix(' ')
                && version.starts_with(|c: char| c.is_ascii_digit())
            {
                len = text.len() - version.trim_start_matches(identifier).len();
            }
        }
        result.push(&text[..len]);
        text = &text[len..];
    }
    result
}

pub(crate) fn changes(before: &str, after: &str) -> Vec<Change> {
    if before == after {
        return Vec::new();
    }
    let old = tokens(before);
    let new = tokens(after);
    let mut start = 0;
    let mut prefix = 0;
    while prefix < old.len().min(new.len()) && old[prefix] == new[prefix] {
        start += old[prefix].len();
        prefix += 1;
    }
    let (mut old, mut new) = (&old[prefix..], &new[prefix..]);
    let mut suffix = 0;
    while let (Some((left, a)), Some((right, b))) = (old.split_last(), new.split_last()) {
        if left != right {
            break;
        }
        suffix += left.len();
        old = a;
        new = b;
    }

    // At most 1 MiB of LCS scores, even on wasm32. Coarsen an oversized
    // change into a single replacement so overlaps still require review.
    let stride = new.len() + 1;
    if old.is_empty() || new.is_empty() || old.len() + 1 > 262_144 / stride {
        return vec![Change {
            old: start..before.len() - suffix,
            new: start..after.len() - suffix,
        }];
    }
    let mut scores = vec![0u32; (old.len() + 1) * stride];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let k = i * stride + j;
            scores[k] = if old[i] == new[j] {
                1 + scores[k + stride + 1]
            } else {
                scores[k + 1].max(scores[k + stride])
            };
        }
    }

    let mut result = Vec::new();
    let (mut i, mut j) = (0, 0);
    let (mut left, mut right) = (start, start);
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            left += old[i].len();
            right += new[j].len();
            i += 1;
            j += 1;
            continue;
        }
        let (from, to) = (left, right);
        while (i < old.len() || j < new.len()) && old.get(i) != new.get(j) {
            let k = i * stride + j;
            if j == new.len() || (i < old.len() && scores[k + stride] >= scores[k + 1]) {
                left += old[i].len();
                i += 1;
            } else {
                right += new[j].len();
                j += 1;
            }
        }
        result.push(Change {
            old: from..left,
            new: to..right,
        });
    }
    result
}
