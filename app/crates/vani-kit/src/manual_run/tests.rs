//! ManualRunTests, and the RunLogsTests that start a run.

use super::*;
use crate::drafting::DraftRunnerOptions;
use crate::pipeline::{
    PipelineStatusLastRun, PipelineStatusLastRunState, PipelineStatusLastRunTrigger,
};

type Options = ManualRunOptions;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// The arguments as vani would see them, joined by spaces; none here holds a space but "el paso".
fn args(o: &Options) -> String {
    o.arguments("run-once").unwrap().join(" ")
}

fn has(text: &str, wanted: &[&str]) {
    for want in wanted {
        assert!(text.contains(want), "{want:?} missing from: {text}");
    }
}

fn lacks(text: &str, unwanted: &[&str]) {
    for word in unwanted {
        assert!(!text.contains(word), "{word:?} in: {text}");
    }
}

const NO_CAP: &str = "This status does not say what advance_per_run is.";

// MARK: Options

#[test]
fn backlog_pass_uses_the_config_cap_and_writes_no_digest() {
    let o = Options::BACKLOG;
    let no_digest = Options {
        no_digest: true,
        ..Options::default()
    };
    assert_eq!(o, no_digest);
    assert_eq!(args(&o), "run-once --no-digest");
    assert_eq!(o.summary().as_deref(), Some("no digest"));
    assert_eq!(
        o.advance, 0,
        "a cap of the awaiting-triage count would skip postings waiting to be scored"
    );
    assert!(!o.us_first, "Triage now stays in the config's order");
    for waiting in [0, -1] {
        let help = Options::backlog_help(waiting, None);
        assert!(help.starts_with("Nothing is awaiting triage."), "{help}");
    }
    has(
        &Options::backlog_help(1, None),
        &["1 posting is awaiting triage."],
    );
}

/// The awaiting-triage count and advance_per_run are different numbers.
/// A kept schedule does not report the cap, and a shorter remainder waits.
#[test]
fn backlog_help_separates_the_waiting_count_from_the_cap() {
    let unknown = Options::backlog_help(2, None);
    has(
        &unknown,
        &[
            "2 postings are awaiting triage.",
            "The cap is advance_per_run.",
            "It is not the awaiting-triage count, because this pass also scores and explains postings already past triage.",
            NO_CAP,
            "Every board is listed first.",
            "No digest is written.",
            "A cap set in the sheet is a shorter pass.",
            "Start Run is what spends.",
            "These choices are not kept for the next Run Now.",
        ],
    );
    lacks(&unknown, &["advance_per_run of 2"]);
    for missing in [None, Some(0), Some(-4)] {
        has(&Options::backlog_help(5, missing), &[NO_CAP]);
    }

    let room = Options::backlog_help(2, Some(300));
    has(
        &room,
        &[
            "2 postings are awaiting triage.",
            "The cap is advance_per_run of 300.",
            "It is not the awaiting-triage count",
        ],
    );
    lacks(&room, &["at most 2", NO_CAP]);

    let over = Options::backlog_help(4000, Some(300));
    has(
        &over,
        &[
            "4,000 postings are awaiting triage.",
            "This pass advances at most 300 postings (advance_per_run).",
            "That cap also covers scoring and explaining postings already past triage.",
            "At least 3,700 awaiting triage stay for a later run.",
        ],
    );
    lacks(&over, &["The cap is advance_per_run of 4,000"]);
    has(
        &Options::backlog_help(301, Some(300)),
        &["At least 1 awaiting triage stays for a later run."],
    );

    let kept = Options::backlog_help_for_schedule(4000, Some(true), Some(300));
    has(&kept, &[NO_CAP]);
    lacks(&kept, &["at most 300"]);
    has(
        &Options::backlog_help_for_schedule(4, None, Some(300)),
        &[NO_CAP],
    );
    let unkept = Options::backlog_help_for_schedule(4000, Some(false), Some(300));
    assert_eq!(unkept, over);
    // An unkept schedule can still omit the number, and 0 is not a cap.
    for missing in [None, Some(0)] {
        let help = Options::backlog_help_for_schedule(4000, Some(false), missing);
        has(&help, &[NO_CAP]);
        lacks(&help, &["at most"]);
    }
}

