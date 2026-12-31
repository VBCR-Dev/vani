// Ports BankStoreTests, BankStoreReadCapTests, BankStoreInt32AdversarialTests, BankStampTests, BankStampAdversarialTests
// and the bank's part of DataLifecycleTests. Left out, or kept elsewhere:
// - DraftSettingsReadCapTests is draft_settings', testRunDataCommandChecksTheExitStatus is drafting's, and
//   testContactNeverStored... and testMergingContacts... are contacts'.
// - testAppGroupStoreDirectory... (two) are app_group's.
// - testProbeInPlaceEditWithRestoredMtime asserts nothing (it prints the stamp's known limit).

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::bank::{FieldKind, Sensitivity, Settings};

thread_local! {
    /// What this thread's `note_on_stderr` calls wrote.
    pub(crate) static NOTES: RefCell<String> = const { RefCell::new(String::new()) };
}

pub(crate) const SKIPPED: &str =
    "vani: bank.sqlite mirror skipped a row whose counter does not fit; bank.json is unaffected\n";

/// What `body` notes on stderr.
pub(crate) fn noted(body: impl FnOnce()) -> String {
    NOTES.take();
    body();
    NOTES.take()
}

pub(crate) fn answer_json(key: &str, extra: Value) -> Value {
    let mut a = json!({
        "key": key, "labels": [key], "kind": "text", "value": ["v"], "sensitivity": "standard", "signatures": [],
        "uses": 1, "fills": 0, "updatedAt": "2026-10-18T00:00:00.000Z", "review": false,
    });
    for (k, v) in extra.as_object().expect("extra fields are an object") {
        a[k] = v.clone();
    }
    a
}

pub(crate) fn bank_json(answers: &[Value]) -> Value {
    let rows: serde_json::Map<String, Value> = answers
        .iter()
        .map(|a| (a["key"].as_str().unwrap().to_owned(), a.clone()))
        .collect();
    json!({ "version": 1, "answers": rows })
}

fn plain(keys: &[&str]) -> Value {
    bank_json(
        &keys
            .iter()
            .map(|k| answer_json(k, json!({})))
            .collect::<Vec<_>>(),
    )
}

pub(crate) fn answer(key: &str, value: &str) -> Answer {
    Answer {
        key: key.to_owned(),
        labels: vec![key.to_owned()],
        kind: FieldKind::Text,
        value: vec![value.to_owned()],
        sensitivity: Sensitivity::Standard,
        signatures: Vec::new(),
        uses: 1,
        fills: 0,
        updated_at: "2026-10-18T00:00:00.000Z".to_owned(),
        review: false,
        posting_key: None,
    }
}

pub(crate) fn bank_of(answers: impl IntoIterator<Item = Answer>) -> Bank {
    Bank::new(
        answers.into_iter().map(|a| (a.key.clone(), a)).collect(),
        Settings::default(),
    )
}

pub(crate) fn store_at(dir: &Path) -> BankStore {
    BankStore::new(
        dir,
        BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
        BankStore::DEFAULT_LOCK_WAIT,
    )
}

pub(crate) fn temp_store() -> (TempDir, BankStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = store_at(dir.path());
    (dir, store)
}

pub(crate) fn entry(source: Source, event: ActivityEntryEvent) -> ActivityEntry {
    ActivityEntry::new(
        iso_now(OffsetDateTime::now_utc()),
        source,
        event,
        None,
        None,
    )
}

fn from_host(source: Source, event: ActivityEntryEvent, host: &str) -> ActivityEntry {
    ActivityEntry {
        host: Some(host.to_owned()),
        ..entry(source, event)
    }
}

pub(crate) fn events(store: &BankStore, event: ActivityEntryEvent) -> Vec<ActivityEntry> {
    let all = store
        .recent_activity(BankStore::DEFAULT_ACTIVITY_LIMIT)
        .unwrap();
    all.into_iter().filter(|e| e.event == event).collect()
}

fn keys(bank: &Bank) -> Vec<&str> {
    bank.answers.keys().map(String::as_str).collect()
}

fn mirror(store: &BankStore) -> Snapshot {
    store
        .sqlite
        .as_ref()
        .expect("the mirror did not open")
        .read()
        .unwrap()
}

fn on_disk(dir: &Path) -> String {
    fs::read_to_string(dir.join("bank.json")).unwrap()
}

fn stored(rev: i64, dropped_secret: usize) -> PutResult {
    PutResult::Stored {
        rev,
        dropped_secret,
    }
}

#[cfg(unix)]
pub(crate) fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

pub(crate) fn answer_rows(dir: &Path) -> i64 {
    let db = rusqlite::Connection::open(dir.join("bank.sqlite")).unwrap();
    db.query_row("SELECT COUNT(*) FROM answers;", [], |row| row.get(0))
        .unwrap()
}

/// A file that cannot be removed, until this is dropped.
#[cfg(unix)]
pub(crate) struct Immutable(PathBuf);

#[cfg(unix)]
impl Immutable {
    /// None, said loudly, where this user or file system cannot make a file immutable: the test did not run.
    pub(crate) fn new(path: &Path) -> Option<Self> {
        if let Err(e) = set_immutable(path, true) {
            eprintln!(
                "SKIPPED, not passed: {} cannot be made immutable here ({e})",
                path.display()
            );
            return None;
        }
        Some(Self(path.to_owned()))
    }
}

#[cfg(unix)]
impl Drop for Immutable {
    fn drop(&mut self) {
        let _ = set_immutable(&self.0, false);
    }
}

#[cfg(target_os = "macos")]
fn set_immutable(path: &Path, on: bool) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a NUL-terminated path that lives through the call.
    if unsafe { libc::chflags(path.as_ptr(), if on { libc::UF_IMMUTABLE } else { 0 }) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn set_immutable(path: &Path, on: bool) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    const FS_IMMUTABLE_FL: libc::c_int = 0x10;
    let file = File::open(path)?;
    let mut flags: libc::c_int = 0;
    // SAFETY: both requests take a pointer to an int, which lives through each call.
    let done = unsafe {
        libc::ioctl(file.as_raw_fd(), libc::FS_IOC_GETFLAGS, &mut flags) == 0 && {
            flags = if on {
                flags | FS_IMMUTABLE_FL
            } else {
                flags & !FS_IMMUTABLE_FL
            };
            libc::ioctl(file.as_raw_fd(), libc::FS_IOC_SETFLAGS, &flags) == 0
        }
    };
    if done {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// What `body` returns, or a failure when it blocks.
fn within<T: Send + 'static>(limit: Duration, body: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(body()));
    rx.recv_timeout(limit)
        .expect("blocked, or failed on its own thread")
}

fn read_error(store: &BankStore) -> String {
    let e = store.read().expect_err("the bank must not read");
    assert!(e.is::<BankError>(), "{e:?}");
    e.to_string()
}

// BankStoreTests

#[test]
fn empty_store_reads_revision_zero() {
    let dir = tempfile::tempdir().unwrap();
    let snap = store_at(&dir.path().join("apply")).read().unwrap();
    assert_eq!(snap, Snapshot::new(0, Bank::empty()));
}

#[test]
fn compare_and_swap() {
    let (_dir, store) = temp_store();
    assert_eq!(store.put(0, &plain(&["aa"])).unwrap(), stored(1, 0));
    // A writer that read revision 0 loses and gets what is there now.
    let PutResult::Conflict(snap) = store.put(0, &plain(&["bb"])).unwrap() else {
        panic!("a stale put must conflict")
    };
    assert_eq!(snap.rev, 1);
    assert_eq!(keys(&snap.bank), ["aa"]);
    assert_eq!(store.put(1, &plain(&["aa", "bb"])).unwrap(), stored(2, 0));
    assert_eq!(store.read().unwrap().bank.answers.len(), 2);
}

#[test]
fn invalid_put_changes_nothing() {
    let (_dir, store) = temp_store();
    store.put(0, &plain(&["aa"])).unwrap();
    assert!(
        store
            .put(
                1,
                &bank_json(&[answer_json("aa", json!({ "kind": "nope" }))])
            )
            .is_err()
    );
    assert_eq!(store.read().unwrap().rev, 1);
}

#[test]
fn secret_answers_never_reach_disk() {
    let (dir, store) = temp_store();
    let bank = bank_json(&[answer_json(
        "passport number",
        json!({ "value": ["X1234567"] }),
    )]);
    assert_eq!(store.put(0, &bank).unwrap(), stored(1, 1));
    assert!(!on_disk(dir.path()).contains("X1234567"));
}

#[cfg(unix)]
#[test]
fn files_are_private() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("apply");
    let store = store_at(&dir);
    store.put(0, &plain(&["aa"])).unwrap();
    store
        .log(&entry(Source::App, ActivityEntryEvent::Edit))
        .unwrap();
    assert_eq!(mode(&dir), 0o700);
    for file in ["bank.json", "bank.lock", "activity.jsonl"] {
        assert_eq!(mode(&dir.join(file)), 0o600, "{file}");
    }
}

