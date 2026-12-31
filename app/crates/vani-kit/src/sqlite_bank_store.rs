//! Port of `macos/Sources/VaniApplyKit/SQLiteBankStore.swift`.
//!
//! SQLite-backed storage for the answer bank in the shared App Group container.
//! Replaces monolithic JSON serialization with granular indexed lookups and
//! row-level atomic mutations while preserving atomic CAS snapshot semantics.
//! macOS links the system's libsqlite3; elsewhere the engine is compiled in.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Row};
use serde_json::Value;

use crate::bank::{Answer, Bank, FieldKind, MAX_BANK_BYTES, Sensitivity, Settings};
use crate::bank_store::{
    PathProbeLeaf, PutResult, Snapshot, ensure_private_directory, leaf, note_on_stderr,
    private_file_options, set_mode,
};
use crate::bank_validator::{self, BankError};
use crate::classifier;
use crate::wire::without_byte_order_mark;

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
        let directory = directory.into();
        let store = Self {
            database_url: directory.join("bank.sqlite"),
            directory,
        };
        let opened = store.init_schema_and_migrate();
        store.tighten_file_permissions();
        opened.map(|()| store)
    }

    fn tighten_file_permissions(&self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.database_url.clone().into_os_string();
            path.push(suffix);
            let _ = set_mode(Path::new(&path), 0o600);
        }
    }

    fn open(&self) -> anyhow::Result<Connection> {
        ensure_private_directory(&self.directory)?;
        // Made here, so that SQLite never creates it under the umask alone.
        let _ = private_file_options()
            .append(true)
            .create(true)
            .open(&self.database_url);
        let failed = |e: rusqlite::Error| SQLiteBankStoreStoreError::OpenFailed(e.to_string());
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_FULL_MUTEX;
        let db = Connection::open_with_flags(&self.database_url, flags).map_err(failed)?;
        db.busy_timeout(BUSY_TIMEOUT).map_err(failed)?;
        self.tighten_file_permissions();
        Ok(db)
    }

    fn init_schema_and_migrate(&self) -> anyhow::Result<()> {
        let db = self.open()?;
        execute(&db, SCHEMA)?;
        execute(
            &db,
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('rev', '0');",
        )?;
        let rows: i64 = db
            .query_row("SELECT COUNT(*) FROM answers;", [], |row| row.get(0))
            .map_err(prepare_failed)?;
        let json = self.directory.join("bank.json");
        if rows == 0 && json.exists() {
            migrate_from_json(&json, &db)?;
        }
        Ok(())
    }

    // Revision management

    pub fn current_revision(&self) -> anyhow::Result<i64> {
        Ok(revision(&self.open()?)?)
    }

    // Public read / snapshot API (CAS and backward compatibility)

    pub fn read(&self) -> anyhow::Result<Snapshot> {
        Ok(read_snapshot(&self.open()?)?)
    }

    pub fn put(&self, base_rev: i64, raw: &Value) -> anyhow::Result<PutResult> {
        let checked = bank_validator::validate(raw)?;
        let db = self.open()?;
        let result = in_transaction(&db, || {
            if revision(&db)? != base_rev {
                return Ok(PutResult::Conflict(read_snapshot(&db)?));
            }
            replace_everything(&checked.bank, &db)?;
            Ok(PutResult::Stored {
                rev: bump_revision(&db)?,
                dropped_secret: checked.dropped_secret,
            })
        });
        self.tighten_file_permissions();
        result
    }

    /// Replace every row with the snapshot and set the revision to the snapshot's, in one transaction.
    /// This is how the mirror is brought back in line with bank.json; `put` is a compare-and-swap
    /// and would refuse exactly when the mirror has drifted.
    pub fn resync(&self, snapshot: &Snapshot) -> anyhow::Result<()> {
        let db = self.open()?;
        let result = in_transaction(&db, || {
            replace_everything(&snapshot.bank, &db)?;
            Ok(set_revision(&db, snapshot.rev)?)
        });
        self.tighten_file_permissions();
        result
    }

    // Granular patch API (row-level delta updates)

    /// The rule for rows arriving in a patch: a secret row is dropped and counted; the rest keep the
    /// classifier's sensitivity. One owner, so the SQLite and bank.json paths cannot drift apart.
    ///
    /// Returns the kept rows and the number of secrets dropped.
    pub(crate) fn screen(upsert: &[Answer]) -> (Vec<Answer>, usize) {
        let mut kept = Vec::new();
        let mut dropped_secret = 0;
        for a in upsert {
            let label = std::iter::once(&a.key)
                .chain(&a.labels)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            match classifier::classify(a.kind, &label, "", "") {
                Sensitivity::Secret => dropped_secret += 1,
                sensitivity => kept.push(Answer {
                    sensitivity,
                    ..a.clone()
                }),
            }
        }
        (kept, dropped_secret)
    }

    /// A stale `base_rev` is `SQLiteBankStoreStoreError::Conflict`.
    pub fn patch(
        &self,
        upsert: &[Answer],
        delete_keys: &[String],
        base_rev: Option<i64>,
    ) -> anyhow::Result<SQLiteBankStorePatchResult> {
        let (kept, dropped_secret) = Self::screen(upsert);
        let db = self.open()?;
        let result = in_transaction(&db, || {
            let current = revision(&db)?;
            if base_rev.is_some_and(|base| base != current) {
                return Err(SQLiteBankStoreStoreError::Conflict(current).into());
            }
            for key in delete_keys {
                delete_answer(key, &db)?;
            }
            for answer in &kept {
                insert_or_replace_answer(answer, &db)?;
            }
            Ok(SQLiteBankStorePatchResult {
                rev: bump_revision(&db)?,
                dropped_secret,
            })
        });
        self.tighten_file_permissions();
        result
    }
}

