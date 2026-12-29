//! RunLogsTests: keeping the previous manual run's log, and which run files the tab offers. The
//! tests that start a run are in `manual_run`.

use std::time::SystemTime;

use serde_json::json;

use super::*;

/// 2026-10-14T17:46:40Z, when the recorded run began.
const RUN_START: u64 = 1_792_000_000;
const RUN_ID: &str = "20261014T174640.123Z-4242";
/// The name of a log last written two minutes after `RUN_START`, when no run claims it.
const STAMPED: &str = "manual-20261014T174840Z.log";

/// A state folder that goes with the test.
struct State(tempfile::TempDir);

impl State {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn dir(&self) -> &str {
        self.0.path().to_str().unwrap()
    }

    fn log(&self) -> PathBuf {
        ManualRunLauncher::log_url(self.dir())
    }

    fn history(&self) -> PathBuf {
        RunFiles::history_folder(self.dir())
    }

    fn write_log(&self, text: &str, modified: u64) {
        let log = self.log();
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, text).unwrap();
        File::options()
            .write(true)
            .open(&log)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(modified))
            .unwrap();
    }

    fn rotate(&self) -> ManualRunLogRotation {
        rotate(self.dir(), MAX_KEPT, MAX_KEPT_BYTES).unwrap()
    }

    /// Writes a log last modified at `modified` and rotates it: the name it is kept under.
    fn kept_name(&self, modified: u64) -> String {
        self.write_log("output", modified);
        match self.rotate() {
            ManualRunLogRotation::Kept(path) => {
                path.file_name().unwrap().to_str().unwrap().to_owned()
            }
            other => panic!("not kept: {other:?}"),
        }
    }

    /// The rotated logs, oldest name first.
    fn rotated(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.history()) else {
            return Vec::new();
        };
        let mut names: Vec<_> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX))
            .collect();
        names.sort();
        names
    }

    fn kept_text(&self, name: &str) -> String {
        fs::read_to_string(self.history().join(name)).unwrap()
    }

    /// last.json as vani writes it (Go's RFC 3339 with nanoseconds) for a run that names this
    /// log, with the keys of `change` set over it; null takes a key away.
    fn write_record(&self, change: Value) {
        let mut record = json!({
            "v": 1, "pid": 4242, "id": RUN_ID, "log": self.log(), "outcome": "ok",
            "started_at": "2026-10-14T17:46:40.123456789Z",
            "finished_at": "2026-10-14T17:49:40.987654321Z",
        });
        for (key, value) in change.as_object().unwrap() {
            record[key] = value.clone();
        }
        record.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        self.write_raw_record(record.to_string().as_bytes());
    }

    fn write_raw_record(&self, record: &[u8]) {
        let path = RunFiles::record(self.dir());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, record).unwrap();
    }

    fn write_history(&self, id: &str, record: &Value) {
        fs::create_dir_all(self.history()).unwrap();
        fs::write(
            self.history().join(format!("{id}.json")),
            record.to_string(),
        )
        .unwrap();
    }
}

// MARK: rotation

