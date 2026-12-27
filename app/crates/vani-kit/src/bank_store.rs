//! Port of `macos/Sources/VaniApplyKit/BankStore.swift`.
//!
//! The single shared answer bank, used by three processes: the Chrome native
//! host, the sandboxed Safari extension and the control app. Writes are
//! serialized with an advisory lock on a sibling file and land atomically
//! (write to a temporary file, then rename), so a reader never sees half a
//! bank. Every write names the revision it read (compare-and-swap), so two
//! browsers capturing at once cannot silently drop each other's answers.
//! A corrupt file is reported, never replaced: the next write would otherwise
//! erase every answer.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::bank::{Answer, Bank};
use crate::bank_validator::BankError;
use crate::sqlite_bank_store::{SQLiteBankStore, SQLiteBankStorePatchResult};

/// The bank as stored, with the revision a writer must name to replace it.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub rev: i64,
    pub bank: Bank,
}

impl Snapshot {
    pub fn new(rev: i64, bank: Bank) -> Self {
        Self { rev, bank }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PutResult {
    Stored { rev: i64, dropped_secret: usize },
    /// Someone else wrote first; this is what they wrote.
    Conflict(Snapshot),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReplaceResult {
    Stored { snapshot: Snapshot, dropped_secret: usize },
    /// Someone else wrote first; this is what they wrote.
    Conflict(Snapshot),
}

/// Who wrote, for the activity log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Chrome,
    Safari,
    App,
}

impl Source {
    pub fn raw_value(self) -> &'static str {
        match self {
            Source::Chrome => "chrome",
            Source::Safari => "safari",
            Source::App => "app",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        [Source::Chrome, Source::Safari, Source::App].into_iter().find(|s| s.raw_value() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityEntryEvent {
    Capture,
    Fill,
    Edit,
    Delete,
    Import,
    Export,
    Settings,
    Draft,
    Resume,
    Cover,
}

impl ActivityEntryEvent {
    pub const ALL_CASES: [ActivityEntryEvent; 10] = [
        ActivityEntryEvent::Capture,
        ActivityEntryEvent::Fill,
        ActivityEntryEvent::Edit,
        ActivityEntryEvent::Delete,
        ActivityEntryEvent::Import,
        ActivityEntryEvent::Export,
        ActivityEntryEvent::Settings,
        ActivityEntryEvent::Draft,
        ActivityEntryEvent::Resume,
        ActivityEntryEvent::Cover,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            ActivityEntryEvent::Capture => "capture",
            ActivityEntryEvent::Fill => "fill",
            ActivityEntryEvent::Edit => "edit",
            ActivityEntryEvent::Delete => "delete",
            ActivityEntryEvent::Import => "import",
            ActivityEntryEvent::Export => "export",
            ActivityEntryEvent::Settings => "settings",
            ActivityEntryEvent::Draft => "draft",
            ActivityEntryEvent::Resume => "resume",
            ActivityEntryEvent::Cover => "cover",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        Self::ALL_CASES.into_iter().find(|e| e.raw_value() == raw)
    }
}

/// One activity-log line. It never holds answer values or question text.
///
/// Fields are in key order, which is the order the log's sorted-keys lines have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<BTreeMap<String, i64>>,
    pub event: ActivityEntryEvent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub source: Source,
}

impl ActivityEntry {
    pub fn new(
        at: String,
        source: Source,
        event: ActivityEntryEvent,
        host: Option<String>,
        counts: Option<BTreeMap<String, i64>>,
    ) -> Self {
        Self { at, counts, event, host, source }
    }
}

/// A path classified without opening it. `stat` is used only to follow a symlink's target type
/// and size; a FIFO is never opened, so the check cannot block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathProbeLeaf {
    Absent,
    /// A regular file (or a link to one) and its size.
    Regular(i64),
    DanglingLink,
    NotRegular,
    Unavailable,
}

/// True only when lstat reports ENOENT: nothing at all, not even a symlink. A dangling symlink is
/// present (lstat succeeds), and so is any path lstat cannot answer for (permissions, ELOOP).
pub(crate) fn is_absent(path: &Path) -> bool {
    todo!()
}

pub fn leaf(path: &Path) -> PathProbeLeaf {
    todo!()
}

/// What identifies the activity log's contents without reading it: each
/// file's size and modification time. A changed stamp means
/// recent_activity() would return something new. The log is appended by
/// every process without changing the bank's revision, so the revision
/// alone cannot say that.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BankStoreActivityStamp {
    pub(crate) sizes: Vec<Option<i64>>,
    pub(crate) modified: Vec<Option<OffsetDateTime>>,
}

/// What identifies bank.json's contents without reading it: size, modification time and inode.
/// A write replaces the file by rename, so even a same-size write in the same clock tick has a
/// new inode. A missing file stamps as all `None` (`default()`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BankStoreBankStamp {
    pub(crate) size: Option<i64>,
    pub(crate) modified_nanoseconds: Option<i64>,
    pub(crate) inode: Option<u64>,
}

/// The bank was written, but `bank.pre-import.json` could not be removed, so the answers from before
/// the last import are still on disk. `snapshot` is the bank as written; the caller must not report
/// the backup as gone.
#[derive(Clone)]
pub struct BankStoreBackupNotRemoved {
    pub snapshot: Snapshot,
    pub reason: String,
}

/// Leaves the answers out: `{:?}` of an error ends up in logs.
impl fmt::Debug for BankStoreBackupNotRemoved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BankStoreBackupNotRemoved")
            .field("rev", &self.snapshot.rev)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

impl fmt::Display for BankStoreBackupNotRemoved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the pre-import backup could not be removed and still holds the earlier answers ({})",
            self.reason
        )
    }
}

