//! Ports `ScheduleAgentTests.swift` and `ScheduleAgentRealVaniTests.swift`: the daemon's launch (environment, key
//! outcomes), its relaunch policy and supervision (real child processes), its log, and the plist that ships it. Nothing
//! registers anything with launchd and nothing reads the real Keychain. Left out: the tests of the Swift bundle script,
//! package and `main.swift`, and of the Swift suite's own pid parser. `BundleMember`'s are in `agent/tests.rs`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::agent::tests::{fake_vani, poll_until, script};
use crate::bank_validator::BankError;
use crate::pipeline::{PipelineClient, PipelineStatus};
use crate::schedule_toggle::{ScheduleToggle, ScheduleToggleRegistration, ScheduleToggleTone};

const SENTINEL: &str = "sk-or-v1-SENTINEL-must-reach-only-the-childs-environment";
const LONG: Duration = Duration::from_secs(10);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

// MARK: relaunch policy

fn policy(base: u64, cap: u64, stable_after: u64) -> RelaunchPolicy {
    RelaunchPolicy::new(
        Duration::from_secs(base),
        Duration::from_secs(cap),
        Duration::from_secs(stable_after),
    )
}

#[test]
fn the_relaunch_wait_doubles_to_a_cap_and_never_spins() {
    let mut p = policy(10, 300, 300);
    let waits: Vec<u64> = (0..9)
        .map(|_| p.exited(Duration::from_secs(1)).as_secs())
        .collect();
    assert_eq!(waits, [10, 20, 40, 80, 160, 300, 300, 300, 300]);
    // A crash loop for a day is a bounded number of starts, not a tight loop.
    let mut day = RelaunchPolicy::default();
    let mut waited = Duration::ZERO;
    let mut starts = 0;
    while waited < Duration::from_secs(86_400) {
        waited += day.exited(Duration::ZERO);
        starts += 1;
    }
    assert!(starts < 400, "{starts}");
    // Never zero and never past the cap, whatever the history.
    for _ in 0..10_000 {
        assert!((10..=300).contains(&day.exited(Duration::ZERO).as_secs()));
    }
}

#[test]
fn a_long_lived_daemon_starts_the_backoff_over() {
    let mut p = policy(10, 300, 300);
    for _ in 0..8 {
        p.exited(Duration::from_secs(2));
    }
    assert_eq!(
        p.exited(Duration::from_secs(600)).as_secs(),
        10,
        "it ran ten minutes: this is a fresh failure"
    );
    assert_eq!(p.exited(Duration::from_secs(2)).as_secs(), 20);
    assert_eq!(
        p.exited(Duration::from_secs(299)).as_secs(),
        40,
        "just under stable is still a short run"
    );
}

// MARK: log

#[test]
fn log_lines_are_one_bounded_line_each() {
    let line = ScheduleLog::line(
        &format!("a\nb\r\nc {}", "é".repeat(1000)),
        OffsetDateTime::UNIX_EPOCH,
    );
    assert!(
        line.starts_with("1970-01-01T00:00:00Z vani-schedule-agent: a b c é"),
        "{line}"
    );
    assert!(line.ends_with("…\n"));
    assert_eq!(line.matches('\n').count(), 1);
    assert!(line.chars().count() < 500);
}

#[cfg(unix)]
#[test]
fn the_log_appends_refuses_symlinks_and_rotates_when_large() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("logs/vani.err.log");
    let log = ScheduleLog::new();
    log.write("first", &path);
    log.write("second", &path);
    let text = std::fs::read_to_string(&path).expect("log");
    assert_eq!(text.lines().count(), 2);
    let mode = |path: &Path| std::fs::metadata(path).expect("there").permissions().mode() & 0o777;
    assert_eq!(
        (mode(&path), mode(&dir.path().join("logs"))),
        (0o600, 0o700)
    );

    ScheduleLog::rotate_if_large(&path, text.len() as u64);
    assert!(path.exists(), "not larger than the cap");
    ScheduleLog::rotate_if_large(&path, 5);
    assert!(!path.exists());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("logs/vani.err.log.1")).expect("aside"),
        text
    );

    // A symlink planted at the log is not written through, and not rotated either.
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, "untouched").expect("write");
    std::os::unix::fs::symlink(&target, &path).expect("link");
    log.write("through the link", &path);
    assert_eq!(std::fs::read_to_string(&target).expect("read"), "untouched");
    ScheduleLog::rotate_if_large(&path, 1);
    assert!(path.is_symlink());
}

#[test]
fn a_missing_store_is_logged_as_a_fixed_line() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("log");
    report_store_failure(&path, &ScheduleLog::new());
    let text = std::fs::read_to_string(&path).expect("log");
    assert!(
        text.ends_with(&format!("vani-schedule-agent: {STORE_FAILURE_LINE}\n")),
        "{text}"
    );
    assert_eq!(text.matches('/').count(), 0, "it names no path");
}

#[test]
fn the_descriptions_say_what_became_of_the_key_and_never_hold_it() {
    use DraftRunnerKeyOutcome::{Failed, NotFound, NotRequested, Present};
    assert_eq!(describe(&Present), "decision key read from the Keychain");
    assert_eq!(describe(&NotRequested), "decision key not requested");
    for off in [
        NotFound,
        Failed("Keychain refused (status -25293)".to_owned()),
    ] {
        assert!(
            describe(&off).ends_with("the daemon runs with the model disabled"),
            "{off:?}"
        );
    }
    assert!(describe(&Failed("status -25293".to_owned())).contains("-25293"));
}

#[test]
fn the_paths_are_the_saved_ones() {
    let settings = DraftSettings {
        vani_config: "/c/config.json".into(),
        vani_state_dir: "/s".into(),
        ..Default::default()
    };
    let paths = resolve(&settings);
    assert_eq!(
        (paths.config_path.as_str(), paths.state_dir.as_str()),
        ("/c/config.json", "/s")
    );
    assert_eq!(
        log_url(&paths.state_dir),
        Path::new("/s/logs/vani.err.log"),
        "the log `vani launchd plist` also uses"
    );
}

// MARK: supervisor (real children)