#[test]
fn the_previous_log_is_moved_not_overwritten() {
    let s = State::new();
    s.write_log("vani: board eightfold:microsoft: http 429\n", RUN_START);
    let want = s.history().join("manual-20261014T174640Z.log");
    #[cfg(unix)]
    let mode = |path: &Path| {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    };
    #[cfg(unix)]
    {
        // As vani_process::launch creates it.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(s.log(), fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(s.rotate(), ManualRunLogRotation::Kept(want.clone()));
    assert_eq!(
        fs::read_to_string(&want).unwrap(),
        "vani: board eightfold:microsoft: http 429\n"
    );
    assert!(
        !s.log().exists(),
        "the log is moved, so the next run opens a fresh one"
    );
    #[cfg(unix)]
    {
        assert_eq!(
            mode(&want),
            0o600,
            "a rotated log keeps its owner-only mode"
        );
        assert_eq!(mode(&s.history()), 0o700);
    }
}

#[test]
fn no_log_and_empty_log_have_nothing_to_keep() {
    let s = State::new();
    assert_eq!(s.rotate(), ManualRunLogRotation::NothingToKeep);
    s.write_log("", RUN_START);
    assert_eq!(s.rotate(), ManualRunLogRotation::NothingToKeep);
    assert!(
        !s.log().exists(),
        "an empty log is not worth a history slot"
    );
    assert!(!s.history().exists());
}

/// A symlink at manual.log is not rotated (nor followed): the next run's open refuses it.
#[cfg(unix)]
#[test]
fn a_symlink_is_left_alone() {
    let s = State::new();
    let target = s.0.path().join("elsewhere");
    fs::write(&target, "keep").unwrap();
    let log = s.log();
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &log).unwrap();
    assert_eq!(s.rotate(), ManualRunLogRotation::NothingToKeep);
    assert_eq!(fs::read_link(&log).unwrap(), target);
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    // A directory named manual.log likewise.
    fs::remove_file(&log).unwrap();
    fs::create_dir(&log).unwrap();
    assert_eq!(s.rotate(), ManualRunLogRotation::NothingToKeep);
    assert!(log.is_dir());
}

#[test]
fn two_logs_from_the_same_second_both_survive_in_order() {
    let s = State::new();
    for text in ["one", "two", "three"] {
        s.write_log(text, RUN_START);
        s.rotate();
    }
    let names = s.rotated();
    assert_eq!(
        names,
        [
            "manual-20261014T174640Z.log",
            "manual-20261014T174640Z~02.log",
            "manual-20261014T174640Z~03.log"
        ]
    );
    assert_eq!(s.kept_text(&names[2]), "three");
}

/// Past the names one second can hold, the log stays where it is and the run is refused.
#[test]
fn a_second_with_no_name_left_is_an_error_and_loses_nothing() {
    let s = State::new();
    fs::create_dir_all(s.history()).unwrap();
    fs::write(s.history().join("manual-20261014T174640Z.log"), "x").unwrap();
    for n in 2..100 {
        let name = format!("manual-20261014T174640Z~{n:02}.log");
        fs::write(s.history().join(name), "x").unwrap();
    }
    s.write_log("still here", RUN_START);
    let err = rotate(s.dir(), MAX_KEPT, MAX_KEPT_BYTES).unwrap_err();
    assert!(err.to_string().contains("too many logs"), "{err}");
    assert_eq!(fs::read_to_string(s.log()).unwrap(), "still here");
}

#[test]
fn only_the_newest_logs_are_kept() {
    let s = State::new();
    for i in 0..7 {
        s.write_log(&format!("run {i}"), RUN_START + i * 3600);
        rotate(s.dir(), 3, MAX_KEPT_BYTES).unwrap();
    }
    let texts: Vec<_> = s.rotated().iter().map(|n| s.kept_text(n)).collect();
    assert_eq!(texts, ["run 4", "run 5", "run 6"]);
}

#[test]
fn size_bound_keeps_the_newest_and_removes_an_oversized_log() {
    let s = State::new();
    for i in 0..4 {
        s.write_log(&"x".repeat(10), RUN_START + i * 3600);
        rotate(s.dir(), MAX_KEPT, 25).unwrap();
    }
    assert_eq!(
        s.rotated().len(),
        2,
        "room for two ten-byte logs under 25 bytes"
    );
    // A single log over the bound is not kept at all; nothing else is disturbed.
    s.write_log(&"y".repeat(100), RUN_START);
    assert_eq!(
        rotate(s.dir(), MAX_KEPT, 25).unwrap(),
        ManualRunLogRotation::TooLarge(100)
    );
    assert!(!s.log().exists());
    assert_eq!(s.rotated().len(), 2);
}

