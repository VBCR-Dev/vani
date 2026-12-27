//! RunNoticeTests.
//!
//! vani owns the run notice (cmd/vani/runnotice.go: decideNotice; its cases live
//! in cmd/vani/runnoticewire_test.go). These tests hold what stays in the app:
//! decoding vani's notice, refusing a version it does not read, the notifier
//! lock and announcing each key once. The golden files under Fixtures/runnotice
//! are written by `go test ./cmd/vani -run TestRunNoticeGolden -update`.
//!
//! The Swift file's tests of the lock alone belong to `notifier_lock`. Its negative grace is left
//! out: a grace is a `Duration` here, and no grace is what every test without one checks.

use std::path::Path;

use super::*;
use crate::pipeline::PipelineStatusLastRunState as State;

type Run = PipelineStatusLastRun;

fn at(seconds: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_792_000_000 + seconds).unwrap()
}

/// 2026-10-14.
fn now() -> OffsetDateTime {
    at(0)
}

fn finished() -> OffsetDateTime {
    at(-3600)
}

fn started() -> OffsetDateTime {
    at(-3900)
}

fn seconds(n: i64) -> time::Duration {
    time::Duration::seconds(n)
}

/// A finished run as vani would print it, with the notice a vani of this version sends.
fn ended(state: State, started_at: OffsetDateTime, finished_at: OffsetDateTime) -> Run {
    Run {
        started_at: Some(started_at),
        finished_at: Some(finished_at),
        notice: Some(NoticeWire::Post {
            title: if state == State::Ok {
                "Vani digest"
            } else {
                "Vani run failed"
            }
            .to_owned(),
            body: "body".to_owned(),
            thread_id: format!("vani-run-{}", finished_at.date()),
            key: format!("run-{}", started_at.unix_timestamp() * 1000),
        }),
        ..Run::new(state)
    }
}

fn last_run(state: State) -> Run {
    ended(state, started(), finished())
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../macos/Tests/VaniApplyKitTests/Fixtures/runnotice")
}

fn golden(name: &str) -> Run {
    let json = fs::read(fixtures().join(format!("{name}.json"))).unwrap();
    serde_json::from_slice(&json).unwrap()
}

#[derive(Default)]
struct Recorder(Mutex<Vec<RunNotice>>);

impl Recorder {
    fn posted(&self) -> Vec<RunNotice> {
        self.0.lock().unwrap().clone()
    }

    fn titles(&self) -> Vec<String> {
        self.posted().into_iter().map(|n| n.title).collect()
    }
}

impl NoticePoster for Recorder {
    fn post(&self, notice: &RunNotice) {
        self.0.lock().unwrap().push(notice.clone());
    }
}

#[derive(Default)]
struct MemoryStore(Mutex<Option<String>>);

impl AnnouncedRuns for MemoryStore {
    fn last_announced(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }

    fn set_last_announced(&self, key: Option<&str>) {
        *self.0.lock().unwrap() = key.map(str::to_owned);
    }
}

/// An app: its announcer, and what the announcer was given.
struct App {
    announcer: RunAnnouncer,
    posted: Arc<Recorder>,
    store: Arc<dyn AnnouncedRuns>,
    lock: Arc<Mutex<NotifierLock>>,
    state_dir: String,
}

impl App {
    fn new(state_dir: &Path, store: Arc<dyn AnnouncedRuns>, grace: Duration) -> Self {
        let posted = Arc::new(Recorder::default());
        let lock = Arc::new(Mutex::new(NotifierLock::new()));
        Self {
            announcer: RunAnnouncer::new(store.clone(), posted.clone(), lock.clone(), grace),
            posted,
            store,
            lock,
            state_dir: state_dir.to_str().unwrap().to_owned(),
        }
    }

    /// An app that was already open (lock taken at `locked_at`) when the daemon's run ended.
    fn open_since(
        state_dir: &Path,
        store: Arc<dyn AnnouncedRuns>,
        locked_at: OffsetDateTime,
    ) -> Self {
        let app = Self::new(state_dir, store, Duration::ZERO);
        let held = app.lock.lock().unwrap().hold(&app.state_dir, locked_at);
        assert_eq!(held, None);
        app
    }

    fn consider(&mut self, run: &Run, now: OffsetDateTime) -> RunNoticeDecision {
        self.announcer.consider(run, &self.state_dir, now)
    }
}

