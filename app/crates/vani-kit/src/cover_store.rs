//! Port of `macos/Sources/VaniApplyKit/CoverStore.swift`.
//!
//! One used cover letter per posting key, beside the resume store:
//!
//! ```text
//! <group>/apply/letters/index.json
//! <group>/apply/letters/<sha>.pdf   optional
//! <group>/apply/letters/<sha>.txt   the body
//! ```
//!
//! Files are mode 0600. The activity log records an event and a count from the
//! caller that binds a letter, never the text or the file name.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const MAX_INDEX_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverStoreEntry {
    /// "" when this version has no PDF.
    pub file: String,
    pub text_file: String,
    pub name: String,
    pub bytes: i64,
    pub text_bytes: i64,
    pub sha256: String,
    #[serde(rename = "textSHA256")]
    pub text_sha256: String,
    pub picked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CoverStoreIndex {
    pub(crate) version: i64,
    pub(crate) entries: BTreeMap<String, CoverStoreEntry>,
}

/// A refusal or failure with the code the extension shows a reason for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverStoreFailure {
    pub code: String,
    pub message: String,
}

impl CoverStoreFailure {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }
}

impl fmt::Display for CoverStoreFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CoverStoreFailure {}

#[derive(Debug)]
pub struct CoverStore {
    pub directory: PathBuf,
    lock_wait: Duration,
}

impl CoverStore {
    pub const MAX_BYTES: usize = 512 * 1024;
    pub const MAX_TEXT_BYTES: usize = 32 * 1024;
    pub const MAX_ENTRIES: usize = 200;
    pub(crate) const MAX_NAME_CHARS: usize = 200;
    pub const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);

    pub fn new(directory: impl Into<PathBuf>, lock_wait: Duration) -> Self {
        Self { directory: directory.into(), lock_wait }
    }

    pub fn checked_name(raw: &str) -> Option<String> {
        todo!()
    }

    /// Bind the used letter. `pdf` may be None when drawing failed and the text was kept.
    pub fn put(
        &self,
        key: &str,
        name: &str,
        pdf: Option<&[u8]>,
        body: &str,
    ) -> Result<CoverStoreEntry, CoverStoreFailure> {
        todo!()
    }

    pub fn info(&self, key: &str) -> Result<Option<CoverStoreEntry>, CoverStoreFailure> {
        todo!()
    }

    /// The used letter: its entry, PDF and body. The PDF is None when this version has none. The body is
    /// always present.
    #[allow(clippy::type_complexity)]
    pub fn get(&self, key: &str) -> Result<Option<(CoverStoreEntry, Option<Vec<u8>>, String)>, CoverStoreFailure> {
        todo!()
    }

    /// Remove the stored cover letter for `key` and delete unreferenced PDF/text files. The files go
    /// first: a file that cannot be removed is an error and keeps the entry, so the letter (personal text)
    /// is never left on disk with nothing pointing at it, and a second delete retries it.
    pub fn delete(&self, key: &str) -> Result<bool, CoverStoreFailure> {
        todo!()
    }
}