/// vani's run records live in the same folder and are not this app's to prune.
#[test]
fn pruning_leaves_vanis_records_and_other_files_alone() {
    let s = State::new();
    let others = [
        "20261021T090000.000Z-77.json",
        "notes.txt",
        "20261021T090000.000Z-77.log",
        "manual-20250101T000000Z.json",
    ];
    fs::create_dir_all(s.history()).unwrap();
    for name in others {
        fs::write(s.history().join(name), "keep").unwrap();
    }
    for i in 0..5 {
        s.write_log(&format!("run {i}"), RUN_START + i * 3600);
        rotate(s.dir(), 1, MAX_KEPT_BYTES).unwrap();
    }
    for name in others {
        assert_eq!(s.kept_text(name), "keep", "{name}");
    }
    assert_eq!(s.rotated().len(), 1);
}

/// Run-id names and time-stamped names sort together by when the run happened,
/// so the newest-N rule keeps the newest whichever way a log was named.
#[test]
fn pruning_keeps_the_newest_across_both_namings() {
    let s = State::new();
    fs::create_dir_all(s.history()).unwrap();
    for name in [
        "manual-20261014T100000Z.log",
        "manual-20261014T110000.500Z-77.log",
        "manual-20261014T120000Z.log",
        "manual-20261014T130000.250Z-78.log",
    ] {
        fs::write(s.history().join(name), name).unwrap();
    }
    assert_eq!(prune(&s.history(), 2, 1 << 20), (2, 0));
    assert_eq!(
        s.rotated(),
        [
            "manual-20261014T120000Z.log",
            "manual-20261014T130000.250Z-78.log"
        ]
    );
}

// MARK: naming a rotated log by its run

#[test]
fn only_a_run_id_is_a_run_id() {
    for id in [
        RUN_ID,
        "20261014T174640.123Z-1",
        "20261014T174640.123Z-1234567890",
    ] {
        assert!(is_run_id(id), "{id}");
    }
    for no in [
        "",
        "../../etc/x",
        "20261014T174640Z-4242",
        "20261014T174640.123Z-",
        "20261014T174640.123Z-12345678901",
        "20261014T174640.12Z-4242",
        "2026101T174640.123Z-4242",
        "20261014T174640.123Z-42/2",
        "20261014T174640.123Z-4242\n",
        // Digits, though not ASCII ones.
        "20261014T174640.123Z-٤٢",
    ] {
        assert!(!is_run_id(no), "{no:?}");
    }
}

#[test]
fn the_log_of_the_recorded_run_is_kept_under_its_run_id() {
    let s = State::new();
    s.write_record(json!({}));
    let name = s.kept_name(RUN_START + 120);
    assert_eq!(name, format!("manual-{RUN_ID}.log"));
    assert_eq!(s.kept_text(&name), "output");
}

/// A run still going or one that never wrote its end has no finish to bound the log's last write.
#[test]
fn a_run_with_no_recorded_end_still_owns_its_log() {
    let s = State::new();
    s.write_record(json!({"finished_at": null, "outcome": "running"}));
    assert_eq!(s.kept_name(RUN_START + 120), format!("manual-{RUN_ID}.log"));
}

/// Everything that would tie the file to the wrong run keeps the time-stamped name.
#[test]
fn a_log_no_record_claims_keeps_its_time_stamped_name() {
    for (name, change) in [
        (
            "an older vani's record: no id, no log",
            json!({"id": null, "log": null}),
        ),
        ("a record with no log", json!({"log": null})),
        ("another file's log", json!({"log": "/elsewhere/other.log"})),
        ("a relative log path", json!({"log": "runs/manual.log"})),
        ("an id that is not a run id", json!({"id": "../../etc/x"})),
        ("an id of the wrong type", json!({"id": 5})),
        ("a log of the wrong type", json!({"log": ["manual.log"]})),
        ("an unreadable start", json!({"started_at": "yesterday"})),
        (
            "a log last written before the run began",
            json!({"started_at": "2026-10-14T18:30:00Z"}),
        ),
    ] {
        let s = State::new();
        s.write_record(change);
        assert_eq!(s.kept_name(RUN_START + 120), STAMPED, "{name}");
    }

    for (name, raw) in [
        ("a record that is not JSON", "{nope".to_owned()),
        ("a record that is an array", "[]".to_owned()),
        (
            "a record past vani's bound",
            " ".repeat(MAX_RECORD_BYTES + 1),
        ),
    ] {
        let s = State::new();
        s.write_raw_record(raw.as_bytes());
        assert_eq!(s.kept_name(RUN_START + 120), STAMPED, "{name}");
    }

    assert_eq!(
        State::new().kept_name(RUN_START + 120),
        STAMPED,
        "no record"
    );

    // A log last written long after the run ended at 17:49:40.
    let s = State::new();
    s.write_record(json!({"finished_at": "2026-10-14T17:49:40Z"}));
    assert_eq!(s.kept_name(RUN_START + 600), "manual-20261014T175640Z.log");
}