#[cfg(unix)]
#[test]
fn the_log_the_lock_and_the_folder_are_private() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("apply");
    store_at(&dir)
        .log(&entry(Source::App, ActivityEntryEvent::Edit))
        .unwrap();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("bank.lock")), 0o600);
    assert_eq!(mode(&dir.join("activity.jsonl")), 0o600);
}

#[test]
fn corrupt_bank_is_reported_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let text = r#"{"rev":3,"bank":{"version":9}}"#;
    fs::write(dir.path().join("bank.json"), text).unwrap();
    let store = store_at(dir.path());
    assert!(store.read().is_err());
    assert!(store.put(3, &plain(&["aa"])).is_err());
    assert!(store.update(|_| Ok(())).is_err());
    assert_eq!(on_disk(dir.path()), text);

    let moved = store.quarantine_corrupt_bank().unwrap().unwrap();
    assert_eq!(fs::read_to_string(&moved).unwrap(), text);
    let name = moved.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("bank.corrupt-") && name.ends_with("Z.json") && !name.contains(':'),
        "{name}"
    );
    assert_eq!(store.read().unwrap().rev, 0);
}

#[test]
fn a_bank_that_is_not_json_is_moved_aside_whole() {
    for text in ["", "[]", "{not json"] {
        let (dir, store) = temp_store();
        fs::write(dir.path().join("bank.json"), text).unwrap();
        let moved = store.quarantine_corrupt_bank().unwrap().unwrap();
        assert_eq!(fs::read_to_string(moved).unwrap(), text);
        assert_eq!(store.read().unwrap().rev, 0);
    }
}

#[test]
fn quarantine_leaves_a_good_bank_alone() {
    let (_dir, store) = temp_store();
    store.put(0, &plain(&["aa"])).unwrap();
    assert_eq!(store.quarantine_corrupt_bank().unwrap(), None);
    assert_eq!(store.read().unwrap().rev, 1);
}

#[test]
fn update_validates_and_bumps_revision() {
    let (_dir, store) = temp_store();
    let add = |a: Answer| {
        store.update(move |bank| {
            bank.answers.insert(a.key.clone(), a);
            Ok(())
        })
    };
    assert_eq!(add(answer("first name", "Ada")).unwrap().rev, 1);
    assert!(add(answer("k", "v")).is_err(), "the key is too short");
    assert_eq!(store.read().unwrap().rev, 1);
}

#[test]
fn a_change_that_fails_writes_nothing() {
    let (dir, store) = temp_store();
    let e = store.update(|_| anyhow::bail!("no")).unwrap_err();
    assert_eq!(e.to_string(), "no");
    assert!(!dir.path().join("bank.json").exists());
}

/// Writers in separate threads, each with its own lock descriptor (as separate
/// processes have), retrying on conflict as the extension does: nobody's answer is lost.
///
/// The advisory lock is not fair and every put fsyncs under it, so a writer on a busy machine can go past
/// the production five-second wait. What the test asserts is that conflicts lose no update, not how long a
/// starved writer may wait (lock_wait_is_bounded_and_takes_a_released_lock owns that).
#[test]
fn concurrent_writers_lose_nothing() {
    const WRITERS: i64 = 16;
    let dir = tempfile::tempdir().unwrap();
    std::thread::scope(|s| {
        for i in 0..WRITERS {
            let dir = dir.path();
            s.spawn(move || {
                let store = BankStore::new(
                    dir,
                    BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
                    Duration::from_secs(120),
                );
                let stored = (0..200).any(|_| {
                    let Snapshot { rev, mut bank } = store.read().unwrap();
                    let key = format!("writer {i}");
                    bank.answers.insert(key.clone(), answer(&key, "v"));
                    matches!(
                        store.put_bank(rev, &bank).unwrap(),
                        PutResult::Stored { .. }
                    )
                });
                assert!(stored, "{i}: never stored");
            });
        }
    });
    let last = store_at(dir.path()).read().unwrap();
    assert_eq!(last.bank.answers.len() as i64, WRITERS);
    assert_eq!(last.rev, WRITERS);
}

#[test]
fn activity_log_rotates_and_reads_newest_first() {
    const CAP: usize = 4096;
    let dir = tempfile::tempdir().unwrap();
    let store = BankStore::new(dir.path(), CAP, BankStore::DEFAULT_LOCK_WAIT);
    for i in 0..3 {
        let mut e = from_host(
            Source::Chrome,
            ActivityEntryEvent::Capture,
            &format!("h{i}.example"),
        );
        e.counts = Some(BTreeMap::from([("added".to_owned(), i)]));
        store.log(&e).unwrap();
    }
    let recent = store.recent_activity(2).unwrap();
    let hosts: Vec<_> = recent.iter().map(|e| e.host.as_deref().unwrap()).collect();
    assert_eq!(hosts, ["h2.example", "h1.example"]);

    let rotated = dir.path().join("activity.1.jsonl");
    let mut line = from_host(Source::Safari, ActivityEntryEvent::Fill, "jobs.example");
    line.counts = Some(BTreeMap::from([("filled".to_owned(), 5)]));
    let mut writes = 0;
    // Each line is well over 40 bytes, so the cap is crossed long before 4 x cap / 40 writes.
    while !rotated.exists() && writes < 4 * CAP / 40 {
        store.log(&line).unwrap();
        writes += 1;
    }
    assert!(rotated.exists(), "no rotation after {writes} writes");
    // Two more rotations: only one old file is kept, and the live file stays under the cap.
    for _ in 0..2 * CAP / 40 {
        store.log(&line).unwrap();
    }
    assert!(
        fs::metadata(dir.path().join("activity.jsonl"))
            .unwrap()
            .len()
            <= CAP as u64
    );
    assert!(!dir.path().join("activity.2.jsonl").exists());
    assert!(store.recent_activity(10_000).unwrap().len() <= 2 * CAP / 40);
}

