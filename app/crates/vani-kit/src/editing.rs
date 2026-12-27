//! Port of `macos/Sources/VaniApplyKit/Editing.swift`.
//!
//! Edits the control app makes to the bank. Same rules as capture in the
//! extension (bank.ts mergeCapture): secrets are refused, keys are normalized
//! labels, long free text is filled only as a draft.

use std::fmt;

use time::OffsetDateTime;

use crate::bank::{Answer, Bank, FieldKind, MAX_ANSWERS, MAX_OPTIONS, MAX_VALUE_CHARS, REVIEW_CHARS};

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

/// Choice answers are one option per line; text answers are the whole text.
pub fn values(text: &str, kind: FieldKind) -> Vec<String> {
    todo!()
}

pub fn text(answer: &Answer) -> String {
    answer.value.join("\n")
}

pub(crate) fn checked(value: Vec<String>) -> Result<Vec<String>, EditError> {
    todo!()
}

pub(crate) fn review(kind: FieldKind, value: &[String]) -> bool {
    !kind.is_choice() && value.join(" ").encode_utf16().count() > REVIEW_CHARS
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
    todo!()
}

/// The question and the entry number a normalized label ends in ("degree vani section 2"), or None: extension/src/sections.ts MARK.
pub(crate) fn entry_mark(normalized: &str) -> Option<(String, i64)> {
    todo!()
}

/// "Job title" as entry n of its section reads "Job title (vani section n)": extension/src/sections.ts sectionLabel, which
/// shortens the question, never the marker, when the label is cut at normalize_label's limit.
pub(crate) fn section_label(label: &str, n: i64) -> String {
    todo!()
}

/// A new answer typed into the app.
pub fn new_answer(
    question: &str,
    kind: FieldKind,
    text: &str,
    bank: &Bank,
    now: OffsetDateTime,
) -> Result<Answer, EditError> {
    todo!()
}

/// An existing answer with a new value. The draft flag follows the length, as on capture.
pub fn edited(answer: &Answer, text: &str, now: OffsetDateTime) -> Result<Answer, EditError> {
    todo!()
}

/// A hostname typed into the disabled-sites list, or None when it is not one.
pub fn hostname(input: &str) -> Option<String> {
    todo!()
}

/// Save a model draft as the answer to `question`: a new answer, or the
/// existing one's value replaced. Always marked for review, so the extension
/// fills it yellow and never as a confident answer.
pub fn saving_draft(question: &str, text: &str, bank: &Bank, now: OffsetDateTime) -> Result<Answer, EditError> {
    todo!()
}

/// The bank as an export file, in the extension's export format.
pub fn export_data(bank: &Bank) -> anyhow::Result<Vec<u8>> {
    todo!()
}
