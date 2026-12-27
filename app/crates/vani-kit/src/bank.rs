//! Port of `macos/Sources/VaniApplyKit/Bank.swift`.
//!
//! The answer bank, mirroring extension/src/types.ts. The browser extension
//! owns capture and matching; this side stores, validates and edits.

use std::collections::BTreeMap;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use time::{OffsetDateTime, UtcOffset};

use crate::wire::whole_numbers;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Email,
    Tel,
    Url,
    Number,
    Date,
    Textarea,
    Select,
    Radio,
    Checkbox,
    File,
    Password,
    Hidden,
    Other,
}

impl FieldKind {
    /// Every kind, in declaration order.
    pub const ALL_CASES: [FieldKind; 14] = [
        Self::Text,
        Self::Email,
        Self::Tel,
        Self::Url,
        Self::Number,
        Self::Date,
        Self::Textarea,
        Self::Select,
        Self::Radio,
        Self::Checkbox,
        Self::File,
        Self::Password,
        Self::Hidden,
        Self::Other,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Email => "email",
            Self::Tel => "tel",
            Self::Url => "url",
            Self::Number => "number",
            Self::Date => "date",
            Self::Textarea => "textarea",
            Self::Select => "select",
            Self::Radio => "radio",
            Self::Checkbox => "checkbox",
            Self::File => "file",
            Self::Password => "password",
            Self::Hidden => "hidden",
            Self::Other => "other",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        Self::ALL_CASES.into_iter().find(|k| k.raw_value() == raw)
    }

    /// Choice kinds answer with option labels; the rest answer with text.
    pub fn is_choice(self) -> bool {
        matches!(self, Self::Select | Self::Radio | Self::Checkbox)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Sensitivity {
    /// Never stored, never filled.
    #[serde(rename = "secret")]
    Secret,
    /// Voluntary self-identification; stored and filled only when opted in.
    #[serde(rename = "self_id")]
    SelfID,
    #[serde(rename = "standard")]
    Standard,
}

impl Sensitivity {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::SelfID => "self_id",
            Self::Standard => "standard",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        [Self::Secret, Self::SelfID, Self::Standard]
            .into_iter()
            .find(|s| s.raw_value() == raw)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub key: String,
    pub labels: Vec<String>,
    pub kind: FieldKind,
    pub value: Vec<String>,
    pub sensitivity: Sensitivity,
    pub signatures: Vec<String>,
    #[serde(deserialize_with = "whole_number")]
    pub uses: i64,
    #[serde(deserialize_with = "whole_number")]
    pub fills: i64,
    pub updated_at: String,
    pub review: bool,
    /// The posting a review answer was saved for. Absent when the page had no posting key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_key: Option<String>,
}

impl Answer {
    pub fn id(&self) -> &str {
        &self.key
    }

    /// The answer as a JSON object, for replies.
    pub fn json_object(&self) -> serde_json::Result<Map<String, Value>> {
        Ok(match serde_json::to_value(self)? {
            Value::Object(map) => map,
            _ => Map::new(),
        })
    }
}

/// Both fields are required when read, as in Swift; only the validator supplies a missing one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub capture_self_id: bool,
    pub disabled_hosts: Vec<String>,
}

impl Settings {
    pub fn new(capture_self_id: bool, disabled_hosts: Vec<String>) -> Self {
        Self {
            capture_self_id,
            disabled_hosts,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bank {
    #[serde(deserialize_with = "whole_number")]
    pub version: i64,
    pub answers: BTreeMap<String, Answer>,
    pub settings: Settings,
}

impl Bank {
    pub fn new(answers: BTreeMap<String, Answer>, settings: Settings) -> Self {
        Self {
            version: 1,
            answers,
            settings,
        }
    }

    pub fn empty() -> Self {
        Self::new(BTreeMap::new(), Settings::default())
    }

    /// Compact JSON with every object's keys sorted, as the store writes it and as the size cap measures it.
    pub fn encoded(&self) -> serde_json::Result<Vec<u8>> {
        let mut v = self.json_object()?;
        v.sort_all_objects();
        serde_json::to_vec(&v)
    }

    /// The bank as a JSON value, for replies that are not raw bytes.
    pub fn json_object(&self) -> serde_json::Result<Value> {
        serde_json::to_value(self)
    }
}

/// An integer as Swift's decoder reads one: 2.0 is 2, and 1.9 is refused.
fn whole_number<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let v = Value::deserialize(d)?;
    i64::deserialize(whole_numbers(&v).as_ref()).map_err(D::Error::custom)
}

impl Default for Bank {
    fn default() -> Self {
        Self::empty()
    }
}

// Bounds shared with extension/src/bank.ts (Swift's `Limits`).
pub const MAX_ANSWERS: usize = 2000;
pub const MAX_VALUE_CHARS: usize = 10_000;
pub const MAX_LABELS: usize = 20;
pub const MAX_SIGNATURES: usize = 50;
pub const MAX_OPTIONS: usize = 200;
pub const MAX_DISABLED_HOSTS: usize = 500;
pub const MAX_KEY_CHARS: usize = 200;
pub const REVIEW_CHARS: usize = 280;
/// Safety cap against memory exhaustion. Native messaging uses chunking over 750 KB.
pub const MAX_BANK_BYTES: usize = 50_000_000;

/// ISO-8601 time in the same shape as JavaScript's `Date.toISOString()`.
pub fn iso_now(date: OffsetDateTime) -> String {
    let d = date.to_offset(UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        d.year(),
        u8::from(d.month()),
        d.day(),
        d.hour(),
        d.minute(),
        d.second(),
        d.millisecond()
    )
}

#[cfg(test)]
mod tests;