/// The app re-reads the activity log only when this stamp changes, so it
/// must change with every append and rotation, and with nothing else.
#[test]
fn activity_stamp_changes_only_with_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let store = BankStore::new(dir.path(), 1024, BankStore::DEFAULT_LOCK_WAIT);
    let empty = store.activity_stamp();
    assert_eq!(store.activity_stamp(), empty, "no log yet: stable");

    store
        .log(&from_host(
            Source::Chrome,
            ActivityEntryEvent::Capture,
            "a.example",
        ))
        .unwrap();
    let one = store.activity_stamp();
    assert_ne!(one, empty);
    assert_eq!(store.activity_stamp(), one, "unchanged log: same stamp");
    store.recent_activity(500).unwrap();
    store.read().unwrap();
    assert_eq!(store.activity_stamp(), one, "a read is not a change");
    fs::write(dir.path().join("bank.json"), "{}").unwrap();
    assert_eq!(
        store.activity_stamp(),
        one,
        "a bank write is not a log change"
    );

    // Rotation moves the live file aside; the stamp follows both files.
    let mut last = one;
    while !dir.path().join("activity.1.jsonl").exists() {
        store
            .log(&from_host(
                Source::Safari,
                ActivityEntryEvent::Fill,
                "jobs.example",
            ))
            .unwrap();
        let now = store.activity_stamp();
        assert_ne!(now, last);
        last = now;
    }
}

/// The lock wait is bounded by lock_wait, and a lock released partway
/// through is taken promptly rather than at the next coarse poll.
#[test]
fn lock_wait_is_bounded_and_takes_a_released_lock() {
    let dir = tempfile::tempdir().unwrap();
    let wait = Duration::from_millis(300);
    let store = BankStore::new(dir.path(), BankStore::DEFAULT_MAX_ACTIVITY_BYTES, wait);
    store.read().unwrap(); // creates the directory and the lock file
    let held = File::options()
        .read(true)
        .write(true)
        .open(dir.path().join("bank.lock"))
        .unwrap();
    held.lock().unwrap();
    let start = Instant::now();
    assert_eq!(
        read_error(&store),
        "the answer bank is locked by another process"
    );
    let waited = start.elapsed();
    assert!(waited >= wait, "{waited:?}");
    assert!(
        waited < wait + Duration::from_millis(200),
        "no sleep may run past the deadline: {waited:?}"
    );

    // Held 50 ms, then released: the reader gets it well before its 2 s limit.
    let patient = BankStore::new(
        dir.path(),
        BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
        Duration::from_secs(2),
    );
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        held.unlock().unwrap();
    });
    let start = Instant::now();
    assert_eq!(patient.read().unwrap().rev, 0);
    assert!(start.elapsed() < Duration::from_millis(500));
    release.join().unwrap();
}

#[test]
fn readers_share_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let store = BankStore::new(
        dir.path(),
        BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
        Duration::from_millis(50),
    );
    store.read().unwrap();
    let held = File::open(dir.path().join("bank.lock")).unwrap();
    held.lock_shared().unwrap();
    assert_eq!(store.read().unwrap().rev, 0);
    assert!(
        store
            .log(&entry(Source::App, ActivityEntryEvent::Edit))
            .is_err(),
        "a writer waits for readers"
    );
}

#[test]
fn durable_bank_writing_preserves_mode_and_leaves_no_temp_file() {
    let (dir, store) = temp_store();
    let bank = bank_json(&[answer_json("test_key", json!({ "value": ["val"] }))]);
    assert_eq!(store.put(0, &bank).unwrap(), stored(1, 0));
    let snap = store.read().unwrap();
    assert_eq!(snap.rev, 1);
    assert_eq!(snap.bank.answers["test_key"].value, ["val"]);
    #[cfg(unix)]
    assert_eq!(mode(&dir.path().join("bank.json")), 0o600);
    let left = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().ends_with(".tmp"));
    assert_eq!(left.count(), 0);
}

/// bank.json is the source of truth: a put whose SQLite mirror write was refused must not
/// make the next patch discard that put's rows.
#[test]
fn patch_after_missed_mirror_keeps_earlier_puts() {
    let (dir, store) = temp_store();
    assert_eq!(store.put(0, &plain(&["aa"])).unwrap(), stored(1, 0));
    // Another writer moves the mirror's revision.
    SQLiteBankStore::new(dir.path())
        .unwrap()
        .patch(&[answer("zz", "v")], &[], None)
        .unwrap();
    assert_eq!(store.put(1, &plain(&["aa", "bb"])).unwrap(), stored(2, 0));

    assert_eq!(store.patch(&[answer("cc", "v")], &[], None).unwrap().rev, 3);
    let snap = store.read().unwrap();
    assert_eq!(snap.rev, 3);
    assert_eq!(keys(&snap.bank), ["aa", "bb", "cc"]);
    // The mirror agrees with the file.
    let sql = mirror(&store);
    assert_eq!(sql.rev, 3);
    assert_eq!(keys(&sql.bank), ["aa", "bb", "cc"]);
}

/// Without a usable SQLite file a capture still lands, secrets are still dropped, and a stale base still conflicts.
#[test]
fn patch_works_without_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    // A directory where the database file belongs: SQLite cannot open it.
    fs::create_dir(dir.path().join("bank.sqlite")).unwrap();
    let store = store_at(dir.path());
    assert!(store.sqlite.is_none());
    store.put(0, &plain(&["aa"])).unwrap();

    let secret = answer("passport number", "X1234567");
    let res = store
        .patch(&[answer("cc", "v"), secret], &["aa".to_owned()], Some(1))
        .unwrap();
    assert_eq!((res.rev, res.dropped_secret), (2, 1));
    let snap = store.read().unwrap();
    assert_eq!(snap.rev, 2);
    assert_eq!(keys(&snap.bank), ["cc"]);
    assert!(!on_disk(dir.path()).contains("X1234567"));

    let e = store.patch(&[answer("dd", "v")], &[], Some(1)).unwrap_err();
    assert!(
        matches!(
            e.downcast_ref(),
            Some(SQLiteBankStoreStoreError::Conflict(2))
        ),
        "{e:?}"
    );
    assert_eq!(store.read().unwrap().rev, 2);
}

#[test]
fn patch_conflict_on_stale_base_rev_with_sqlite() {
    let (_dir, store) = temp_store();
    store.put(0, &plain(&["aa"])).unwrap();
    let e = store.patch(&[answer("bb", "v")], &[], Some(0)).unwrap_err();
    assert!(
        matches!(
            e.downcast_ref(),
            Some(SQLiteBankStoreStoreError::Conflict(1))
        ),
        "{e:?}"
    );
    assert_eq!(keys(&store.read().unwrap().bank), ["aa"]);
}

/// A patch that would make bank.json unreadable is refused, not written.
#[test]
fn patch_refuses_rows_the_bank_cannot_hold() {
    let (_dir, store) = temp_store();
    store.put(0, &plain(&["aa"])).unwrap();
    assert!(
        store.patch(&[answer("k", "v")], &[], None).is_err(),
        "the key is too short"
    );
    assert_eq!(store.read().unwrap().rev, 1);
}

