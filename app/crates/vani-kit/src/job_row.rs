//! The jobs-row contract, owned by Go (internal/jobview/row.go).

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value};

use crate::jobs::JobReason;

/// The jobs-row contract, owned by Go (internal/jobview/row.go) and carried as
/// `row` on every job `vani jobs … --json` lists and on a `jobs find` match.
/// Relevance, priority, the fit vocabulary and every fit/status/age display
/// string are computed there; this type only decodes and shows them.
///
/// A row of a schema version this build does not know fails to decode, loudly:
/// a newer vani's row is refused, never half-rendered. The golden replay is
/// internal/jobview/testdata/rows.golden.json (this module's tests).
// `remote = "Self"` makes the derived code inherent functions, which the trait impls below wrap.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct JobRow {
    pub v: i64,
    pub key: String,
    pub title: String,
    pub company: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub status: String,
    pub status_label: String,
    /// 0-100, age-free.
    pub relevance: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relevance_basis: Option<String>,
    /// Relevance discounted by age.
    pub priority: f64,
    /// the role_fit option the ranking reads (a manual reading, else an unsure
    /// primary's escalation, else triage's) and its display string; `None` with no reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasons: Option<Vec<JobReason>>,
    /// Other postings this one is linked to as a duplicate, candidate or sibling.
    pub similar: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fresh_src: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_label: Option<String>,
    /// The job board a posting came from when that board lists many employers ("Dice"), and
    /// the line its terms ask a client to show beside its listings; `None` for an employer's own
    /// board (posting.SourceOf). Optional fields: older rows omit them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobRowDecodeError {
    pub version: i64,
}

impl fmt::Display for JobRowDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "jobs row schema version {} is not supported (this app reads {}); update Vani Apply or vani",
            self.version,
            JobRow::SUPPORTED_VERSION
        )
    }
}

impl std::error::Error for JobRowDecodeError {}

impl JobRowDecodeError {
    /// The refusal inside a decode error, or `None` when decoding failed for another reason: serde
    /// carries a custom error as its text only.
    pub fn from_serde(error: &serde_json::Error) -> Option<JobRowDecodeError> {
        error
            .to_string()
            .strip_prefix("jobs row schema version ")?
            .split_once(" is not supported")?
            .0
            .parse()
            .ok()
            .map(|version| JobRowDecodeError { version })
    }
}

impl JobRow {
    /// The schema version this build reads (jobview.Version).
    pub const SUPPORTED_VERSION: i64 = 1;

    /// The row as a JSON object, for the native host to hand the extension
    /// unchanged (the extension reads the same contract).
    pub fn json_object(&self) -> Option<Map<String, Value>> {
        match serde_json::to_value(self) {
            Ok(Value::Object(object)) => Some(object),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for JobRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        // The version is read first and checked before any other field, so a
        // changed shape is reported as a version problem, not a missing key.
        #[derive(Deserialize)]
        struct Version {
            v: i64,
        }
        if !value.is_object() {
            return Err(de::Error::custom("a jobs row is not an object"));
        }
        let Version { v } = Version::deserialize(&value).map_err(de::Error::custom)?;
        if v != JobRow::SUPPORTED_VERSION {
            return Err(de::Error::custom(JobRowDecodeError { version: v }));
        }
        JobRow::deserialize(value).map_err(de::Error::custom)
    }
}

impl Serialize for JobRow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        JobRow::serialize(self, serializer)
    }
}

#[cfg(test)]
mod tests;
