//! What a run leaves behind in <state dir>/runs, and how the app keeps the logs of
//! the runs it starts. The run record side is vani's (cmd/vani/runhistory.go keeps
//! the newest 30 finished runs in runs/history/<id>.json and prunes them); the
//! manual log side is this app's, because this app opens manual.log
//! (`vani_process::launch` truncates it) and so is the one place that can keep the old one first.
//! The two never touch each other's files: vani prunes `*.json` named by run id,
//! this prunes `manual-<time>.log`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};
use time::OffsetDateTime;

/// The run files the Pipeline tab can open or reveal, only the ones that exist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunFiles {
    /// runs/manual.log: the output of the last run this app started. Absent
    /// until a run was started here; each run replaces it (the old one is kept
    /// in `history_folder`).
    pub manual_log: Option<PathBuf>,
    /// runs/last.json: the latest run's record, which `vani status` reads.
    pub record: Option<PathBuf>,
    /// runs/history: every finished run's record, and the logs this app rotated.
    pub history_folder: Option<PathBuf>,
}

impl RunFiles {
    pub fn is_empty(&self) -> bool {
        self.manual_log.is_none() && self.record.is_none() && self.history_folder.is_none()
    }

    pub fn record(state_dir: &str) -> PathBuf {
        Path::new(state_dir).join("runs").join("last.json")
    }

    pub fn history_folder(state_dir: &str) -> PathBuf {
        Path::new(state_dir).join("runs").join("history")
    }

    /// The files that exist now. An empty state folder name has none.
    pub fn existing(state_dir: &str) -> RunFiles {
        todo!()
    }
}

// MARK: - Keeping the previous manual run's log when the app starts the next one

/// Rotated logs kept; older ones are removed.
pub const MAX_KEPT: usize = 20;
/// Rotated logs kept together, and the largest one kept at all. A log is
/// some KB (vani prints bounded lines); this keeps a runaway one from
/// filling the disk.
pub const MAX_KEPT_BYTES: u64 = 8 << 20;

pub(crate) const PREFIX: &str = "manual-";
pub(crate) const SUFFIX: &str = ".log";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManualRunLogRotation {
    /// No log, an empty one, or something that is not a regular file (a
    /// symlink is refused when the next run opens it).
    NothingToKeep,
    /// The previous log, now at this path.
    Kept(PathBuf),
    /// The previous log was larger than the bound (this many bytes) and was
    /// removed, not kept.
    TooLarge(u64),
}

/// Moves runs/manual.log to runs/history/manual-<run id>.log when last.json
/// says that run wrote it (`run_id`), else to
/// runs/history/manual-<UTC time of its last write>.log, then prunes the rotated logs to `max_kept` and `max_bytes`. Call it just before
/// the next run opens the log. A rename that fails is an error: the run would
/// otherwise destroy the log it is meant to keep. Pruning that fails is
/// not (a leftover old log is harmless, and the next rotation prunes again).
pub fn rotate(
    state_dir: &str,
    max_kept: usize,
    max_bytes: u64,
) -> anyhow::Result<ManualRunLogRotation> {
    todo!()
}

/// Removes rotated logs past the newest `max_kept` or past `max_bytes` together;
/// the newest is kept whatever its size. Other files in the folder (vani's
/// run records) are never touched. Returns how many it removed and how many it
/// could not.
pub(crate) fn prune(folder: &Path, max_kept: usize, max_bytes: u64) -> (usize, usize) {
    todo!()
}

// MARK: - Which run wrote runs/manual.log
//
// Read from the run records vani keeps
// (runs/last.json and runs/history): the newest one that claims the file. The
// log is rotated just before the next run starts; vani records the log's path
// (`log`, from the VANI_RUN_LOG this app sets) and the run's `id`. Everything
// read here is lenient and bounded: an older vani's record has neither field,
// and a record that does not add up names no owner (the log then keeps its
// time-stamped name).

/// vani's maxRunRecord: a larger record reads as unknown.
pub(crate) const MAX_RECORD_BYTES: usize = 256 << 10;
/// How far a log's last write may fall outside the run's own span. The
/// record's times are the run's start and end; vani prints a few lines
/// after it writes the end, and the clocks are one machine's.
pub(crate) const SLACK: Duration = Duration::from_secs(60);
/// vani's maxRunHistoryScan: at most this many history files are looked at.
pub(crate) const MAX_SCANNED: usize = 200;

/// vani's runIDPattern (cmd/vani/runhistory.go),
/// `^[0-9]{8}T[0-9]{6}\.[0-9]{3}Z-[0-9]{1,10}$`. The id becomes part of a
/// file name, so it is checked here, not trusted from the file.
pub(crate) fn is_run_id(s: &str) -> bool {
    todo!()
}

/// The id of the run whose record says it wrote runs/manual.log, when the log
/// was last written during that run; `None` otherwise.
pub(crate) fn run_id(modified: Option<OffsetDateTime>, state_dir: &str) -> Option<String> {
    todo!()
}

/// The newest run (by run id, which sorts by start time) whose record claims
/// runs/manual.log, among last.json and the history. The newest, not
/// last.json's run: a scheduled run the daemon made since claims no log, and
/// the file is still the app run's before it.
pub(crate) fn newest_claimant(state_dir: &str) -> Option<(String, Map<String, Value>)> {
    todo!()
}

pub(crate) fn read_record(path: &Path) -> Option<Map<String, Value>> {
    todo!()
}
