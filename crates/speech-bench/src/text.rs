use crate::Result;
use crate::metrics::Case;
use std::collections::BTreeSet;

// Keep technical punctuation and case-fold only ASCII. Han units do not depend on
// the recognizer's word segmentation or on a language-specific dictionary.
fn tokens(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    for c in text.chars() {
        let han = matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af);
        if han || c.is_whitespace() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            if han {
                words.push(c.to_string());
            }
        } else {
            word.push(c.to_ascii_lowercase());
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

pub fn characters(text: &str) -> Result<Vec<char>> {
    let chars: Vec<_> = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if chars.len() > 4096 {
        return Err("text exceeds 4096 normalized scalars".into());
    }
    Ok(chars)
}

pub fn distance<T: Eq>(a: &[T], b: &[T]) -> u32 {
    let mut row: Vec<_> = (0..=b.len() as u32).collect();
    for (i, left) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i as u32 + 1;
        for (j, right) in b.iter().enumerate() {
            let replace = diagonal + u32::from(left != right);
            diagonal = row[j + 1];
            row[j + 1] = replace.min(1 + row[j].min(diagonal));
        }
    }
    row[b.len()]
}

pub fn recognition(
    out: &mut Case,
    reference: &str,
    hypothesis: &str,
    hotwords: &[String],
) -> Result<()> {
    let expected = characters(reference)?;
    let actual = characters(hypothesis)?;
    out.rate("cer", distance(&expected, &actual), expected.len() as u32);
    let expected = tokens(reference);
    let actual = tokens(hypothesis);
    out.rate("wer", distance(&expected, &actual), expected.len() as u32);

    let mut terms = BTreeSet::new();
    let (mut hits, mut misses, mut false_alarms, mut correct_negatives) = (0, 0, 0, 0);
    for term in hotwords {
        let phrase = tokens(term);
        if phrase.is_empty() || !terms.insert(phrase.clone()) {
            return Err("empty or duplicate normalized hotword".into());
        }
        let present = |words: &[String]| words.windows(phrase.len()).any(|w| w == phrase);
        match (present(&expected), present(&actual)) {
            (true, true) => hits += 1,
            (true, false) => misses += 1,
            (false, true) => false_alarms += 1,
            (false, false) => correct_negatives += 1,
        }
    }
    out.rate("hotword_precision", hits, hits + false_alarms);
    out.rate("hotword_recall", hits, hits + misses);
    out.rate(
        "hotword_specificity",
        correct_negatives,
        correct_negatives + false_alarms,
    );
    out.rate(
        "hotword_false_insertion_rate",
        false_alarms,
        correct_negatives + false_alarms,
    );
    Ok(())
}