fn memory() -> Arc<dyn AnnouncedRuns> {
    Arc::new(MemoryStore::default())
}

fn skip(why: &str) -> RunNoticeDecision {
    RunNoticeDecision::Skip(why.to_owned())
}

const THE_DAEMONS: &str =
    "the run finished before this app took over notices, so the daemon announced it";
const ALREADY: &str = "this run was already announced";

// MARK: Replaying vani's golden notices

/// Every golden file as it is on disk: its name and `notice` object.
fn golden_notices() -> Vec<(String, Value)> {
    let mut all: Vec<_> = fs::read_dir(fixtures())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            let raw: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
            let name = p.file_stem().unwrap().to_str().unwrap().to_owned();
            assert_eq!(raw["notice"]["v"], NoticeWire::SUPPORTED_VERSION, "{name}");
            (name, raw["notice"].clone())
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(all.len() >= 10, "the golden set was not found");
    let posts = all.iter().filter(|(_, n)| n["announce"] == true).count();
    assert!(posts > 0 && posts < all.len());
    all
}

fn same_words(notice: &RunNotice, wire: &Value, name: &str) {
    assert_eq!(wire["title"], notice.title, "{name}");
    assert_eq!(wire["body"], notice.body, "{name}");
    assert_eq!(wire["thread_id"], notice.thread_id, "{name}");
    assert_eq!(wire["key"], notice.key, "{name}");
}

/// Every golden file decodes to exactly the title and body vani wrote when it says to
/// announce, and to vani's reason when it does not.
#[test]
fn golden_notices_read_as_written() {
    for (name, wire) in golden_notices() {
        match RunNotice::read(&golden(&name)) {
            RunNoticeDecision::Post(notice) => {
                assert_eq!(wire["announce"], true, "{name}");
                same_words(&notice, &wire, &name);
            }
            RunNoticeDecision::Skip(why) => {
                assert_ne!(wire["announce"], true, "{name}: {why}");
                assert_eq!(wire["reason"], why, "{name}");
            }
        }
    }
}

/// The app posts exactly what vani wrote, and nothing when vani says not to.
/// Only the notifier lock and the key are the app's.
#[test]
#[ignore = "needs notifier_lock"]
fn golden_notices_are_posted_as_written() {
    for (name, wire) in golden_notices() {
        // Held since before the run, so only vani's own word decides.
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::open_since(dir.path(), memory(), started() - seconds(60));
        let decision = app.consider(&golden(&name), now());
        let posted = app.posted.posted();
        if wire["announce"] == true {
            assert_eq!(posted.len(), 1, "{name}");
            same_words(&posted[0], &wire, &name);
            assert_eq!(app.announcer.last_skip(), None, "{name}");
        } else {
            assert_eq!(posted, [], "{name}");
            assert_eq!(decision, skip(wire["reason"].as_str().unwrap()), "{name}");
        }
    }
}

fn read_post(run: &Run) -> RunNotice {
    match RunNotice::read(run) {
        RunNoticeDecision::Post(notice) => notice,
        RunNoticeDecision::Skip(why) => panic!("did not post: {why}"),
    }
}

#[test]
fn golden_words_are_vanis_not_the_apps() {
    let n = read_post(&golden("failed_config"));
    assert_eq!(n.title, "Vani config not reloaded");
    assert_eq!(
        n.body,
        "The config file could not be read, so this run used the previous watchlist. Run vani status for details."
    );
    assert_eq!(n.thread_id, "vani-run-2026-10-14");
    assert_eq!(n.key, "run-1791996100000");
    assert_eq!(n.finished_at, finished());
    assert_eq!(read_post(&golden("digest")).body, "12 roles to review");
}

// MARK: Versions and absent or malformed notices are loud