fn execute_failed(e: rusqlite::Error) -> SQLiteBankStoreStoreError {
    SQLiteBankStoreStoreError::ExecuteFailed(e.to_string())
}

fn prepare_failed(e: rusqlite::Error) -> SQLiteBankStoreStoreError {
    SQLiteBankStoreStoreError::PrepareFailed(e.to_string())
}

fn execute(db: &Connection, sql: &str) -> Result<(), SQLiteBankStoreStoreError> {
    db.execute_batch(sql).map_err(execute_failed)
}

fn run(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<(), SQLiteBankStoreStoreError> {
    db.prepare_cached(sql)
        .map_err(prepare_failed)?
        .execute(params)
        .map_err(execute_failed)?;
    Ok(())
}

/// Run body in one write transaction: committed when it succeeds, else rolled back whole.
fn in_transaction<T>(
    db: &Connection,
    body: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    execute(db, "BEGIN IMMEDIATE TRANSACTION;")?;
    let result = body().and_then(|done| {
        execute(db, "COMMIT;")?;
        Ok(done)
    });
    if result.is_err() {
        let _ = execute(db, "ROLLBACK;");
    }
    result
}

// Schema initialization and migration

fn migrate_from_json(path: &Path, db: &Connection) -> anyhow::Result<()> {
    match leaf(path) {
        PathProbeLeaf::Regular(bytes)
            if usize::try_from(bytes).is_ok_and(|b| b > MAX_BANK_BYTES) =>
        {
            return Err(BankError::new(
                format!("bank file is larger than {MAX_BANK_BYTES} bytes"),
                None,
            )
            .into());
        }
        PathProbeLeaf::Regular(_) => {}
        PathProbeLeaf::Absent
        | PathProbeLeaf::DanglingLink
        | PathProbeLeaf::NotRegular
        | PathProbeLeaf::Unavailable => return Ok(()),
    }
    let Ok(data) = std::fs::read(path) else {
        return Ok(());
    };
    let Ok(Value::Object(stored)) = serde_json::from_slice::<Value>(without_byte_order_mark(&data))
    else {
        return Ok(());
    };
    let bare;
    let raw_bank = match stored.get("bank") {
        Some(bank) => bank,
        None => {
            bare = Value::Object(stored.clone());
            &bare
        }
    };
    let Ok(checked) = bank_validator::validate(raw_bank) else {
        return Ok(());
    };
    // An absent rev is a bare bank (1); a present one that is not an integer is not migrated.
    let rev = match stored.get("rev") {
        None => 1,
        raw => match bank_validator::strict_int(raw) {
            Some(rev) if rev >= 0 => rev,
            _ => return Ok(()),
        },
    };
    in_transaction(db, || {
        set_revision(db, rev)?;
        write_settings(&checked.bank.settings, db)?;
        // validate already stored 0 for a counter past i32::MAX, but the file still has the raw
        // number until the next save. Inserting that 0 would claim the mirror matches the file.
        // Skip the row and say so; a later save writes the zeroed bank and mirrors it.
        let raw_answers = raw_bank.get("answers");
        for (key, answer) in &checked.bank.answers {
            if mirror_counter_overflows(raw_answers.and_then(|a| a.get(key))) {
                note_mirror_counter_skipped();
                continue;
            }
            insert_or_replace_answer(answer, db)?;
        }
        Ok(())
    })
}

fn mirror_counter_overflows(raw: Option<&Value>) -> bool {
    raw.is_some_and(|row| {
        bank_validator::exceeds_mirror_counter(row.get("uses"))
            || bank_validator::exceeds_mirror_counter(row.get("fills"))
    })
}

/// Fixed text only: no answer key, value, or counter.
fn note_mirror_counter_skipped() {
    note_on_stderr(
        "vani: bank.sqlite mirror skipped a row whose counter does not fit; bank.json is unaffected",
    );
}

// Revision

fn revision(db: &Connection) -> Result<i64, SQLiteBankStoreStoreError> {
    let text = db
        .query_row("SELECT value FROM meta WHERE key = 'rev';", [], |row| {
            text(row, 0)
        })
        .optional()
        .map_err(prepare_failed)?;
    Ok(text.flatten().and_then(|t| t.parse().ok()).unwrap_or(0))
}

fn set_revision(db: &Connection, rev: i64) -> Result<(), SQLiteBankStoreStoreError> {
    run(
        db,
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('rev', ?);",
        [rev.to_string()],
    )
}

fn bump_revision(db: &Connection) -> Result<i64, SQLiteBankStoreStoreError> {
    let rev = revision(db)?.checked_add(1).ok_or_else(|| {
        SQLiteBankStoreStoreError::Corrupt("the revision cannot go any higher".to_owned())
    })?;
    set_revision(db, rev)?;
    Ok(rev)
}

// Settings

fn write_settings(settings: &Settings, db: &Connection) -> anyhow::Result<()> {
    let hosts = serde_json::to_string(&settings.disabled_hosts)?;
    let capture = if settings.capture_self_id { "1" } else { "0" };
    run(
        db,
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('captureSelfId', ?), ('disabledHosts', ?);",
        [capture, hosts.as_str()],
    )?;
    Ok(())
}

fn read_settings(db: &Connection) -> Result<Settings, SQLiteBankStoreStoreError> {
    let mut settings = Settings::default();
    for (key, value) in read_pairs(db, "SELECT key, value FROM settings;")? {
        match key.as_str() {
            "captureSelfId" => settings.capture_self_id = value == "1",
            "disabledHosts" => {
                if let Ok(hosts) = serde_json::from_str(&value) {
                    settings.disabled_hosts = hosts;
                }
            }
            _ => {}
        }
    }
    Ok(settings)
}

// Answers

fn insert_or_replace_answer(a: &Answer, db: &Connection) -> anyhow::Result<()> {
    // The columns are read back as 32-bit integers, by the Swift app too: a counter that does not fit skips the row.
    let (Ok(uses), Ok(fills)) = (i32::try_from(a.uses), i32::try_from(a.fills)) else {
        note_mirror_counter_skipped();
        return Ok(());
    };
    run(
        db,
        "INSERT OR REPLACE INTO answers (key, kind, value_json, sensitivity, uses, fills, updated_at, review)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?);",
        rusqlite::params![
            a.key,
            a.kind.raw_value(),
            serde_json::to_string(&a.value)?,
            a.sensitivity.raw_value(),
            uses,
            fills,
            a.updated_at,
            i32::from(a.review),
        ],
    )?;
    delete_wordings(&a.key, db)?;
    for label in &a.labels {
        run(
            db,
            "INSERT OR IGNORE INTO labels (answer_key, label) VALUES (?, ?);",
            [&a.key, label],
        )?;
    }
    for signature in &a.signatures {
        run(
            db,
            "INSERT OR IGNORE INTO signatures (answer_key, signature) VALUES (?, ?);",
            [&a.key, signature],
        )?;
    }
    Ok(())
}

fn delete_wordings(key: &str, db: &Connection) -> Result<(), SQLiteBankStoreStoreError> {
    run(db, "DELETE FROM labels WHERE answer_key = ?;", [key])?;
    run(db, "DELETE FROM signatures WHERE answer_key = ?;", [key])
}

fn delete_answer(key: &str, db: &Connection) -> Result<(), SQLiteBankStoreStoreError> {
    run(db, "DELETE FROM answers WHERE key = ?;", [key])?;
    delete_wordings(key, db)
}

fn replace_everything(bank: &Bank, db: &Connection) -> anyhow::Result<()> {
    execute(
        db,
        "DELETE FROM labels; DELETE FROM signatures; DELETE FROM answers;",
    )?;
    write_settings(&bank.settings, db)?;
    bank.answers
        .values()
        .try_for_each(|answer| insert_or_replace_answer(answer, db))
}

/// A column as sqlite3_column_text gives it: a number as its digits, None for NULL.
fn text(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<String>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Null => None,
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(n) => Some(n.to_string()),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
            Some(String::from_utf8_lossy(bytes).into_owned())
        }
    })
}

