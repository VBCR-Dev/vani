//! Port of `macos/Sources/VaniApplyKit/BankValidator.swift`.
//!
//! A port of parseBank (extension/src/bank.ts), applied to every bank that
//! reaches the store, whichever browser or the app sent it. Anything malformed
//! is refused whole; a secret-classified answer is dropped and counted, so a
//! hand-edited bank cannot smuggle in what capture refuses.

use std::fmt;

use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::bank::{
    Answer, Bank, FieldKind, MAX_ANSWERS, MAX_BANK_BYTES, MAX_DISABLED_HOSTS, MAX_KEY_CHARS,
    MAX_LABELS, MAX_OPTIONS, MAX_SIGNATURES, MAX_VALUE_CHARS, Sensitivity,
};
use crate::classifier::{classify, prefix_utf16};
use crate::wire::{whole_numbers, without_byte_order_mark};

/// A bank refused as a whole: nothing is half-written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankError {
    pub description: String,
    /// The `code` of vani's `{"error", "code"}` reply when the failure came from one (`stale`,
    /// `busy`, ...); None for every other failure. Callers that must tell a refusal apart match
    /// this, never `description`, which can echo the owner's own text.
    pub code: Option<String>,
}

impl BankError {
    pub fn new(description: impl Into<String>, code: Option<String>) -> Self {
        Self {
            description: description.into(),
            code,
        }
    }
}

impl fmt::Display for BankError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.description)
    }
}

impl std::error::Error for BankError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankValidatorResult {
    pub bank: Bank,
    pub dropped_secret: usize,
}

