use crate::{Error, MAX_TEXT_BYTES};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_DICTIONARY_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 256;
const MAX_TERMS: usize = 16;
const MAX_FIELD_BYTES: usize = 128;

/// A missing project means global scope. Matching is exact and case sensitive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub preferred: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asr_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pronunciation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Dictionary {
    entries: Vec<Entry>,
}

impl Dictionary {
    pub fn new(entries: Vec<Entry>) -> Result<Self, Error> {
        if entries.len() > MAX_ENTRIES {
            return Err(Error::DictionaryLimit);
        }
        let mut spellings = BTreeSet::new();
        for entry in &entries {
            if entry.aliases.len() > MAX_TERMS || entry.asr_hints.len() > MAX_TERMS {
                return Err(Error::DictionaryLimit);
            }
            for term in std::iter::once(&entry.preferred).chain(&entry.aliases) {
                validate_field(term)?;
                if !spellings.insert((&entry.project, term)) {
                    return Err(Error::DuplicateSpelling);
                }
            }
            for field in entry
                .asr_hints
                .iter()
                .chain(&entry.pronunciation)
                .chain(&entry.category)
                .chain(&entry.project)
            {
                validate_field(field)?;
            }
        }
        let dictionary = Self { entries };
        if dictionary.to_json()?.len() > MAX_DICTIONARY_BYTES {
            return Err(Error::DictionaryLimit);
        }
        Ok(dictionary)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn from_json(json: &str) -> Result<Self, Error> {
        // Only validated dictionaries can be used, including after a round trip.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct File {
            entries: Vec<Entry>,
        }
        if json.len() > MAX_DICTIONARY_BYTES {
            return Err(Error::DictionaryLimit);
        }
        let file: File = serde_json::from_str(json).map_err(|_| Error::InvalidDictionary)?;
        Self::new(file.entries)
    }

    pub fn to_json(&self) -> Result<String, Error> {
        serde_json::to_string(self).map_err(|_| Error::InvalidDictionary)
    }

    fn applicable(&self, project: Option<&str>) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(move |e| e.project.is_none() || e.project.as_deref() == project)
    }

    /// Only explicit hints are eligible. Preserve host order and omit duplicates.
    pub fn asr_hints(&self, project: Option<&str>) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.applicable(project)
            .flat_map(|e| &e.asr_hints)
            .filter(|hint| seen.insert(hint.as_str()))
            .cloned()
            .collect()
    }

    /// Local rules for display. Callers can retain the input on expansion failure.
    pub fn clean(&self, text: &str, project: Option<&str>) -> Result<String, Error> {
        Rules::new(self, project, Purpose::Display).apply(text)
    }

    /// Render preferred spellings using the TTS field only, in a separate string.
    pub fn spoken_input(&self, text: &str, project: Option<&str>) -> Result<String, Error> {
        Rules::new(self, project, Purpose::Speech).apply(text)
    }
}

pub(crate) fn validate_field(text: &str) -> Result<(), Error> {
    if text.len() > MAX_FIELD_BYTES {
        return Err(Error::DictionaryLimit);
    }
    if text.is_empty()
        || text.trim() != text
        || text.chars().any(char::is_control)
        || text.contains('`')
    {
        return Err(Error::InvalidDictionary);
    }
    Ok(())
}

#[derive(PartialEq)]
pub(crate) enum Purpose {
    Display,
    Speech,
}

/// Compile once per session. A project spelling wins a tie with a global one.
pub(crate) struct Rules<'a> {
    purpose: Purpose,
    terms: BTreeMap<char, Vec<(&'a str, &'a str)>>,
}

impl<'a> Rules<'a> {
    pub(crate) fn new(dictionary: &'a Dictionary, project: Option<&str>, purpose: Purpose) -> Self {
        let mut rules = Self {
            purpose,
            terms: BTreeMap::new(),
        };
        let mut entries = dictionary.applicable(project).collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.project.is_none());
        for entry in entries {
            match rules.purpose {
                Purpose::Display => {
                    for term in std::iter::once(&entry.preferred).chain(&entry.aliases) {
                        rules.add(term, &entry.preferred);
                    }
                }
                Purpose::Speech => {
                    let spoken = entry.pronunciation.as_deref().unwrap_or(&entry.preferred);
                    rules.add(&entry.preferred, spoken);
                }
            }
        }
        for terms in rules.terms.values_mut() {
            terms.sort_by_key(|(term, _)| std::cmp::Reverse(term.len()));
        }
        rules
    }

    fn add(&mut self, term: &'a str, replacement: &'a str) {
        let first = term.chars().next().expect("validated nonempty term");
        self.terms
            .entry(first)
            .or_default()
            .push((term, replacement));
    }

    pub(crate) fn apply(&self, text: &str) -> Result<String, Error> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(Error::TextLimit);
        }
        let display = self.purpose == Purpose::Display;
        let text = if display { strip_filler(text) } else { text };
        let mut output = String::with_capacity(text.len());
        let mut pos = 0;
        let mut code_delimiter = 0;
        while pos < text.len() {
            let rest = &text[pos..];
            let ch = rest.chars().next().unwrap();
            if ch == '`' {
                let ticks = rest.len() - rest.trim_start_matches('`').len();
                if code_delimiter == 0 {
                    code_delimiter = ticks;
                } else if code_delimiter == ticks {
                    code_delimiter = 0;
                }
                output.push_str(&rest[..ticks]);
                pos += ticks;
            } else if code_delimiter == 0
                && let Some(terms) = self.terms.get(&ch)
                && let Some((term, replacement)) = terms.iter().find(|(term, _)| {
                    rest.starts_with(term) && boundaries(&text[..pos], &rest[term.len()..])
                })
            {
                output.push_str(replacement);
                pos += term.len();
            } else {
                if display
                    && code_delimiter == 0
                    && (matches!(ch, '，' | '。' | '！' | '？' | ',')
                        || matches!(ch, '!' | '?')
                            && (rest.len() == 1 || rest[1..].starts_with(char::is_whitespace)))
                {
                    while output.ends_with(' ') {
                        output.pop();
                    }
                }
                output.push(ch);
                pos += ch.len_utf8();
            }
            if output.len() > MAX_TEXT_BYTES {
                return Err(Error::TextLimit);
            }
        }
        Ok(output)
    }
}

fn strip_filler(text: &str) -> &str {
    for marker in ["嗯，", "呃，", "um, ", "Um, ", "uh, ", "Uh, "] {
        if let Some(rest) = text.strip_prefix(marker) {
            let rest = rest.trim_start_matches(' ');
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    text
}

// Han characters can directly adjoin a Latin term. Keep technical identifiers,
// qualified names, paths, common URL/email forms and calls intact.
pub(crate) fn identifier(ch: char) -> bool {
    let han =
        matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{323af}');
    ch == '_' || ch.is_alphanumeric() && !han
}

fn boundaries(before: &str, after: &str) -> bool {
    let connected = |ch| identifier(ch) || matches!(ch, '-' | '/' | '\\' | '@' | '#');
    !before.ends_with(connected)
        && !after.starts_with(connected)
        && !before.ends_with(['.', ':', '!'])
        && !after.starts_with(['(', '['])
        && !after.starts_with("::")
        && !after
            .strip_prefix('.')
            .is_some_and(|tail| tail.starts_with(identifier))
}
