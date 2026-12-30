//! Port of `macos/Sources/VaniApplyKit/Editing.swift`.
//!
//! Edits the control app makes to the bank. Same rules as capture in the
//! extension (bank.ts mergeCapture): secrets are refused, keys are normalized
//! labels, long free text is filled only as a draft.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use time::OffsetDateTime;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::bank::{
    Answer, Bank, FieldKind, MAX_ANSWERS, MAX_OPTIONS, MAX_VALUE_CHARS, REVIEW_CHARS, Sensitivity,
    iso_now,
};
use crate::classifier;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    EmptyQuestion,
    EmptyAnswer,
    Secret,
    TooLong,
    Duplicate(String),
    Full,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyQuestion => f.write_str("Enter the question as the form asks it."),
            Self::EmptyAnswer => f.write_str("Enter an answer."),
            Self::Secret => f.write_str(
                "This looks like a password, government ID, card, bank or date-of-birth question. Vani Apply never stores those.",
            ),
            Self::TooLong => {
                write!(f, "An answer is limited to {MAX_VALUE_CHARS} characters and {MAX_OPTIONS} choices.")
            }
            Self::Duplicate(key) => write!(f, "An answer for “{key}” already exists; edit it instead."),
            Self::Full => write!(f, "The bank already holds {MAX_ANSWERS} answers."),
        }
    }
}

impl std::error::Error for EditError {}

/// Kinds a person can pick when adding an answer by hand.
pub const MANUAL_KINDS: [FieldKind; 10] = [
    FieldKind::Text,
    FieldKind::Textarea,
    FieldKind::Email,
    FieldKind::Tel,
    FieldKind::Url,
    FieldKind::Number,
    FieldKind::Date,
    FieldKind::Select,
    FieldKind::Radio,
    FieldKind::Checkbox,
];

fn is_newline(c: char) -> bool {
    matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Without the spaces and tabs around it; a line break is kept.
pub(crate) fn trim_spaces(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() && !is_newline(c))
}

/// Choice answers are one option per line; text answers are the whole text.
pub fn values(text: &str, kind: FieldKind) -> Vec<String> {
    if kind.is_choice() {
        return text
            .split(is_newline)
            .map(trim_spaces)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let t = text.trim();
    if t.is_empty() {
        Vec::new()
    } else {
        vec![t.to_owned()]
    }
}

pub fn text(answer: &Answer) -> String {
    answer.value.join("\n")
}

pub(crate) fn checked(value: Vec<String>) -> Result<Vec<String>, EditError> {
    if value.is_empty() {
        return Err(EditError::EmptyAnswer);
    }
    if value.len() > MAX_OPTIONS
        || value
            .iter()
            .any(|v| v.encode_utf16().count() > MAX_VALUE_CHARS)
    {
        return Err(EditError::TooLong);
    }
    Ok(value)
}

pub(crate) fn review(kind: FieldKind, value: &[String]) -> bool {
    !kind.is_choice() && value.join(" ").encode_utf16().count() > REVIEW_CHARS
}

/// A row's key, then its other wordings.
pub(crate) fn wordings(a: &Answer) -> impl Iterator<Item = &str> {
    std::iter::once(&a.key).chain(&a.labels).map(String::as_str)
}

/// The most used, then the newest, then the smaller key.
fn preferred<'a>(best: &'a Answer, a: &'a Answer) -> &'a Answer {
    if (a.uses, &a.updated_at, &best.key) <= (best.uses, &best.updated_at, &a.key) {
        best
    } else {
        a
    }
}

/// The answer that already holds this question, under its own key or a sibling
/// wording's ("LinkedIn" for "LinkedIn profile URL"). Mirrors bank.ts ownerIndex:
/// the concept key must be non-empty, the kinds both choice or both text, the
/// sensitivity equal; among several the most used, then the newest, then the key.
///
/// A question marked as entry n >= 2 of a repeated section ("Degree (vani section 2)") is also held by the answer saved
/// as entry n under another wording of the question entry 1's owner holds ("degree type vani section 2" when "Degree"
/// is held by "degree type"). Mirrors bank.ts ownerIndex's entryOwner; never entry 1's own answer.
pub fn owner<'a>(question: &str, kind: FieldKind, bank: &'a Bank) -> Option<&'a Answer> {
    let key = classifier::normalize_label(question);
    if let Some(direct) = bank.answers.get(&key) {
        return Some(direct);
    }
    let sensitivity = classifier::classify(kind, question, "", "");
    let comparable =
        |a: &Answer| a.sensitivity == sensitivity && a.kind.is_choice() == kind.is_choice();
    if let Some((base, n)) = entry_mark(&key)
        && n >= 2
        && let Some(first) = owner(&base, kind, bank)
    {
        let at = wordings(first)
            .filter(|w| entry_mark(&classifier::normalize_label(w)).is_none())
            .filter_map(|w| {
                bank.answers
                    .get(&classifier::normalize_label(&section_label(w, n)))
            })
            .filter(|a| a.key != first.key && comparable(a))
            .reduce(preferred);
        if at.is_some() {
            return at;
        }
    }
    let want = classifier::concept_key(question, "");
    if want.is_empty() {
        return None;
    }
    bank.answers
        .values()
        .filter(|a| comparable(a) && wordings(a).any(|w| classifier::concept_key(w, "") == want))
        .reduce(preferred)
}

