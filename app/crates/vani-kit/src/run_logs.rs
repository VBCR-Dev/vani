//! What a run leaves behind in <state dir>/runs, and how the app keeps the logs of
//! the runs it starts. The run record side is vani's (cmd/vani/runhistory.go keeps
//! the newest 30 finished runs in runs/history/<id>.json and prunes them); the
//! manual log side is this app's, because this app opens manual.log
//! (`vani_process::launch` truncates it) and so is the one place that can keep the old one first.
//! The two never touch each other's files: vani prunes `*.json` named by run id,
//! this prunes `manual-<time>.log`.

use std::fs::{self, DirBuilder, File};
use std::io::{self, Read};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};
use time::{OffsetDateTime, UtcOffset};

use crate::bank_validator::BankError;
use crate::manual_run::ManualRunLauncher;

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
        if state_dir.is_empty() {
            return RunFiles::default();
        }
        let found = |path: PathBuf, folder: bool| {
            fs::metadata(&path)
                .is_ok_and(|m| m.is_dir() == folder)
                .then_some(path)
        };
        RunFiles {
            manual_log: found(ManualRunLauncher::log_url(state_dir), false),
            record: found(Self::record(state_dir), false),
            history_folder: found(Self::history_folder(state_dir), true),
        }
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
    let log = ManualRunLauncher::log_url(state_dir);
    let meta = match fs::symlink_metadata(&log) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(ManualRunLogRotation::NothingToKeep);
        }
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() {
        return Ok(ManualRunLogRotation::NothingToKeep);
    }
    if meta.len() == 0 {
        fs::remove_file(&log)?;
        return Ok(ManualRunLogRotation::NothingToKeep);
    }
    if meta.len() > max_bytes {
        fs::remove_file(&log)?;
        return Ok(ManualRunLogRotation::TooLarge(meta.len()));
    }
    let folder = RunFiles::history_folder(state_dir);
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&folder)?;

    let modified = meta.modified().ok().map(OffsetDateTime::from);
    let stamp = stamp(modified.unwrap_or_else(OffsetDateTime::now_utc));
    let named = |name: &str| folder.join(format!("{PREFIX}{name}{SUFFIX}"));
    // Anything there, a dangling link too, is a name already taken.
    let taken = |path: &Path| fs::symlink_metadata(path).is_ok();
    // A log that belongs to the run last.json records is named by that run's id,
    // which is the name `vani runs failures` looks for. A name already taken
    // (or a log no record claims) keeps the stamp name below, never overwriting.
    let mut dest = run_id(modified, state_dir)
        .map(|id| named(&id))
        .filter(|by_id| !taken(by_id))
        .unwrap_or_else(|| named(&stamp));
    // Two logs written in the same second: "~NN" sorts after the bare name, so newest stays last.
    let mut n = 2;
    while taken(&dest) {
        if n >= 100 {
            return Err(BankError::new(
                "cannot keep the previous run's log: too many logs from the same second",
                None,
            )
            .into());
        }
        dest = named(&format!("{stamp}~{n:02}"));
        n += 1;
    }
    fs::rename(&log, &dest)
        .map_err(|e| BankError::new(format!("cannot keep the previous run's log: {e}"), None))?;
    prune(&folder, max_kept, max_bytes);
    Ok(ManualRunLogRotation::Kept(dest))
}

