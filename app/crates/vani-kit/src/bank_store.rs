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
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::bank::{Answer, Bank, MAX_BANK_BYTES, iso_now};
use crate::bank_validator::{self, BankError};
use crate::sqlite_bank_store::{
    SQLiteBankStore, SQLiteBankStorePatchResult, SQLiteBankStoreStoreError,
};
use crate::wire::without_byte_order_mark;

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
    Stored {
        rev: i64,
        dropped_secret: usize,
    },
    /// Someone else wrote first; this is what they wrote.
    Conflict(Snapshot),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReplaceResult {
    Stored {
        snapshot: Snapshot,
        dropped_secret: usize,
    },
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
        [Source::Chrome, Source::Safari, Source::App]
            .into_iter()
            .find(|s| s.raw_value() == raw)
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
        Self {
            at,
            counts,
            event,
            host,
            source,
        }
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
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

pub fn leaf(path: &Path) -> PathProbeLeaf {
    let listed = match fs::symlink_metadata(path) {
        Ok(listed) => listed,
        Err(e) if e.kind() == ErrorKind::NotFound => return PathProbeLeaf::Absent,
        Err(_) => return PathProbeLeaf::Unavailable,
    };
    let described = if listed.is_symlink() {
        match fs::metadata(path) {
            Ok(followed) => followed,
            Err(e) if e.kind() == ErrorKind::NotFound => return PathProbeLeaf::DanglingLink,
            Err(_) => return PathProbeLeaf::Unavailable,
        }
    } else {
        listed
    };
    if described.is_file() {
        PathProbeLeaf::Regular(i64::try_from(described.len()).unwrap_or(i64::MAX))
    } else {
        PathProbeLeaf::NotRegular
    }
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

/// What messages call bank.pre-import.json.
const BACKUP: &str = "the pre-import bank backup";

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

    pub fn new(
        directory: impl Into<PathBuf>,
        max_activity_bytes: usize,
        lock_wait: Duration,
    ) -> Self {
        let directory = directory.into();
        let sqlite = SQLiteBankStore::new(directory.clone()).ok();
        Self {
            directory,
            max_activity_bytes,
            lock_wait,
            sqlite,
        }
    }

    /// The store in the App Group container shared by the app and both browser extensions.
    pub fn shared() -> anyhow::Result<BankStore> {
        Ok(Self::new(
            crate::app_group::store_directory()?,
            Self::DEFAULT_MAX_ACTIVITY_BYTES,
            Self::DEFAULT_LOCK_WAIT,
        ))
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

    fn rotated_activity_url(&self) -> PathBuf {
        self.directory.join("activity.1.jsonl")
    }

    pub fn activity_stamp(&self) -> BankStoreActivityStamp {
        let mut stamp = BankStoreActivityStamp::default();
        for path in [self.activity_url(), self.rotated_activity_url()] {
            let about = fs::symlink_metadata(path).ok();
            stamp
                .sizes
                .push(about.as_ref().and_then(|a| i64::try_from(a.len()).ok()));
            stamp.modified.push(
                about
                    .and_then(|a| a.modified().ok())
                    .map(OffsetDateTime::from),
            );
        }
        stamp
    }

    pub fn bank_stamp(&self) -> BankStoreBankStamp {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let Ok(about) = fs::metadata(self.bank_url()) else {
                return BankStoreBankStamp::default();
            };
            BankStoreBankStamp {
                size: i64::try_from(about.len()).ok(),
                modified_nanoseconds: about
                    .mtime()
                    .checked_mul(1_000_000_000)
                    .and_then(|n| n.checked_add(about.mtime_nsec())),
                inode: Some(about.ino()),
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
            };
            let Ok(file) = File::open(self.bank_url()) else {
                return BankStoreBankStamp::default();
            };
            // SAFETY: all zeros is a valid BY_HANDLE_FILE_INFORMATION, and the handle is open while `file` lives.
            let about = unsafe {
                let mut about: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
                if GetFileInformationByHandle(file.as_raw_handle(), &mut about) == 0 {
                    return BankStoreBankStamp::default();
                }
                about
            };
            let wide = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
            let ticks = wide(
                about.ftLastWriteTime.dwHighDateTime,
                about.ftLastWriteTime.dwLowDateTime,
            );
            BankStoreBankStamp {
                size: i64::try_from(wide(about.nFileSizeHigh, about.nFileSizeLow)).ok(),
                // FILETIME counts 100 ns from 1601.
                modified_nanoseconds: i64::try_from(ticks)
                    .ok()
                    .and_then(|t| t.checked_sub(116_444_736_000_000_000))
                    .and_then(|t| t.checked_mul(100)),
                inode: Some(wide(about.nFileIndexHigh, about.nFileIndexLow)),
            }
        }
    }

    pub fn read(&self) -> anyhow::Result<Snapshot> {
        self.with_lock(false, || self.read_unlocked())
    }

    pub fn put(&self, base_rev: i64, raw: &Value) -> anyhow::Result<PutResult> {
        let checked = bank_validator::validate(raw)?;
        self.with_lock(true, || {
            let current = self.read_unlocked()?;
            if current.rev != base_rev {
                return Ok(PutResult::Conflict(current));
            }
            let stored = self.write_next(&current, checked.bank)?;
            Ok(PutResult::Stored {
                rev: stored.rev,
                dropped_secret: checked.dropped_secret,
            })
        })
    }

    pub fn put_bank(&self, base_rev: i64, bank: &Bank) -> anyhow::Result<PutResult> {
        self.put(base_rev, &bank.json_object()?)
    }

    /// Read, change and write under one lock, for the app's own edits.
    pub fn update(
        &self,
        change: impl FnOnce(&mut Bank) -> anyhow::Result<()>,
    ) -> anyhow::Result<Snapshot> {
        self.with_lock(true, || {
            let current = self.read_unlocked()?;
            let mut bank = current.bank.clone();
            change(&mut bank)?;
            let checked = bank_validator::validate_bank(&bank)?;
            self.write_next(&current, checked.bank)
        })
    }

    /// Clear all saved answers while preserving settings, bumping the revision so browser
    /// extensions observe the empty bank, and removing any pre-import backup. A backup that
    /// cannot be removed is a `BankStoreBackupNotRemoved` after the bank was cleared.
    pub fn clear_bank(&self) -> anyhow::Result<Snapshot> {
        self.with_lock(true, || {
            let current = self.read_unlocked()?;
            let empty = Bank::new(BTreeMap::new(), current.bank.settings.clone());
            let snapshot = self.write_next(&current, empty)?;
            self.remove_pre_import_backup_unlocked(&snapshot)?;
            Ok(snapshot)
        })
    }

    /// Remove the activity log files (`activity.jsonl` and rotated `activity.1.jsonl`) under lock.
    /// Returns the log's stamp taken under that lock: the stamp of the empty log, so an entry
    /// appended after the lock is released changes it and is read on the next refresh.
    pub fn clear_activity(&self) -> anyhow::Result<BankStoreActivityStamp> {
        self.with_lock(true, || {
            for path in [self.activity_url(), self.rotated_activity_url()] {
                if path.exists() {
                    remove_item(&path)?;
                }
            }
            Ok(self.activity_stamp())
        })
    }

    /// Read the raw activity log (`activity.1.jsonl` followed by `activity.jsonl`) under shared lock.
    pub fn export_activity_data(&self) -> anyhow::Result<Vec<u8>> {
        self.with_lock(false, || {
            // A log that exists but cannot be read is an error, never a shorter export presented as the whole log.
            let mut out = Vec::new();
            for path in [self.rotated_activity_url(), self.activity_url()] {
                if path.exists() {
                    out.extend(fs::read(path)?);
                }
            }
            Ok(out)
        })
    }

    /// True when a pre-import backup file is present in the store directory.
    pub fn has_pre_import_backup(&self) -> bool {
        matches!(
            leaf(&self.pre_import_backup_url()),
            PathProbeLeaf::Regular(_)
        )
    }

    /// Atomically save a single pre-import backup copy of the current bank (`bank.pre-import.json`,
    /// overwriting any earlier backup so disk usage stays bounded) and replace `bank.json` with
    /// `incoming` under the exclusive store lock. When `base_rev` is supplied and another process
    /// wrote first, returns `Conflict(current)` without modifying `bank.json` or the backup.
    pub fn replace_with_backup(
        &self,
        incoming: &Bank,
        base_rev: Option<i64>,
    ) -> anyhow::Result<ReplaceResult> {
        self.with_lock(true, || {
            let current = self.read_unlocked()?;
            if base_rev.is_some_and(|base| base != current.rev) {
                return Ok(ReplaceResult::Conflict(current));
            }
            let checked = bank_validator::validate_bank(incoming)?;
            self.write_file_unlocked(&current, &self.pre_import_backup_url(), BACKUP)?;
            let snapshot = self.write_next(&current, checked.bank)?;
            Ok(ReplaceResult::Stored {
                snapshot,
                dropped_secret: checked.dropped_secret,
            })
        })
    }

    /// Restore the bank from the pre-import backup under the exclusive lock, bumping the revision
    /// so browser extensions observe the restored bank, and remove the backup file once restored.
    pub fn restore_pre_import_backup(&self) -> anyhow::Result<Snapshot> {
        self.with_lock(true, || {
            let backup = read_stored_file_unlocked(&self.pre_import_backup_url(), BACKUP, false)?;
            let current = self.read_unlocked()?;
            let snapshot = self.write_next(&current, backup.bank)?;
            let removal = self.remove_pre_import_backup_unlocked(&snapshot);
            sync_directory(&self.directory);
            removal?;
            Ok(snapshot)
        })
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
        self.with_lock(true, || {
            let current = self.read_unlocked()?;
            if base_rev.is_some_and(|base| base != current.rev) {
                return Err(SQLiteBankStoreStoreError::Conflict(current.rev).into());
            }
            let (kept, dropped_secret) = SQLiteBankStore::screen(upsert);
            let mut bank = current.bank.clone();
            for key in delete_keys {
                bank.answers.remove(key);
            }
            for a in kept {
                bank.answers.insert(a.key.clone(), a);
            }
            // Rows the bank cannot hold are refused here; writing them would leave bank.json unreadable.
            let checked = bank_validator::validate_bank(&bank)?;
            let next = self.write_next(&current, checked.bank)?;
            Ok(SQLiteBankStorePatchResult {
                rev: next.rev,
                dropped_secret,
            })
        })
    }

    /// Move an unreadable bank aside (bank.corrupt-<time>.json) so the app can start fresh. Never deletes it.
    pub fn quarantine_corrupt_bank(&self) -> anyhow::Result<Option<PathBuf>> {
        self.with_lock(true, || {
            let bank = self.bank_url();
            if !bank.exists() || self.read_unlocked().is_ok() {
                return Ok(None);
            }
            let stamp = iso_now(OffsetDateTime::now_utc()).replace(':', "-");
            let dest = self.directory.join(format!("bank.corrupt-{stamp}.json"));
            if !is_absent(&dest) {
                return Err(BankError::new(
                    "an earlier corrupt bank already has this name; try again",
                    None,
                )
                .into());
            }
            fs::rename(bank, &dest)?;
            sync_directory(&self.directory);
            Ok(Some(dest))
        })
    }

    pub fn log(&self, entry: &ActivityEntry) -> anyhow::Result<()> {
        let mut line = sorted_json(entry)?;
        line.push(b'\n');
        self.with_lock(true, || {
            self.append_rotating(
                &line,
                &self.activity_url(),
                &self.rotated_activity_url(),
                self.max_activity_bytes,
            )
        })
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
        let line = crate::fill_reports::line(report, meta, source, now)?;
        let path = self.directory.join("fill-reports.jsonl");
        ensure_private_directory(&self.directory)?;
        with_file_lock(
            &self.directory.join("fill-reports.lock"),
            true,
            self.lock_wait,
            "the fill report log",
            || {
                // Not `leaf`: that one follows a link to a regular file and calls it regular.
                match fs::symlink_metadata(&path) {
                    Ok(about) if about.is_file() => {}
                    Ok(_) => {
                        return Err(BankError::new(
                            "fill-reports.jsonl is not a regular file",
                            None,
                        )
                        .into());
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(BankError::new(
                            format!("cannot inspect fill-reports.jsonl: {}", os_message(&e)),
                            None,
                        )
                        .into());
                    }
                }
                self.append_rotating(
                    &line,
                    &path,
                    &self.directory.join("fill-reports.1.jsonl"),
                    max_bytes,
                )
            },
        )
    }

    /// The newest activity entries first, at most `limit`. Malformed lines are skipped.
    /// A regular file over this store's cap is refused before it is read; a missing, dangling, or
    /// other non-regular file is skipped. An oversized file is never a partial log.
    pub fn recent_activity(&self, limit: usize) -> anyhow::Result<Vec<ActivityEntry>> {
        self.with_lock(false, || {
            let files = [self.activity_url(), self.rotated_activity_url()];
            let cap = self.max_activity_bytes;
            for file in &files {
                if matches!(leaf(file), PathProbeLeaf::Regular(bytes) if usize::try_from(bytes).is_ok_and(|b| b > cap)) {
                    return Err(BankError::new(format!("activity log is larger than {cap} bytes"), None).into());
                }
            }
            let mut out = Vec::new();
            for file in &files {
                if !matches!(leaf(file), PathProbeLeaf::Regular(_)) {
                    continue;
                }
                let Ok(data) = fs::read(file) else { continue };
                for line in data.split(|b| *b == b'\n').rev().filter(|l| !l.is_empty()) {
                    if out.len() >= limit {
                        return Ok(out);
                    }
                    out.extend(decode_activity(line));
                }
            }
            Ok(out)
        })
    }

    // Unlocked primitives (callers hold the lock)

    fn with_lock<T>(
        &self,
        exclusive: bool,
        body: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        ensure_private_directory(&self.directory)?;
        with_file_lock(
            &self.lock_url(),
            exclusive,
            self.lock_wait,
            "the answer bank",
            body,
        )
    }

    fn read_unlocked(&self) -> anyhow::Result<Snapshot> {
        read_stored_file_unlocked(&self.bank_url(), "the stored answer bank", true)
    }

    /// Write `bank`, already validated, as the revision after `current`, and bring the mirror to it.
    fn write_next(&self, current: &Snapshot, bank: Bank) -> anyhow::Result<Snapshot> {
        let rev = current.rev.checked_add(1).ok_or_else(|| {
            BankError::new("the answer bank's revision cannot go any higher", None)
        })?;
        let next = Snapshot::new(rev, bank);
        self.write_file_unlocked(&next, &self.bank_url(), "the answer bank")?;
        self.mirror(&next);
        Ok(next)
    }

    fn write_file_unlocked(&self, file: &Snapshot, path: &Path, what: &str) -> anyhow::Result<()> {
        let data = sorted_json(&StoredFile {
            bank: &file.bank,
            rev: file.rev,
        })?;
        Ok(atomic_write(&data, path, what)?)
    }

    /// Bring the SQLite mirror to the snapshot just written to bank.json.
    /// A failure leaves bank.json authoritative and is noted on stderr, with no bank content;
    /// the next write resyncs again, so it never fails the user's write.
    fn mirror(&self, snapshot: &Snapshot) {
        if let Some(Err(e)) = self.sqlite.as_ref().map(|s| s.resync(snapshot)) {
            note_on_stderr(&format!(
                "vani: bank.sqlite mirror not updated ({e}); bank.json is unaffected"
            ));
        }
    }

    /// Remove the pre-import backup; one that is already gone counts as removed.
    fn remove_pre_import_backup_unlocked(
        &self,
        after: &Snapshot,
    ) -> Result<(), BankStoreBackupNotRemoved> {
        let path = self.pre_import_backup_url();
        match remove_item(&path) {
            // One that cannot be looked at may still be there, so only a path that is truly absent is gone.
            Err(e) if !is_absent(&path) => Err(BankStoreBackupNotRemoved {
                snapshot: after.clone(),
                reason: os_message(&e),
            }),
            _ => Ok(()),
        }
    }

    /// Append one line to path, first moving a file that the line would push past max_bytes to `old` (one
    /// previous generation, replaced). The file is created and kept mode 0600 and fsynced. The caller holds
    /// the lock for path and has made the directory.
    fn append_rotating(
        &self,
        line: &[u8],
        path: &Path,
        old: &Path,
        max_bytes: usize,
    ) -> anyhow::Result<()> {
        let size = fs::symlink_metadata(path)
            .ok()
            .and_then(|a| usize::try_from(a.len()).ok());
        if size.is_some_and(|size| size.saturating_add(line.len()) > max_bytes) {
            let _ = remove_item(old);
            fs::rename(path, old)?;
            let _ = set_mode(old, 0o600);
            sync_directory(&self.directory);
        }
        if !path.exists() {
            private_file_options()
                .append(true)
                .create(true)
                .open(path)
                .map_err(|_| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    BankError::new(format!("cannot create {name}"), None)
                })?;
        }
        let _ = set_mode(path, 0o600);
        let mut file = private_file_options().append(true).open(path)?;
        file.write_all(line)?;
        let _ = full_sync(&file);
        Ok(())
    }
}

