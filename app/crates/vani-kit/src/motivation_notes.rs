//! Port of `macos/Sources/VaniApplyKit/MotivationNotes.swift`.

use std::path::PathBuf;
use std::time::Duration;

use crate::vani_process;
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

/// The owner's motivation notes (`motivation_notes` in Vani's config), read and
/// saved through `vani config motivation`. Vani owns the cap and the checks and
/// writes the config; the app only shows what it replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MotivationNotes {
    pub text: String,
    /// Vani's cap, in bytes after whitespace collapse.
    pub max_bytes: i64,
}

wire_struct!(MotivationNotes);

impl WireStruct for MotivationNotes {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            text: c.required("motivation_notes")?,
            max_bytes: c.required("max_bytes")?,
        })
    }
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
        Self {
            vani_binary: vani_binary.into(),
            config_path,
            state_dir,
            timeout,
        }
    }

    pub fn load(&self) -> anyhow::Result<MotivationNotes> {
        self.call(&["config", "motivation"], None)
    }

    /// Replace the notes; empty clears them. Vani validates the whole config
    /// before it writes, so a refused note (too long included) leaves the file
    /// as it was.
    pub fn save(&self, text: &str) -> anyhow::Result<MotivationNotes> {
        self.call(&["config", "motivation", "--set"], Some(text))
    }

    fn call(&self, args: &[&str], input: Option<&str>) -> anyhow::Result<MotivationNotes> {
        vani_process::call(
            &self.vani_binary,
            args,
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            input.map(str::as_bytes),
            self.timeout,
            Self::MAX_OUTPUT_BYTES,
            "this vani is too old for motivation notes; rebuild the app",
            None,
        )
    }
}

#[cfg(test)]
mod tests;