/// Validate a bank given as a JSON value, as a browser delivers it.
pub fn validate(raw: &Value) -> Result<BankValidatorResult, BankError> {
    let refuse = |why: String| BankError::new(why, None);
    let r = raw
        .as_object()
        .ok_or_else(|| refuse("bank is not an object".into()))?;
    let version = r.get("version");
    if version.filter(|v| v.is_number()).and_then(Value::as_f64) != Some(1.0) {
        let shown = match version {
            None => "undefined".to_owned(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
        };
        return Err(refuse(format!("bank version {shown}, want 1")));
    }
    let answers = r
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(|| refuse("bank.answers is not an object".into()))?;
    if answers.len() > MAX_ANSWERS {
        return Err(refuse(format!(
            "bank has {} answers, max {MAX_ANSWERS}",
            answers.len()
        )));
    }

    let mut bank = Bank::empty();
    if let Some(s) = r.get("settings").and_then(Value::as_object) {
        bank.settings.capture_self_id = is_true(s.get("captureSelfId"));
        if let Some(hosts) = string_array(s.get("disabledHosts"), MAX_DISABLED_HOSTS) {
            bank.settings.disabled_hosts = hosts;
        }
    }

    let mut dropped_secret = 0;
    // Sorted so a refusal names the same answer every time.
    let mut keys: Vec<&String> = answers.keys().collect();
    keys.sort();
    for key in keys {
        let a = answers[key]
            .as_object()
            .filter(|a| a.get("key").and_then(Value::as_str) == Some(key))
            .filter(|_| (2..=MAX_KEY_CHARS).contains(&key.encode_utf16().count()))
            .ok_or_else(|| {
                let quoted = format!("{key:?}");
                refuse(format!(
                    "answer {} is malformed",
                    prefix_characters(&quoted, 60)
                ))
            })?;
        let kind = a
            .get("kind")
            .and_then(Value::as_str)
            .and_then(FieldKind::from_raw_value)
            .ok_or_else(|| refuse(format!("answer {key}: unknown kind")))?;
        let (Some(value), Some(labels), Some(signatures)) = (
            string_array(a.get("value"), MAX_OPTIONS),
            string_array(a.get("labels"), MAX_LABELS),
            string_array(a.get("signatures"), MAX_SIGNATURES),
        ) else {
            return Err(refuse(format!(
                "answer {key}: value, labels or signatures malformed"
            )));
        };
        let mut label = key.clone();
        for l in &labels {
            label.push(' ');
            label.push_str(l);
        }
        let sensitivity = classify(kind, &label, "", "");
        if sensitivity == Sensitivity::Secret {
            dropped_secret += 1;
            continue;
        }
        let answer = Answer {
            key: key.clone(),
            labels,
            kind,
            value,
            sensitivity,
            signatures,
            uses: count(a.get("uses")),
            fills: count(a.get("fills")),
            updated_at: a.get("updatedAt").and_then(Value::as_str).map_or_else(
                || "1970-01-01T00:00:00.000Z".to_owned(),
                |t| prefix_utf16(t, 40),
            ),
            review: is_true(a.get("review")),
            posting_key: a
                .get("postingKey")
                .and_then(Value::as_str)
                .map(|k| prefix_characters(k, 2048).to_owned())
                .filter(|k| !k.is_empty()),
        };
        bank.answers.insert(key.clone(), answer);
    }

    let size = bank
        .encoded()
        .map_err(|e| refuse(format!("bank could not be encoded: {e}")))?
        .len();
    if size > MAX_BANK_BYTES {
        return Err(refuse(format!(
            "answer bank is {size} bytes, over the {MAX_BANK_BYTES}-byte limit; delete some answers"
        )));
    }
    Ok(BankValidatorResult {
        bank,
        dropped_secret,
    })
}

/// The first `n` characters of `s`, as Swift counts them.
pub(crate) fn prefix_characters(s: &str, n: usize) -> &str {
    s.grapheme_indices(true)
        .nth(n)
        .map_or(s, |(end, _)| &s[..end])
}

/// Validate a bank given as JSON text (an import file).
pub fn validate_json(json: &[u8]) -> Result<BankValidatorResult, BankError> {
    if json.len() > MAX_BANK_BYTES {
        return Err(BankError::new(
            format!("bank file is larger than {MAX_BANK_BYTES} bytes"),
            None,
        ));
    }
    let raw: Value =
        serde_json::from_slice(without_byte_order_mark(json))
            .map_err(|_| BankError::new("bank is not valid JSON", None))?;
    validate(&raw)
}

/// Validate a bank built here (an edit made in the app) by the same rules.
pub fn validate_bank(bank: &Bank) -> Result<BankValidatorResult, BankError> {
    let raw = bank
        .json_object()
        .map_err(|e| BankError::new(format!("bank could not be encoded: {e}"), None))?;
    validate(&raw)
}

pub(crate) fn is_bool(x: Option<&Value>) -> bool {
    matches!(x, Some(Value::Bool(_)))
}

pub(crate) fn is_number(x: Option<&Value>) -> bool {
    matches!(x, Some(Value::Number(_)))
}

/// The one parser for an integer read from an untrusted message: a number that is integral, finite
/// and within i64 range (1.0 is 1). 1.9 is None, never 1; 1e300 and 2^64-1 are None.
pub(crate) fn strict_int(x: Option<&Value>) -> Option<i64> {
    whole_numbers(x?).as_i64()
}

pub(crate) fn is_true(x: Option<&Value>) -> bool {
    matches!(x, Some(Value::Bool(true)))
}

/// `x` as at most `cap` strings, each within `bank::MAX_VALUE_CHARS` UTF-16 units; None for anything else.
pub(crate) fn string_array(x: Option<&Value>, cap: usize) -> Option<Vec<String>> {
    x?.as_array()
        .filter(|a| a.len() <= cap)?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|s| s.encode_utf16().count() <= MAX_VALUE_CHARS)
                .map(str::to_owned)
        })
        .collect()
}

/// Non-negative integers through `i32::MAX`. Anything else is 0, including `i32::MAX + 1`
/// and an integer past `Number.MAX_SAFE_INTEGER`. Not clamped: a larger counter is not stored as `i32::MAX`.
pub(crate) fn count(x: Option<&Value>) -> i64 {
    strict_int(x)
        .filter(|n| (0..=i64::from(i32::MAX)).contains(n))
        .unwrap_or(0)
}

/// A non-negative integer JSON number that does not fit in an i32. `count` turns it into 0.
/// Negatives, fractions and bools are false: those already become 0, which does fit.
pub(crate) fn exceeds_mirror_counter(x: Option<&Value>) -> bool {
    match strict_int(x) {
        Some(n) => n > i64::from(i32::MAX),
        None => x
            .filter(|v| v.is_number())
            .and_then(Value::as_f64)
            .is_some_and(|d| d.is_finite() && d > f64::from(i32::MAX) && d.fract() == 0.0),
    }
}

#[cfg(test)]
mod tests;