#[derive(Clone)]
struct Rig {
    dir: Arc<tempfile::TempDir>,
    log: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        let dir = Arc::new(tempfile::tempdir().expect("tempdir"));
        let log = dir.path().join("logs/vani.err.log");
        Rig { dir, log }
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).to_string_lossy().into_owned()
    }

    fn script(&self, body: &str) -> PathBuf {
        let path = self.dir.path().join("daemon.sh");
        script(&path, &format!("#!/bin/sh\n{body}\n"));
        path
    }

    /// A daemon that sets `trap`, then publishes its pid by rename, so that the pid file is there only once the
    /// trap is, and is never read half written.
    fn trapping(&self, trap: &str) -> PathBuf {
        let pid = self.path("pid");
        self.script(&format!("trap {trap} TERM; echo $$ > '{pid}.part'; mv '{pid}.part' '{pid}'; while :; do sleep 0.05; done"))
    }

    fn pid(&self) -> i32 {
        assert!(
            poll_until(LONG, || Path::new(&self.path("pid")).exists()),
            "the daemon came up: {}",
            self.log_text()
        );
        std::fs::read_to_string(self.path("pid"))
            .expect("pid")
            .trim()
            .parse()
            .expect("a pid")
    }

    fn start(&self, program: &Path) -> ScheduleAttempt {
        self.start_with(program, DraftRunnerKeyOutcome::Present, "fp")
    }

    fn start_with(
        &self,
        program: &Path,
        decision_key: DraftRunnerKeyOutcome,
        fingerprint: &str,
    ) -> ScheduleAttempt {
        let environment = BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
        let launch = DraftRunnerLaunch {
            program: program.to_owned(),
            arguments: vec!["daemon".into()],
            environment,
            decision_key,
        };
        ScheduleAttempt::Start {
            launch,
            log: self.log.clone(),
            fingerprint: fingerprint.to_owned(),
        }
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn logged(&self, text: &str) -> bool {
        self.log_text().contains(text)
    }
}

fn quick() -> ScheduleSupervisorOptions {
    ScheduleSupervisorOptions {
        policy: RelaunchPolicy::new(ms(50), ms(100), Duration::from_secs(60)),
        watch_interval: ms(100),
        stop_grace: Duration::from_secs(5),
        ..Default::default()
    }
}