/// The question and the entry number a normalized label ends in ("degree vani section 2"), or None: extension/src/sections.ts MARK.
pub(crate) fn entry_mark(normalized: &str) -> Option<(String, i64)> {
    static MARK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("(?:^| )vani section ([0-9]{1,2})$").expect("the pattern is fixed")
    });
    let found = MARK.captures(normalized)?;
    let n = found[1].parse().ok()?;
    Some((normalized[..found.get(0)?.start()].to_owned(), n))
}

/// "Job title" as entry n of its section reads "Job title (vani section n)": extension/src/sections.ts sectionLabel, which
/// shortens the question, never the marker, when the label is cut at normalize_label's limit.
pub(crate) fn section_label(label: &str, n: i64) -> String {
    if n < 2 {
        return label.to_owned();
    }
    let mut base = label;
    loop {
        let out = format!("{base} (vani section {n})");
        if base.is_empty() || entry_mark(&classifier::normalize_label(&out)).is_some() {
            return out;
        }
        let cut = base
            .grapheme_indices(true)
            .rev()
            .nth(19)
            .map_or(0, |(i, _)| i);
        base = base[..cut].trim_end();
    }
}

/// A new answer typed into the app.
pub fn new_answer(
    question: &str,
    kind: FieldKind,
    text: &str,
    bank: &Bank,
    now: OffsetDateTime,
) -> Result<Answer, EditError> {
    let key = classifier::normalize_label(question);
    if key.encode_utf16().count() < 2 {
        return Err(EditError::EmptyQuestion);
    }
    let sensitivity = classifier::classify(kind, question, "", "");
    if sensitivity == Sensitivity::Secret {
        return Err(EditError::Secret);
    }
    if let Some(existing) = owner(question, kind, bank) {
        return Err(EditError::Duplicate(existing.key.clone()));
    }
    if bank.answers.len() >= MAX_ANSWERS {
        return Err(EditError::Full);
    }
    let value = checked(values(text, kind))?;
    Ok(Answer {
        labels: vec![key.clone()],
        key,
        kind,
        review: review(kind, &value),
        value,
        sensitivity,
        signatures: Vec::new(),
        uses: 0,
        fills: 0,
        updated_at: iso_now(now),
        posting_key: None,
    })
}

/// An existing answer with a new value. The draft flag follows the length, as on capture.
pub fn edited(answer: &Answer, text: &str, now: OffsetDateTime) -> Result<Answer, EditError> {
    let value = checked(values(text, answer.kind))?;
    Ok(Answer {
        review: review(answer.kind, &value),
        value,
        updated_at: iso_now(now),
        ..answer.clone()
    })
}

/// A hostname typed into the disabled-sites list, or None when it is not one.
pub fn hostname(input: &str) -> Option<String> {
    let mut s = input.trim().to_lowercase();
    // Only an address written with "//" has a host; the parser would also find one in "https:x.com".
    if s.contains("://")
        && let Some(host) = url::Url::parse(&s)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
    {
        s = host;
    }
    let allowed = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-');
    let good = s.len() <= 253
        && s.contains('.')
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.bytes().all(allowed);
    good.then_some(s)
}

/// Save a model draft as the answer to `question`: a new answer, or the
/// existing one's value replaced. Always marked for review, so the extension
/// fills it yellow and never as a confident answer.
pub fn saving_draft(
    question: &str,
    text: &str,
    bank: &Bank,
    now: OffsetDateTime,
) -> Result<Answer, EditError> {
    let mut a = match owner(question, FieldKind::Textarea, bank) {
        Some(existing) => edited(existing, text, now)?,
        None => new_answer(question, FieldKind::Textarea, text, bank, now)?,
    };
    a.review = true;
    Ok(a)
}

/// The bank as an export file, in the extension's export format.
pub fn export_data(bank: &Bank) -> anyhow::Result<Vec<u8>> {
    let mut value = serde_json::to_value(bank)?;
    value.sort_all_objects();
    Ok(serde_json::to_vec_pretty(&value)?)
}

#[cfg(test)]
mod tests;
