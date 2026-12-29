//! The label vocabularies, owned by Go, and the one the app shows. Swift's caseless `Labels` is this
//! module's free functions.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Deserializer, de};
use serde_json::Value;

use crate::jobs::{JobsCallOptions, JobsClient, strings};

/// The label vocabularies, owned by Go (internal/jobview/labels.go) and read
/// once from `vani labels --json`: fit, status, category and the triage slots'
/// options, each as value and display string in display order. Menus, chips and
/// charts show these strings. The golden replay is
/// internal/jobview/testdata/labels.golden.json (this module's tests).
///
/// A table of a schema version this build does not know fails to decode,
/// loudly; the app then shows the built-in `fallback` and says so
/// (`labels::source`), never silently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelVocabulary {
    pub v: i64,
    pub fit: Vec<LabelVocabularyEntry>,
    pub status: Vec<LabelVocabularyEntry>,
    pub category: Vec<LabelVocabularyEntry>,
    /// seniority, work_mode and sponsorship options.
    pub triage: BTreeMap<String, Vec<LabelVocabularyEntry>>,
    words: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LabelVocabularyDecodeError {
    pub version: i64,
}

impl fmt::Display for LabelVocabularyDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "label table schema version {} is not supported (this app reads {}); update Vani Apply or vani",
            self.version,
            LabelVocabulary::SUPPORTED_VERSION
        )
    }
}

impl std::error::Error for LabelVocabularyDecodeError {}