/// The rows of a two-column text query, without those holding a NULL.
fn read_pairs(
    db: &Connection,
    sql: &str,
) -> Result<Vec<(String, String)>, SQLiteBankStoreStoreError> {
    let mut query = db.prepare(sql).map_err(prepare_failed)?;
    let rows = query
        .query_map([], |row| Ok(text(row, 0)?.zip(text(row, 1)?)))
        .map_err(execute_failed)?;
    rows.filter_map(Result::transpose)
        .collect::<Result<_, _>>()
        .map_err(execute_failed)
}

fn load_answer(row: &Row<'_>) -> rusqlite::Result<Option<Answer>> {
    let (Some(key), Some(kind), Some(value), Some(sensitivity), Some(updated_at)) = (
        text(row, 0)?,
        text(row, 1)?,
        text(row, 2)?,
        text(row, 3)?,
        text(row, 6)?,
    ) else {
        return Ok(None);
    };
    Ok(Some(Answer {
        key,
        labels: Vec::new(),
        kind: FieldKind::from_raw_value(&kind).unwrap_or(FieldKind::Text),
        value: serde_json::from_str(&value).unwrap_or_default(),
        sensitivity: Sensitivity::from_raw_value(&sensitivity).unwrap_or(Sensitivity::Standard),
        signatures: Vec::new(),
        uses: row.get(4)?,
        fills: row.get(5)?,
        updated_at,
        review: row.get::<_, i64>(7)? == 1,
        posting_key: None,
    }))
}

