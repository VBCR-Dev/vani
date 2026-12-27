//! Port of `macos/Sources/VaniApplyKit/Classifier.swift`.
//!
//! A port of extension/src/classify.ts and normalizeLabel from normalize.ts.
//! Both are held to extension/test/vectors/classify.json. The matching keeps
//! JavaScript's semantics on purpose: JS `\b` (without the u flag) is an ASCII
//! word boundary; a Unicode `\b` would treat "ssné" differently from the extension.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::bank::{FieldKind, MAX_KEY_CHARS, Sensitivity};

// Concept.swift extends Swift's `Classifier`, so its members are reachable here too.
pub use crate::concept::concept_key;
#[allow(unused_imports)]
pub(crate) use crate::concept::{autocomplete_key, intent_of, tokens};

/// Regex alternatives, matched as whole ASCII words of the normalized label.
const SECRET_WORDS: [&str; 38] = [
    "ssn",
    "social security",
    "social insurance",
    "national insurance",
    "passport",
    "tax id",
    "tin",
    "itin",
    "ein",
    "drivers? licen[cs]e",
    "driving licen[cs]e",
    "bank",
    "routing",
    "iban",
    "swift",
    "account number",
    "credit card",
    "debit card",
    "card number",
    "cvv",
    "cvc",
    "expiry",
    "expiration",
    "date of birth",
    "birth date",
    "birthdate",
    "birthday",
    "birth day",
    "dob",
    "password",
    "passcode",
    "pin",
    "captcha",
    "security question",
    "mother s maiden",
    "maiden name",
    "one time code",
    "verification code",
];

/// Regex alternatives, matched as whole ASCII words of the normalized label.
const SELF_ID_WORDS: [&str; 23] = [
    "gender",
    "sex",
    "race",
    "racial",
    "ethnicity",
    "ethnic",
    "hispanic",
    "latino",
    "latina",
    "latinx",
    "veterans?",
    "vets?",
    "military status",
    "disability",
    "disabled",
    "sexual orientation",
    "transgender",
    "pronouns?",
    "lgbtq",
    "self identify",
    "self identification",
    "eeo",
    "voluntary",
];

/// Alternatives an autocomplete value holds at the start of an ASCII word.
const SECRET_AUTOCOMPLETE: [&str; 5] = [
    "cc-",
    "current-password",
    "new-password",
    "one-time-code",
    "bday",
];

/// Replaced by a space first, ASCII case aside.
const REQUIRED_MARKS: &str = r"\(\s*(required|optional)\s*\)|\*|†";
/// Dropped.
const APOSTROPHES: &str = "[’']";
/// Replaced by a space.
const NON_WORD: &str = r"[^\p{L}\p{N}]+";
/// Replaced by a space in a field's name attribute.
const NAME_SEPARATORS: &str = r"[_\-\[\]]+";

/// Lowercase, drop required/optional markers and punctuation, collapse spaces, cap at 200 UTF-16 units.
pub fn normalize_label(s: &str) -> String {
    static RES: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        [
            pattern(&format!("(?i){REQUIRED_MARKS}")),
            pattern(APOSTROPHES),
            pattern(NON_WORD),
        ]
    });
    let [marks, apostrophes, non_word] = &*RES;
    let t: String = s.nfkc().collect();
    let t = marks.replace_all(&t, " ").to_lowercase();
    let t = apostrophes.replace_all(&t, "");
    // Each run between words becomes one space, so there are none left to collapse.
    let t = non_word.replace_all(&t, " ");
    prefix_utf16(t.trim(), MAX_KEY_CHARS)
}

pub fn classify(kind: FieldKind, label: &str, name: &str, autocomplete: &str) -> Sensitivity {
    static RES: LazyLock<[Regex; 4]> = LazyLock::new(|| {
        [
            js(&format!(r"\b({})", SECRET_AUTOCOMPLETE.join("|"))),
            pattern(NAME_SEPARATORS),
            js(&format!(r"\b({})\b", SECRET_WORDS.join("|"))),
            js(&format!(r"\b({})\b", SELF_ID_WORDS.join("|"))),
        ]
    });
    let [secret_autocomplete, separators, secret, self_id] = &*RES;
    if kind == FieldKind::Password || secret_autocomplete.is_match(autocomplete) {
        return Sensitivity::Secret;
    }
    let text = normalize_label(&format!("{label} {}", separators.replace_all(name, " ")));
    if secret.is_match(&text) {
        Sensitivity::Secret
    } else if self_id.is_match(&text) {
        Sensitivity::SelfID
    } else {
        Sensitivity::Standard
    }
}

fn pattern(p: &str) -> Regex {
    Regex::new(p).expect("a built-in pattern")
}

/// A pattern as JavaScript reads it without the u flag, where `\b`, `\w` and `\d` are ASCII.
pub(crate) fn js(p: &str) -> Regex {
    pattern(
        &p.replace(r"\b", r"(?-u:\b)")
            .replace(r"\w", "[A-Za-z0-9_]")
            .replace(r"\d", "[0-9]"),
    )
}

/// JavaScript's `s.slice(0, n)`: the first n UTF-16 code units.
pub(crate) fn prefix_utf16(s: &str, n: usize) -> String {
    let u: Vec<u16> = s.encode_utf16().collect();
    if u.len() <= n {
        s.to_owned()
    } else {
        String::from_utf16_lossy(&u[..n])
    }
}

#[cfg(test)]
mod tests;