/// Each Run Now choice has a short title and a detail that says what it changes.
#[test]
fn run_sheet_copy_says_what_each_choice_does() {
    for title in [ADVANCE_TITLE, CAP_TITLE, WORKERS_TITLE, US_TITLE] {
        lacks(title, &["(", "instead of"]);
        assert!(title.len() < 40, "{title}");
    }
    has(ADVANCE_DETAIL, &["no decision model is called"]);
    has(
        CAP_DETAIL,
        &[
            "advance_per_run",
            &formatted(Options::MAX_ADVANCE),
            "already past triage",
        ],
    );
    assert_eq!(CAP_LABEL, "Postings this run");
    has(
        WORKERS_DETAIL,
        &["advance_concurrency", &Options::MAX_WORKERS.to_string()],
    );
    assert_eq!(WORKERS_LABEL, "Workers");
    assert_eq!(
        US_DETAIL,
        "Advance postings located in the United States before the rest. It only changes the order; nothing is dropped."
    );
    has(EVERY_BOARD_DETAIL, &["every board"]);
    has(CHOSEN_BOARD_DETAIL, &["daily run"]);
}

/// The sheet says which path will run, and says it was opened from Triage now.
#[test]
fn run_sheet_says_where_it_came_from_and_whether_it_is_kept() {
    let triage = RunSheet::new(Options::BACKLOG, RunSheetSource::TriageNow);
    let again = RunSheet::new(Options::BACKLOG, RunSheetSource::TriageNow);
    assert_eq!(triage, again);
    assert_ne!(triage.id, again.id);
    let banner = Some(Options::TRIAGE_NOW_BANNER.to_owned());
    assert_eq!(triage.banner(), banner);
    assert!(!triage.remembers());
    let while_daemon = triage.presentation(true);
    assert_eq!(while_daemon.banner, banner);
    assert!(!while_daemon.remembers);
    assert_eq!(while_daemon.options, Options::BACKLOG);
    assert_eq!(
        while_daemon.footnote,
        "The daemon is running and holds the ledger, so it will make this run with its own keys."
    );

    let nine = Options {
        advance: 9,
        ..Options::default()
    };
    let run_now = RunSheet::new(nine, RunSheetSource::RunNow);
    assert_eq!(run_now.banner(), None);
    assert!(run_now.remembers());
    assert_ne!(run_now, triage);
    let alone = run_now.presentation(false);
    assert_eq!(alone.banner, None);
    assert!(alone.remembers);
    assert_eq!(
        alone.footnote,
        "A run is refused while another vani holds the ledger."
    );
    assert_eq!(Options::run_footnote(true), while_daemon.footnote);
    assert_eq!(Options::run_footnote(false), alone.footnote);
}

#[test]
fn default_options_are_a_plain_run_once() {
    let o = Options::default();
    assert!(o.is_default());
    assert_eq!(o.summary(), None);
    assert_eq!(args(&o), "run-once");
}

#[test]
fn every_override_becomes_its_flag() {
    let o = Options {
        advance: 40,
        boards: strings(&["gh:acme", "wd:intel/External"]),
        no_digest: true,
        ..Options::default()
    };
    assert_eq!(
        args(&o),
        "run-once --advance 40 --board gh:acme --board wd:intel/External --no-digest"
    );
    assert_eq!(
        o.summary().as_deref(),
        Some("2 boards; advance cap 40; no digest")
    );
    let list_only = Options {
        list_only: true,
        ..Options::default()
    };
    assert_eq!(args(&list_only), "run-once --list-only");
    assert_eq!(list_only.summary().as_deref(), Some("list only"));
}