/// One log line, or None for a line this app cannot read.
fn decode_activity(line: &[u8]) -> Option<ActivityEntry> {
    let value: Value = serde_json::from_slice(line).ok()?;
    // serde would also read a struct from an array.
    if !value.is_object() {
        return None;
    }
    ActivityEntry::deserialize(crate::wire::whole_numbers(&value).as_ref()).ok()
}

/// `what` names the file in the refusals.
fn read_stored_file_unlocked(
    path: &Path,
    what: &str,
    empty_if_absent: bool,
) -> anyhow::Result<Snapshot> {
    let refused = |why: String| anyhow::Error::from(BankError::new(why, None));
    let absent = || {
        if empty_if_absent {
            Ok(Snapshot::new(0, Bank::empty()))
        } else {
            Err(refused(format!("{what} is not available")))
        }
    };
    let dangling = || {
        refused(format!(
            "{what} is unreadable (a link to a missing file); it was left untouched"
        ))
    };
    let unreadable = || refused(format!("{what} is unreadable; it was left untouched"));
    // Size and type come from lstat (stat only to follow a symlink). The body is not read until
    // the file is a regular file within MAX_BANK_BYTES, matching the validator's `>` check.
    match leaf(path) {
        PathProbeLeaf::Absent => return absent(),
        PathProbeLeaf::DanglingLink => return Err(dangling()),
        PathProbeLeaf::NotRegular | PathProbeLeaf::Unavailable => return Err(unreadable()),
        PathProbeLeaf::Regular(bytes)
            if usize::try_from(bytes).is_ok_and(|b| b > MAX_BANK_BYTES) =>
        {
            return Err(refused(format!(
                "{what} is larger than {MAX_BANK_BYTES} bytes; it was left untouched"
            )));
        }
        PathProbeLeaf::Regular(_) => {}
    }
    let data = match fs::read(path) {
        Ok(data) => data,
        // Only a path that is truly absent is a bank never written. A dangling symlink answers
        // "no such file" too, but something is there: it is unreadable, and writing would replace it.
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return if is_absent(path) {
                absent()
            } else {
                Err(dangling())
            };
        }
        Err(e) => return Err(e.into()),
    };
    let stored: Option<Value> = serde_json::from_slice(without_byte_order_mark(&data)).ok();
    let stored = stored.as_ref().and_then(Value::as_object);
    let rev = stored
        .and_then(|o| bank_validator::strict_int(o.get("rev")))
        .filter(|rev| *rev >= 0);
    let (Some(rev), Some(raw)) = (rev, stored.and_then(|o| o.get("bank"))) else {
        return Err(unreadable());
    };
    let checked = bank_validator::validate(raw)
        .map_err(|e| refused(format!("{what} is invalid ({e}); it was left untouched")))?;
    Ok(Snapshot::new(rev, checked.bank))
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
    let cannot = |verb: &str, e: &std::io::Error| {
        BankError::new(format!("cannot {verb} {what}: {}", os_message(e)), None)
    };
    let file = private_file_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| cannot("open the lock for", &e))?;
    let _ = set_mode(path, 0o600);
    let started = Instant::now();
    let mut backoff = Duration::from_millis(1);
    loop {
        match if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        } {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Interrupted => {}
            Err(TryLockError::Error(e)) => return Err(cannot("lock", &e).into()),
        }
        let left = wait.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(
                BankError::new(format!("{what} is locked by another process"), None).into(),
            );
        }
        std::thread::sleep(backoff.min(left));
        backoff = (backoff * 2).min(Duration::from_millis(64));
    }
    let result = body();
    let _ = file.unlock();
    result
}