#[cfg(unix)]
fn gone(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe {
        libc::kill(pid, 0) != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

/// A supervisor running on a thread of its own. A test that fails before it stops one leaves no daemon: dropping this
/// kills the child it started and waits for `run` to return.
struct Supervised {
    supervisor: Arc<ScheduleSupervisor>,
    ended: Arc<AtomicBool>,
}

impl Supervised {
    fn new(
        rig: &Rig,
        options: ScheduleSupervisorOptions,
        attempt: impl Fn() -> ScheduleAttempt + Send + Sync + 'static,
    ) -> Self {
        let supervisor = Arc::new(ScheduleSupervisor::new(
            Arc::new(attempt),
            rig.log.clone(),
            options,
        ));
        let ended = Arc::new(AtomicBool::new(false));
        let (running, done) = (Arc::clone(&supervisor), Arc::clone(&ended));
        std::thread::spawn(move || {
            running.run();
            done.store(true, Ordering::SeqCst);
        });
        Supervised { supervisor, ended }
    }

    fn starts(&self) -> usize {
        self.supervisor.starts()
    }

    fn wait_starts(&self, count: usize) -> bool {
        poll_until(LONG, || self.starts() >= count)
    }

    /// `run` returned within `limit`.
    fn ends_within(&self, limit: Duration) -> bool {
        poll_until(limit, || self.ended.load(Ordering::SeqCst))
    }

    fn stop(&self) {
        self.supervisor.stop();
        assert!(
            self.ends_within(LONG),
            "run() returns once the daemon is stopped"
        );
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        self.supervisor.stop();
        poll_until(Duration::from_secs(8), || {
            self.supervisor.force_stop_child();
            self.ended.load(Ordering::SeqCst)
        });
    }
}

#[test]
fn a_start_that_cannot_be_built_is_retried_and_logged_not_spun() {
    let r = Rig::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (count, log) = (Arc::clone(&calls), r.log.clone());
    let s = Supervised::new(&r, quick(), move || {
        count.fetch_add(1, Ordering::SeqCst);
        ScheduleAttempt::CannotStart {
            why: "settings are unreadable".into(),
            log: Some(log.clone()),
        }
    });
    assert!(poll_until(LONG, || calls.load(Ordering::SeqCst) >= 3));
    s.stop();
    assert_eq!(s.starts(), 0);
    assert!(calls.load(Ordering::SeqCst) < 40);
    assert!(r.logged("cannot start the daemon: settings are unreadable"));
}

#[test]
fn a_stop_during_the_attempt_starts_nothing() {
    let r = Rig::new();
    let (entered, waiting) = mpsc::channel();
    let (rig, entered) = (r.clone(), Mutex::new(entered));
    let s = Supervised::new(&r, quick(), move || {
        let _ = entered.lock().expect("lock").send(());
        std::thread::sleep(ms(200)); // a Keychain prompt
        rig.start(Path::new("/bin/sh"))
    });
    waiting.recv_timeout(LONG).expect("attempted");
    s.stop();
    assert_eq!((s.starts(), r.log_text()), (0, String::new()));
}

#[test]
fn a_restart_reason_is_a_key_added_rotated_or_removed_and_never_a_timeout() {
    use KeychainItemMetadata::Missing;
    let at = |seconds: i64| KeychainItemMetadata::Present {
        modification_date: Some(
            OffsetDateTime::from_unix_timestamp(1_700_000_000 + seconds).expect("time"),
        ),
    };
    let r = Rig::new();
    let supervisor =
        |now: Option<KeychainItemMetadata>, slow: Duration, fingerprint: Option<&'static str>| {
            let options = ScheduleSupervisorOptions {
                current_fingerprint: Arc::new(move || fingerprint.map(str::to_owned)),
                key_metadata: Some(Arc::new(move || {
                    std::thread::sleep(slow);
                    now
                })),
                watch_bound: ms(300),
                ..Default::default()
            };
            ScheduleSupervisor::new(Arc::new(|| unreachable!("not run")), r.log.clone(), options)
        };
    let (present, not_found) = (
        DraftRunnerKeyOutcome::Present,
        DraftRunnerKeyOutcome::NotFound,
    );
    let failed = DraftRunnerKeyOutcome::Failed("Keychain refused".into());
    let added = Some("the decision key is now in the Keychain");
    let rotated = Some("the decision key changed in the Keychain");
    let removed = Some("the decision key was removed from the Keychain");
    for (now, key, started, want) in [
        (Some(at(0)), &not_found, Some(Missing), added),
        (Some(at(0)), &present, Some(at(0)), None),
        (Some(at(60)), &present, Some(at(0)), rotated),
        (Some(Missing), &present, Some(at(60)), removed),
        (Some(Missing), &present, None, removed),
        (Some(Missing), &not_found, Some(Missing), None),
        (Some(at(0)), &present, None, None),
        (None, &present, Some(at(0)), None),
        // A refused or unanswered read would prompt again: only the owner's toggle retries it.
        (Some(at(0)), &failed, Some(at(0)), None),
    ] {
        let reason =
            supervisor(now, Duration::ZERO, Some("fp")).restart_reason(key, "fp", started.as_ref());
        assert_eq!(reason, want, "{now:?} {key:?} {started:?}");
    }
    let slow = supervisor(Some(Missing), ms(900), Some("fp"));
    assert_eq!(slow.restart_reason(&present, "fp", Some(&at(0))), None);

    let changed = Some("the app's Vani settings changed");
    assert_eq!(
        supervisor(None, Duration::ZERO, Some("new")).restart_reason(&present, "fp", None),
        changed
    );
    let unreadable = supervisor(None, Duration::ZERO, None);
    assert_eq!(
        unreadable.restart_reason(&present, "fp", None),
        None,
        "an edit in progress restarts nothing"
    );
}

#[cfg(unix)]
mod with_real_children {
    use super::*;

    #[test]
    fn a_daemon_that_keeps_crashing_is_started_again_with_a_bounded_wait() {
        let r = Rig::new();
        // The second daemon the ledger lock refuses looks the same: it exits at once, non-zero.
        let program = r.script("echo 'vani: ledger: locked by another process'; exit 3");
        let rig = r.clone();
        let s = Supervised::new(&r, quick(), move || rig.start(&program));
        assert!(s.wait_starts(4), "it kept starting it: {}", r.log_text());
        s.stop();
        assert!(s.starts() < 40, "bounded by the wait, not a tight loop");
        assert!(r.logged("daemon ended (status 3)") && r.logged("starting it again in"));
        assert!(
            r.logged("vani: ledger: locked"),
            "the daemon's own output is in the same log, appended not truncated"
        );
    }

    #[test]
    fn a_missing_binary_is_logged_and_retried() {
        let r = Rig::new();
        let rig = r.clone();
        let s = Supervised::new(&r, quick(), move || {
            rig.start(Path::new("/nonexistent/vani"))
        });
        assert!(poll_until(LONG, || r.logged("trying again in")));
        s.stop();
        assert!(r.logged("the vani binary is missing"), "{}", r.log_text());
    }

    #[test]
    fn the_key_reaches_the_child_and_nothing_else_writes_it() {
        let r = Rig::new();
        let marker = r.path("marker");
        let program = r.script(&format!(
            "printf '%s' \"$OPENROUTER_API_KEY\" > '{marker}'; exec sleep 30"
        ));
        let rig = r.clone();
        let s = Supervised::new(&r, quick(), move || {
            let mut attempt = rig.start(&program);
            if let ScheduleAttempt::Start { launch, .. } = &mut attempt {
                launch
                    .environment
                    .insert("OPENROUTER_API_KEY".into(), SENTINEL.into());
            }
            attempt
        });
        let holds = || std::fs::read_to_string(&marker).is_ok_and(|text| text == SENTINEL);
        assert!(poll_until(LONG, holds), "the child holds the key");
        s.stop();
        assert!(
            !r.logged("SENTINEL"),
            "the agent's own log lines never hold it"
        );
        assert!(r.logged("decision key read from the Keychain"));
    }

    #[test]
    fn stop_ends_the_daemon_with_sigterm_and_waits_for_it() {
        let r = Rig::new();
        // A daemon that cleans up on SIGTERM (it removes daemon.json) takes a moment to do so.
        let cleaned = r.path("cleaned");
        let program = r.trapping(&format!("'sleep 0.3; echo done > \"{cleaned}\"; exit 0'"));
        let rig = r.clone();
        let s = Supervised::new(&r, quick(), move || rig.start(&program));
        let pid = r.pid();
        let started = Instant::now();
        s.supervisor.stop();
        assert!(started.elapsed() < ms(250), "stop() itself does not wait");
        assert!(s.ends_within(LONG));
        assert!(
            started.elapsed() > ms(250),
            "run() waited for the daemon's cleanup"
        );
        assert!(
            Path::new(&cleaned).exists(),
            "the daemon ran its SIGTERM cleanup before the agent returned"
        );
        assert!(gone(pid), "no daemon is left behind");
        assert_eq!(s.starts(), 1, "a stop is not followed by a restart");
    }

    #[test]
    fn a_daemon_that_ignores_sigterm_is_killed_after_the_grace() {
        let r = Rig::new();
        let program = r.trapping("''");
        let rig = r.clone();
        let options = ScheduleSupervisorOptions {
            stop_grace: ms(400),
            ..quick()
        };
        let s = Supervised::new(&r, options, move || rig.start(&program));
        let pid = r.pid();
        let started = Instant::now();
        s.supervisor.stop();
        assert!(
            started.elapsed() < ms(300),
            "stop() returns during the grace instead of waiting it out"
        );
        assert!(s.ends_within(LONG));
        assert!(started.elapsed() >= ms(400));
        assert!(
            poll_until(Duration::from_secs(3), || gone(pid)),
            "SIGKILL after the grace"
        );
    }

    #[test]
    fn force_stop_child_kills_a_daemon_that_ignores_sigterm() {
        let r = Rig::new();
        let program = r.trapping("''");
        let rig = r.clone();
        let options = ScheduleSupervisorOptions {
            policy: policy(30, 30, 300),
            watch_interval: Duration::from_secs(60),
            stop_grace: Duration::from_secs(30),
            ..quick()
        };
        let s = Supervised::new(&r, options, move || rig.start(&program));
        let pid = r.pid();
        s.supervisor.force_stop_child();
        assert!(
            poll_until(Duration::from_secs(2), || gone(pid)),
            "SIGKILL without waiting out the grace"
        );
        s.stop();
    }

    #[test]
    fn a_stop_during_the_backoff_returns_at_once() {
        let r = Rig::new();
        let program = r.script("exit 1");
        let rig = r.clone();
        let options = ScheduleSupervisorOptions {
            policy: policy(600, 600, 3600),
            ..quick()
        };
        let s = Supervised::new(&r, options, move || rig.start(&program));
        assert!(poll_until(LONG, || r.logged("starting it again in 600 s")));
        s.supervisor.stop();
        assert!(s.ends_within(Duration::from_secs(2)));
    }

    #[test]
    fn stop_signals_the_child_while_a_watch_check_is_stuck() {
        let r = Rig::new();
        let cleaned = r.path("cleaned");
        let program = r.trapping(&format!("'echo done > \"{cleaned}\"; exit 0'"));
        let rig = r.clone();
        // The watch check outlives the assertion. The child is signalled in time only if
        // stop() itself SIGTERMs it, not when that check returns.
        let options = ScheduleSupervisorOptions {
            current_fingerprint: Arc::new(|| {
                std::thread::sleep(Duration::from_secs(30));
                None
            }),
            watch_interval: ms(50),
            watch_bound: Duration::from_secs(4),
            ..quick()
        };
        let s = Supervised::new(&r, options, move || rig.start(&program));
        r.pid();
        std::thread::sleep(ms(150)); // the watch check is inside the stuck fingerprint
        s.supervisor.stop();
        s.supervisor.stop(); // a second signal must not crash or start another daemon
        assert!(
            poll_until(Duration::from_secs(2), || Path::new(&cleaned).exists()),
            "{}",
            r.log_text()
        );
        assert!(s.ends_within(LONG));
        assert_eq!(s.starts(), 1);
    }

    #[test]
    fn changed_settings_restart_the_daemon_on_the_new_pair() {
        let r = Rig::new();
        let program = r.script("exec sleep 30");
        let saved = Arc::new(Mutex::new("old".to_owned()));
        let read = |saved: &Arc<Mutex<String>>| {
            let saved = Arc::clone(saved);
            move || saved.lock().expect("lock").clone()
        };
        let (now, built_from, rig) = (read(&saved), read(&saved), r.clone());
        let options = ScheduleSupervisorOptions {
            current_fingerprint: Arc::new(move || Some(now())),
            ..quick()
        };
        let s = Supervised::new(&r, options, move || {
            rig.start_with(&program, DraftRunnerKeyOutcome::Present, &built_from())
        });
        assert!(s.wait_starts(1));
        std::thread::sleep(ms(400));
        assert_eq!(s.starts(), 1, "unchanged settings: left running");
        *saved.lock().expect("lock") = "new".to_owned();
        assert!(
            s.wait_starts(2),
            "it started again from the new settings: {}",
            r.log_text()
        );
        assert!(r.logged("restarting the daemon: the app's Vani settings changed"));
        s.stop();
    }

    /// The key as the Keychain has it now: `None` for no key, else when it was last changed.
    fn with_key(key: &Arc<Mutex<Option<i64>>>, r: &Rig) -> Supervised {
        let program = r.script("exec sleep 30");
        let (now, at_start, rig) = (Arc::clone(key), Arc::clone(key), r.clone());
        let options = ScheduleSupervisorOptions {
            key_metadata: Some(Arc::new(move || {
                Some(match *now.lock().expect("lock") {
                    None => KeychainItemMetadata::Missing,
                    Some(at) => KeychainItemMetadata::Present {
                        modification_date: OffsetDateTime::from_unix_timestamp(at).ok(),
                    },
                })
            })),
            ..quick()
        };
        Supervised::new(r, options, move || {
            let key = match *at_start.lock().expect("lock") {
                None => DraftRunnerKeyOutcome::NotFound,
                Some(_) => DraftRunnerKeyOutcome::Present,
            };
            rig.start_with(&program, key, "fp")
        })
    }

    #[test]
    fn a_key_added_rotated_or_removed_restarts_the_daemon_once_each() {
        for (before, after, reason) in [
            (None, Some(100), "the decision key is now in the Keychain"),
            (
                Some(100),
                Some(200),
                "the decision key changed in the Keychain",
            ),
            (
                Some(100),
                None,
                "the decision key was removed from the Keychain",
            ),
        ] {
            let r = Rig::new();
            let key = Arc::new(Mutex::new(before));
            let s = with_key(&key, &r);
            assert!(s.wait_starts(1));
            std::thread::sleep(ms(350));
            assert_eq!(s.starts(), 1, "unchanged: left running");
            *key.lock().expect("lock") = after;
            assert!(s.wait_starts(2), "{}", r.log_text());
            std::thread::sleep(ms(350));
            assert_eq!(s.starts(), 2, "not restarted again: {}", r.log_text());
            assert!(r.logged(reason), "{}", r.log_text());
            s.stop();
        }
    }

    #[test]
    fn a_watch_check_that_hangs_does_not_restart_the_daemon() {
        let r = Rig::new();
        let program = r.script("exec sleep 30");
        let rig = r.clone();
        // Each is longer than the bound, and its value would restart the daemon if it were awaited.
        let options = ScheduleSupervisorOptions {
            current_fingerprint: Arc::new(|| {
                std::thread::sleep(ms(1200));
                Some("new".to_owned())
            }),
            key_metadata: Some(Arc::new(|| {
                std::thread::sleep(ms(1200));
                Some(KeychainItemMetadata::Missing)
            })),
            watch_interval: ms(50),
            watch_bound: ms(200),
            ..quick()
        };
        let s = Supervised::new(&r, options, move || rig.start(&program));
        assert!(s.wait_starts(1));
        std::thread::sleep(ms(1600));
        assert_eq!(s.starts(), 1, "{}", r.log_text());
        s.stop();
    }

    #[test]
    fn a_config_restart_is_immediate_only_after_the_daemon_has_lived() {
        let r = Rig::new();
        let program = r.script("sleep 1.5; exit 75");
        let rig = r.clone();
        let options = ScheduleSupervisorOptions {
            policy: policy(30, 30, 300),
            ..quick()
        };
        let s = Supervised::new(&r, options, move || rig.start(&program));
        assert!(s.wait_starts(2), "{}", r.log_text());
        assert!(r.logged(CONFIG_RESTART_NOTE) && !r.logged("starting it again in 30"));
        s.stop();

        let r = Rig::new();
        let program = r.script("exit 75");
        let rig = r.clone();
        let s = Supervised::new(&r, quick(), move || rig.start(&program));
        assert!(s.wait_starts(2), "{}", r.log_text());
        s.stop();
        assert!(
            r.logged("starting it again in") && !r.logged(CONFIG_RESTART_NOTE),
            "{}",
            r.log_text()
        );
    }
}

// MARK: the launch, from the saved settings

const VANI: &str = "/opt/vani-under-test/vani";

fn settings_dir(config: &str, state: &str, account: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let settings = DraftSettings {
        vani_config: config.into(),
        vani_state_dir: state.into(),
        anthropic_account: account.into(),
        ..Default::default()
    };
    settings.save(dir.path()).expect("saved");
    dir
}

fn found(key: Option<&'static str>) -> KeyLookup {
    Arc::new(move || Ok(key.map(str::to_owned)))
}

fn attempted(dir: &Path, key: KeyLookup) -> ScheduleAttempt {
    attempt(
        dir,
        Path::new(VANI),
        DraftRunnerKeySource::NoKey,
        ms(300),
        Some(key),
    )
}

fn launched(attempt: ScheduleAttempt) -> (DraftRunnerLaunch, PathBuf) {
    match attempt {
        ScheduleAttempt::Start { launch, log, .. } => (launch, log),
        ScheduleAttempt::CannotStart { why, .. } => panic!("expected a start: {why}"),
    }
}

fn refusal(attempt: ScheduleAttempt) -> (String, Option<PathBuf>) {
    match attempt {
        ScheduleAttempt::Start { .. } => panic!("expected a refusal"),
        ScheduleAttempt::CannotStart { why, log } => (why, log),
    }
}

#[test]
fn the_daemon_gets_the_saved_pair_and_the_key_in_its_environment_only() {
    let dir = settings_dir("/Users/o/cfg/config.json", "/Users/o/cfg/state", "");
    let (l, log) = launched(attempted(dir.path(), found(Some(SENTINEL))));
    assert_eq!(
        (l.program.as_path(), l.arguments.as_slice()),
        (Path::new(VANI), &["daemon".to_owned()][..])
    );
    for (name, want) in [
        ("VANI_CONFIG", "/Users/o/cfg/config.json"),
        ("VANI_STATE_DIR", "/Users/o/cfg/state"),
        ("OPENROUTER_API_KEY", SENTINEL),
        // The app read the key; vani must not read the Keychain again.
        ("VANI_NO_KEYCHAIN", "1"),
    ] {
        assert_eq!(
            l.environment.get(name).map(String::as_str),
            Some(want),
            "{name}"
        );
    }
    assert_eq!(l.decision_key, DraftRunnerKeyOutcome::Present);
    assert_eq!(log, Path::new("/Users/o/cfg/state/logs/vani.err.log"));
    // The same environment a manual run gets, key included.
    let settings = DraftSettings::load(dir.path()).expect("settings");
    let manual = settings.runner(
        Path::new(VANI),
        DraftRunnerKeySource::NoKey,
        ms(300),
        Some(found(Some(SENTINEL))),
        JarvisLocationState::Absent,
    );
    let DraftRunnerPrepared::Launch(m) = manual.prepare(&["run-once".to_owned()], true, true)
    else {
        panic!("manual run refused")
    };
    assert_eq!(m.environment, l.environment);
}

#[test]
fn empty_settings_pin_the_default_pair_not_nothing() {
    let dir = settings_dir("", "", "");
    let (l, log) = launched(attempted(dir.path(), found(None)));
    assert_eq!(
        l.environment.get("VANI_CONFIG"),
        Some(&vani_process::default_config_path())
    );
    assert_eq!(
        l.environment.get("VANI_STATE_DIR"),
        Some(&vani_process::default_state_dir())
    );
    assert_eq!(log, log_url(&vani_process::default_state_dir()));
}

#[test]
fn a_missing_refused_or_unanswered_key_starts_the_daemon_without_it_and_says_why() {
    let dir = settings_dir("/c/config.json", "/c/state", "");
    let start = |lookup| {
        let (l, _) = launched(attempted(dir.path(), lookup));
        assert!(!l.environment.contains_key("OPENROUTER_API_KEY"));
        assert_eq!(
            l.environment.get("VANI_NO_KEYCHAIN").map(String::as_str),
            Some("1"),
            "vani does not retry the read"
        );
        l.decision_key
    };
    for lookup in [found(None), found(Some("")), found(Some("  \n"))] {
        assert_eq!(
            start(lookup),
            DraftRunnerKeyOutcome::NotFound,
            "a visible outcome, not a quiet no-op"
        );
    }
    let denied: KeyLookup = Arc::new(|| {
        Err(BankError::new(
            "Keychain refused access to openrouter-api-key (status -25293)",
            None,
        ))
    });
    assert!(matches!(start(denied), DraftRunnerKeyOutcome::Failed(why) if why.contains("-25293")));
    let began = Instant::now();
    let hung: KeyLookup = Arc::new(|| {
        std::thread::sleep(Duration::from_secs(30));
        Ok(Some(SENTINEL.to_owned()))
    });
    assert!(
        matches!(start(hung), DraftRunnerKeyOutcome::Failed(why) if why.contains("not answered"))
    );
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "the read is abandoned at its bound, not waited out"
    );
}