/// A scope-only run is not the default run: status's `last_run.options` as
/// vani writes them (runscope_test.go) decode, read as an override, and are
/// worded as `vani runs show` words them.
#[test]
fn a_scoped_run_decodes_and_is_worded_as_vani_does() {
    let o: Options = serde_json::from_str(
        r#"{"companies":["acme","initech"],"states":["TX"],"areas":["el paso"],"or_remote":true,"no_digest":true}"#,
    )
    .unwrap();
    assert_eq!(
        o,
        Options {
            no_digest: true,
            companies: strings(&["acme", "initech"]),
            states: strings(&["TX"]),
            areas: strings(&["el paso"]),
            or_remote: true,
            ..Options::default()
        }
    );
    assert!(o.scoped());
    assert!(!o.is_default());
    assert_eq!(
        o.summary().as_deref(),
        Some("advancing only postings at acme, initech in TX, el paso or remote; no digest")
    );
    assert_eq!(
        o.arguments("run-once").unwrap(),
        [
            "run-once",
            "--company",
            "acme,initech",
            "--state",
            "TX",
            "--area",
            "el paso",
            "--or-remote",
            "--no-digest"
        ]
    );
    let alone: Options = serde_json::from_str(r#"{"remote":true}"#).unwrap();
    assert!(!alone.is_default());
    assert_eq!(
        alone.summary().as_deref(),
        Some("advancing only remote postings")
    );
    assert_eq!(
        alone.arguments("run-request").unwrap(),
        ["run-request", "--remote"]
    );
    // The same words as Go's TestScopeWords.
    let seven = Options {
        companies: strings(&["a", "b", "c", "d", "e", "f", "g"]),
        ..Options::default()
    };
    assert_eq!(
        seven.scope_words().as_deref(),
        Some("postings at a, b, c, d, e and 2 more companies")
    );
    let acme = Options {
        companies: strings(&["acme"]),
        ..Options::default()
    };
    let in_ca = Options {
        states: strings(&["CA"]),
        remote: true,
        ..acme.clone()
    };
    assert_eq!(
        in_ca.scope_words().as_deref(),
        Some("remote postings at acme in CA")
    );
    for (us_first, want) in [
        (
            false,
            "advance cap 20; advancing only postings at acme; no digest",
        ),
        (
            true,
            "advance cap 20; US first; advancing only postings at acme; no digest",
        ),
    ] {
        let o = Options {
            advance: 20,
            no_digest: true,
            us_first,
            ..acme.clone()
        };
        assert_eq!(o.summary().as_deref(), Some(want));
    }
    let us_first = Options {
        us_first: true,
        ..acme
    };
    assert_eq!(args(&us_first), "run-once --company acme --us-first");
    assert!(!us_first.is_default());
    assert_eq!(Options::default().scope_words(), None);
}

/// A scope vani would refuse is refused before vani starts.
#[test]
fn a_scope_vani_would_refuse_is_refused_first() {
    let of = |change: fn(&mut Options)| {
        let mut o = Options::default();
        change(&mut o);
        o
    };
    for bad in [
        of(|o| {
            o.list_only = true;
            o.companies = strings(&["acme"]);
        }),
        of(|o| {
            o.remote = true;
            o.or_remote = true;
        }),
        of(|o| o.or_remote = true),
        of(|o| o.companies = strings(&["acme, inc"])),
        of(|o| o.areas = strings(&[" "])),
    ] {
        assert!(bad.arguments("run-once").is_err(), "{bad:?}");
    }
}

/// The bounds vani's checkRunOptions applies are refused before vani starts.
#[test]
fn options_vani_would_refuse_are_refused_first() {
    let numbers = |advance, workers, list_only| Options {
        advance,
        workers,
        list_only,
        ..Options::default()
    };
    let boards = |boards: Vec<String>| Options {
        boards,
        ..Options::default()
    };
    let many = |n| boards(vec!["gh:acme".to_owned(); n]);
    let mut bad = vec![
        numbers(-1, 0, false),
        numbers(Options::MAX_ADVANCE + 1, 0, false),
        numbers(5, 0, true),
        numbers(0, -1, false),
        numbers(0, Options::MAX_WORKERS + 1, false),
        numbers(0, 4, true),
        many(Options::MAX_BOARDS + 1),
    ];
    bad.extend(["acme", ":acme", "gh:", "", "--list-only:x"].map(|b| boards(strings(&[b]))));
    for o in bad {
        assert!(
            o.arguments("run-once").is_err(),
            "advance {} workers {} boards {:?}",
            o.advance,
            o.workers,
            o.boards.first()
        );
    }
    let most = numbers(Options::MAX_ADVANCE, Options::MAX_WORKERS, false);
    assert!(most.arguments("run-once").is_ok());
    assert!(many(Options::MAX_BOARDS).arguments("run-once").is_ok());
}

/// A board is untrusted text in the refusal it causes: one bounded line.
#[test]
fn a_refused_board_is_named_in_one_bounded_line() {
    let o = Options {
        boards: vec![format!("two\nlines{}", "x".repeat(500))],
        ..Options::default()
    };
    let err = o.arguments("run-once").unwrap_err().to_string();
    assert!(err.starts_with("board two linesx"), "{err}");
    assert!(err.ends_with("… is not ats:token"), "{err}");
}

#[test]
fn workers_becomes_its_flag_and_summary() {
    let o = Options {
        advance: 20,
        workers: 4,
        us_first: true,
        ..Options::default()
    };
    assert!(!o.is_default());
    assert_eq!(args(&o), "run-once --advance 20 --workers 4 --us-first");
    assert_eq!(
        o.summary().as_deref(),
        Some("advance cap 20; 4 workers; US first")
    );
    let one = Options {
        workers: 1,
        ..Options::default()
    };
    assert_eq!(one.summary().as_deref(), Some("1 worker"));
}

#[test]
fn options_round_trip_through_go_names() {
    let o = Options {
        advance: 7,
        boards: strings(&["gh:a"]),
        no_digest: true,
        us_first: true,
        ..Options::default()
    };
    let json = serde_json::to_value(&o).unwrap();
    assert_eq!(json["no_digest"], true);
    assert_eq!(json["us_first"], true);
    assert_eq!(json["advance"], 7);
    assert!(json.get("usFirst").is_none(), "Go's key is us_first");
    assert_eq!(serde_json::from_value::<Options>(json).unwrap(), o);
    // Go omits zero values.
    let list_only: Options = serde_json::from_str(r#"{"list_only":true}"#).unwrap();
    assert_eq!(
        list_only,
        Options {
            list_only: true,
            ..Options::default()
        }
    );
}

// MARK: US first

#[test]
fn us_first_becomes_its_flag_only_when_set() {
    let us = Options {
        us_first: true,
        ..Options::default()
    };
    assert_eq!(args(&us), "run-once --us-first");
    assert_eq!(
        us.arguments("run-request").unwrap(),
        ["run-request", "--us-first"]
    );
    assert!(!us.is_default());
    assert_ne!(us, Options::default());
    assert_eq!(us.summary().as_deref(), Some("US first"));
    // It combines with the other overrides, in a fixed order.
    let all = Options {
        advance: 40,
        boards: strings(&["gh:a", "gh:b"]),
        no_digest: true,
        us_first: true,
        ..Options::default()
    };
    assert_eq!(
        args(&all),
        "run-once --advance 40 --board gh:a --board gh:b --us-first --no-digest"
    );
    assert_eq!(
        all.summary().as_deref(),
        Some("2 boards; advance cap 40; US first; no digest")
    );
    let without = Options {
        us_first: false,
        ..all
    };
    lacks(&args(&without), &["--us-first"]);
}

/// vani refuses --list-only with --us-first (nothing to order); the app says so first.
#[test]
fn us_first_with_list_only_is_refused_first() {
    let o = Options {
        list_only: true,
        us_first: true,
        ..Options::default()
    };
    for command in ["run-once", "run-request"] {
        has(
            &o.arguments(command).unwrap_err().to_string(),
            &["US first"],
        );
    }
}

#[test]
fn us_first_decodes_leniently_by_absence_and_strictly_by_type() {
    // Go omits it when false, and an older saved or recorded options object has no such key.
    for old in [
        "{}",
        r#"{"advance":3,"no_digest":true}"#,
        r#"{"us_first":false}"#,
    ] {
        assert!(
            !serde_json::from_str::<Options>(old).unwrap().us_first,
            "{old}"
        );
    }
    // A wrongly typed value is malformed, not silently false.
    assert!(serde_json::from_str::<Options>(r#"{"us_first":"yes"}"#).is_err());
}

// MARK: Status

fn last_run(json: &str) -> PipelineStatusLastRun {
    serde_json::from_str(json).unwrap()
}

#[test]
fn run_record_carries_us_first() {
    let r = last_run(
        r#"{"ok":true,"state":"ok","trigger":"manual","options":{"advance":7,"us_first":true}}"#,
    );
    let options = r.options.unwrap();
    assert_eq!((options.advance, options.us_first), (7, true));
    assert_eq!(
        options.summary().as_deref(),
        Some("advance cap 7; US first")
    );
    // A malformed options object is dropped, never failing the status read.
    let bad =
        last_run(r#"{"ok":true,"state":"ok","trigger":"manual","options":{"us_first":"yes"}}"#);
    assert_eq!(bad.options, None);
}

#[test]
fn status_carries_the_trigger_and_options() {
    let r = last_run(
        r#"{"ok":true,"state":"ok","trigger":"manual","options":{"advance":7,"boards":["gh:a"],"no_digest":true}}"#,
    );
    assert_eq!(r.trigger, Some(PipelineStatusLastRunTrigger::Manual));
    assert_eq!(
        r.options,
        Some(Options {
            advance: 7,
            boards: strings(&["gh:a"]),
            no_digest: true,
            ..Options::default()
        })
    );
    assert_eq!(
        last_run(r#"{"ok":true,"state":"ok","trigger":"schedule"}"#).trigger,
        Some(PipelineStatusLastRunTrigger::Schedule)
    );
    assert_eq!(
        last_run(r#"{"ok":true,"state":"ok","trigger":"webhook"}"#).trigger,
        Some(PipelineStatusLastRunTrigger::Unknown("webhook".to_owned()))
    );
}

/// An older vani records neither; a malformed options object is display
/// detail, so it is dropped and never fails the status read.
#[test]
fn older_and_malformed_runs_still_decode() {
    let old = last_run(r#"{"ok":true,"state":"ok"}"#);
    assert_eq!(old.trigger, None);
    assert_eq!(old.options, None);
    let bad = last_run(r#"{"ok":true,"state":"failed","trigger":"manual","options":"advance=7"}"#);
    assert_eq!(bad.state, PipelineStatusLastRunState::Failed);
    assert_eq!(bad.options, None);
    assert_eq!(bad.trigger, Some(PipelineStatusLastRunTrigger::Manual));
}

// MARK: Launch

fn launcher(vani: &Path, state_dir: &str, decision_key: Option<&str>) -> ManualRunLauncher {
    let decision_key = decision_key.map(str::to_owned);
    ManualRunLauncher::new(DraftRunner::new(
        vani,
        DraftRunnerOptions {
            state_dir: Some(state_dir.to_owned()),
            decision_key: Some(Arc::new(move || Ok(decision_key.clone()))),
            // No test reads this computer's Keychain.
            ai_studio_key: Arc::new(|| Ok(None)),
            adzuna_key: Arc::new(|| Ok(None)),
            workflow_key: Arc::new(|_| Ok(None)),
            ..DraftRunnerOptions::default()
        },
    ))
}

#[test]
#[ignore = "needs distribution_channel"]
fn refusals_before_anything_starts() {
    let state = tempfile::tempdir().unwrap();
    let state = state.path().to_str().unwrap();
    let launcher = launcher(Path::new("/nonexistent/vani"), state, None);
    let refused = |options: &Options, state_dir: &str| {
        launcher
            .start(options, state_dir, Arc::new(|_| {}))
            .unwrap_err()
            .to_string()
    };
    has(&refused(&Options::default(), ""), &["state folder"]);
    let bad = Options {
        advance: -1,
        ..Options::default()
    };
    has(&refused(&bad, state), &["advance cap"]);
    assert!(
        !ManualRunLauncher::log_url(state).exists(),
        "a refused run must not create its log"
    );
}

#[cfg(unix)]
mod launched {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// A stand-in `vani` that writes its argv and two environment variables to its
    /// output, then runs `body`; and a state folder for it.
    struct Fake {
        dir: tempfile::TempDir,
        exits: mpsc::Receiver<i32>,
        on_exit: Arc<dyn Fn(i32) + Send + Sync>,
    }

    impl Fake {
        fn new(body: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let vani = dir.path().join("vani");
            let script = format!(
                "#!/bin/sh\nprintf 'args: %s\\n' \"$*\"\nprintf 'state: %s\\n' \"$VANI_STATE_DIR\"\nprintf 'openrouter: %s\\n' \"${{OPENROUTER_API_KEY:-none}}\"\n{body}\n"
            );
            std::fs::write(&vani, script).unwrap();
            std::fs::set_permissions(&vani, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::create_dir(dir.path().join("state")).unwrap();
            let (send, exits) = mpsc::channel();
            let on_exit = Arc::new(move |code| {
                let _ = send.send(code);
            });
            Self {
                dir,
                exits,
                on_exit,
            }
        }

        fn state(&self) -> String {
            self.dir.path().join("state").to_str().unwrap().to_owned()
        }

        fn log(&self) -> PathBuf {
            ManualRunLauncher::log_url(&self.state())
        }

        fn start(&self, options: &Options, key: Option<&str>) -> anyhow::Result<Arc<LaunchedJob>> {
            launcher(&self.dir.path().join("vani"), &self.state(), key).start(
                options,
                &self.state(),
                self.on_exit.clone(),
            )
        }

        fn exit(&self) -> i32 {
            self.exits.recv_timeout(Duration::from_secs(10)).unwrap()
        }
    }

    #[test]
    #[ignore = "needs distribution_channel, drafting and vani_process"]
    fn writes_the_log_and_reports_the_exit() {
        let fake =
            Fake::new("echo 'vani: first' >&2; echo 'vani: another vani holds it' >&2; exit 1");
        let options = Options {
            advance: 3,
            us_first: true,
            ..Options::default()
        };
        let job = fake.start(&options, Some("or-test-key")).unwrap();
        assert_eq!(fake.exit(), 1);
        assert_eq!(job.exit_status(), Some(1));
        assert_eq!(job.log, fake.log());
        let log = std::fs::read_to_string(&job.log).unwrap();
        // The run gets the decision key drafting gets.
        has(
            &log,
            &[
                "args: run-once --advance 3 --us-first",
                &format!("state: {}", fake.state()),
                "openrouter: or-test-key",
            ],
        );
        let mode = std::fs::metadata(&job.log).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            vani_process::last_vani_line(&job.log, 200).as_deref(),
            Some("another vani holds it")
        );
    }

    #[test]
    #[ignore = "needs distribution_channel and drafting"]
    fn a_missing_vani_is_refused_and_leaves_no_log() {
        let fake = Fake::new("");
        std::fs::remove_file(fake.dir.path().join("vani")).unwrap();
        let err = fake.start(&Options::default(), None).unwrap_err();
        has(&err.to_string(), &["missing"]);
        assert!(!fake.log().exists());
    }

    /// Each run replaces the log; a log path that is a symlink is refused.
    #[test]
    #[ignore = "needs distribution_channel, drafting and vani_process"]
    fn log_is_truncated_and_never_follows_a_symlink() {
        let fake = Fake::new("exit 0");
        let log = fake.log();
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "old line\n".repeat(1000)).unwrap();
        fake.start(&Options::default(), None).unwrap();
        assert_eq!(fake.exit(), 0);
        lacks(&std::fs::read_to_string(&log).unwrap(), &["old line"]);
        assert_eq!(
            vani_process::last_vani_line(&log, 200),
            None,
            "no vani line in the log"
        );

        let target = fake.dir.path().join("elsewhere");
        std::fs::write(&target, "keep").unwrap();
        std::fs::remove_file(&log).unwrap();
        std::os::unix::fs::symlink(&target, &log).unwrap();
        assert!(fake.start(&Options::default(), None).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    /// Stop sends SIGTERM to the job this app started, which ends it.
    #[test]
    #[ignore = "needs distribution_channel, drafting and vani_process"]
    fn stop_ends_the_job() {
        let fake = Fake::new(
            "trap 'echo \"vani: run cancelled\" >&2; exit 1' TERM; echo ready; while :; do sleep 0.1; done",
        );
        let job = fake.start(&Options::default(), None).unwrap();
        // Stopped only once the script has set its trap.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&job.log).is_ok_and(|t| t.contains("ready")) {
            assert!(
                std::time::Instant::now() < deadline,
                "the job never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(job.is_running());
        assert_eq!(job.exit_status(), None);
        job.stop();
        fake.exit();
        assert!(!job.is_running());
        assert_eq!(
            vani_process::last_vani_line(&job.log, 200).as_deref(),
            Some("run cancelled")
        );
    }

    /// Only the log's tail is read, and the line is bounded to one line.
    #[test]
    #[ignore = "needs vani_process"]
    fn last_vani_line_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("manual.log");
        let text = format!(
            "vani: early line\n{}\nvani: {}\u{202E}\n",
            "x".repeat(40_000),
            "y".repeat(1000)
        );
        std::fs::write(&log, text).unwrap();
        let line = vani_process::last_vani_line(&log, 50).unwrap();
        assert_eq!(line.chars().count(), 50);
        assert!(line.starts_with("yyy"));
        assert_eq!(
            vani_process::last_vani_line(&dir.path().join("missing"), 50),
            None
        );
    }

    // MARK: keeping the previous run's log (RunLogsTests)

    /// The launcher rotates just before the run opens its log, and only for a run that starts.
    #[test]
    #[ignore = "needs distribution_channel, drafting and vani_process"]
    fn starting_a_run_keeps_the_previous_runs_log() {
        let fake = Fake::new("echo 'vani: this run'");
        let log = fake.log();
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "the previous run's output\n").unwrap();
        fake.start(&Options::default(), None).unwrap();
        assert_eq!(fake.exit(), 0);
        let kept: Vec<_> = std::fs::read_dir(run_logs::RunFiles::history_folder(&fake.state()))
            .unwrap()
            .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
            .collect();
        assert_eq!(kept, ["the previous run's output\n"]);
        let current = std::fs::read_to_string(&log).unwrap();
        has(&current, &["vani: this run"]);
        lacks(&current, &["previous run"]);
    }

    #[test]
    #[ignore = "needs distribution_channel"]
    fn a_refused_run_does_not_rotate() {
        let fake = Fake::new("");
        let log = fake.log();
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "kept in place\n").unwrap();
        let bad = Options {
            advance: -1,
            ..Options::default()
        };
        assert!(fake.start(&bad, None).is_err());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "kept in place\n");
        assert!(!run_logs::RunFiles::history_folder(&fake.state()).exists());
    }

    /// The launcher tells vani where the run's output goes, and a vani that
    /// ignores the variable still runs.
    #[test]
    #[ignore = "needs distribution_channel, drafting and vani_process"]
    fn the_launcher_names_the_log_to_vani() {
        let fake = Fake::new("echo \"vani: log is $VANI_RUN_LOG\"");
        fake.start(&Options::default(), None).unwrap();
        assert_eq!(fake.exit(), 0);
        let out = std::fs::read_to_string(fake.log()).unwrap();
        has(&out, &[&format!("vani: log is {}", fake.log().display())]);
    }
}