/// The daemon makes a scheduled run (no log recorded, and last.json now) after
/// the app's run and before the app rotates its log: the log is still the app
/// run's, found in the history. A newer claimant of the file wins over it.
#[test]
fn a_log_is_the_newest_claimants_not_just_last_jsons() {
    let daemons = json!({
        "id": "20261014T180000.000Z-99", "log": null,
        "started_at": "2026-10-14T18:00:00Z", "finished_at": "2026-10-14T18:01:00Z",
    });
    let s = State::new();
    s.write_history(
        RUN_ID,
        &json!({
            "v": 1, "id": RUN_ID, "log": s.log(), "started_at": "2026-10-14T17:46:40.123456789Z",
            "finished_at": "2026-10-14T17:49:40Z", "outcome": "ok",
        }),
    );
    // The daemon's run: newer, no log; it owns last.json.
    s.write_record(daemons.clone());
    assert_eq!(s.kept_name(RUN_START + 120), format!("manual-{RUN_ID}.log"));

    // A newer app run that claims the file owns it instead; the log's last write
    // (17:48:40) is before that run began, so it is not attributed to it.
    let s = State::new();
    let newer = "20261014T190000.000Z-5";
    s.write_history(
        newer,
        &json!({
            "v": 1, "id": newer, "log": s.log(), "started_at": "2026-10-14T19:00:00Z",
            "outcome": "ok",
        }),
    );
    s.write_record(daemons);
    assert_eq!(s.kept_name(RUN_START + 120), STAMPED);
}

/// The name by run id is never taken over an existing file: the second log is kept under its stamp.
#[test]
fn a_run_id_name_already_taken_is_never_overwritten() {
    let s = State::new();
    fs::create_dir_all(s.history()).unwrap();
    let taken = format!("manual-{RUN_ID}.log");
    fs::write(s.history().join(&taken), "the run's own log").unwrap();
    s.write_record(json!({}));
    assert_eq!(s.kept_name(RUN_START + 120), STAMPED);
    assert_eq!(s.kept_text(&taken), "the run's own log");
}

// MARK: which files are offered

#[test]
fn only_existing_run_files_are_offered() {
    let s = State::new();
    assert!(RunFiles::existing(s.dir()).is_empty());
    assert!(RunFiles::existing("").is_empty());

    s.write_raw_record(b"{}");
    let files = RunFiles::existing(s.dir());
    assert_eq!(files.record, Some(RunFiles::record(s.dir())));
    assert_eq!(files.manual_log, None, "no run was started here yet");
    assert_eq!(files.history_folder, None);

    s.write_log("x", RUN_START);
    fs::create_dir_all(s.history()).unwrap();
    let files = RunFiles::existing(s.dir());
    assert_eq!(files.manual_log, Some(s.log()));
    assert_eq!(files.history_folder, Some(s.history()));
    assert!(!files.is_empty());
}

/// A folder where a file belongs, or a file where the folder belongs, is not offered as the other.
#[test]
fn wrong_kind_of_entry_is_not_offered() {
    let s = State::new();
    fs::create_dir_all(s.log()).unwrap();
    fs::write(s.history(), "not a folder").unwrap();
    assert!(RunFiles::existing(s.dir()).is_empty());
}
