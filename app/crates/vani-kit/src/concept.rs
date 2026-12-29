//! Port of `macos/Sources/VaniApplyKit/Concept.swift`.
//!
//! A port of conceptKey (extension/src/bank.ts) with what it reads: intentOf
//! (intents.ts), tokens and stem (normalize.ts) and autocompleteKey. Held to
//! extension/test/vectors/concept.json, which bun test replays too. As in
//! `classifier` the patterns keep JavaScript's semantics: `\b`, `\w` and `\d`
//! are ASCII there, so they must be ASCII here.
//!
//! Swift declares these on `Classifier`; `classifier` re-exports them.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::classifier::{js, normalize_label};

// Intents (extension/src/intents.ts; only the label and the patterns matter here).

struct IntentRule {
    /// Its normalized form is the intent's key.
    label: &'static str,
    patterns: &'static [&'static str],
    /// An answer about the US: a question naming another country is no intent.
    us_only: bool,
    /// A question phrased as the opposite of the intent is no intent.
    unless: &'static [&'static str],
}

/// Countries and blocs other than the US, on normalized text (intents.ts FOREIGN).
const FOREIGN: &str = r"\b(uk|u k|united kingdom|great britain|britain|england|scotland|wales|northern ireland|ireland|eu|e u|european union|europe|eea|canada|mexico|india|germany|france|spain|italy|netherlands|holland|belgium|switzerland|austria|sweden|norway|denmark|finland|poland|portugal|australia|new zealand|singapore|japan|china|hong kong|korea|israel|brazil|argentina|uae|united arab emirates|south africa|nigeria|kenya|philippines|pakistan|bangladesh|vietnam|indonesia|malaysia|thailand|taiwan|turkey|czechia|romania|ukraine|greece|hungary)\b";

