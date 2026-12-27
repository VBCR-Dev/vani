//! Port of `macos/Sources/VaniApplyKit/SQLiteBankStore.swift`.
//!
//! SQLite-backed storage for the answer bank in the shared App Group container.
//! Replaces monolithic JSON serialization with granular indexed lookups and
//! row-level atomic mutations while preserving atomic CAS snapshot semantics.
//! macOS links the system's libsqlite3; elsewhere the engine is compiled in.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::bank::Answer;
use crate::bank_store::{PutResult, Snapshot};

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

/// The schema both apps share. `IF NOT EXISTS` throughout: it runs on every open.
const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS answers (
    key TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    value_json TEXT NOT NULL,
    sensitivity TEXT NOT NULL,
    uses INTEGER NOT NULL DEFAULT 0,
    fills INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    review INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS labels (
    answer_key TEXT NOT NULL REFERENCES answers(key) ON DELETE CASCADE,
    label TEXT NOT NULL,
    PRIMARY KEY (answer_key, label)
);

CREATE TABLE IF NOT EXISTS signatures (
    answer_key TEXT NOT NULL REFERENCES answers(key) ON DELETE CASCADE,
    signature TEXT NOT NULL,
    PRIMARY KEY (answer_key, signature)
);

CREATE INDEX IF NOT EXISTS idx_labels_label ON labels(label);
CREATE INDEX IF NOT EXISTS idx_signatures_sig ON signatures(signature);
CREATE INDEX IF NOT EXISTS idx_answers_updated ON answers(updated_at DESC);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SQLiteBankStoreStoreError {
    OpenFailed(String),
    ExecuteFailed(String),
    PrepareFailed(String),
    Busy(String),
    Conflict(i64),
    Corrupt(String),
}

impl fmt::Display for SQLiteBankStoreStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenFailed(msg) => write!(f, "SQLite open failed: {msg}"),
            Self::ExecuteFailed(msg) => write!(f, "SQLite exec failed: {msg}"),
            Self::PrepareFailed(msg) => write!(f, "SQLite prepare failed: {msg}"),
            Self::Busy(msg) => write!(f, "SQLite busy: {msg}"),
            Self::Conflict(rev) => write!(f, "SQLite CAS conflict at rev {rev}"),
            Self::Corrupt(msg) => write!(f, "SQLite corrupt: {msg}"),
        }
    }
}

impl std::error::Error for SQLiteBankStoreStoreError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SQLiteBankStorePatchResult {
    pub rev: i64,
    pub dropped_secret: usize,
}

/// Holds only paths: each operation opens its own connection, as three processes share the file.
#[derive(Debug)]
pub struct SQLiteBankStore {
    pub directory: PathBuf,
    pub database_url: PathBuf,
}

impl SQLiteBankStore {
    /// Creates the directory, the schema, and the rows from bank.json when the mirror is empty.
    /// A bank.json over the size cap is a `BankError`.
    pub fn new(directory: impl Into<PathBuf>) -> anyhow::Result<Self> {
        todo!()
    }

    // Revision management

    pub fn current_revision(&self) -> anyhow::Result<i64> {
        todo!()
    }

    // Public read / snapshot API (CAS and backward compatibility)

    pub fn read(&self) -> anyhow::Result<Snapshot> {
        todo!()
    }

    pub fn put(&self, base_rev: i64, raw: &Value) -> anyhow::Result<PutResult> {
        todo!()
    }

    /// Replace every row with the snapshot and set the revision to the snapshot's, in one transaction.
    /// This is how the mirror is brought back in line with bank.json; `put` is a compare-and-swap
    /// and would refuse exactly when the mirror has drifted.
    pub fn resync(&self, snapshot: &Snapshot) -> anyhow::Result<()> {
        todo!()
    }

    // Granular patch API (row-level delta updates)

    /// The rule for rows arriving in a patch: a secret row is dropped and counted; the rest keep the
    /// classifier's sensitivity. One owner, so the SQLite and bank.json paths cannot drift apart.
    ///
    /// Returns the kept rows and the number of secrets dropped.
    pub(crate) fn screen(upsert: &[Answer]) -> (Vec<Answer>, usize) {
        todo!()
    }

    /// A stale `base_rev` is `SQLiteBankStoreStoreError::Conflict`.
    pub fn patch(
        &self,
        upsert: &[Answer],
        delete_keys: &[String],
        base_rev: Option<i64>,
    ) -> anyhow::Result<SQLiteBankStorePatchResult> {
        todo!()
    }
}