/// Write data beside dest (mode 0600), fsync it, rename it over dest, and fsync the parent directory,
/// so a reader never sees half a file and crashes cannot lose the rename.
pub fn atomic_write(data: &[u8], dest: &Path, what: &str) -> Result<(), BankError> {
    let failed = |verb: &str, rest: &str, e: &std::io::Error| {
        BankError::new(
            format!("cannot {verb} {what}{rest}: {}", os_message(e)),
            None,
        )
    };
    let directory = dest.parent().unwrap_or(Path::new("."));
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let temp = directory.join(format!(".{name}.{}.tmp", unique_name()));
    let mut file = private_file_options()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| failed("write", "", &e))?;
    let _ = set_mode(&temp, 0o600);
    let written = file
        .write_all(data)
        .map_err(|e| failed("write", "", &e))
        .and_then(|()| full_sync(&file).map_err(|e| failed("sync", " temp file", &e)));
    let closed = close_file(file).map_err(|e| failed("close", " temp file", &e));
    let done = written
        .and(closed)
        .and_then(|()| fs::rename(&temp, dest).map_err(|e| failed("replace", "", &e)));
    if done.is_err() {
        let _ = fs::remove_file(&temp);
        return done;
    }
    sync_directory(directory);
    Ok(())
}

/// The fixed notes the stores leave for whoever reads this process's stderr. A stderr that is closed is
/// no reason to fail (`eprintln!` would panic).
pub(crate) fn note_on_stderr(line: &str) {
    #[cfg(test)]
    tests::NOTES.with_borrow_mut(|notes| notes.push_str(&format!("{line}\n")));
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// The system's own words for an error, without Rust's "(os error N)".
pub(crate) fn os_message(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.find(" (os error ") {
        Some(end) if e.raw_os_error().is_some() => text[..end].to_owned(),
        _ => text,
    }
}

/// Permission bits, where the system has them.
pub(crate) fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Make `path`, and what is missing above it, for this user only. One that exists is left as it is.
pub(crate) fn make_private_directory(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// `make_private_directory`, and one that exists is tightened to 0700.
pub(crate) fn ensure_private_directory(path: &Path) -> std::io::Result<()> {
    make_private_directory(path)?;
    let _ = set_mode(path, 0o700);
    Ok(())
}

/// Options that create a file for this user only and do not touch the mode of one that exists.
pub(crate) fn private_file_options() -> fs::OpenOptions {
    #[cfg(unix)]
    {
        let mut options = fs::OpenOptions::new();
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
    }
    #[cfg(not(unix))]
    fs::OpenOptions::new()
}

/// Remove a file, a link (never what it points at) or a folder and what is in it.
pub(crate) fn remove_item(path: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// A random name in the shape of a UUID.
pub(crate) fn unique_name() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let random = || RandomState::new().build_hasher().finish();
    let (a, b) = (random(), random());
    format!(
        "{:08X}-{:04X}-4{:03X}-{:04X}-{:012X}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xfff,
        (b >> 48) & 0x3fff | 0x8000,
        b & 0xffff_ffff_ffff
    )
}

/// Compact JSON with every object's keys sorted and slashes as they are, as the stores write it.
pub(crate) fn sorted_json<T: Serialize>(value: &T) -> serde_json::Result<Vec<u8>> {
    let mut value = serde_json::to_value(value)?;
    value.sort_all_objects();
    serde_json::to_vec(&value)
}

/// To the disk itself: macOS's fsync stops at the drive's cache, so F_FULLFSYNC comes first there.
fn full_sync(file: &File) -> std::io::Result<()> {
    let synced = file.sync_all();
    #[cfg(target_os = "macos")]
    if synced.is_err() {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open for as long as `file` is borrowed.
        if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
            return Ok(());
        }
    }
    synced
}

/// So a crash cannot lose a rename in it. Best effort: Windows opens no folder this way.
fn sync_directory(path: &Path) {
    if let Ok(dir) = File::open(path) {
        let _ = full_sync(&dir);
    }
}

/// Close, and say when the system reports an earlier write as lost only now.
fn close_file(file: File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::IntoRawFd;
        // SAFETY: into_raw_fd hands over the only owner of an open descriptor.
        if unsafe { libc::close(file.into_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(unix))]
    drop(file);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