#[test]
fn unreadable_or_relative_settings_refuse_instead_of_starting_against_the_wrong_pair() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join(DraftSettings::FILE_NAME);
    for (text, want) in [
        ("{not json", "unreadable"),
        (r#"{"vaniConfig":"rel/config.json"}"#, "absolute"),
    ] {
        std::fs::write(&file, text).expect("write");
        let (why, _) = refusal(attempted(dir.path(), found(Some(SENTINEL))));
        assert!(why.contains(want), "{why}");
        assert_eq!(
            current_fingerprint(dir.path(), None),
            None,
            "an edit in progress never restarts a running daemon"
        );
    }
}

/// Answers `config models` with the providers `$VANI_CONFIG` names, as vani does.
fn models_vani(dir: &Path) -> PathBuf {
    let choice = |id: &str, service: &str, env: &str| {
        format!(
            r#"{{"id":"{id}","label":"{id}","model":"m","host":"h","keychain_service":"{service}","key_envs":["{env}"]}}"#
        )
    };
    let decision = [
        choice("openrouter", "openrouter-api-key", "OPENROUTER_API_KEY"),
        choice("subq", "subq-api-key", "SUBQ_API_KEY"),
    ]
    .join(",");
    let llm = r#"{"id":"anthropic","label":"Claude","models":[]},{"id":"gemini","label":"Google","models":[]}"#;
    let body = format!(
        r#"#!/bin/sh
[ "$1 $2" = "config models" ] || exit 1
name() {{ sed -n "s/.*\"$1\":{{\"provider\":\"\([a-z]*\)\".*/\1/p" "$VANI_CONFIG"; }}
d=$(name decide); l=$(name llm)
printf '{{"decision":{{"provider":"%s","model":"m","choices":[%s]}},"llm":{{"provider":"%s","model":"","triage_model":"","choices":[%s]}}}}\n' "${{d:-openrouter}}" '{decision}' "$l" '{llm}'
"#
    );
    fake_vani(dir, &body)
}