/// Five steps of +1 from zero, the way a capture increments. Not a walk to the ceiling.
#[test]
fn natural_increment_stays_small() {
    let (_dir, store) = temp_store();
    for n in 1..=5 {
        let bank = bank_json(&[answer_json("role title", json!({ "uses": n, "fills": n }))]);
        assert_eq!(store.put(n - 1, &bank).unwrap(), stored(n, 0));
    }
    assert_eq!(store.read().unwrap().bank.answers["role title"].uses, 5);
    assert_eq!(mirror(&store).bank.answers["role title"].fills, 5);
}

/// A hand-edited bank.json can already hold 2147483648. The mirror skips that row and notes a fixed
/// line. The file keeps the huge number until a later ordinary edit.
#[test]
fn hand_edited_counter_is_read_and_the_mirror_skips_it() {
    let dir = tempfile::tempdir().unwrap();
    let huge = "2147483648";
    let huge_n = 2_147_483_648_i64;
    let bank = bank_json(&[
        answer_json(
            "city name",
            json!({ "value": ["Paris"], "uses": 1, "fills": huge_n }),
        ),
        answer_json(
            "role title",
            json!({ "value": ["engineer"], "uses": 2, "fills": 1 }),
        ),
        answer_json(
            "note text",
            json!({ "value": ["hello"], "uses": 3, "fills": huge_n }),
        ),
    ]);
    fs::write(
        dir.path().join("bank.json"),
        json!({ "rev": 3, "bank": bank }).to_string(),
    )
    .unwrap();
    let notes = noted(|| {
        let store = store_at(dir.path());
        let snap = store.read().unwrap();
        assert_eq!(snap.rev, 3);
        let counters = |bank: &Bank, key: &str| (bank.answers[key].uses, bank.answers[key].fills);
        assert_eq!(counters(&snap.bank, "city name"), (1, 0));
        assert_eq!(snap.bank.answers["city name"].value, ["Paris"]);
        assert_eq!(counters(&snap.bank, "role title"), (2, 1));
        assert_eq!(counters(&snap.bank, "note text"), (3, 0));
        assert!(
            on_disk(dir.path()).contains(huge),
            "reading does not rewrite the file"
        );
        assert_eq!(keys(&mirror(&store).bank), ["role title"]);

        let next = store
            .update(|bank| {
                bank.answers.get_mut("role title").unwrap().value = vec!["teacher".to_owned()];
                Ok(())
            })
            .unwrap();
        assert_eq!(next.rev, 4);
        assert_eq!(counters(&next.bank, "city name"), (1, 0));
        let sql = mirror(&store);
        assert_eq!(sql, next);
        assert!(!on_disk(dir.path()).contains(huge));
    });
    assert_eq!(
        notes,
        SKIPPED.repeat(2),
        "and nothing of the bank is in them"
    );
}

#[test]
fn replace_with_backup_saves_single_backup_and_restores() {
    let (dir, store) = temp_store();
    store
        .put_bank(0, &bank_of([answer("first name", "Ada")]))
        .unwrap();
    assert!(!store.has_pre_import_backup());

    let ReplaceResult::Stored {
        snapshot,
        dropped_secret,
    } = store
        .replace_with_backup(&bank_of([answer("city", "London")]), Some(1))
        .unwrap()
    else {
        panic!("expected Stored")
    };
    assert_eq!((snapshot.rev, dropped_secret), (2, 0));
    assert!(store.has_pre_import_backup());
    let now = store.read().unwrap().bank;
    assert_eq!(keys(&now), ["city"]);
    assert_eq!(now.answers["city"].value, ["London"]);
    #[cfg(unix)]
    assert_eq!(mode(&store.pre_import_backup_url()), 0o600);

    // A second import overwrites the single backup slot so only one backup file exists.
    let second = store
        .replace_with_backup(&bank_of([answer("role", "Engineer")]), Some(2))
        .unwrap();
    assert!(
        matches!(
            second,
            ReplaceResult::Stored {
                snapshot: Snapshot { rev: 3, .. },
                ..
            }
        ),
        "{second:?}"
    );
    let backups = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().contains("pre-import"));
    assert_eq!(backups.count(), 1);

    let restored = store.restore_pre_import_backup().unwrap();
    assert_eq!(restored.rev, 4);
    assert_eq!(keys(&restored.bank), ["city"]);
    assert!(!store.has_pre_import_backup());
}

#[test]
fn replace_with_backup_detects_revision_conflict() {
    let (_dir, store) = temp_store();
    store.put(0, &plain(&["first name"])).unwrap();
    store.put(1, &plain(&["first name", "last name"])).unwrap();
    let ReplaceResult::Conflict(current) = store
        .replace_with_backup(&bank_of([answer("city", "London")]), Some(1))
        .unwrap()
    else {
        panic!("expected Conflict for a stale base")
    };
    assert_eq!(current.rev, 2);
    assert_eq!(current.bank.answers.len(), 2);
    assert!(!store.has_pre_import_backup());
    assert_eq!(store.read().unwrap().rev, 2);
}

#[test]
fn restore_pre_import_backup_refuses_missing_backup() {
    let (_dir, store) = temp_store();
    let e = store.restore_pre_import_backup().unwrap_err();
    assert_eq!(e.to_string(), "the pre-import bank backup is not available");
}

// BankStoreReadCapTests: oversized regular files are refused from their size, before the body is read.

const TOO_LARGE: &str =
    "the stored answer bank is larger than 50000000 bytes; it was left untouched";
const UNREADABLE: &str = "the stored answer bank is unreadable; it was left untouched";
#[cfg(unix)]
const DANGLING: &str =
    "the stored answer bank is unreadable (a link to a missing file); it was left untouched";

fn sparse(path: &Path, bytes: usize) {
    File::create(path).unwrap().set_len(bytes as u64).unwrap();
}

/// A store folder whose name is not ASCII.
fn unicode_dir(temp: &TempDir) -> PathBuf {
    let dir = temp.path().join("目录").join("bänk-α");
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn quickly<T>(body: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = body();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "refused only after the body was loaded"
    );
    out
}

fn activity_line(event: ActivityEntryEvent) -> Vec<u8> {
    let at = "2026-10-18T00:00:00.000Z".to_owned();
    let mut line =
        serde_json::to_vec(&ActivityEntry::new(at, Source::App, event, None, None)).unwrap();
    line.push(b'\n');
    line
}

fn padded(mut data: Vec<u8>, count: usize, byte: u8) -> Vec<u8> {
    data.resize(count.max(data.len()), byte);
    data
}

fn activity_events(store: &BankStore) -> Vec<ActivityEntryEvent> {
    store
        .recent_activity(500)
        .unwrap()
        .iter()
        .map(|e| e.event)
        .collect()
}

#[test]
fn an_oversized_bank_is_refused_and_left() {
    let temp = tempfile::tempdir().unwrap();
    let dir = unicode_dir(&temp);
    sparse(&dir.join("bank.json"), MAX_BANK_BYTES + 1);
    let store = store_at(&dir);
    assert_eq!(quickly(|| read_error(&store)), TOO_LARGE);
    assert_eq!(
        leaf(&dir.join("bank.json")),
        PathProbeLeaf::Regular(MAX_BANK_BYTES as i64 + 1)
    );
}

#[test]
fn an_oversized_bank_fails_the_migration_and_inserts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    sparse(&dir.path().join("bank.json"), MAX_BANK_BYTES + 1);
    let e = quickly(|| SQLiteBankStore::new(dir.path())).unwrap_err();
    assert_eq!(
        e.downcast_ref(),
        Some(&BankError::new(
            "bank file is larger than 50000000 bytes",
            None
        ))
    );
    assert_eq!(answer_rows(dir.path()), 0);
    assert_eq!(
        fs::metadata(dir.path().join("bank.json")).unwrap().len(),
        MAX_BANK_BYTES as u64 + 1
    );
}

