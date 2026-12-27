//! Port of `macos/Sources/VaniApplyKit/TargetSummary.swift`.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::model_switch::null_default;

/// The owner's target summary (`target_summary` in Vani's config) and the status
/// of its `identifying-words.txt` guard, read and saved through
/// `vani config target-summary`. Vani owns validation and writes the files;
/// identifying terms are never echoed back.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TargetSummary {
    #[serde(rename = "target_summary", default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default = "default_max_bytes", deserialize_with = "max_bytes")]
    pub max_bytes: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub identifying_words_path: String,
    #[serde(default, deserialize_with = "null_default")]
    pub identifying_words_ok: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub identifying_words_missing: bool,
    pub identifying_words_reason: Option<String>,
}

fn default_max_bytes() -> i64 {
    4096
}

fn max_bytes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    Ok(Option::<i64>::deserialize(deserializer)?.unwrap_or_else(default_max_bytes))
}

impl Default for TargetSummary {
    fn default() -> Self {
        Self {
            text: String::new(),
            max_bytes: default_max_bytes(),
            identifying_words_path: String::new(),
            identifying_words_ok: false,
            identifying_words_missing: false,
            identifying_words_reason: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TargetSummaryClient {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    /// Why every call refuses (the saved settings could not be read), or `None`: a write never falls back to the
    /// default config and state.
    pub refusal: Option<String>,
    pub(crate) timeout: Duration,
}

/// The defaulted arguments of `TargetSummaryClient::new`.
#[derive(Debug, Clone)]
pub struct TargetSummaryClientOptions {
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub timeout: Duration,
    pub refusal: Option<String>,
}

impl Default for TargetSummaryClientOptions {
    fn default() -> Self {
        Self { config_path: None, state_dir: None, timeout: TargetSummaryClient::TIMEOUT, refusal: None }
    }
}

impl TargetSummaryClient {
    pub const TIMEOUT: Duration = Duration::from_secs(15);
    pub(crate) const MAX_OUTPUT_BYTES: usize = 64 << 10;

    pub fn new(vani_binary: impl Into<PathBuf>, options: TargetSummaryClientOptions) -> Self {
        Self {
            vani_binary: vani_binary.into(),
            config_path: options.config_path,
            state_dir: options.state_dir,
            refusal: options.refusal,
            timeout: options.timeout,
        }
    }

    pub fn load(&self) -> anyhow::Result<TargetSummary> {
        todo!()
    }

    /// Replace `target_summary`; empty clears it. Vani validates against
    /// `identifying-words.txt` before saving.
    pub fn save(&self, text: &str) -> anyhow::Result<TargetSummary> {
        let _ = text;
        todo!()
    }

    /// Merge one-term-per-line entries into `identifying-words.txt` (mode 0600): terms already
    /// listed are kept and not repeated. Vani never echoes the terms back in its reply.
    pub fn save_identifying_words(&self, lines: &str) -> anyhow::Result<TargetSummary> {
        let _ = lines;
        todo!()
    }
}