impl std::error::Error for BankStoreBackupNotRemoved {}

/// bank.json as written. Reading goes through the validator, never through serde.
#[derive(Serialize)]
struct StoredFile<'a> {
    bank: &'a Bank,
    rev: i64,
}

#[derive(Debug)]
pub struct BankStore {
    pub directory: PathBuf,
    /// Activity log size at which it is rotated to activity.1.jsonl.
    pub(crate) max_activity_bytes: usize,
    /// How long a lock may be waited for. A writer holds it for one small file
    /// write, so five seconds of contention means something is stuck.
    pub(crate) lock_wait: Duration,
    pub sqlite: Option<SQLiteBankStore>,
}

impl BankStore {
    pub const DEFAULT_MAX_ACTIVITY_BYTES: usize = 512 * 1024;
    pub const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);
    pub const DEFAULT_MAX_FILL_REPORT_BYTES: usize = 2 * 1024 * 1024;
    pub const DEFAULT_ACTIVITY_LIMIT: usize = 500;

    pub fn new(directory: impl Into<PathBuf>, max_activity_bytes: usize, lock_wait: Duration) -> Self {
        let directory = directory.into();
        let sqlite = SQLiteBankStore::new(directory.clone()).ok();
        Self { directory, max_activity_bytes, lock_wait, sqlite }
    }

    /// The store in the App Group container shared by the app and both browser extensions.
    pub fn shared() -> anyhow::Result<BankStore> {
        todo!()
    }

    pub(crate) fn bank_url(&self) -> PathBuf {
        self.directory.join("bank.json")
    }

    pub fn pre_import_backup_url(&self) -> PathBuf {
        self.directory.join("bank.pre-import.json")
    }

    pub(crate) fn lock_url(&self) -> PathBuf {
        self.directory.join("bank.lock")
    }

    pub(crate) fn activity_url(&self) -> PathBuf {
        self.directory.join("activity.jsonl")
    }

    pub fn activity_stamp(&self) -> BankStoreActivityStamp {
        todo!()
    }

    pub fn bank_stamp(&self) -> BankStoreBankStamp {
        todo!()
    }

    pub fn read(&self) -> anyhow::Result<Snapshot> {
        todo!()
    }

    pub fn put(&self, base_rev: i64, raw: &Value) -> anyhow::Result<PutResult> {
        todo!()
    }

    pub fn put_bank(&self, base_rev: i64, bank: &Bank) -> anyhow::Result<PutResult> {
        todo!()
    }

    /// Read, change and write under one lock, for the app's own edits.
    pub fn update(&self, change: impl FnOnce(&mut Bank) -> anyhow::Result<()>) -> anyhow::Result<Snapshot> {
        todo!()
    }

    /// Clear all saved answers while preserving settings, bumping the revision so browser
    /// extensions observe the empty bank, and removing any pre-import backup. A backup that
    /// cannot be removed is a `BankStoreBackupNotRemoved` after the bank was cleared.
    pub fn clear_bank(&self) -> anyhow::Result<Snapshot> {
        todo!()
    }

    /// Remove the activity log files (`activity.jsonl` and rotated `activity.1.jsonl`) under lock.
    /// Returns the log's stamp taken under that lock: the stamp of the empty log, so an entry
    /// appended after the lock is released changes it and is read on the next refresh.
    pub fn clear_activity(&self) -> anyhow::Result<BankStoreActivityStamp> {
        todo!()
    }

    /// Read the raw activity log (`activity.1.jsonl` followed by `activity.jsonl`) under shared lock.
    pub fn export_activity_data(&self) -> anyhow::Result<Vec<u8>> {
        todo!()
    }

    /// True when a pre-import backup file is present in the store directory.
    pub fn has_pre_import_backup(&self) -> bool {
        matches!(leaf(&self.pre_import_backup_url()), PathProbeLeaf::Regular(_))
    }

    /// Atomically save a single pre-import backup copy of the current bank (`bank.pre-import.json`,
    /// overwriting any earlier backup so disk usage stays bounded) and replace `bank.json` with
    /// `incoming` under the exclusive store lock. When `base_rev` is supplied and another process
    /// wrote first, returns `Conflict(current)` without modifying `bank.json` or the backup.
    pub fn replace_with_backup(&self, incoming: &Bank, base_rev: Option<i64>) -> anyhow::Result<ReplaceResult> {
        todo!()
    }

    /// Restore the bank from the pre-import backup under the exclusive lock, bumping the revision
    /// so browser extensions observe the restored bank, and remove the backup file once restored.
    pub fn restore_pre_import_backup(&self) -> anyhow::Result<Snapshot> {
        todo!()
    }

    /// Granular atomic row-level patch (upsert and delete) without transferring the entire bank.
    /// bank.json is the source of truth: the patch is applied to it, and the SQLite mirror is then
    /// brought to the same revision, so a mirror that missed an earlier write cannot lose rows and a
    /// missing SQLite file cannot fail a capture.
    ///
    /// A stale `base_rev` is `SQLiteBankStoreStoreError::Conflict`.
    pub fn patch(
        &self,
        upsert: &[Answer],
        delete_keys: &[String],
        base_rev: Option<i64>,
    ) -> anyhow::Result<SQLiteBankStorePatchResult> {
        todo!()
    }

    /// Move an unreadable bank aside (bank.corrupt-<time>.json) so the app can start fresh. Never deletes it.
    pub fn quarantine_corrupt_bank(&self) -> anyhow::Result<Option<PathBuf>> {
        todo!()
    }

    pub fn log(&self, entry: &ActivityEntry) -> anyhow::Result<()> {
        todo!()
    }

    /// Fill reports (fill_reports) are kept in fill-reports.jsonl beside the bank, one line each, rotated
    /// to fill-reports.1.jsonl past max_bytes. Its own lock keeps a burst of reports from waiting on the bank.
    /// report and meta are what `fill_reports::validate` and `validate_meta` returned. A symlink or any
    /// other non-regular file at the path is refused, never written through.
    pub fn log_fill_report(
        &self,
        report: &Map<String, Value>,
        meta: &Map<String, Value>,
        source: Source,
        now: OffsetDateTime,
        max_bytes: usize,
    ) -> anyhow::Result<()> {
        todo!()
    }

    /// The newest activity entries first, at most `limit`. Malformed lines are skipped.
    /// A regular file over this store's cap is refused before it is read; a missing, dangling, or
    /// other non-regular file is skipped. An oversized file is never a partial log.
    pub fn recent_activity(&self, limit: usize) -> anyhow::Result<Vec<ActivityEntry>> {
        todo!()
    }
}

// Shared file primitives (the bank and the resume index)

/// Run body under an advisory flock on path, waiting at most `wait`. The retry starts at
/// 1 ms, for the usual sub-millisecond write, and doubles to 64 ms, so a longer hold costs a few
/// wake-ups rather than one every 10 ms; no sleep runs past the deadline.
///
/// The lock's own failures are `BankError`; body's error passes through unchanged.
pub(crate) fn with_file_lock<T>(
    path: &Path,
    exclusive: bool,
    wait: Duration,
    what: &str,
    body: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    todo!()
}

/// Write data beside dest (mode 0600), fsync it, rename it over dest, and fsync the parent directory,
/// so a reader never sees half a file and crashes cannot lose the rename.
pub(crate) fn atomic_write(data: &[u8], dest: &Path, what: &str) -> Result<(), BankError> {
    todo!()
}