#[test]
fn migration_skips_a_small_corrupt_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bank.json"), "{not json").unwrap();
    let store = SQLiteBankStore::new(dir.path()).unwrap();
    assert_eq!(store.read().unwrap(), Snapshot::new(0, Bank::empty()));
    assert_eq!(answer_rows(dir.path()), 0);
}

#[test]
fn a_directory_at_bank_json_is_unreadable() {
    let (dir, store) = temp_store();
    fs::create_dir(dir.path().join("bank.json")).unwrap();
    assert_eq!(
        leaf(&dir.path().join("bank.json")),
        PathProbeLeaf::NotRegular
    );
    assert_eq!(read_error(&store), UNREADABLE);
}

#[test]
fn a_missing_bank_in_a_unicode_directory_is_an_empty_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let dir = unicode_dir(&temp);
    assert_eq!(leaf(&dir.join("bank.json")), PathProbeLeaf::Absent);
    assert_eq!(
        store_at(&dir).read().unwrap(),
        Snapshot::new(0, Bank::empty())
    );
}

#[test]
fn recent_activity_refuses_a_log_over_the_cap_and_reads_one_at_it() {
    let temp = tempfile::tempdir().unwrap();
    let dir = unicode_dir(&temp);
    const CAP: usize = 128;
    let (live, rotated) = (dir.join("activity.jsonl"), dir.join("activity.1.jsonl"));
    let store = BankStore::new(&dir, CAP, BankStore::DEFAULT_LOCK_WAIT);
    let refused = || {
        let e = store.recent_activity(500).unwrap_err();
        assert_eq!(
            e.downcast_ref(),
            Some(&BankError::new(
                "activity log is larger than 128 bytes",
                None
            ))
        );
    };
    let exact = padded(activity_line(ActivityEntryEvent::Edit), CAP, b'\n');
    let over = padded(activity_line(ActivityEntryEvent::Delete), CAP + 1, b' ');
    fs::write(&live, &exact).unwrap();
    assert_eq!(activity_events(&store), [ActivityEntryEvent::Edit]);

    // Over the cap by one byte: the file after it is not returned as if it were the whole log.
    fs::write(&live, &over).unwrap();
    fs::write(
        &rotated,
        padded(activity_line(ActivityEntryEvent::Capture), CAP, b'\n'),
    )
    .unwrap();
    refused();
    fs::write(&live, &exact).unwrap();
    assert_eq!(
        activity_events(&store),
        [ActivityEntryEvent::Edit, ActivityEntryEvent::Capture]
    );
    fs::write(&rotated, &over).unwrap();
    refused();
}

