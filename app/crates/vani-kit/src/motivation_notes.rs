//! Port of `macos/Sources/VaniApplyKit/MotivationNotes.swift`.

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

/// The owner's motivation notes (`motivation_notes` in Vani's config), read and
/// saved through `vani config motivation`. Vani owns the cap and the checks and
/// writes the config; the app only shows what it replies.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MotivationNotes {
    #[serde(rename = "motivation_notes")]
    pub text: String,
    /// Vani's cap, in bytes after whitespace collapse.
    pub max_bytes: i64,
}

#[derive(Debug, Clone)]
pub struct MotivationNotesClient {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub(crate) timeout: Duration,
}

impl MotivationNotesClient {
    pub const TIMEOUT: Duration = Duration::from_secs(15);
    pub(crate) const MAX_OUTPUT_BYTES: usize = 64 << 10;

    pub fn new(
        vani_binary: impl Into<PathBuf>,
        config_path: Option<String>,
        state_dir: Option<String>,
        timeout: Duration,
    ) -> Self {
        Self { vani_binary: vani_binary.into(), config_path, state_dir, timeout }
    }

    pub fn load(&self) -> anyhow::Result<MotivationNotes> {
        todo!()
    }

    /// Replace the notes; empty clears them. Vani validates the whole config
    /// before it writes, so a refused note (too long included) leaves the file
    /// as it was.
    pub fn save(&self, text: &str) -> anyhow::Result<MotivationNotes> {
        let _ = text;
        todo!()
    }
}