/// Switching the decision or llm provider in Settings rewrites the config, not the settings;
/// the daemon must still restart, because it holds the old provider's key.
#[test]
fn the_fingerprint_tracks_the_providers_keys_the_pair_and_the_account() {
    let cfg = tempfile::tempdir().expect("tempdir");
    let vani = models_vani(cfg.path());
    let config = cfg.path().join("config.json");
    let state = cfg.path().join("state");
    let (config_text, state_text) = (config.to_string_lossy(), state.to_string_lossy());
    let dir = settings_dir(&config_text, &state_text, "");
    let print = |json: &str| {
        std::fs::write(&config, json).expect("write");
        current_fingerprint(dir.path(), Some(&vani)).expect("a fingerprint")
    };
    let liquid = print(r#"{"decide":{"model":"a"},"llm":{"provider":"anthropic"}}"#);
    let subq = print(r#"{"decide":{"provider":"subq"},"llm":{"provider":"anthropic"}}"#);
    let gemini = print(r#"{"decide":{"provider":"subq"},"llm":{"provider":"gemini"}}"#);
    assert_ne!(liquid, subq);
    assert_ne!(subq, gemini);
    let edited = print(r#"{"decide":{"model":"b"},"llm":{"provider":"anthropic"},"watchlist":[]}"#);
    assert_eq!(
        liquid, edited,
        "an edit that changes no key does not restart it"
    );
    assert!(subq.contains("subq-api-key SUBQ_API_KEY"));
    assert_eq!(
        decision_key_service(dir.path(), Some(&vani)),
        "openrouter-api-key"
    );

    let of = |config, state, account| {
        current_fingerprint(settings_dir(config, state, account).path(), None)
    };
    let a = of("/a/config.json", "/a/state", "");
    assert!(a.is_some());
    assert_eq!(a, of("/a/config.json", "/a/state", ""));
    assert_ne!(a, of("/b/config.json", "/a/state", ""));
    assert_ne!(a, of("/a/config.json", "/a/state", "work"));
}

#[test]
fn an_anthropic_config_without_the_launcher_refuses_rather_than_start_keyless() {
    let cfg = tempfile::tempdir().expect("tempdir");
    let vani = models_vani(cfg.path());
    let config = cfg.path().join("config.json");
    std::fs::write(&config, r#"{"llm":{"provider":"anthropic"}}"#).expect("write");
    let dir = settings_dir(
        &config.to_string_lossy(),
        &cfg.path().join("state").to_string_lossy(),
        "",
    );
    let keys = DraftRunnerKeySource::AnthropicAccount(None);
    let (why, log) = refusal(attempt(
        dir.path(),
        &vani,
        keys,
        Duration::from_secs(5),
        Some(found(None)),
    ));
    assert!(why.contains("anthropic-account is not installed"), "{why}");
    assert!(log.is_some(), "the refusal is written to the daemon log");
}

#[test]
fn jarvis_reaches_the_daemon_and_a_broken_one_refuses_without_leaking_its_file() {
    let dir = settings_dir("/c/config.json", "/c/state", "");
    let print = || current_fingerprint(dir.path(), None).expect("a fingerprint");
    let home = tempfile::tempdir().expect("tempdir");
    let binary = fake_vani(home.path(), "#!/bin/sh\nexit 0\n");
    let (root, bank) = (home.path().join("root"), home.path().join("bank.json"));
    std::fs::create_dir(&root).expect("folder");
    std::fs::write(&bank, "{}").expect("write");
    let file = dir.path().join(JarvisLocation::FILE_NAME);
    let absent = print();

    let named = serde_json::json!({"binary": binary, "root": root, "bank": bank});
    std::fs::write(&file, named.to_string()).expect("write");
    let configured = print();
    let (l, _) = launched(attempted(dir.path(), found(Some(SENTINEL))));
    for (name, want) in [
        ("VANI_JARVIS_BINARY", &binary),
        ("VANI_JARVIS_ROOT", &root),
        ("VANI_JARVIS_BANK", &bank),
    ] {
        assert_eq!(
            l.environment.get(name).map(String::as_str),
            want.to_str(),
            "{name}"
        );
    }
    let sock = "/run/jarvis.sock";
    let named = serde_json::json!({"socket": sock, "binary": binary, "root": root, "bank": bank});
    std::fs::write(&file, named.to_string()).expect("write");
    let listening = print();
    let (l, _) = launched(attempted(dir.path(), found(Some(SENTINEL))));
    let told = l.environment.get("VANI_JARVIS_SOCKET");
    assert_eq!(told.map(String::as_str), Some(sock));
    contacts::write(dir.path());
    let copied = print();

    let secret = "SECRET-JARVIS-BODY-TOKEN";
    std::fs::write(&file, format!("{{not valid json {secret}")).expect("write");
    let broken = print();
    let (why, log) = refusal(attempted(dir.path(), found(Some(SENTINEL))));
    assert!(why.contains("Jarvis") && !why.contains(secret), "{why}");
    assert!(log.is_some());

    // contacts-copied without jarvis.json is also broken and must fail closed.
    std::fs::remove_file(&file).expect("remove");
    let marker_only = print();
    let (why, log) = refusal(attempted(dir.path(), found(Some(SENTINEL))));
    assert!(why.contains("Jarvis") && log.is_some(), "{why}");

    let all = [
        &absent,
        &configured,
        &listening,
        &copied,
        &broken,
        &marker_only,
    ];
    assert_eq!(
        std::collections::HashSet::from(all).len(),
        all.len(),
        "each state restarts the daemon"
    );
    std::fs::remove_file(dir.path().join(contacts::NAME)).expect("remove");
    assert_eq!(print(), absent);
}

// MARK: the shipped plist and the bundle

/// Reads the fixtures below: `not a plist`, `array`, or a `key=value` per line (`key` alone is not a string).
fn fake_plist(data: &[u8]) -> PlistContents {
    match std::str::from_utf8(data) {
        Err(_) | Ok("not a plist") => PlistContents::NotAPropertyList,
        Ok(text) if text.contains('\0') => PlistContents::NotAPropertyList,
        Ok("array") => PlistContents::NotADictionary,
        Ok(text) => PlistContents::Dictionary(
            text.lines()
                .map(|line| match line.split_once('=') {
                    Some((key, value)) => (key.to_owned(), Some(value.to_owned())),
                    None => (line.to_owned(), None),
                })
                .collect(),
        ),
    }
}

#[cfg(unix)]
struct Bundle {
    root: tempfile::TempDir,
    app: PathBuf,
    plist: PathBuf,
    helper: PathBuf,
}

#[cfg(unix)]
impl Bundle {
    fn new() -> Bundle {
        let root = tempfile::tempdir().expect("tempdir");
        let app = root.path().join("App.app");
        let agents = app.join("Contents/Library/LaunchAgents");
        let helper = app.join("Contents/Helpers").join(HELPER_NAME);
        std::fs::create_dir_all(&agents).expect("folder");
        std::fs::create_dir_all(helper.parent().expect("folder")).expect("folder");
        script(&helper, "#!/bin/sh\nexit 0\n");
        Bundle {
            root,
            plist: agents.join(PLIST_NAME),
            app,
            helper,
        }
    }

    fn write(&self, data: impl AsRef<[u8]>) -> &Bundle {
        std::fs::write(&self.plist, data).expect("write");
        self
    }

    fn inspected(&self) -> ScheduleAgentBundleCopy {
        inspect_with(&self.app, fake_plist)
    }

    /// The sentence this bundle is refused with, after "The schedule agent ".
    fn refused(&self) -> String {
        match self.inspected() {
            ScheduleAgentBundleCopy::Unusable(why) => why
                .strip_prefix("The schedule agent ")
                .expect("one of this module's sentences")
                .to_owned(),
            other => panic!("{other:?}"),
        }
    }
}

const GOOD: &str = "Label=dev.vbcr.vani.schedule.agent\nBundleProgram=Contents/Helpers/vani-schedule-agent\nRunAtLoad\nKeepAlive";

#[cfg(unix)]
#[test]
fn inspect_refuses_a_bundle_that_cannot_register_this_agent() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let b = Bundle::new();
    assert_eq!(b.inspected(), ScheduleAgentBundleCopy::Absent);
    assert_eq!(
        inspect(&b.root.path().join("missing.app")),
        ScheduleAgentBundleCopy::Absent
    );

    std::fs::create_dir(&b.plist).expect("folder");
    assert_eq!(b.refused(), "plist is not a file.");
    std::fs::remove_dir(&b.plist).expect("remove");
    symlink(b.root.path().join("no-such-plist"), &b.plist).expect("link");
    assert_eq!(b.refused(), "plist is outside this copy of the app.");
    std::fs::remove_file(&b.plist).expect("remove");
    // A dangling link whose target would still be inside the bundle is simply missing.
    symlink(b.app.join("Contents/Helpers/missing-plist"), &b.plist).expect("link");
    assert_eq!(b.inspected(), ScheduleAgentBundleCopy::Absent);
    std::fs::remove_file(&b.plist).expect("remove");
    // A good plist that lives outside is not made registrable by a link, and is not read as this bundle's.
    let outside = b.root.path().join("real.plist");
    std::fs::write(&outside, GOOD).expect("write");
    symlink(&outside, &b.plist).expect("link");
    assert_eq!(b.refused(), "plist is outside this copy of the app.");
    std::fs::remove_file(&b.plist).expect("remove");

    for (data, want) in [
        (b"".to_vec(), "plist is empty."),
        (b"not a plist".to_vec(), "plist is not a property list."),
        (b"array".to_vec(), "plist is not a dictionary."),
        (vec![0; PLIST_BYTE_CAP], "plist is not a property list."),
        (vec![0; PLIST_BYTE_CAP + 1], "plist is larger than 64 KiB."),
    ] {
        assert_eq!(b.write(data).refused(), want);
    }
    b.write(GOOD);
    std::fs::set_permissions(&b.plist, std::fs::Permissions::from_mode(0o0)).expect("mode");
    // Root reads a file of any mode.
    if std::fs::File::open(&b.plist).is_err() {
        assert_eq!(b.refused(), "plist could not be read.");
    }
}

#[cfg(unix)]
#[test]
fn inspect_accepts_only_this_agents_plist_and_an_inside_executable_helper() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let b = Bundle::new();
    assert_eq!(b.write(GOOD).inspected(), ScheduleAgentBundleCopy::Ready);
    let with = |key: &str| format!("{GOOD}\n{key}");
    assert_eq!(
        b.write(with("MachServices")).refused(),
        "plist contains MachServices, so it was not registered."
    );
    let both = with("MachServices\nEnvironmentVariables");
    assert_eq!(
        b.write(both).refused(),
        "plist contains EnvironmentVariables, so it was not registered."
    );
    assert_eq!(
        b.write(GOOD.replace("dev.vbcr", "other")).refused(),
        "plist is not the schedule agent."
    );
    assert_eq!(
        b.write(GOOD.replace("Label=", "Label")).refused(),
        "plist is not the schedule agent."
    );
    let elsewhere = GOOD.replace("Contents/Helpers/vani-schedule-agent", "/usr/bin/true");
    assert_eq!(
        b.write(elsewhere).refused(),
        "plist does not name its helper."
    );

    b.write(GOOD);
    std::fs::remove_file(&b.helper).expect("remove");
    assert_eq!(b.refused(), "helper is not in this copy of the app.");
    std::fs::create_dir(&b.helper).expect("folder");
    assert_eq!(b.refused(), "helper is not a file.");
    std::fs::remove_dir(&b.helper).expect("remove");
    symlink("/bin/sh", &b.helper).expect("link");
    assert_eq!(b.refused(), "helper is outside this copy of the app.");
    std::fs::remove_file(&b.helper).expect("remove");
    std::fs::write(&b.helper, "#!/bin/sh\nexit 0\n").expect("write");
    std::fs::set_permissions(&b.helper, std::fs::Permissions::from_mode(0o644)).expect("mode");
    assert_eq!(b.refused(), "helper cannot be run.");
    std::fs::set_permissions(&b.helper, std::fs::Permissions::from_mode(0o755)).expect("mode");
    assert_eq!(b.inspected(), ScheduleAgentBundleCopy::Ready);

    // A link to a good plist that resolves inside the bundle is this bundle's plist.
    let inner = b.plist.with_file_name("inner.plist");
    std::fs::rename(&b.plist, &inner).expect("move");
    symlink(&inner, &b.plist).expect("link");
    assert_eq!(b.inspected(), ScheduleAgentBundleCopy::Ready);
}

fn shipped_plist() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../macos/Support/LaunchAgents")
        .join(PLIST_NAME);
    std::fs::read_to_string(path).expect("the shipped plist")
}

/// The real reader, on the plist that ships and on a binary one.
#[cfg(target_os = "macos")]
#[test]
fn the_shipped_schedule_agent_plist_stays_registrable() {
    let b = Bundle::new();
    b.write(shipped_plist());
    assert_eq!(inspect(&b.app), ScheduleAgentBundleCopy::Ready);
    let value = plist::Value::from_reader(std::io::Cursor::new(shipped_plist())).expect("a plist");
    value.to_file_binary(&b.plist).expect("written");
    assert_eq!(inspect(&b.app), ScheduleAgentBundleCopy::Ready);
    plist::Value::Array(vec!["nope".into()])
        .to_file_xml(&b.plist)
        .expect("written");
    let why = "The schedule agent plist is not a dictionary.".to_owned();
    assert_eq!(inspect(&b.app), ScheduleAgentBundleCopy::Unusable(why));
}

#[test]
fn the_shipped_plist_names_the_helper_listens_on_nothing_and_holds_no_key() {
    let text = shipped_plist();
    let value = |key: &str| {
        let (_, after) = text
            .split_once(&format!("<key>{key}</key>"))
            .unwrap_or_else(|| panic!("no {key}"));
        after
            .trim_start()
            .lines()
            .next()
            .expect("a value")
            .trim()
            .to_owned()
    };
    assert_eq!(value("Label"), format!("<string>{LABEL}</string>"));
    assert_eq!(
        value("BundleProgram"),
        format!("<string>Contents/Helpers/{HELPER_NAME}</string>")
    );
    assert_eq!(value("RunAtLoad"), "<true/>");
    assert_eq!(
        value("SuccessfulExit"),
        "<false/>",
        "a crash restarts the helper; a clean exit stays down"
    );
    let number = |key: &str| {
        let value = value(key);
        value
            .trim_start_matches("<integer>")
            .trim_end_matches("</integer>")
            .parse::<u64>()
            .expect("a number")
    };
    assert!(number("ThrottleInterval") >= 10);
    assert!(
        number("ExitTimeOut") > STOP_GRACE.as_secs(),
        "launchd must not kill the helper before the daemon's grace is up"
    );
    for forbidden in FORBIDDEN_PLIST_KEYS {
        assert!(
            !text.contains(&format!("<key>{forbidden}</key>")),
            "{forbidden}"
        );
    }
    for secret in ["OPENROUTER", "ANTHROPIC", "sk-"] {
        assert!(!text.contains(secret), "{secret}");
    }
}

// MARK: against the real vani

/// The Go vani this repository builds. A test that needs it skips loudly when it is absent.
pub(crate) fn real_vani() -> Option<PathBuf> {
    let built = std::env::var_os("VANI_TEST_BINARY").map(PathBuf::from);
    let beside = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../build/vani");
    let found = built
        .into_iter()
        .chain([beside])
        .find(|path| path.is_file());
    if found.is_none() {
        eprintln!(
            "SKIPPED: no Go vani in build/ and VANI_TEST_BINARY is not set; build it to run the contract test"
        );
    }
    found
}

/// A 0700 copy of the seeded demo named by `VANI_TEST_DEMO` (a folder with config.json and state/), the vani to ask
/// about it, and its config and state as `DraftRunnerOptions` and the like take them. `None`, said aloud, without one.
#[cfg(unix)]
pub(crate) fn demo() -> Option<(tempfile::TempDir, PathBuf, Option<String>, Option<String>)> {
    let vani = real_vani()?;
    let Some(seeded) = std::env::var_os("VANI_TEST_DEMO") else {
        eprintln!("SKIPPED: VANI_TEST_DEMO names no seeded demo folder, so no real reply was read");
        return None;
    };
    // A tempdir is 0700, and `cp -a` keeps the modes inside it.
    let world = tempfile::tempdir().expect("tempdir");
    let copy = |name: &str| {
        let from = Path::new(&seeded).join(name);
        let copied = std::process::Command::new("cp")
            .arg("-a")
            .arg(from)
            .arg(world.path())
            .status()
            .expect("cp");
        assert!(copied.success(), "{name}");
        Some(world.path().join(name).to_string_lossy().into_owned())
    };
    let (config, state) = (copy("config.json"), copy("state"));
    Some((world, vani, config, state))
}

/// The supervised `vani daemon`, end to end except for launchd and the Keychain: `vani status --json` sees it keeping
/// the schedule, the model on or off, a second daemon is refused by the ledger lock, and a stop removes its record.
#[cfg(unix)]
#[test]
fn the_supervised_real_daemon_keeps_the_schedule_with_and_without_the_key() {
    let Some(vani) = real_vani() else { return };
    for key in [Some(SENTINEL), None] {
        let world = tempfile::tempdir().expect("tempdir");
        let (config, state) = (world.path().join("config.json"), world.path().join("state"));
        let (config, state) = (
            config.to_string_lossy().into_owned(),
            state.to_string_lossy().into_owned(),
        );
        let environment = vani_process::environment(Some(&config), Some(&state), None, None);
        let run = |arguments: &[&str], environment: &BTreeMap<String, String>| {
            vani_process::run(
                &vani,
                arguments,
                environment,
                None,
                Duration::from_secs(30),
                64 * 1024,
                None,
                None,
            )
        };
        let made = run(&["init"], &environment);
        assert_eq!(
            made.status,
            Some(0),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let settings = settings_dir(&config, &state, "");
        let again = {
            let (vani, settings) = (vani.clone(), settings.path().to_owned());
            move || {
                attempt(
                    &settings,
                    &vani,
                    DraftRunnerKeySource::NoKey,
                    Duration::from_secs(5),
                    Some(found(key)),
                )
            }
        };
        let rig = Rig {
            dir: Arc::new(tempfile::tempdir().expect("tempdir")),
            log: log_url(&state),
        };
        let s = Supervised::new(&rig, ScheduleSupervisorOptions::default(), again.clone());
        let record = Path::new(&state).join("runs/daemon.json");
        assert!(
            poll_until(Duration::from_secs(30), || record.exists()),
            "{}",
            rig.log_text()
        );
        let client = PipelineClient::new(
            vani.clone(),
            Some(config.clone()),
            Some(state.clone()),
            PipelineClient::TIMEOUT,
        );
        let status = || -> PipelineStatus { client.status().expect("a status") };
        let seen = status();
        let daemon = seen.daemon.as_ref().expect("a daemon");
        let model = daemon
            .model
            .as_ref()
            .expect("a vani that reports its model");
        assert!(daemon.running && seen.schedule.kept == Some(true));
        assert_eq!(model.enabled, key.is_some());
        let toggle = ScheduleToggle::make(
            ScheduleToggleRegistration::Enabled,
            None,
            Some(daemon),
            false,
            &ScheduleAgentBundleCopy::Absent,
        );
        if key.is_some() {
            assert_eq!(toggle.tone, ScheduleToggleTone::Normal, "{toggle:?}");
            // A second daemon (another copy, a shell) is refused by the ledger lock and exits.
            let (launch, _) = launched(again());
            let second = run(&["daemon"], &launch.environment);
            assert!(
                !second.timed_out && second.status != Some(0),
                "a second daemon must not run beside the first"
            );
            assert_eq!(status().daemon.and_then(|d| d.pid), daemon.pid);
        } else {
            let reason = model.reason.as_deref().unwrap_or_default();
            assert!(
                reason.contains("OPENROUTER_API_KEY is not set")
                    && reason.contains("VANI_NO_KEYCHAIN is set"),
                "{reason}"
            );
            assert_eq!(toggle.tone, ScheduleToggleTone::Warning);
            assert!(rig.logged("no decision key in the Keychain"));
        }
        s.supervisor.stop();
        assert!(s.ends_within(Duration::from_secs(60)));
        assert!(
            !record.exists(),
            "a stop ends the daemon with SIGTERM, which removes daemon.json"
        );
        assert!(!rig.logged("SENTINEL"));
        assert_eq!(s.starts(), 1);
    }
}

// MARK: termination

/// Runs in a process of its own (this test binary again), so no other test's process handles the signals.
#[cfg(unix)]
#[test]
fn a_termination_signal_is_sent_on_and_does_not_end_the_process() {
    const CHILD: &str = "VANI_TERMINATION_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let (send, terminated) = mpsc::channel();
        on_termination(send).expect("registered");
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGTERM] {
            // SAFETY: signals this process, which now handles both.
            assert_eq!(unsafe { libc::raise(signal) }, 0);
            terminated.recv_timeout(LONG).expect("told of the signal");
        }
        // A child started now ends on SIGTERM: it has neither the handler nor a blocked signal.
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        // SAFETY: the child is this test's own and is not reaped yet.
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().expect("ended").signal(), Some(libc::SIGTERM));
        return;
    }
    let name =
        "schedule_agent::tests::a_termination_signal_is_sent_on_and_does_not_end_the_process";
    let ran = std::process::Command::new(std::env::current_exe().expect("this binary"))
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("ran");
    let said = String::from_utf8_lossy(&ran.stdout).into_owned();
    assert!(
        ran.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&ran.stderr)
    );
}