fn run_with(notice: Option<&str>) -> Run {
    let extra = notice.map_or(String::new(), |n| format!(r#","notice":{n}"#));
    let json = r#"{"ok":true,"state":"ok","started_at":"2026-10-14T07:55:00Z","finished_at":"2026-10-14T08:00:00Z"$X}"#
        .replace("$X", &extra);
    serde_json::from_str(&json).unwrap()
}

const FUTURE: &str = r#"{"v":2,"announce":true,"title":"t","body":"b","thread_id":"x","key":"k"}"#;
const FUTURE_REFUSED: &str =
    "vani's run notice is version 2; this app reads version 1. Rebuild the app.";

#[test]
fn an_unknown_notice_version_is_refused_loudly() {
    assert_eq!(
        RunNotice::read(&run_with(Some(FUTURE))),
        skip(FUTURE_REFUSED)
    );
    let missing = r#"{"announce":true,"title":"t","body":"b","thread_id":"x","key":"k"}"#;
    assert_eq!(
        RunNotice::read(&run_with(Some(missing))),
        skip("vani's run notice is version missing; this app reads version 1. Rebuild the app.")
    );
}

#[test]
#[ignore = "needs notifier_lock"]
fn an_unknown_notice_version_is_not_posted() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new(dir.path(), memory(), Duration::ZERO);
    let decision = app.consider(&run_with(Some(FUTURE)), now());
    assert_eq!(decision, skip(FUTURE_REFUSED));
    assert_eq!(app.posted.posted(), []);
    assert_eq!(app.announcer.last_skip(), Some(FUTURE_REFUSED));
}

#[test]
fn a_malformed_notice_is_refused_not_posted() {
    for bad in [
        "[]",
        r#""text""#,
        r#"{"v":1}"#,
        r#"{"v":1,"announce":true,"title":"","body":"b","thread_id":"x","key":"k"}"#,
        r#"{"v":1,"announce":true,"title":"t","body":"b","thread_id":"x"}"#,
    ] {
        let decision = RunNotice::read(&run_with(Some(bad)));
        assert!(matches!(decision, RunNoticeDecision::Skip(_)), "{bad}");
    }
}

#[test]
fn an_absent_notice_is_not_a_quiet_day() {
    assert_eq!(
        RunNotice::read(&run_with(None)),
        skip("this vani sends no run notice, so none is announced; rebuild vani")
    );
}

#[test]
fn announce_without_an_end_time_is_refused() {
    let run = Run {
        finished_at: None,
        ..last_run(State::Ok)
    };
    assert_eq!(
        RunNotice::read(&run),
        skip("vani's run notice has no end time to check against the notifier lock")
    );
}

#[test]
fn corrupt_status_json_posts_nothing() {
    // A last_run vani could not have written: the decode fails, and the
    // announcer is told vani could not be read.
    let raw = r#"{"ok":true,"state":"ok","started_at":"not a time"}"#;
    assert!(serde_json::from_str::<Run>(raw).is_err());
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new(dir.path(), memory(), Duration::ZERO);
    app.announcer
        .unreadable("vani printed something that is not JSON");
    assert_eq!(app.posted.posted(), []);
    assert_eq!(
        app.announcer.last_skip(),
        Some("vani status could not be read: vani printed something that is not JSON")
    );
}

#[test]
fn error_text_never_reaches_the_posted_notice() {
    // The app never sees the run's error text as notice text: it posts only vani's words.
    let run = Run {
        error: Some("secret detail".to_owned()),
        ..run_with(Some(
            r#"{"v":1,"announce":true,"title":"Vani run failed","body":"The digest could not be finished.","thread_id":"vani-run-2026-10-14","key":"k"}"#,
        ))
    };
    let n = read_post(&run);
    assert_eq!(n.title, "Vani run failed");
    assert_eq!(n.body, "The digest could not be finished.");
}

// MARK: The announced key on disk

#[test]
fn the_announced_key_persists_beside_the_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preferences.json");
    fs::write(&file, r#"{"other":[1,2],"lastAnnouncedRun":7}"#).unwrap();
    let store = DefaultsAnnouncedRuns::new(file.clone());
    assert_eq!(store.last_announced(), None, "a number is no key");
    store.set_last_announced(Some("run-1"));
    let reopened = DefaultsAnnouncedRuns::new(file.clone());
    assert_eq!(reopened.last_announced().as_deref(), Some("run-1"));
    let settings: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        settings,
        serde_json::json!({"other": [1, 2], "lastAnnouncedRun": "run-1"})
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    reopened.set_last_announced(None);
    assert_eq!(DefaultsAnnouncedRuns::new(file).last_announced(), None);
    let left = fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(left, 1, "no temporary file is left behind");
}

/// An unreadable file reads as empty and stays as it is until a value is set.
#[test]
fn an_unreadable_settings_file_reads_as_empty_and_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preferences.json");
    assert_eq!(
        DefaultsAnnouncedRuns::new(file.clone()).last_announced(),
        None
    );
    for bad in ["{torn", "[]", ""] {
        fs::write(&file, bad).unwrap();
        let store = DefaultsAnnouncedRuns::new(file.clone());
        assert_eq!(store.last_announced(), None, "{bad:?}");
        assert_eq!(fs::read_to_string(&file).unwrap(), bad);
        store.set_last_announced(Some("k"));
        let reopened = DefaultsAnnouncedRuns::new(file.clone());
        assert_eq!(reopened.last_announced().as_deref(), Some("k"));
    }
}