const INTENTS: [IntentRule; 18] = [
    IntentRule {
        label: "Authorized to work",
        patterns: &[
            r"\b(authori[sz]ed|eligible|permitted|legally able|entitled) to work\b",
            r"\bwork authori[sz]ation\b",
            r"\bright to work\b",
        ],
        us_only: true,
        unless: &[
            r"\b(not|unable to|cannot|cant) (be )?(legally )?(authori[sz]ed|eligible|permitted|entitled)\b",
            r"\bwithout (work )?authori[sz]ation\b",
        ],
    },
    IntentRule {
        label: "Visa sponsorship",
        patterns: &[r"\bsponsor(ship|ed|ing)?\b"],
        us_only: true,
        unless: &[
            r"\bwithout\b.*\bsponsor",
            r"\b(not|no longer|never|dont|wont|cannot|cant)\b.{0,30}\b(requir\w*|need\w*)\b.{0,30}\bsponsor",
            r"\bno (visa )?sponsorship\b",
            r"\bsponsorship\b.{0,20}\bnot (required|needed|necessary)\b",
        ],
    },
    IntentRule {
        label: "Open to relocation",
        patterns: &[
            r"\b(open|willing|able|consider|considering|happy)\b.*\breloca(te|tion|ting)\b",
        ],
        us_only: true,
        unless: &[],
    },
    IntentRule {
        label: "Open to working in person",
        patterns: &[
            r"\b(open|willing|able|comfortable|happy|commit|agree)\b.*\b(in person|onsite|on site|in office|in the office|in (one of )?(our|the|an|a) offices?|from (our|the) [a-z ]*office|hybrid)\b",
            r"\b(in person|onsite|on site|hybrid)\b.*\b(open|willing|able|comfortable)\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Where you'll work from",
        patterns: &[
            r"\baddress from which you\b",
            r"\bwhere (youll|you will|will you) (be )?(work|working|based)( from)?\b",
            r"\bwhere (are|do) you (currently )?(located|based|live|living)\b",
            r"\b(your|current) (current )?location\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Interviewed here before",
        patterns: &[
            r"\b(ever|previously|before|past)\b.*\binterviewed (at|with|for|here)\b",
            r"\binterviewed (at|with|for|here)\b.*\b(before|previously|in the past)\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Applied here before",
        patterns: &[
            r"\b(ever|previously|before|past)\b.*\bapplied (to|at|with|here)\b",
            r"\bapplied (to|at|with|here)\b.*\b(before|previously|in the past)\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Earliest start date",
        patterns: &[
            r"\b(earliest|soonest)\b.*\bstart\b",
            r"\b(when|how soon)\b.*\b(can|could|would|able to)\b.*\bstart\b",
            r"\b(desired|preferred|expected|available|availability|potential) start\b",
            r"\bavailab\w*\b.*\bto start\b",
            r"\bnotice period\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Deadlines or timeline considerations",
        patterns: &[
            r"\bdeadlines?\b",
            r"\btimeline\b",
            r"\b(other|competing|pending|outstanding) offers?\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "How did you hear about us",
        patterns: &[
            r"\bhow did you (hear|learn|find out|come across|discover)\b",
            r"\bwhere did you (hear|learn|find|see)\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Salary expectations",
        patterns: &[
            r"\b(salary|compensation|pay)\b.*\b(expectations?|requirements?|range|desired|expected)\b",
            r"\b(expected|desired|target) (salary|compensation|pay|base)\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "AI policy for applications",
        patterns: &[
            r"\bai\b.*\bpolic(y|ies)\b",
            r"\bpolic(y|ies)\b.*\bai\b",
            r"\b(use of|using) (ai|artificial intelligence)\b",
        ],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Arbitration agreement",
        patterns: &[r"\barbitrat(e|ion|or)\b"],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Gender",
        patterns: &[r"\bgender\b"],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Hispanic or Latino",
        patterns: &[r"\bhispanic\b", r"\blatin[oax]\b"],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Race",
        patterns: &[r"\brace\b", r"\bracial\b"],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Veteran status",
        patterns: &[r"\bveteran\b"],
        us_only: false,
        unless: &[],
    },
    IntentRule {
        label: "Disability status",
        patterns: &[r"\bdisabilit(y|ies)\b", r"\bdisabled\b"],
        us_only: false,
        unless: &[],
    },
];

const SECTION_ENTRY: &str = r"\bvani section \d+$";

/// The intent a question asks, or "" when it asks none, reads as more than one, names another
/// country, or asks the opposite ("without needing sponsorship").
pub(crate) fn intent_of(question: &str) -> String {
    struct Compiled {
        key: String,
        patterns: Vec<Regex>,
        us_only: bool,
        unless: Vec<Regex>,
    }
    static RULES: LazyLock<(Regex, Regex, Vec<Compiled>)> = LazyLock::new(|| {
        let all = |ps: &[&str]| ps.iter().map(|p| js(p)).collect();
        let intents = INTENTS.iter().map(|i| Compiled {
            key: normalize_label(i.label),
            patterns: all(i.patterns),
            us_only: i.us_only,
            unless: all(i.unless),
        });
        (js(SECTION_ENTRY), js(FOREIGN), intents.collect())
    });
    let (section_entry, foreign, intents) = &*RULES;
    let q = normalize_label(question);
    if q.is_empty() || section_entry.is_match(&q) {
        return String::new();
    }
    let hit = |ps: &[Regex]| ps.iter().any(|p| p.is_match(&q));
    let mut found: Option<&Compiled> = None;
    for i in intents.iter().filter(|i| hit(&i.patterns)) {
        if i.us_only && foreign.is_match(&q) || hit(&i.unless) || found.is_some() {
            return String::new();
        }
        found = Some(i);
    }
    found.map_or_else(String::new, |i| i.key.clone())
}

// Tokens (extension/src/normalize.ts).

const STOPWORDS: [&str; 47] = [
    "a", "an", "the", "your", "you", "yours", "do", "does", "are", "is", "be", "of", "to", "in",
    "on", "for", "and", "or", "please", "enter", "provide", "what", "which", "if", "any", "this",
    "that", "with", "at", "by", "as", "me", "my", "we", "our", "us", "will", "would", "can",
    "have", "has",
    // "handle" is not one: a handle is the account name, a different value from the URL that holds it.
    "url", "link", "profile", "page", "number", "here",
];

/// Folded in this order, each match replaced by its second half.
const PHRASES: [(&str, &str); 3] = [
    (
        r"\b(the )?united states( of america)?\b|\bu s a\b|\busa\b|\bthe us\b|\bu s\b",
        " usa ",
    ),
    (r"\be mail\b", " email "),
    (r"\bmobile\b|\bcell( phone)?\b", " phone "),
];

/// The endings the stem drops, the first that fits, on words of more than three UTF-16 units that
/// keep at least three.
const STEM_SUFFIXES: [&str; 7] = ["ization", "ation", "ship", "ing", "ed", "es", "s"];

/// Content words of a label: normalized, phrase-folded, stopwords dropped, stemmed.
pub(crate) fn tokens(s: &str) -> BTreeSet<String> {
    static FOLDS: LazyLock<Vec<(Regex, &str)>> =
        LazyLock::new(|| PHRASES.iter().map(|(p, to)| (js(p), *to)).collect());
    let mut n = normalize_label(s);
    for (re, to) in FOLDS.iter() {
        n = re.replace_all(&n, *to).into_owned();
    }
    n.split(' ')
        .filter(|w| !w.is_empty() && !STOPWORDS.contains(w))
        .map(|w| stem(w).to_owned())
        .collect()
}

/// A light plural/verb-ending stem, on UTF-16 units like the JavaScript it mirrors.
fn stem(w: &str) -> &str {
    let units = w.encode_utf16().count();
    if units <= 3 {
        return w;
    }
    // Every ending is ASCII, so its bytes are its units.
    STEM_SUFFIXES
        .iter()
        .find_map(|suffix| w.strip_suffix(suffix).filter(|_| units - suffix.len() >= 3))
        .unwrap_or(w)
}

// Autocomplete.

const AUTOCOMPLETE_KEYS: [(&str, &str); 18] = [
    ("given-name", "first name"),
    ("family-name", "last name"),
    ("additional-name", "middle name"),
    ("name", "full name"),
    ("email", "email"),
    ("tel", "phone"),
    ("tel-national", "phone"),
    ("street-address", "street address"),
    ("address-line1", "street address"),
    ("address-line2", "address line 2"),
    ("address-level2", "city"),
    ("address-level1", "state"),
    ("postal-code", "postal code"),
    ("country", "country"),
    ("country-name", "country"),
    ("organization", "current company"),
    ("organization-title", "current title"),
    ("url", "website"),
];

/// The canonical key an autocomplete attribute implies, or "".
pub(crate) fn autocomplete_key(autocomplete: &str) -> String {
    let last = autocomplete
        .split_whitespace()
        .last()
        .unwrap_or_default()
        .to_lowercase();
    AUTOCOMPLETE_KEYS
        .iter()
        .find(|(name, _)| *name == last)
        .map_or_else(String::new, |(_, key)| (*key).to_owned())
}

/// The meaning of a question, independent of its wording: the intent id when
/// the label reads as exactly one intent, else the autocomplete meaning, else
/// its sorted unique content tokens. "" when nothing identifies it.
pub fn concept_key(label: &str, autocomplete: &str) -> String {
    let intent = intent_of(label);
    if !intent.is_empty() {
        return intent;
    }
    let implied = autocomplete_key(autocomplete);
    if !implied.is_empty() {
        return implied;
    }
    let mut words: Vec<String> = tokens(label).into_iter().collect();
    // As JavaScript sorts: by UTF-16 unit, which is not the order of the bytes past the BMP.
    words.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    words.join(" ")
}

#[cfg(test)]
mod tests;