/// A row that cannot be read is an error, never a shorter bank presented as the whole one.
fn load_answers(db: &Connection) -> Result<BTreeMap<String, Answer>, SQLiteBankStoreStoreError> {
    let mut query = db
        .prepare("SELECT key, kind, value_json, sensitivity, uses, fills, updated_at, review FROM answers;")
        .map_err(prepare_failed)?;
    let mut answers: BTreeMap<String, Answer> = query
        .query_map([], load_answer)
        .map_err(execute_failed)?
        .filter_map(Result::transpose)
        .map(|row| row.map(|a| (a.key.clone(), a)))
        .collect::<Result<_, _>>()
        .map_err(execute_failed)?;
    for (key, label) in read_pairs(
        db,
        "SELECT answer_key, label FROM labels ORDER BY rowid ASC;",
    )? {
        if let Some(a) = answers.get_mut(&key) {
            a.labels.push(label);
        }
    }
    for (key, signature) in read_pairs(
        db,
        "SELECT answer_key, signature FROM signatures ORDER BY rowid ASC;",
    )? {
        if let Some(a) = answers.get_mut(&key) {
            a.signatures.push(signature);
        }
    }
    Ok(answers)
}

fn read_snapshot(db: &Connection) -> Result<Snapshot, SQLiteBankStoreStoreError> {
    Ok(Snapshot::new(
        revision(db)?,
        Bank::new(load_answers(db)?, read_settings(db)?),
    ))
}

#[cfg(test)]
mod tests;
