//! Port of `macos/Sources/VaniApplyKit/TargetSummary.swift`.

use std::path::PathBuf;
use std::time::Duration;

use crate::bank_validator::BankError;
use crate::draft_settings::DraftSettingsLoadError;
use crate::vani_process;
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

/// The owner's target summary (`target_summary` in Vani's config) and the status
/// of its `identifying-words.txt` guard, read and saved through
/// `vani config target-summary`. Vani owns validation and writes the files;
/// identifying terms are never echoed back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSummary {
    pub text: String,
    pub max_bytes: i64,
    pub identifying_words_path: String,
    pub identifying_words_ok: bool,
    pub identifying_words_missing: bool,
    pub identifying_words_reason: Option<String>,
}

wire_struct!(TargetSummary);

/// Every field may be absent.
impl WireStruct for TargetSummary {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let absent = Self::default();
        Ok(Self {
            text: c.optional("target_summary")?.unwrap_or_default(),
            max_bytes: c.optional("max_bytes")?.unwrap_or(absent.max_bytes),
            identifying_words_path: c.optional("identifying_words_path")?.unwrap_or_default(),
            identifying_words_ok: c.optional("identifying_words_ok")?.unwrap_or_default(),
            identifying_words_missing: c.optional("identifying_words_missing")?.unwrap_or_default(),
            identifying_words_reason: c.optional("identifying_words_reason")?,
        })
    }
}

impl Default for TargetSummary {
    fn default() -> Self {
        Self {
            text: String::new(),
            max_bytes: 4096,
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
        Self {
            config_path: None,
            state_dir: None,
            timeout: TargetSummaryClient::TIMEOUT,
            refusal: None,
        }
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
        self.call(&["config", "target-summary"], None)
    }

    /// Replace `target_summary`; empty clears it. Vani validates against
    /// `identifying-words.txt` before saving.
    pub fn save(&self, text: &str) -> anyhow::Result<TargetSummary> {
        self.call(&["config", "target-summary", "--set"], Some(text))
    }

    /// Merge one-term-per-line entries into `identifying-words.txt` (mode 0600): terms already
    /// listed are kept and not repeated. Vani never echoes the terms back in its reply.
    pub fn save_identifying_words(&self, lines: &str) -> anyhow::Result<TargetSummary> {
        self.call(&["config", "target-summary", "--set-words"], Some(lines))
    }

    fn call(&self, args: &[&str], input: Option<&str>) -> anyhow::Result<TargetSummary> {
        if let Some(refusal) = &self.refusal {
            return Err(BankError::new(refusal, Some(DraftSettingsLoadError::CODE.into())).into());
        }
        vani_process::call(
            &self.vani_binary,
            args,
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            input.map(str::as_bytes),
            self.timeout,
            Self::MAX_OUTPUT_BYTES,
            "this vani is too old for target summary editing; rebuild the app",
            None,
        )
    }
}

#[cfg(test)]
mod tests;