/// A key that cannot be saved is still known to this process: the run is announced once, not at
/// every status read.
#[test]
fn a_key_that_cannot_be_saved_is_remembered_while_the_app_runs() {
    let dir = tempfile::tempdir().unwrap();
    let store = DefaultsAnnouncedRuns::new(dir.path().join("missing/preferences.json"));
    store.set_last_announced(Some("run-1"));
    assert_eq!(store.last_announced().as_deref(), Some("run-1"));
}

// MARK: Announcing once, while the app holds the notifier lock

/// An app opened a minute before the run began.
fn open_app(dir: &tempfile::TempDir) -> App {
    App::open_since(dir.path(), memory(), started() - seconds(60))
}

#[test]
#[ignore = "needs notifier_lock"]
fn a_run_is_announced_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_app(&dir);
    let run = last_run(State::Ok);
    for n in [0, 0, 60] {
        app.consider(&run, at(n));
    }
    assert_eq!(app.posted.posted().len(), 1);
    assert_eq!(app.announcer.last_skip(), Some(ALREADY));

    // The app relaunched before the run ended (a new lock, the same store): still quiet.
    app.lock.lock().unwrap().release();
    let mut again = App::open_since(dir.path(), app.store.clone(), started() - seconds(60));
    again.consider(&run, now());
    assert_eq!(again.posted.posted(), []);
    assert_eq!(again.announcer.last_skip(), Some(ALREADY));
}

#[test]
#[ignore = "needs notifier_lock"]
fn the_next_run_is_announced() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_app(&dir);
    app.consider(&last_run(State::Ok), now());
    let day = seconds(86400);
    let next = ended(State::Failed, started() + day, finished() + day);
    app.consider(&next, now() + day);
    assert_eq!(app.posted.titles(), ["Vani digest", "Vani run failed"]);
    let posted = app.posted.posted();
    assert_ne!(posted[0].key, posted[1].key);
    assert_eq!(posted[1].thread_id, "vani-run-2026-10-15");
}

#[test]
#[ignore = "needs notifier_lock"]
fn a_running_record_then_its_end_announces_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_app(&dir);
    let going = Run {
        started_at: Some(started()),
        notice: Some(NoticeWire::Skip("the run is still going".to_owned())),
        ..Run::new(State::Running)
    };
    app.consider(&going, now());
    assert_eq!(app.posted.posted(), []);
    assert_eq!(app.announcer.last_skip(), Some("the run is still going"));
    app.consider(&last_run(State::Ok), now());
    assert_eq!(app.posted.posted().len(), 1);
    assert_eq!(app.announcer.last_skip(), None);
}

#[test]
#[ignore = "needs notifier_lock"]
fn skipped_reads_leave_the_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_app(&dir);
    let corrupt = Run {
        ok: false,
        reason: Some("corrupt".to_owned()),
        ..Run::new(State::Unknown)
    };
    app.consider(&corrupt, now());
    app.consider(&Run::new(State::Never), now());
    assert_eq!(app.store.last_announced(), None);
}

#[test]
#[ignore = "needs notifier_lock"]
fn a_relaunched_app_reads_the_key_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let store = || {
        Arc::new(DefaultsAnnouncedRuns::new(
            dir.path().join("preferences.json"),
        ))
    };
    let since = started() - seconds(60);
    let mut app = App::open_since(dir.path(), store(), since);
    app.consider(&last_run(State::Ok), now());
    assert_eq!(app.posted.posted().len(), 1);
    app.lock.lock().unwrap().release();
    let mut again = App::open_since(dir.path(), store(), since);
    again.consider(&last_run(State::Ok), now());
    assert_eq!(again.posted.posted(), []);
}