/// Removes rotated logs past the newest `max_kept` or past `max_bytes` together;
/// the newest is kept whatever its size. Other files in the folder (vani's
/// run records) are never touched. Returns how many it removed and how many it
/// could not.
pub(crate) fn prune(folder: &Path, max_kept: usize, max_bytes: u64) -> (usize, usize) {
    let Ok(entries) = fs::read_dir(folder) else {
        return (0, 0);
    };
    let mut logs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .filter(|(name, _)| name.starts_with(PREFIX) && name.ends_with(SUFFIX))
        .collect();
    logs.sort_by(|a, b| b.0.cmp(&a.0));
    let (mut total, mut removed, mut failed) = (0u64, 0, 0);
    for (i, (_, path)) in logs.iter().enumerate() {
        let size = fs::symlink_metadata(path).map_or(0, |m| m.len());
        let with_it = total.saturating_add(size);
        if i < max_kept && (i == 0 || with_it <= max_bytes) {
            total = with_it;
        } else if fs::remove_file(path).is_ok() {
            removed += 1;
        } else {
            failed += 1;
        }
    }
    (removed, failed)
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
    fn digits(s: &str, len: RangeInclusive<usize>) -> bool {
        len.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
    }
    let parts = || {
        let (day, rest) = s.split_once('T')?;
        let (time, rest) = rest.split_once('.')?;
        let (millis, pid) = rest.split_once("Z-")?;
        Some([(day, 8..=8), (time, 6..=6), (millis, 3..=3), (pid, 1..=10)])
    };
    parts().is_some_and(|parts| parts.into_iter().all(|(s, len)| digits(s, len)))
}

/// The id of the run whose record says it wrote runs/manual.log, when the log
/// was last written during that run; `None` otherwise.
pub(crate) fn run_id(modified: Option<OffsetDateTime>, state_dir: &str) -> Option<String> {
    let modified = modified?;
    let (id, record) = newest_claimant(state_dir)?;
    let time = |key: &str| recorded_time(record.get(key));
    if modified < time("started_at")? - SLACK {
        return None;
    }
    if time("finished_at").is_some_and(|finished| modified > finished + SLACK) {
        return None;
    }
    Some(id)
}

/// The newest run (by run id, which sorts by start time) whose record claims
/// runs/manual.log, among last.json and the history. The newest, not
/// last.json's run: a scheduled run the daemon made since claims no log, and
/// the file is still the app run's before it.
pub(crate) fn newest_claimant(state_dir: &str) -> Option<(String, Map<String, Value>)> {
    let manual = ManualRunLauncher::log_url(state_dir);
    let claim = |record: Option<Map<String, Value>>| {
        let record = record?;
        let id = record
            .get("id")?
            .as_str()
            .filter(|id| is_run_id(id))?
            .to_owned();
        let log = record.get("log")?.as_str()?;
        same_file(Path::new(log), &manual).then_some((id, record))
    };
    let last = claim(read_record(&RunFiles::record(state_dir)));
    let folder = RunFiles::history_folder(state_dir);
    let mut names: Vec<String> = fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.strip_suffix(".json").is_some_and(is_run_id))
        .collect();
    names.sort_by(|a, b| b.cmp(a));
    // Names are sorted newest first, so the first claim is the newest in the history.
    let kept = names
        .iter()
        .take(MAX_SCANNED)
        .find_map(|name| claim(read_record(&folder.join(name))));
    match (last, kept) {
        (Some(last), Some(kept)) => Some(if kept.0 > last.0 { kept } else { last }),
        (last, kept) => last.or(kept),
    }
}

pub(crate) fn read_record(path: &Path) -> Option<Map<String, Value>> {
    // Never a pipe or a device, whose open or read could wait for ever.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut json = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_RECORD_BYTES as u64 + 1)
        .read_to_end(&mut json)
        .ok()?;
    if json.len() > MAX_RECORD_BYTES {
        return None;
    }
    serde_json::from_slice(&json).ok()
}

fn same_file(a: &Path, b: &Path) -> bool {
    let resolved = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    a.is_absolute() && resolved(a) == resolved(b)
}

/// An RFC 3339 time as Go writes it, to the second: the fraction is dropped,
/// which the slack absorbs.
fn recorded_time(value: Option<&Value>) -> Option<OffsetDateTime> {
    let at = crate::jobs::rfc3339::parse(value?.as_str()?)?;
    at.replace_nanosecond(0).ok()
}

/// "20261014T174640Z", in UTC.
fn stamp(at: OffsetDateTime) -> String {
    let at = at.to_offset(UtcOffset::UTC);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

#[cfg(test)]
mod tests;