impl LabelVocabularyDecodeError {
    /// The refusal inside a decode error, or `None` when decoding failed for another reason: serde
    /// carries a custom error as its text only.
    pub fn from_serde(error: &serde_json::Error) -> Option<LabelVocabularyDecodeError> {
        error
            .to_string()
            .strip_prefix("label table schema version ")?
            .split_once(" is not supported")?
            .0
            .parse()
            .ok()
            .map(|version| LabelVocabularyDecodeError { version })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LabelVocabularyEntry {
    pub value: String,
    pub label: String,
}

impl LabelVocabularyEntry {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> LabelVocabularyEntry {
        LabelVocabularyEntry {
            value: value.into(),
            label: label.into(),
        }
    }
}

impl LabelVocabulary {
    /// The schema version this build reads (jobview.LabelsVersion).
    pub const SUPPORTED_VERSION: i64 = 1;

    pub fn new(
        v: i64,
        fit: Vec<LabelVocabularyEntry>,
        status: Vec<LabelVocabularyEntry>,
        category: Vec<LabelVocabularyEntry>,
        triage: BTreeMap<String, Vec<LabelVocabularyEntry>>,
    ) -> LabelVocabulary {
        let words = fit
            .iter()
            .chain(&status)
            .chain(&category)
            .chain(triage.values().flatten())
            .map(|e| (e.value.clone(), e.label.clone()))
            .collect();
        LabelVocabulary {
            v,
            fit,
            status,
            category,
            triage,
            words,
        }
    }

    /// The words for an option value of any vocabulary, or `None` when none has it.
    pub fn label(&self, value: &str) -> Option<&str> {
        self.words.get(value).map(String::as_str)
    }

    pub fn values(&self, entries: &[LabelVocabularyEntry]) -> Vec<String> {
        entries.iter().map(|e| e.value.clone()).collect()
    }

    /// FALLBACK: the vocabularies as of this build, used only while `vani
    /// labels --json` cannot be read (an older vani, a failed launch).
    /// The tests fail if it drifts from the golden file; the Go table is the owner.
    pub fn fallback() -> LabelVocabulary {
        LabelVocabulary::new(
            Self::SUPPORTED_VERSION,
            entries(&[
                ("strong_fit", "Strong fit"),
                ("partial_fit", "Partial fit"),
                ("adjacent", "Adjacent"),
                ("mismatch_seniority", "Seniority mismatch"),
                ("mismatch_domain", "Different field"),
            ]),
            entries(&[
                ("discovered", "Discovered"),
                ("live", "Live"),
                ("triaged", "Triaged"),
                ("unsure", "Unsure"),
                ("scored", "Scored"),
                ("explained", "Explained"),
                ("digested", "Digested"),
                ("dead", "Closed"),
                ("duplicate", "Duplicate"),
                ("dropped", "Dropped"),
            ]),
            entries(&[
                ("ai-engineer", "AI Engineer"),
                ("agent-systems", "Agent Systems"),
                ("ml-inference-systems", "ML Inference Systems"),
                ("ml-research", "ML Research"),
                ("biomedical-ai", "Biomedical AI"),
                ("biomedical-research", "Biomedical Research"),
                ("human-factors-medical-devices", "Human Factors"),
                ("other", "Other"),
            ]),
            BTreeMap::from([
                (
                    "sponsorship".to_owned(),
                    entries(&[
                        ("sponsors_visa", "Sponsors visas"),
                        ("no_sponsorship", "No sponsorship"),
                        (
                            "citizenship_or_clearance_required",
                            "Citizenship or clearance",
                        ),
                        ("not_stated", "Not stated"),
                    ]),
                ),
                (
                    "work_mode".to_owned(),
                    entries(&[
                        ("remote", "Remote"),
                        ("hybrid", "Hybrid"),
                        ("onsite", "On-site"),
                        ("not_stated", "Not stated"),
                    ]),
                ),
                (
                    "seniority".to_owned(),
                    entries(&[
                        ("intern_or_new_grad", "Intern / new grad"),
                        ("mid", "Mid-level"),
                        ("senior", "Senior"),
                        ("staff_plus", "Staff+"),
                        ("manager", "Manager"),
                    ]),
                ),
            ]),
        )
    }
}

fn entries(table: &[(&str, &str)]) -> Vec<LabelVocabularyEntry> {
    table
        .iter()
        .map(|(value, label)| LabelVocabularyEntry::new(*value, *label))
        .collect()
}

impl<'de> Deserialize<'de> for LabelVocabulary {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        #[derive(Deserialize)]
        struct Version {
            v: i64,
        }
        #[derive(Deserialize)]
        struct Tables {
            fit: Vec<LabelVocabularyEntry>,
            status: Vec<LabelVocabularyEntry>,
            category: Vec<LabelVocabularyEntry>,
            triage: BTreeMap<String, Vec<LabelVocabularyEntry>>,
        }
        if !value.is_object() {
            return Err(de::Error::custom("a label table is not an object"));
        }
        // The version is checked before any other field: a changed shape is a
        // version problem, not a missing key.
        let Version { v } = Version::deserialize(&value).map_err(de::Error::custom)?;
        if v != LabelVocabulary::SUPPORTED_VERSION {
            return Err(de::Error::custom(LabelVocabularyDecodeError { version: v }));
        }
        let t = Tables::deserialize(value).map_err(de::Error::custom)?;
        Ok(LabelVocabulary::new(
            v, t.fit, t.status, t.category, t.triage,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LabelsSource {
    /// Read from `vani labels --json`.
    Vani,
    /// The built-in table: vani's could not be read.
    Fallback,
}

static STATE: LazyLock<Mutex<(Arc<LabelVocabulary>, LabelsSource)>> = LazyLock::new(|| {
    Mutex::new((
        Arc::new(LabelVocabulary::fallback()),
        LabelsSource::Fallback,
    ))
});

fn state() -> MutexGuard<'static, (Arc<LabelVocabulary>, LabelsSource)> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The vocabulary the app shows, process-wide. It starts as the built-in
/// fallback with `source() == Fallback`; `install` replaces it with vani's table.
pub fn current() -> Arc<LabelVocabulary> {
    state().0.clone()
}

pub fn source() -> LabelsSource {
    state().1
}

/// Make vani's table the one shown.
pub fn install(vocabulary: LabelVocabulary) {
    *state() = (Arc::new(vocabulary), LabelsSource::Vani);
}

/// Back to the built-in table (tests, and a vani that stopped answering).
pub fn use_fallback() {
    *state() = (
        Arc::new(LabelVocabulary::fallback()),
        LabelsSource::Fallback,
    );
}

/// An option value in words: "none" is no reading; a value no table knows
/// shows with underscores and hyphens as spaces.
pub fn label(value: &str) -> String {
    if value == "none" {
        return "No reading".to_owned();
    }
    current()
        .label(value)
        .map_or_else(|| value.replace(['_', '-'], " "), str::to_owned)
}

impl JobsClient {
    /// `vani labels --json`: reads no config, ledger or state.
    pub fn labels(&self) -> anyhow::Result<LabelVocabulary> {
        self.call(&strings(&["labels", "--json"]), JobsCallOptions::default())
    }
}

#[cfg(test)]
pub(crate) mod tests;