#[test]
fn recent_activity_skips_lines_it_cannot_read() {
    let (dir, store) = temp_store();
    assert_eq!(store.recent_activity(500).unwrap(), []);
    let mut log = activity_line(ActivityEntryEvent::Edit);
    log.extend(b"{torn\n[1]\n{\"event\":\"nope\"}\n\xff\xfe\n\n");
    // A newer build's field does not hide the entry, and a count written as 2.0 is 2.
    log.extend(br#"{"at":"x","counts":{"added":2.0},"event":"capture","source":"chrome","new":1}"#);
    fs::write(dir.path().join("activity.jsonl"), log).unwrap();
    let got = store.recent_activity(500).unwrap();
    assert_eq!(
        got.iter().map(|e| e.event).collect::<Vec<_>>(),
        [ActivityEntryEvent::Capture, ActivityEntryEvent::Edit]
    );
    assert_eq!(got[0].counts.as_ref().unwrap()["added"], 2);
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, symlink};

    use super::*;

    fn fifo(path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path that lives through the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    }

    /// Opening a FIFO to write without waiting fails while nobody has it open to read.
    fn has_no_reader(fifo: &Path) {
        let e = File::options()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
            .expect_err("the FIFO was opened");
        assert_eq!(e.raw_os_error(), Some(libc::ENXIO));
    }

    fn loop_at(path: &Path) {
        let other = path.with_file_name("other");
        symlink("other", path).unwrap();
        symlink(path.file_name().unwrap(), other).unwrap();
        assert_eq!(leaf(path), PathProbeLeaf::Unavailable);
    }

    #[test]
    fn a_dangling_link_is_not_a_bank_never_written() {
        let temp = tempfile::tempdir().unwrap();
        let dir = unicode_dir(&temp);
        symlink("missing.json", dir.join("bank.json")).unwrap();
        assert_eq!(leaf(&dir.join("bank.json")), PathProbeLeaf::DanglingLink);
        assert_eq!(read_error(&store_at(&dir)), DANGLING);
    }

    #[test]
    fn a_link_to_a_small_bank_still_reads_and_migrates() {
        let temp = tempfile::tempdir().unwrap();
        let dir = unicode_dir(&temp);
        store_at(&dir).put(0, &plain(&["aa"])).unwrap();
        fs::rename(dir.join("bank.json"), dir.join("real.json")).unwrap();
        fs::remove_file(dir.join("bank.sqlite")).unwrap();
        symlink("real.json", dir.join("bank.json")).unwrap();
        let size = fs::metadata(dir.join("real.json")).unwrap().len();
        assert_eq!(
            leaf(&dir.join("bank.json")),
            PathProbeLeaf::Regular(size as i64)
        );
        let store = store_at(&dir);
        assert_eq!(store.read().unwrap().bank.answers["aa"].value, ["v"]);
        assert_eq!(mirror(&store).rev, 1);
        assert_eq!(answer_rows(&dir), 1);
    }

    /// The size is the target's, through a chain of links, not the link's own.
    #[test]
    fn a_link_to_an_oversized_bank_is_refused_by_the_size_of_its_target() {
        let temp = tempfile::tempdir().unwrap();
        let dir = unicode_dir(&temp);
        let huge = dir.join("huge.json");
        sparse(&huge, MAX_BANK_BYTES + 1);
        symlink("huge.json", dir.join("mid.json")).unwrap();
        symlink("mid.json", dir.join("bank.json")).unwrap();
        let before = fs::metadata(&huge).unwrap();
        assert_eq!(quickly(|| read_error(&store_at(&dir))), TOO_LARGE);
        let e = quickly(|| SQLiteBankStore::new(&dir)).unwrap_err();
        assert_eq!(e.to_string(), "bank file is larger than 50000000 bytes");
        assert_eq!(answer_rows(&dir), 0);
        let after = fs::metadata(&huge).unwrap();
        assert_eq!((after.len(), after.ino()), (before.len(), before.ino()));
        assert_eq!(
            fs::read_link(dir.join("bank.json")).unwrap(),
            Path::new("mid.json")
        );
    }

    #[test]
    fn a_link_to_a_corrupt_file_or_a_directory_does_not_migrate() {
        let temp = tempfile::tempdir().unwrap();
        let dir = unicode_dir(&temp);
        fs::write(dir.join("junk.json"), "{not json").unwrap();
        symlink("junk.json", dir.join("bank.json")).unwrap();
        SQLiteBankStore::new(&dir).unwrap();
        fs::remove_file(dir.join("bank.json")).unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        symlink("sub", dir.join("bank.json")).unwrap();
        assert_eq!(leaf(&dir.join("bank.json")), PathProbeLeaf::NotRegular);
        assert_eq!(read_error(&store_at(&dir)), UNREADABLE);
        assert_eq!(answer_rows(&dir), 0);
    }

    #[test]
    fn a_fifo_for_the_bank_is_never_opened() {
        let temp = tempfile::tempdir().unwrap();
        for linked in [false, true] {
            let dir = temp.path().join(format!("{linked}"));
            fs::create_dir(&dir).unwrap();
            let bank = dir.join("bank.json");
            let pipe = if linked {
                dir.join("pipe")
            } else {
                bank.clone()
            };
            fifo(&pipe);
            if linked {
                symlink("pipe", &bank).unwrap();
            }
            assert_eq!(leaf(&bank), PathProbeLeaf::NotRegular);
            let at = dir.clone();
            let why = within(Duration::from_secs(2), move || {
                SQLiteBankStore::new(&at).unwrap();
                read_error(&store_at(&at))
            });
            assert_eq!(why, UNREADABLE);
            assert_eq!(answer_rows(&dir), 0);
            has_no_reader(&pipe);
        }
    }

    #[test]
    fn a_loop_of_links_for_the_bank_does_not_hang() {
        let temp = tempfile::tempdir().unwrap();
        let dir = unicode_dir(&temp);
        loop_at(&dir.join("bank.json"));
        let at = dir.clone();
        let why = within(Duration::from_secs(2), move || {
            SQLiteBankStore::new(&at).unwrap();
            read_error(&store_at(&at))
        });
        assert_eq!(why, UNREADABLE);
        assert_eq!(answer_rows(&dir), 0);
        assert!(
            fs::symlink_metadata(dir.join("bank.json"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn recent_activity_uses_the_size_of_a_links_target() {
        let temp = tempfile::tempdir().unwrap();
        let dir = unicode_dir(&temp);
        const CAP: usize = 128;
        symlink("t", dir.join("activity.jsonl")).unwrap();
        fs::write(
            dir.join("activity.1.jsonl"),
            activity_line(ActivityEntryEvent::Capture),
        )
        .unwrap();
        let store = BankStore::new(&dir, CAP, BankStore::DEFAULT_LOCK_WAIT);
        assert_eq!(
            activity_events(&store),
            [ActivityEntryEvent::Capture],
            "a dangling link is skipped"
        );
        fs::write(
            dir.join("t"),
            padded(activity_line(ActivityEntryEvent::Delete), CAP + 1, b' '),
        )
        .unwrap();
        assert!(store.recent_activity(500).is_err());
        fs::write(
            dir.join("t"),
            padded(activity_line(ActivityEntryEvent::Edit), CAP, b'\n'),
        )
        .unwrap();
        assert_eq!(
            activity_events(&store),
            [ActivityEntryEvent::Edit, ActivityEntryEvent::Capture]
        );
    }

    #[test]
    fn a_fifo_or_a_loop_of_links_for_the_log_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        for (name, linked) in [("fifo", false), ("link", true), ("loop", false)] {
            let dir = temp.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(
                dir.join("activity.1.jsonl"),
                activity_line(ActivityEntryEvent::Capture),
            )
            .unwrap();
            let live = dir.join("activity.jsonl");
            let pipe = if linked {
                dir.join("pipe")
            } else {
                live.clone()
            };
            if name == "loop" {
                loop_at(&live);
            } else {
                fifo(&pipe);
            }
            if linked {
                symlink("pipe", &live).unwrap();
            }
            let got = within(Duration::from_secs(2), move || {
                activity_events(&store_at(&dir))
            });
            assert_eq!(got, [ActivityEntryEvent::Capture], "{name}");
            if name != "loop" {
                has_no_reader(&pipe);
            }
        }
    }
}

// BankStoreInt32AdversarialTests

const MAX: i64 = i32::MAX as i64;

/// Writes bank.json as given, then opens the store: the migration notes what it skips before the first read.
fn open_handwritten(rows: &[(&str, &str, &str, &str)], rev: i64) -> (TempDir, BankStore, String) {
    let dir = tempfile::tempdir().unwrap();
    let rows: Vec<String> = rows
        .iter()
        .map(|(key, value, uses, fills)| {
            let counter = |name: &str, n: &str| if n.is_empty() { String::new() } else { format!(",\"{name}\":{n}") };
            format!(
                r#""{key}":{{"key":"{key}","labels":["{key}"],"kind":"text","value":["{value}"],"sensitivity":"standard","signatures":[],"updatedAt":"2026-10-18T00:00:00.000Z","review":false{}{}}}"#,
                counter("uses", uses),
                counter("fills", fills)
            )
        })
        .collect();
    let text = format!(
        r#"{{"rev":{rev},"bank":{{"version":1,"answers":{{{}}}}}}}"#,
        rows.join(",")
    );
    fs::write(dir.path().join("bank.json"), &text).unwrap();
    let mut store = None;
    let notes = noted(|| {
        let opened = store_at(dir.path());
        assert_eq!(opened.read().unwrap().rev, rev);
        store = Some(opened);
    });
    assert_eq!(
        on_disk(dir.path()),
        text,
        "reading a bank must not rewrite bank.json"
    );
    (dir, store.unwrap(), notes)
}

fn counters(bank: &Bank, key: &str) -> (i64, i64) {
    let a = &bank.answers[key];
    (a.uses, a.fills)
}

#[test]
fn a_put_keeps_the_largest_counter_and_zeroes_one_past_it_with_no_note() {
    let (dir, store) = temp_store();
    let bank = bank_json(&[
        answer_json("role title", json!({ "uses": MAX, "fills": MAX })),
        answer_json("city name", json!({ "uses": MAX + 1, "fills": MAX + 1 })),
    ]);
    let notes = noted(|| assert_eq!(store.put(0, &bank).unwrap(), stored(1, 0)));
    assert_eq!(
        notes, "",
        "a counter the validator already zeroed is not a skipped mirror row"
    );
    for snap in [store.read().unwrap(), mirror(&store)] {
        assert_eq!(counters(&snap.bank, "role title"), (MAX, MAX));
        assert_eq!(counters(&snap.bank, "city name"), (0, 0));
    }
    let text = on_disk(dir.path());
    assert!(
        text.contains("2147483647") && !text.contains("2147483648"),
        "{text}"
    );
}

#[test]
fn one_field_overflow_skips_the_whole_row_and_keeps_the_sibling() {
    let (dir, store, notes) = open_handwritten(
        &[
            ("wide row", "wide", "1", "2147483648"),
            ("kept role", "kept", "4", "5"),
        ],
        3,
    );
    assert_eq!(notes, SKIPPED);
    let snap = store.read().unwrap();
    assert_eq!(counters(&snap.bank, "wide row"), (1, 0));
    assert_eq!(snap.bank.answers["wide row"].value, ["wide"]);
    assert_eq!(counters(&snap.bank, "kept role"), (4, 5));
    let sql = mirror(&store);
    assert_eq!(sql.rev, 3);
    assert_eq!(keys(&sql.bank), ["kept role"]);
    assert_eq!(counters(&sql.bank, "kept role"), (4, 5));

    let notes = noted(|| {
        let next = store.update(|_| Ok(())).unwrap();
        assert_eq!(next.rev, 4);
        assert_eq!(mirror(&store), next);
    });
    assert_eq!(
        notes, "",
        "the later save writes the zeroed counter and does not skip it"
    );
    assert!(!on_disk(dir.path()).contains("2147483648"));
}

#[test]
fn non_numbers_become_zero_and_are_not_mirror_overflow() {
    let rows = [
        ("neg row", "v", "-1", "2", (0, 2)),
        ("neg big", "v", "-2147483649", "2", (0, 2)),
        ("frac row", "v", "3", "1.5", (3, 0)),
        ("whole row", "v", "1.0", "0", (1, 0)),
        ("yes row", "v", "true", "4", (0, 4)),
        ("no row", "v", "5", "false", (5, 0)),
        ("text row", "v", "\"2147483648\"", "6", (0, 6)),
        ("null row", "v", "null", "7", (0, 7)),
        ("zero row", "v", "0", "0", (0, 0)),
        ("omit row", "v", "", "", (0, 0)),
    ];
    let (_dir, store, notes) = open_handwritten(&rows.map(|(k, v, u, f, _)| (k, v, u, f)), 1);
    assert_eq!(notes, "", "each is 0, which fits, so nothing is skipped");
    for bank in [store.read().unwrap().bank, mirror(&store).bank] {
        assert_eq!(bank.answers.len(), rows.len());
        for (key, _, _, _, want) in rows {
            assert_eq!(counters(&bank, key), want, "{key}");
        }
    }
}

#[test]
fn very_large_finite_numbers_are_skipped_without_noting_digits() {
    let (dir, store, notes) = open_handwritten(
        &[
            ("safe int", "a", "9007199254740991", "1"),
            ("scientific", "b", "1", "1e20"),
            ("rôle café", "λ-label", "1", "2147483648"),
            ("kept role", "c", "2", "3"),
        ],
        1,
    );
    assert_eq!(notes, SKIPPED.repeat(3));
    let bank = store.read().unwrap().bank;
    assert_eq!(counters(&bank, "safe int"), (0, 1));
    assert_eq!(counters(&bank, "scientific"), (1, 0));
    assert_eq!(bank.answers["rôle café"].value, ["λ-label"]);
    assert_eq!(keys(&mirror(&store).bank), ["kept role"]);
    // The same file opened again does not migrate, or note, a second time.
    assert_eq!(noted(|| drop(store_at(dir.path()))), "");
    assert_eq!(answer_rows(dir.path()), 1);
}

#[test]
fn a_dedup_sum_past_the_largest_counter_stays_at_it_in_the_store() {
    use crate::dedup::{DedupMergePlan, merge};
    for (left, right) in [(MAX, MAX), (1, MAX)] {
        let mut bank = bank_of([
            Answer {
                uses: left,
                ..answer("alpha linkedin", "a")
            },
            Answer {
                uses: right,
                ..answer("beta linkedin", "b")
            },
        ]);
        let plan = DedupMergePlan::new(
            "alpha linkedin",
            vec!["beta linkedin".to_owned()],
            "alpha linkedin",
            false,
        );
        merge(&mut bank, &[plan], OffsetDateTime::now_utc()).unwrap();
        assert_eq!(bank.answers["alpha linkedin"].uses, MAX);
        let (_dir, store) = temp_store();
        assert_eq!(
            noted(|| assert_eq!(store.put_bank(0, &bank).unwrap(), stored(1, 0))),
            ""
        );
        assert_eq!(
            store.read().unwrap().bank.answers["alpha linkedin"].uses,
            MAX
        );
        assert_eq!(mirror(&store).bank.answers["alpha linkedin"].uses, MAX);
    }
}

#[test]
fn an_empty_answers_object_migrates_its_revision_and_notes_nothing() {
    let (dir, store, notes) = open_handwritten(&[], 1);
    assert_eq!(notes, "");
    assert_eq!(
        mirror(&store),
        Snapshot::new(1, Bank::empty()),
        "the migration ran"
    );
    assert_eq!(noted(|| drop(store_at(dir.path()))), "");
}

// BankStampTests and BankStampAdversarialTests: what does and does not move the stamp the app's timer compares.

fn seeded() -> (TempDir, BankStore, PathBuf) {
    let (dir, store) = temp_store();
    let bank = dir.path().join("bank.json");
    fs::write(&bank, r#"{"bank":{},"rev":1}"#).unwrap();
    (dir, store, bank)
}

const BUMPED: &str = r#"{"bank":{},"rev":2}"#;

#[test]
fn the_stamp_is_stable_until_the_bank_is_written() {
    let (_dir, store) = temp_store();
    let capture = |on: bool| {
        store
            .update(|bank| {
                bank.settings.capture_self_id = on;
                Ok(())
            })
            .unwrap()
    };
    assert_eq!(
        store.bank_stamp(),
        BankStoreBankStamp::default(),
        "a missing file stamps as nothing"
    );
    capture(true);
    let first = store.bank_stamp();
    assert_ne!(first, BankStoreBankStamp::default());
    for _ in 0..5 {
        store.read().unwrap();
    }
    assert_eq!(store.bank_stamp(), first, "a read leaves it alone");
    capture(false);
    assert_ne!(store.bank_stamp(), first);
}

/// A temp file renamed over bank.json with the same size and the very same mtime: only the
/// inode differs, and the stamp must carry it.
#[test]
fn a_rename_with_the_same_size_and_mtime_moves_the_stamp() {
    let (dir, store, bank) = seeded();
    let before = store.bank_stamp();
    let mtime = fs::metadata(&bank).unwrap().modified().unwrap();
    let temp = dir.path().join("bank.tmp");
    fs::write(&temp, BUMPED).unwrap();
    File::options()
        .write(true)
        .open(&temp)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    fs::rename(&temp, &bank).unwrap();
    let after = store.bank_stamp();
    assert_eq!(
        (after.size, after.modified_nanoseconds),
        (before.size, before.modified_nanoseconds)
    );
    assert_ne!(
        after, before,
        "an atomic same-size same-mtime replace went unseen"
    );
}

/// The Swift test asserts that each of 500 immediate in-place edits is seen. That is APFS's nanosecond clock;
/// Linux and Windows stamp files with a coarser one, so edits a tick apart are what can be promised there.
/// Neither matters to the store, which only ever replaces the file.
#[test]
fn in_place_same_size_edits_are_seen() {
    let (_dir, store, bank) = seeded();
    let mut file = File::options().write(true).open(&bank).unwrap();
    for i in 0..50 {
        let before = store.bank_stamp();
        if !cfg!(target_os = "macos") {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::io::Seek::rewind(&mut file).unwrap();
        file.write_all(
            if i % 2 == 0 {
                BUMPED
            } else {
                r#"{"bank":{},"rev":1}"#
            }
            .as_bytes(),
        )
        .unwrap();
        file.sync_all().unwrap();
        assert_ne!(store.bank_stamp(), before, "edit {i}");
    }
}

#[test]
fn a_missing_bank_stamps_as_nothing_and_so_does_a_removed_one() {
    let (_dir, store, bank) = seeded();
    assert_ne!(store.bank_stamp(), BankStoreBankStamp::default());
    assert_eq!(store.bank_stamp(), store.bank_stamp());
    fs::remove_file(bank).unwrap();
    assert_eq!(store.bank_stamp(), BankStoreBankStamp::default());
}

/// A store directory reached through a symlink stamps the real file.
#[cfg(unix)]
#[test]
fn a_linked_store_directory_stamps_the_real_file() {
    let (dir, direct, _) = seeded();
    let other = tempfile::tempdir().unwrap();
    let link = other.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    assert_eq!(store_at(&link).bank_stamp(), direct.bank_stamp());
}

// DataLifecycleTests

#[test]
fn clear_bank_keeps_settings_bumps_the_revision_and_drops_the_backup() {
    let (_dir, store) = temp_store();
    let mut bank = plain(&["aa", "bb"]);
    bank["settings"] = json!({ "captureSelfId": false, "disabledHosts": ["blocked.example"] });
    store.put(0, &bank).unwrap();
    fs::write(store.pre_import_backup_url(), "{}").unwrap();
    let before = store.read().unwrap();

    let snap = store.clear_bank().unwrap();
    assert_eq!(snap.rev, before.rev + 1);
    assert_eq!(snap.bank, Bank::new(BTreeMap::new(), before.bank.settings));
    assert_eq!(snap.bank.settings.disabled_hosts, ["blocked.example"]);
    assert_eq!(store.read().unwrap(), snap);
    assert!(!store.has_pre_import_backup());
}

#[test]
fn clear_activity_removes_the_log_and_its_rotation() {
    let (dir, store) = temp_store();
    store
        .log(&entry(Source::App, ActivityEntryEvent::Edit))
        .unwrap();
    fs::write(dir.path().join("activity.1.jsonl"), "old\n").unwrap();
    let cleared = store.clear_activity().unwrap();
    assert!(!dir.path().join("activity.jsonl").exists());
    assert!(!dir.path().join("activity.1.jsonl").exists());
    assert_eq!(
        store.clear_activity().unwrap(),
        cleared,
        "clearing a log that is already gone is not an error"
    );
    assert_eq!(
        cleared,
        store.activity_stamp(),
        "the stamp is the empty log's"
    );
    // An append after the lock is released (a native host's log) must not match the cleared stamp,
    // or the app would treat the new entry as already loaded.
    store
        .log(&entry(Source::Chrome, ActivityEntryEvent::Fill))
        .unwrap();
    assert_ne!(cleared, store.activity_stamp());
}

#[test]
fn export_activity_is_rotated_then_current_and_fails_on_an_unreadable_log() {
    let (dir, store) = temp_store();
    assert_eq!(store.export_activity_data().unwrap(), b"");
    fs::write(dir.path().join("activity.1.jsonl"), "rotated\n").unwrap();
    fs::write(dir.path().join("activity.jsonl"), "current\n").unwrap();
    assert_eq!(store.export_activity_data().unwrap(), b"rotated\ncurrent\n");

    // A log that exists but cannot be read is an error: skipped, the export would look whole and not be.
    fs::remove_file(dir.path().join("activity.jsonl")).unwrap();
    fs::create_dir(dir.path().join("activity.jsonl")).unwrap();
    assert!(store.export_activity_data().is_err());
}

#[cfg(unix)]
#[test]
fn clear_bank_reports_a_pre_import_backup_it_could_not_remove() {
    let (_dir, store) = temp_store();
    store.put(0, &plain(&["aa"])).unwrap();
    fs::write(store.pre_import_backup_url(), "{}").unwrap();
    let Some(held) = Immutable::new(&store.pre_import_backup_url()) else {
        return;
    };

    let e = store.clear_bank().unwrap_err();
    let kept = e.downcast_ref::<BankStoreBackupNotRemoved>().unwrap();
    assert!(
        kept.snapshot.bank.answers.is_empty(),
        "the answers were still cleared"
    );
    assert!(
        e.to_string().contains("still holds the earlier answers"),
        "{e}"
    );
    assert!(!e.to_string().contains("os error"), "{e}");
    assert!(
        store.has_pre_import_backup(),
        "the backup is still on disk and must still be tracked"
    );
    assert!(store.read().unwrap().bank.answers.is_empty());

    drop(held);
    store.clear_bank().unwrap();
    assert!(!store.has_pre_import_backup());
}

#[cfg(unix)]
#[test]
fn restore_reports_a_pre_import_backup_it_could_not_remove() {
    let (_dir, store) = temp_store();
    store.put(0, &plain(&["aa"])).unwrap();
    store.replace_with_backup(&Bank::empty(), None).unwrap();
    let Some(_held) = Immutable::new(&store.pre_import_backup_url()) else {
        return;
    };
    let e = store.restore_pre_import_backup().unwrap_err();
    let kept = e.downcast_ref::<BankStoreBackupNotRemoved>().unwrap();
    assert_eq!(
        kept.snapshot.bank.answers.len(),
        1,
        "the bank was still restored"
    );
    assert_eq!(store.read().unwrap(), kept.snapshot);
    assert!(store.has_pre_import_backup());
}

// The file primitives

#[test]
fn a_failed_replace_leaves_the_old_file_and_no_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("taken");
    fs::create_dir_all(dest.join("child")).unwrap();
    let e = atomic_write(b"new", &dest, "the thing").unwrap_err();
    assert!(
        e.description.starts_with("cannot replace the thing: "),
        "{e}"
    );
    assert!(dest.join("child").is_dir());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let e = atomic_write(b"new", &dir.path().join("gone").join("x"), "the thing").unwrap_err();
    assert!(e.description.starts_with("cannot write the thing: "), "{e}");
}

#[test]
fn unique_names_do_not_repeat() {
    let names: std::collections::HashSet<String> = (0..1000).map(|_| unique_name()).collect();
    assert_eq!(names.len(), 1000);
    assert!(names.iter().all(|n| n.len() == 36));
}

// The seeded demo state, written by the real vani-demo and the Swift app's own format.

/// A private copy of the demo's store, or None, said loudly, where there is no demo to read.
pub(crate) fn demo_store() -> Option<TempDir> {
    let Some(demo) = std::env::var_os("VANI_TEST_DEMO") else {
        eprintln!("SKIPPED, not passed: VANI_TEST_DEMO names no seeded demo folder");
        return None;
    };
    let copy = tempfile::tempdir().unwrap();
    for file in ["bank.json", "activity.jsonl"] {
        let from = Path::new(&demo).join("store").join(file);
        if from.exists() {
            fs::copy(from, copy.path().join(file)).unwrap();
        }
    }
    Some(copy)
}

#[test]
fn the_seeded_demo_bank_reads_writes_and_mirrors() {
    let Some(dir) = demo_store() else { return };
    let store = store_at(dir.path());
    let before = store.read().unwrap();
    assert!(!before.bank.answers.is_empty(), "the demo bank has answers");
    let next = store.update(|_| Ok(())).unwrap();
    assert_eq!(next.bank, before.bank);
    assert_eq!(next.rev, before.rev + 1);
    assert_eq!(keys(&mirror(&store).bank), keys(&next.bank));
}

/// An editor may save the bank or its backup with a byte order mark: both, and a mirror made from the file, read as
/// without it.
#[test]
fn a_bank_saved_with_a_byte_order_mark_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let bank = bank_of([answer("city", "Paris")]);
    let text = format!("\u{FEFF}{}", json!({ "rev": 3, "bank": bank }));
    for name in ["bank.json", "bank.pre-import.json"] {
        fs::write(dir.path().join(name), &text).unwrap();
    }
    let store = store_at(dir.path());
    assert_eq!(store.read().unwrap(), Snapshot::new(3, bank.clone()));
    assert_eq!(mirror(&store), Snapshot::new(3, bank.clone()));
    assert_eq!(on_disk(dir.path()), text, "reading leaves the file");
    assert_eq!(store.restore_pre_import_backup().unwrap().bank, bank);
}