// MARK: Daemon as the fallback

#[test]
#[ignore = "needs notifier_lock"]
fn a_run_that_ended_before_the_app_took_the_lock_is_the_daemons() {
    // The app opened after the run ended: the daemon saw no lock and posted.
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::open_since(dir.path(), memory(), finished() + seconds(60));
    let decision = app.consider(&last_run(State::Ok), now());
    assert_eq!(decision, skip(THE_DAEMONS));
    assert_eq!(app.posted.posted(), []);
    assert_eq!(app.store.last_announced(), None);
}

/// Finished exactly when the lock was taken: the app's.
#[test]
#[ignore = "needs notifier_lock"]
fn a_run_that_ended_as_the_app_took_the_lock_is_the_apps() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::open_since(dir.path(), memory(), finished());
    app.consider(&last_run(State::Ok), now());
    assert_eq!(app.posted.posted().len(), 1);
}

#[test]
#[ignore = "needs notifier_lock"]
fn the_first_read_takes_the_lock_and_leaves_earlier_runs_to_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new(dir.path(), memory(), Duration::ZERO);
    app.consider(&last_run(State::Ok), now());
    assert_eq!(app.posted.posted(), []);
    // The next day's run ends while the app is up: the app announces it.
    let day = seconds(86400);
    let next = ended(State::Ok, started() + day, finished() + day);
    app.consider(&next, now() + day);
    assert_eq!(app.posted.posted().len(), 1);
    let lock = app.lock.lock().unwrap();
    assert_eq!(
        lock.path(),
        Some(&*dir.path().join(NotifierLock::RELATIVE_PATH))
    );
    assert_eq!(
        lock.held_since(),
        Some(now()),
        "keeping the lock does not move its start"
    );
}

/// No lock, no notice: another holder announces the run, and this app says why it did not.
#[test]
#[ignore = "needs notifier_lock"]
fn without_the_lock_the_app_posts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let _holder = open_app(&dir);
    let mut app = App::new(dir.path(), memory(), Duration::ZERO);
    let decision = app.consider(&last_run(State::Ok), now());
    assert_eq!(
        decision,
        skip(
            "the daemon announces runs, because this app does not hold the notifier lock: another copy of Vani Apply announces runs"
        )
    );
    assert_eq!(app.posted.posted(), []);
    assert_eq!(app.store.last_announced(), None);
}

// MARK: The daemon's handoff

#[test]
#[ignore = "needs notifier_lock"]
fn a_handoff_launch_announces_the_run_that_just_ended_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new(dir.path(), memory(), GRACE);
    let run = last_run(State::Failed);
    // The daemon finished the run, then launched the app: it took the lock 30 s later.
    let decision = app.consider(&run, finished() + seconds(30));
    assert!(matches!(decision, RunNoticeDecision::Post(_)));
    // The daemon's second notice for the same run (config stale after the
    // digest) finds the lock held; a relaunch would also find the key.
    app.consider(&run, finished() + seconds(90));
    assert_eq!(app.posted.titles(), ["Vani run failed"]);
}

#[test]
#[ignore = "needs notifier_lock"]
fn a_handoff_launch_still_leaves_older_runs_to_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new(dir.path(), memory(), GRACE);
    let decision = app.consider(&last_run(State::Ok), finished() + GRACE + seconds(1));
    assert_eq!(decision, skip(THE_DAEMONS));
    assert_eq!(app.posted.posted(), []);
    assert_eq!(app.store.last_announced(), None);
}

#[test]
fn only_yes_makes_a_handoff_launch() {
    let exe = "/Applications/Vani Apply.app/Contents/MacOS/VaniApply";
    let grace =
        |args: &[&str]| handoff_grace(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
    assert_eq!(grace(&[exe, ARGUMENT, "YES"]), GRACE);
    for args in [
        &[exe][..],
        &[exe, ARGUMENT],
        &[exe, ARGUMENT, "NO"],
        &[exe, ARGUMENT, "yes "],
        &[exe, "-VaniApplyAnnounce=YES"],
        // The executable path is never read as the switch.
        &[ARGUMENT, "YES"],
        &[],
        // Last occurrence wins.
        &[exe, ARGUMENT, "YES", ARGUMENT, "NO"],
    ] {
        assert_eq!(grace(args), Duration::ZERO, "{args:?}");
    }
}
