//! PipelineTests, and the tests of other Swift files that hold this module: RunFailuresTests,
//! RunRequestTests, ScheduleKeptTests, StatusAdditiveKeysTests, SupportBundleTests, the backend labels of
//! ModelSwitchTests and the status facet of TargetSummaryTests.
//!
//! A negative limit is left out: a limit is a `usize` here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::*;
use crate::run_logs::RunFiles;

type Run = PipelineStatusLastRun;
type RunState = PipelineStatusLastRunState;
type Progress = PipelineStatusLastRunProgress;
type Boards = PipelineStatusLastRunBoards;
type Item = PipelineStatusLastRunBoardsItem;
type Outcome = PipelineStatusLastRunBoardsItemOutcome;
type Advance = PipelineStatusLastRunAdvance;
type Stop = PipelineStatusLastRunAdvanceStop;
type BackendErrors = PipelineStatusLastRunBackendErrors;
type Cause = PipelineStatusLastRunBackendErrorsCause;

/// 2026-10-14.
fn now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_792_000_000).unwrap()
}

/// `now` moved by this many seconds.
fn at(seconds: i64) -> OffsetDateTime {
    now() + time::Duration::seconds(seconds)
}

fn iso(d: OffsetDateTime) -> String {
    d.format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

/// What a `vani status --json` for a healthy install holds, with Go's times; each part can be swapped.
struct Reply<'a> {
    last_run: Option<&'a str>,
    backends: &'a str,
    ledger_ok: bool,
    version: i64,
    schedule_extra: &'a str,
    tail: &'a str,
}

impl Default for Reply<'_> {
    fn default() -> Self {
        Self {
            last_run: None,
            backends: r#"{"ok":true,"day":"2026-10-14","items":[{"ok":true,"name":"d1-ultra","kind":"openrouter","cap_usd":0.25,"spent_usd":0.1,"remaining_usd":0.15},{"ok":true,"name":"gemini","kind":"llm","cap_usd":1,"spent_usd":0.7,"remaining_usd":0.3}]}"#,
            ledger_ok: true,
            version: 1,
            schedule_extra: "",
            tail: "",
        }
    }
}

impl Reply<'_> {
    fn json(&self) -> String {
        let healthy = r#"{"ok":true,"state":"ok","started_at":"$S","finished_at":"$F","duration_sec":312.4,"postings_before":780,"postings_after":812,"counts_before":{"live":10,"digested":300,"dropped":240,"dead":200,"unsure":30},"counts_after":{"live":50,"digested":300,"dropped":250,"dead":200,"unsure":12}}"#
            .replace("$S", &iso(at(-3 * 3600 - 312)))
            .replace("$F", &iso(at(-3 * 3600)));
        let reason = if self.ledger_ok {
            ""
        } else {
            r#""reason":"ledger: corrupt events file","#
        };
        [
            format!(
                r#"{{"version":{},"generated_at":"{}","state_dir":"/Users/me/Library/Application Support/Vani/state","#,
                self.version,
                iso(now())
            ),
            r#""config":{"ok":true,"boards":42},"#.to_owned(),
            format!(
                r#""ledger":{{"ok":{},{reason}"exists":true,"path":"/s/ledger","total":812,"by_status":{{"digested":300,"dead":200,"dropped":250,"unsure":12,"live":50}}}},"#,
                self.ledger_ok
            ),
            format!(r#""last_run":{},"#, self.last_run.unwrap_or(&healthy)),
            format!(
                r#""schedule":{{"ok":true,"daily_at":"08:30","timezone":"America/Los_Angeles","next_run":"2026-10-15T15:30:00Z"{}}},"#,
                self.schedule_extra
            ),
            format!(r#""backends":{},"#, self.backends),
            r#""decide":{"ok":true,"shadow":"local","local_configured":true,"local_mode":"server","local_model":"d1-3b","lappi_configured":false}"#.to_owned(),
            format!("{}}}", self.tail),
        ]
        .concat()
    }

    fn status(&self) -> PipelineStatus {
        decode(&self.json())
    }
}

fn decode(json: &str) -> PipelineStatus {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}\n{json}"))
}

fn with_run(last_run: &str) -> PipelineStatus {
    Reply {
        last_run: Some(last_run),
        ..Reply::default()
    }
    .status()
}

fn with_tail(tail: &str) -> PipelineStatus {
    Reply {
        tail: &format!(",{tail}"),
        ..Reply::default()
    }
    .status()
}

fn with_schedule(schedule_extra: &str) -> PipelineStatus {
    Reply {
        schedule_extra,
        ..Reply::default()
    }
    .status()
}

fn decode_run(json: &str) -> Run {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}\n{json}"))
}

fn titles(s: &PipelineStatus, now: OffsetDateTime) -> Vec<String> {
    s.issues(now).into_iter().map(|i| i.title).collect()
}

fn strs<T>(items: &[T], get: impl Fn(&T) -> &str) -> Vec<&str> {
    items.iter().map(get).collect()
}

fn progress(stage: &str) -> Progress {
    Progress {
        stage: stage.to_owned(),
        ..Progress::new(true)
    }
}

// MARK: status

#[test]
fn a_notice_version_this_app_does_not_read_is_a_warning() {
    let run = r#"{"ok":true,"state":"ok","started_at":"$S","finished_at":"$F","notice":{"v":2,"announce":false}}"#
        .replace("$S", &iso(at(-3 * 3600 - 312)))
        .replace("$F", &iso(at(-3 * 3600)));
    let issue = with_run(&run).issues(now()).remove(0);
    assert_eq!(issue.title, "Run notices are off");
    assert_eq!(issue.severity, PipelineIssueSeverity::Warning);
    assert_eq!(
        issue.detail.as_deref(),
        Some("vani's run notice is version 2; this app reads version 1. Rebuild the app.")
    );
}

#[test]
fn decodes_a_healthy_status_with_go_times() {
    let s = Reply::default().status();
    assert_eq!(s.version, 1);
    assert_eq!(s.config.boards, Some(42));
    assert_eq!(s.ledger.total, 812);
    assert_eq!(s.ledger.by_status["digested"], 300);
    assert_eq!(s.last_run.state, RunState::Ok);
    assert!((s.last_run.duration_sec.unwrap() - 312.4).abs() < 0.01);
    assert_eq!(s.last_run.postings_added(), Some(32));
    assert_eq!(s.schedule.daily_at.as_deref(), Some("08:30"));
    assert!(s.schedule.next_run.is_some());
    assert_eq!(s.backends.day, "2026-10-14");
    let first = &s.backends.items[0];
    assert_eq!(first.kind, "openrouter");
    assert_eq!(first.fraction_spent(), Some(0.4));
    assert_eq!(s.decide.local_mode.as_deref(), Some("server"));
    assert!(s.decide.local_configured);
    assert_eq!(s.issues(now()), []);
    assert_eq!(s.health(now()), PipelineHealth::Healthy);
}

// MARK: The schedule is only kept by a running daemon

fn unkept(overdue: bool, awaiting: Option<i64>, last_run_hours_ago: Option<i64>) -> String {
    let mut f = vec![
        r#""why":"no daemon has announced itself""#.to_owned(),
        format!(r#""overdue":{overdue}"#),
        r#""hint":"a daemon keeps the schedule""#.to_owned(),
    ];
    if let Some(h) = last_run_hours_ago {
        f.push(format!(r#""last_run_at":"{}""#, iso(at(-h * 3600))));
    }
    if let Some(n) = awaiting {
        f.push(format!(
            r#""awaiting_triage":{n},"advance_per_run":750,"runs_needed":{}"#,
            (n + 749) / 750
        ));
    }
    format!(r#","kept":false,"unkept":{{{}}}"#, f.join(","))
}

#[test]
fn a_schedule_nothing_keeps_is_a_warning_with_what_it_cost() {
    let s = with_schedule(&unkept(true, Some(8525), Some(30)));
    let issue = s.issues(now()).remove(0);
    assert_eq!(issue.title, "The daily schedule is not being kept");
    assert_eq!(issue.severity, PipelineIssueSeverity::Warning);
    let detail = issue.detail.unwrap();
    for want in [
        "No daemon is running, so nothing fires the 08:30 run.",
        "Last run 30 h ago and the scheduled run is overdue.",
        "8525 postings await triage (about 12 runs at advance_per_run 750).",
        "Turn on Run on schedule in the Pipeline tab, or use Run Now with a higher advance cap.",
    ] {
        assert!(detail.contains(want), "{want} missing from: {detail}");
    }
    assert_eq!(s.health(now()), PipelineHealth::Warning);
}

#[test]
fn a_kept_schedule_and_old_and_unknown_reports_are_quiet() {
    // A running daemon, a vani that predates the field, and one that could not
    // tell (kept absent) all raise nothing about the schedule.
    for extra in [r#","kept":true"#, ""] {
        assert_eq!(with_schedule(extra).issues(now()), [], "{extra}");
    }
}

#[test]
fn an_unkept_schedule_with_nothing_overdue_or_waiting_is_quiet() {
    let s = with_schedule(&unkept(false, Some(0), Some(30)));
    assert_eq!(s.issues(now()), []);
    // Not knowing the backlog or the overdue state is not "nothing waits".
    let unknown = with_schedule(r#","kept":false,"unkept":{"hint":"h"}"#);
    assert_eq!(unknown.issues(now()), []);
}

#[test]
fn either_overdue_or_a_backlog_is_enough_to_warn() {
    let detail = |s: &PipelineStatus| s.issues(now()).remove(0).detail.unwrap();
    let overdue_only = with_schedule(&unkept(true, Some(0), Some(30)));
    assert_eq!(
        titles(&overdue_only, now()),
        ["The daily schedule is not being kept"]
    );
    assert!(!detail(&overdue_only).contains("await triage"));
    let detail = detail(&with_schedule(&unkept(false, Some(1), Some(1))));
    assert!(detail.contains("1 posting awaits triage"), "{detail}");
    assert!(
        detail.contains("about 1 run at advance_per_run 750"),
        "{detail}"
    );
    assert!(!detail.contains("overdue"), "{detail}");
}

#[test]
fn no_run_recorded_reads_as_overdue_with_no_last_run_time() {
    let s = with_schedule(&unkept(true, Some(8525), None));
    let detail = s.issues(now()).remove(0).detail.unwrap();
    assert!(
        detail.contains("No run is recorded, so the scheduled run is overdue."),
        "{detail}"
    );
    assert!(!detail.contains("Last run"), "{detail}");
}

/// Captured from `vani status --json` on a fresh state folder with a failed
/// run recorded: Go's microsecond times with an offset, a missing ledger, and
/// omitted fields (no shadow, no local model).
#[test]
fn decodes_what_go_actually_prints() {
    let real = concat!(
        r#"{"version":1,"generated_at":"2026-10-19T05:46:27.219365Z","state_dir":"/s/st","config":{"ok":true,"boards":0},"#,
        r#""ledger":{"ok":true,"reason":"no ledger yet: no run has created it","exists":false,"path":"/s/st/ledger","total":0,"by_status":{}},"#,
        r#""last_run":{"ok":true,"state":"failed","started_at":"2026-10-19T05:00:00.123456-07:00","finished_at":"2026-10-19T05:00:09Z","duration_sec":9,"stage":"pipeline","error":"pipeline: no decision backend","postings_before":3,"postings_after":3,"counts_before":{"live":3},"counts_after":{"live":3}},"#,
        r#""schedule":{"ok":true,"daily_at":"08:30","timezone":"America/Los_Angeles","next_run":"2026-10-19T15:30:00Z"},"#,
        r#""backends":{"ok":true,"day":"2026-10-19","items":[{"ok":true,"name":"d1-ultra","kind":"openrouter","cap_usd":0.25,"spent_usd":0,"remaining_usd":0.25},{"ok":true,"name":"gemini","kind":"llm","cap_usd":1,"spent_usd":0,"remaining_usd":1}]},"#,
        r#""decide":{"ok":true,"local_configured":false,"lappi_configured":false}}"#,
    );
    let s = decode(real);
    assert!(!s.ledger.exists);
    assert_eq!(s.last_run.state, RunState::Failed);
    assert_eq!(s.last_run.postings_added(), Some(0));
    assert_eq!(s.last_run.status_changes(), []);
    assert_eq!(s.decide.shadow, None);
    assert_eq!(strs(&s.backends.items, |b| &b.kind), ["openrouter", "llm"]);
    assert_eq!(s.health(now()), PipelineHealth::Problem);
}

#[test]
fn status_changes_list_only_what_moved() {
    let changes = Reply::default().status().last_run.status_changes();
    let want = [("dropped", 10), ("live", 40), ("unsure", -18)];
    assert_eq!(changes, want.map(|(s, d)| (s.to_owned(), d)));
    let mut run = Run::new(RunState::Ok);
    assert_eq!(
        run.status_changes(),
        [],
        "no counts recorded: nothing to compare"
    );
    run.postings_before = Some(3);
    assert_eq!(run.postings_added(), None);
}

#[test]
fn a_failed_run_is_a_problem_with_its_stage_and_error() {
    let s = with_run(
        r#"{"ok":true,"state":"failed","started_at":"2026-10-14T05:00:00Z","finished_at":"2026-10-14T05:00:09Z","duration_sec":9,"stage":"pipeline","error":"pipeline: no decision backend is available (configure decide.openrouter_model or llm)"}"#,
    );
    assert_eq!(s.last_run.state, RunState::Failed);
    let issue = s.issues(now()).remove(0);
    assert_eq!(issue.severity, PipelineIssueSeverity::Problem);
    assert_eq!(issue.title, "The last run failed (pipeline)");
    assert!(issue.detail.unwrap().contains("no decision backend"));
    assert_eq!(s.health(now()), PipelineHealth::Problem);
}

#[test]
fn interrupted_and_unreadable_runs_are_problems() {
    let interrupted =
        with_run(r#"{"ok":true,"state":"interrupted","started_at":"2026-10-14T05:00:00Z"}"#);
    assert_eq!(
        titles(&interrupted, now())[0],
        "The last run did not finish"
    );
    assert_eq!(interrupted.health(now()), PipelineHealth::Problem);

    let unreadable = with_run(
        r#"{"ok":false,"state":"unknown","reason":"run record is corrupt: invalid character"}"#,
    );
    let issue = unreadable.issues(now()).remove(0);
    assert_eq!(issue.severity, PipelineIssueSeverity::Problem);
    assert_eq!(
        issue.detail.as_deref(),
        Some("run record is corrupt: invalid character")
    );
    // A state a newer vani adds must not look fine.
    let future = with_run(r#"{"ok":true,"state":"paused"}"#);
    assert_eq!(future.last_run.state, RunState::Unknown);
    assert_eq!(future.health(now()), PipelineHealth::Problem);
}

#[test]
fn running_never_and_cancelled() {
    let running = with_run(r#"{"ok":true,"state":"running","started_at":"2026-10-14T04:59:00Z"}"#);
    assert_eq!(running.health(now()), PipelineHealth::Healthy);
    assert_eq!(running.last_run.finished_at, None);
    let never = with_run(r#"{"ok":true,"reason":"no run has been recorded yet","state":"none"}"#);
    assert_eq!(never.last_run.state, RunState::Never);
    assert_eq!(never.health(now()), PipelineHealth::Warning);
    let cancelled = with_run(
        r#"{"ok":true,"state":"cancelled","stage":"pipeline","error":"pipeline: context canceled"}"#,
    );
    assert_eq!(
        cancelled.issues(now())[0].severity,
        PipelineIssueSeverity::Warning
    );
}

#[test]
fn a_good_run_that_is_too_old_is_a_warning() {
    let issue = Reply::default().status().issues(at(40 * 3600)).remove(0);
    assert_eq!(issue.title, "No run in over a day");
    assert_eq!(issue.severity, PipelineIssueSeverity::Warning);
    assert!(issue.detail.unwrap().contains("43 h"));
}

#[test]
fn a_skipped_slot_replaces_the_stale_warning_and_a_recent_one_still_shows() {
    let later = at(40 * 3600);
    let skip = r#","last_skip":{"ok":true,"slot":"$T","late_sec":27000,"error":"skipped: 7h30m0s late, past the 6h0m0s window"}"#
        .replace("$T", &iso(at(-2 * 3600)));
    let with = |last_run: Option<&str>, tail: &str| {
        Reply {
            last_run,
            tail,
            ..Reply::default()
        }
        .status()
    };
    let s = with(None, &skip);
    let issue = s
        .issues(later)
        .into_iter()
        .find(|i| i.title == "A daily slot was skipped")
        .unwrap();
    assert_eq!(issue.severity, PipelineIssueSeverity::Warning);
    assert_eq!(
        issue.detail.as_deref(),
        Some("skipped: 7h30m0s late, past the 6h0m0s window")
    );
    assert!(!titles(&s, later).contains(&"No run in over a day".to_owned()));
    assert!(s.skipped_slot().is_some());

    // A manual run three hours ago, then a daily slot skipped after it.
    assert_eq!(titles(&s, now()), ["A daily slot was skipped"]);

    // A skip older than the last run is not shown, and a running run hides one.
    let hidden = r#","last_skip":{"ok":true,"slot":"$T","late_sec":100,"error":"skipped"}"#
        .replace("$T", &iso(at(-10 * 3600)));
    assert_eq!(with(None, &hidden).issues(now()), []);
    let running =
        r#"{"ok":true,"state":"running","started_at":"$T"}"#.replace("$T", &iso(at(-10 * 3600)));
    let running = with(Some(&running), &skip);
    assert_eq!(running.skipped_slot(), None);
    assert_eq!(running.issues(now()), []);

    let never = r#"{"ok":true,"reason":"no run has been recorded yet","state":"none"}"#;
    let fresh = with(Some(never), &skip);
    assert_eq!(titles(&fresh, now()), ["A daily slot was skipped"]);
}

#[test]
fn an_unreadable_skip_and_a_failed_inbox_poll_are_warnings() {
    let unread = with_tail(r#""last_skip":"not an object""#);
    assert!(!unread.last_skip.as_ref().unwrap().ok);
    assert_eq!(
        titles(&unread, now()),
        ["A skipped daily slot could not be read"]
    );

    let failed = with_tail(
        r#""inbox":{"ok":true,"at":"2026-10-14T12:00:00Z","error":"drain stopped","bad":2,"live":1}"#,
    );
    let inbox = failed.inbox.as_ref().unwrap();
    assert_eq!((inbox.bad, inbox.live), (2, 1));
    assert_eq!(titles(&failed, now()), ["The last inbox poll failed"]);
    assert!(inbox.summary().contains("drain stopped"));

    let ok = with_tail(r#""inbox":{"ok":true,"at":"2026-10-14T12:00:00Z","folded":3,"new":1}"#);
    assert_eq!(ok.issues(now()), []);
    let summary = ok.inbox.unwrap().summary();
    assert!(summary.contains("3 folded"), "{summary}");
    assert!(summary.contains("1 new"), "{summary}");

    // A vani that writes the job split: the counts add up to the jobs, and
    // the records the fold marked are said apart from the listed duplicates.
    let split = with_tail(
        r#""inbox":{"ok":true,"folded":1,"jobs":200,"new":5,"known":90,"listed_duplicate":100,"duplicate":103,"unaccounted":5}"#,
    )
    .inbox
    .unwrap();
    assert_eq!(split.jobs, 200);
    assert_eq!(split.listed_duplicate, 100);
    assert_eq!(
        split.summary(),
        "1 folded, 200 jobs, 5 new, 90 already known, 100 duplicate of a stored job, 5 unaccounted, 3 other records marked duplicate"
    );
    let over =
        with_tail(r#""inbox":{"ok":true,"folded":1,"jobs":2,"new":2,"known":1,"unaccounted":-1}"#);
    assert!(over.inbox.unwrap().summary().contains("-1 unaccounted"));

    let left = with_tail(r#""inbox":{"ok":true,"bad":1,"unreadable":2}"#);
    assert_eq!(
        titles(&left, now()),
        ["The last inbox poll left files unread"]
    );
    let broken = with_tail(r#""inbox":{"ok":false,"reason":"inbox status is corrupt"}"#);
    assert_eq!(
        broken.issues(now())[0].detail.as_deref(),
        Some("inbox status is corrupt")
    );
    assert_eq!(
        PipelineStatusInbox {
            ok: true,
            ..Default::default()
        }
        .summary(),
        "Last poll recorded nothing to fold"
    );
}

/// The words Swift's abbreviated date and shortened time give, whatever this computer's zone is.
#[test]
fn a_local_time_reads_as_a_date_and_a_twelve_hour_clock() {
    let t = local_date_time(now());
    let shape = regex::Regex::new(r"^Oct 1[345], 2026 at (1[0-2]|[1-9]):\d\d [AP]M$").unwrap();
    assert!(shape.is_match(&t), "{t}");
}

#[test]
fn unreadable_spend_is_unknown_never_zero() {
    let s = Reply {
        backends: r#"{"ok":true,"day":"2026-10-14","items":[{"ok":false,"reason":"openrouter budget: file is corrupt","name":"d1-ultra","kind":"openrouter","cap_usd":0.25},{"ok":true,"name":"gemini","kind":"llm","cap_usd":1,"spent_usd":0,"remaining_usd":1}]}"#,
        ..Reply::default()
    }
    .status();
    let first = &s.backends.items[0];
    assert_eq!(first.spent_usd, None);
    assert_eq!(first.remaining_usd, None);
    assert_eq!(
        first.fraction_spent(),
        None,
        "an unread spend is not 0% spent"
    );
    assert_eq!(
        s.backends.items[1].fraction_spent(),
        Some(0.0),
        "a read spend of zero is zero"
    );
    let issue = s.issues(now()).remove(0);
    assert_eq!(issue.title, "Today's spend on d1-ultra could not be read");
    assert_eq!(
        issue.detail.as_deref(),
        Some("openrouter budget: file is corrupt")
    );
}

#[test]
fn an_exhausted_backend_is_a_warning() {
    let s = Reply {
        backends: r#"{"ok":true,"day":"2026-10-14","items":[{"ok":true,"name":"gemini","kind":"llm","cap_usd":1,"spent_usd":1.2,"remaining_usd":0,"exhausted":true}]}"#,
        ..Reply::default()
    }
    .status();
    assert_eq!(
        s.backends.items[0].fraction_spent(),
        Some(1.0),
        "clamped to the cap"
    );
    assert_eq!(titles(&s, now()), ["gemini's daily budget is spent"]);
    assert_eq!(s.health(now()), PipelineHealth::Warning);
}

#[test]
fn unknown_caps_and_unreadable_ledger_are_reported() {
    let s = Reply {
        backends: r#"{"ok":false,"reason":"the config could not be read, so the caps are not known","day":"2026-10-14","items":[]}"#,
        ledger_ok: false,
        ..Reply::default()
    }
    .status();
    assert_eq!(
        titles(&s, now()),
        ["The ledger could not be read", "Spend and caps are unknown"],
        "problems sort before warnings"
    );
}

#[test]
fn issues_sort_worst_first() {
    let s = Reply {
        last_run: Some(r#"{"ok":true,"state":"failed","stage":"digest","error":"digest held back"}"#),
        backends: r#"{"ok":true,"day":"2026-10-14","items":[{"ok":true,"name":"gemini","kind":"llm","cap_usd":1,"spent_usd":1,"remaining_usd":0,"exhausted":true}]}"#,
        ..Reply::default()
    }
    .status();
    let severities: Vec<_> = s.issues(now()).iter().map(|i| i.severity).collect();
    assert_eq!(
        severities,
        [
            PipelineIssueSeverity::Problem,
            PipelineIssueSeverity::Warning
        ]
    );
}

#[test]
fn age_labels() {
    for (seconds, want) in [
        (-5.0, "under 2 min"),
        (30.0, "under 2 min"),
        (600.0, "10 min"),
        (7200.0, "2 h"),
        (43.0 * 3600.0, "43 h"),
        (4.0 * 86400.0, "4 days"),
    ] {
        assert_eq!(PipelineStatus::age(seconds), want, "{seconds} s");
    }
}

// MARK: run detail (advance, backend errors)

/// The last_run `vani status --json` printed for a run record holding an
/// advance report and backend errors (captured from build/vani).
const RUN_WITH_DETAIL: &str = r#"{"ok":true,"state":"failed","started_at":"2026-10-19T05:00:00.123456-07:00","finished_at":"2026-10-19T12:04:00Z","duration_sec":240,"stage":"pipeline","error":"pipeline: no decision backend read 20 postings in a row","postings_before":2639,"postings_after":2639,"counts_before":{"live":2639},"counts_after":{"live":2639},"advance":{"eligible":3027,"limit":300,"attempted":20,"unread":20,"failed":0,"deferred":3007,"stopped":"unread_streak"},"backend_errors":{"causes":[{"backend":"anthropic","count":2,"example":"anthropic: http 429 (request req_1): rate_limit_error"}],"unrecorded":3}}"#;

fn detail_advance() -> Advance {
    Advance {
        unread: 20,
        stopped: Some(Stop::UnreadStreak),
        ..Advance::new(3027, 300, 20, 3007)
    }
}

fn detail_errors() -> BackendErrors {
    let example = "anthropic: http 429 (request req_1): rate_limit_error";
    BackendErrors::new(vec![Cause::new("anthropic", 2, example)], 3)
}

#[test]
fn decodes_the_advance_report_and_backend_errors_go_prints() {
    let run = with_run(RUN_WITH_DETAIL).last_run;
    let adv = run.advance.unwrap();
    assert_eq!(adv, detail_advance());
    assert_eq!(adv.advanced(), 0);
    assert_eq!(
        adv.summary(),
        "20 of 3027 eligible postings attempted this run; 3007 wait for the next run"
    );
    assert_eq!(
        adv.outcome().as_deref(),
        Some("0 advanced, 20 unread by every decision backend; those stay for the next run")
    );
    assert_eq!(
        adv.stop_note().as_deref(),
        Some("Stopped early: no decision backend could read several postings in a row.")
    );

    let errs = run.backend_errors.unwrap();
    assert_eq!(errs, detail_errors());
    assert_eq!(errs.total_calls(), 5);
    assert_eq!(errs.summary(), "5 failed calls to decision backends");
    assert_eq!(
        strs(&errs.lines(3), |l| &l.example),
        ["anthropic: http 429 (request req_1): rate_limit_error"]
    );
    assert_eq!(
        errs.more_note(3).as_deref(),
        Some("3 calls with causes not recorded")
    );
    // The detail annotates the run; it does not change how bad the run looks.
    assert_eq!(
        with_run(RUN_WITH_DETAIL).health(now()),
        PipelineHealth::Problem
    );
}

#[test]
fn a_reply_without_the_run_detail_still_decodes() {
    // A vani from before advance and backend_errors: the default fixture has neither.
    let s = Reply::default().status();
    assert_eq!(s.last_run.boards, None);
    assert_eq!(s.last_run.advance, None);
    assert_eq!(s.last_run.backend_errors, None);
    assert_eq!(s.health(now()), PipelineHealth::Healthy);
    assert_eq!(
        PipelineStatus::SUPPORTED_VERSION,
        1,
        "the fields are additive: no contract bump"
    );
}

// MARK: boards

/// A succeeded run where one board failed to list (the Intel case) and a
/// careers page was skipped, in the shape cmd/vani/runrecord.go writes.
const RUN_WITH_BOARDS: &str = r#"{"ok":true,"state":"ok","boards":{"configured":4,"read":2,"failed":1,"skipped":1,"listed":35,"items":[{"ats":"gh","token":"nvidia","company":"NVIDIA","outcome":"read","listed":35,"reconcile":{"new":35}},{"ats":"wd","token":"intel/External","company":"Intel","outcome":"failed","error":"workday \"intel/External\": posting \"/job/X_JR1\": http 500"},{"ats":"pg","token":"hooli","company":"Hooli","outcome":"skipped","error":"careers-page source disabled this run: lightpanda not found"},{"ats":"lv","token":"quiet","outcome":"read","listed":0}]}}"#;

fn boards(run: &str) -> Boards {
    with_run(run).last_run.boards.unwrap()
}

#[test]
fn decodes_the_boards_report_and_names_the_boards_not_read() {
    let s = with_run(RUN_WITH_BOARDS);
    let b = s.last_run.boards.as_ref().unwrap();
    assert_eq!(b.configured, 4);
    assert_eq!(b.unread_count(), 2);
    let outcomes: Vec<_> = b.items.iter().map(|i| i.outcome.clone()).collect();
    assert_eq!(
        outcomes,
        [
            Outcome::Read,
            Outcome::Failed,
            Outcome::Skipped,
            Outcome::Read
        ]
    );
    assert_eq!(b.items[0].reconcile_new, Some(35));
    assert_eq!(
        b.items[1].reconcile_new, None,
        "a board that was not read has no reconcile.new"
    );
    assert_eq!(b.added, None, "a missing added key is not zero");
    assert_eq!(b.items[3].listed, Some(0));
    assert_eq!(b.items[3].company, None);
    assert_eq!(b.summary(), "2 of 4 boards read; 35 postings listed");
    assert_eq!(
        b.outcome().as_deref(),
        Some("1 failed, 1 skipped; their postings were left as they were")
    );
    let problems = b.problems(5);
    assert_eq!(
        strs(&problems, |p| &p.board),
        ["Intel (wd intel/External)", "Hooli (pg hooli)"]
    );
    assert_eq!(strs(&problems, |p| &p.outcome), ["failed", "skipped"]);
    assert_eq!(
        problems[0].error,
        r#"workday "intel/External": posting "/job/X_JR1": http 500"#
    );
    assert_eq!(b.more_note(5), None);
    // A run that succeeded with a board unread is a warning, never healthy.
    assert_eq!(s.health(now()), PipelineHealth::Warning);
    let issue = s
        .issues(now())
        .into_iter()
        .find(|i| i.title.contains("board"))
        .unwrap();
    assert_eq!(issue.title, "2 boards could not be read last run");
    assert_eq!(
        issue.detail.as_deref(),
        Some("Intel (wd intel/External), Hooli (pg hooli)")
    );
}

/// A board that has had no good read for over 36 hours is attention on the
/// last run's card, though the run itself did not fail.
#[test]
fn stale_boards_are_attention_not_a_failure() {
    let s = with_run(
        r#"{"ok":true,"state":"ok","boards":{"configured":3,"read":3,"failed":0,"skipped":0,"listed":9,"stale_count":2,"items":[]}}"#,
    );
    assert_eq!(s.last_run.boards.as_ref().unwrap().stale_count, 2);
    assert!(!s.last_run.has_failures());
    assert_eq!(s.health(now()), PipelineHealth::Warning);
    let stale = |s: &PipelineStatus| {
        titles(s, now())
            .into_iter()
            .find(|t| t.contains("no good read"))
    };
    assert_eq!(
        stale(&s).as_deref(),
        Some("2 boards with no good read for over 36 hours")
    );
    let none = with_run(
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":1,"stale_count":0,"items":[]}}"#,
    );
    assert_eq!(stale(&none), None);
}

#[test]
fn every_board_read_is_healthy() {
    let s = with_run(
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":1,"items":[{"ats":"gh","token":"a","outcome":"read","listed":1}]}}"#,
    );
    let b = s.last_run.boards.as_ref().unwrap();
    assert_eq!(b.summary(), "1 of 1 board read; 1 posting listed");
    assert_eq!(b.outcome(), None);
    assert_eq!(b.problems(5), []);
    assert_eq!(s.health(now()), PipelineHealth::Healthy);
}

/// The Microsoft case: a host kept answering 429, so the board is `failed` in the
/// totals (older readers count it) and `rate_limited` on its own entry.
const RUN_WITH_RATE_LIMITED_BOARD: &str = r#"{"ok":true,"state":"ok","boards":{"configured":3,"read":1,"failed":2,"rate_limited":1,"skipped":0,"listed":4,"items":[{"ats":"ef","token":"microsoft.com","company":"Microsoft","outcome":"rate_limited","error":"eightfold \"microsoft.com\": search \"LLM inference\": sources: rate limited by apply.careers.microsoft.com (HTTP 429), retry next run (GET /api/pcsx/search: gave up after 5 attempts)"},{"ats":"wd","token":"intel/External","company":"Intel","outcome":"failed","error":"http 500"},{"ats":"gh","token":"a","outcome":"read","listed":4}]}}"#;

#[test]
fn a_rate_limited_board_is_told_apart_from_a_broken_one() {
    let s = with_run(RUN_WITH_RATE_LIMITED_BOARD);
    let b = s.last_run.boards.as_ref().unwrap();
    let outcomes: Vec<_> = b.items.iter().map(|i| i.outcome.clone()).collect();
    assert_eq!(
        outcomes,
        [Outcome::RateLimited, Outcome::Failed, Outcome::Read]
    );
    assert_eq!(b.rate_limited, 1);
    assert_eq!(
        b.unread_count(),
        2,
        "a rate-limited board is still a board that was not read"
    );
    assert_eq!(
        b.outcome().as_deref(),
        Some(
            "2 failed (1 rate limited, tried again next run); their postings were left as they were"
        )
    );
    let problems = b.problems(5);
    assert_eq!(strs(&problems, |p| &p.outcome), ["rate limited", "failed"]);
    assert!(
        problems[0]
            .error
            .contains("rate limited by apply.careers.microsoft.com (HTTP 429), retry next run")
    );
    assert_eq!(b.more_note(5), None);
    assert_eq!(s.health(now()), PipelineHealth::Warning);
}

#[test]
fn a_vani_without_the_rate_limited_key_decodes_as_before() {
    // RUN_WITH_BOARDS has no rate_limited total: 0, and the wording is the old one.
    let b = boards(RUN_WITH_BOARDS);
    assert_eq!(b.rate_limited, 0);
    assert_eq!(
        b.outcome().as_deref(),
        Some("1 failed, 1 skipped; their postings were left as they were")
    );
    // A total that claims more rate-limited boards than failed ones is clamped, not echoed.
    let odd = Boards {
        failed: 1,
        rate_limited: 7,
        ..Boards::new(1, 0, 0)
    };
    assert_eq!(
        odd.outcome().as_deref(),
        Some(
            "1 failed (1 rate limited, tried again next run); their postings were left as they were"
        )
    );
}

#[test]
fn boards_cut_by_vani_and_not_reached() {
    // A cancelled run: one read, one failed mid-listing, one never tried;
    // and a report whose items vani cut (only the totals are whole).
    let b = boards(
        r#"{"ok":true,"state":"cancelled","boards":{"configured":30,"read":1,"failed":20,"skipped":0,"not_reached":9,"listed":3,"items":[{"ats":"gh","token":"a","outcome":"failed","error":"line one\nline two"},{"ats":"gh","token":"b","outcome":"newer","error":""}],"unrecorded":19}}"#,
    );
    assert_eq!(b.not_reached, 9);
    assert_eq!(b.unrecorded, 19);
    assert_eq!(
        b.outcome().as_deref(),
        Some("20 failed, 9 not reached; their postings were left as they were")
    );
    let problems = b.problems(5);
    assert_eq!(problems[0].error, "line one line two", "one line");
    assert_eq!(b.items[1].outcome, Outcome::Unknown("newer".to_owned()));
    assert_eq!(
        problems[1].outcome, "newer",
        "a newer outcome is shown as written, never as read"
    );
    assert_eq!(b.more_note(5).as_deref(), Some("18 more boards not read"));
    assert_eq!(b.problems(1).len(), 1);
    assert_eq!(b.more_note(1).as_deref(), Some("19 more boards not read"));
    assert_eq!(b.problems(0), []);
}

fn failed_item(ats: &str, token: &str, company: Option<&str>, error: &str) -> Item {
    Item {
        company: company.map(str::to_owned),
        error: Some(error.to_owned()),
        ..Item::new(ats, token, Outcome::Failed)
    }
}

#[test]
fn board_errors_and_names_are_bounded() {
    let b = Boards {
        failed: 1,
        items: vec![failed_item(
            "wd",
            &"t".repeat(500),
            Some(&"c".repeat(500)),
            &"x".repeat(5000),
        )],
        ..Boards::new(1, 0, 0)
    };
    let line = b.problems(5).remove(0);
    assert_eq!(line.error.chars().count(), Boards::MAX_ERROR);
    assert_eq!(line.board.chars().count(), 80);
}

#[test]
fn a_malformed_report_fails_the_read_instead_of_looking_absent() {
    for run in [
        r#"{"ok":true,"state":"ok","boards":{"configured":"many"}}"#,
        r#"{"ok":true,"state":"ok","advance":{"eligible":"many"}}"#,
    ] {
        let json = Reply {
            last_run: Some(run),
            ..Reply::default()
        }
        .json();
        assert!(
            serde_json::from_str::<PipelineStatus>(&json).is_err(),
            "{run}"
        );
    }
}

#[test]
fn the_cap_example_from_the_brief() {
    let capped = Advance {
        stopped: Some(Stop::Cap),
        ..Advance::new(2639, 300, 300, 2339)
    };
    assert_eq!(
        capped.summary(),
        "300 of 2639 eligible postings attempted this run; 2339 wait for the next run"
    );
    assert_eq!(capped.outcome(), None, "every attempted posting advanced");
    assert_eq!(
        capped.stop_note().as_deref(),
        Some("Stopped at the per-run cap of 300 (advance_per_run).")
    );
}

#[test]
fn each_stop_reasons_wording() {
    let stop = |raw: Option<&str>| {
        let field = raw.map_or(String::new(), |r| format!(r#","stopped":"{r}""#));
        let run = r#"{"ok":true,"state":"ok","advance":{"eligible":10,"limit":5,"attempted":5,"unread":1,"failed":1,"deferred":5$X}}"#
            .replace("$X", &field);
        with_run(&run).last_run.advance.unwrap()
    };
    for (raw, want, note) in [
        (
            "cap",
            Stop::Cap,
            "Stopped at the per-run cap of 5 (advance_per_run).",
        ),
        (
            "unread_streak",
            Stop::UnreadStreak,
            "Stopped early: no decision backend could read several postings in a row.",
        ),
        (
            "none_read",
            Stop::NoneRead,
            "Stopped: no decision backend read any posting.",
        ),
        (
            "cancelled",
            Stop::Cancelled,
            "Stopped: the run was cancelled.",
        ),
        (
            "fail_streak",
            Stop::FailStreak,
            "Stopped early: several postings in a row failed a stage (scoring or explaining).",
        ),
        (
            "none_advanced",
            Stop::NoneAdvanced,
            "Stopped: no posting advanced; each failed a stage or went unread.",
        ),
        // A reason a newer vani adds is shown as written, never as finished.
        (
            "budget",
            Stop::Unknown("budget".to_owned()),
            "Stopped: budget.",
        ),
    ] {
        let advance = stop(Some(raw));
        assert_eq!(advance.stopped, Some(want), "{raw}");
        assert_eq!(advance.stop_note().as_deref(), Some(note));
    }
    let long = stop(Some(&"z".repeat(500))).stop_note().unwrap();
    assert_eq!(long.chars().count(), "Stopped: .".len() + 60);
    // Absent (Go omits "") or empty: the phase worked through everything.
    assert_eq!(stop(None).stopped, None);
    assert_eq!(stop(None).stop_note(), None);
    assert_eq!(stop(Some("")).stopped, None);
    assert_eq!(
        stop(None).outcome().as_deref(),
        Some(
            "3 advanced, 1 unread by every decision backend, 1 failed a stage; those stay for the next run"
        )
    );
}

#[test]
fn advance_edge_counts() {
    assert_eq!(
        Advance::new(0, 300, 0, 0).summary(),
        "No posting was waiting for a stage"
    );
    assert_eq!(
        Advance::new(1, 300, 1, 0).summary(),
        "1 of 1 eligible posting attempted this run"
    );
    let over = Advance {
        unread: 3,
        ..Advance::new(1, 300, 1, 0)
    };
    assert_eq!(over.advanced(), 0, "never negative");
}

#[test]
fn backend_error_examples_are_bounded_to_one_line() {
    let errs = BackendErrors::new(
        vec![
            Cause::new(
                "anthropic",
                9,
                "line one\nline two\r\n\t\u{202E}reversed\u{0007}bell  ",
            ),
            Cause::new("openrouter", 4, "x".repeat(1000)),
            Cause::new("gemini", 1, ""),
            Cause::new("local", 2, "connection refused"),
            Cause::new("lappi", 1, "timeout"),
        ],
        0,
    );
    let lines = errs.lines(3);
    assert_eq!(
        strs(&lines, |l| &l.backend),
        ["anthropic", "openrouter", "gemini"],
        "the first three, in vani's order"
    );
    assert_eq!(lines[0].example, "line one line two reversed bell");
    assert_eq!(lines[1].example.chars().count(), BackendErrors::MAX_EXAMPLE);
    assert!(lines[1].example.ends_with('…'));
    assert_eq!(lines[2].example, "");
    assert_eq!(
        errs.more_note(3).as_deref(),
        Some("2 more causes (3 calls)")
    );
    assert_eq!(errs.more_note(5), None);
    assert_eq!(errs.lines(0), []);
}

#[test]
fn bounded_counts_characters_as_the_reader_sees_them() {
    for (text, max, want) in [
        ("  \n ", 10, ""),
        ("abcdef", 3, "ab…"),
        ("abc", 3, "abc"),
        ("abc", 0, "…"),
        ("e\u{301}e\u{301}e\u{301}", 3, "e\u{301}e\u{301}e\u{301}"),
        ("e\u{301}e\u{301}e\u{301}", 2, "e\u{301}…"),
        ("a\u{2028}b\u{2029}c\u{FEFF}d", 10, "a b c d"),
    ] {
        assert_eq!(PipelineStatus::bounded(text, max), want, "{text:?}");
    }
}

#[test]
fn backend_errors_with_only_unrecorded_causes() {
    let errs = |json: &str| with_run(json).last_run.backend_errors.unwrap();
    let one = errs(r#"{"ok":true,"state":"ok","backend_errors":{"causes":[],"unrecorded":1}}"#);
    assert_eq!(one.lines(3), []);
    assert_eq!(one.summary(), "1 failed call to decision backends");
    assert_eq!(
        one.more_note(3).as_deref(),
        Some("1 call with causes not recorded")
    );
    // A cause list a vani leaves out entirely reads as none, not as a failure.
    let bare = errs(r#"{"ok":true,"state":"ok","backend_errors":{"unrecorded":2}}"#);
    assert_eq!(bare.total_calls(), 2);
}

/// ModelSwitchTests.testBackendKindLabels.
#[test]
fn backend_kind_labels() {
    for (kind, want) in [
        ("llm", "LLM"),
        ("openrouter", "OpenRouter"),
        ("openrouter_notes", "OpenRouter notes"),
        ("subq", "SubQ"),
        ("gemini_notes", "Gemini Decision notes"),
        // An unknown kind is never named as another provider.
        ("future", "future"),
    ] {
        let json =
            r#"{"ok":true,"name":"n","kind":"$K","cap_usd":1,"spent_usd":0,"remaining_usd":1}"#
                .replace("$K", kind);
        let b: PipelineStatusBackend = serde_json::from_str(&json).unwrap();
        assert_eq!(b.kind_label(), want);
    }
}

// MARK: the daemon's decision model

/// A daemon started without the decision key keeps the schedule and triages nothing: the
/// Pipeline tab says so, with vani's reason.
#[test]
fn a_daemon_with_the_model_disabled_is_a_warning() {
    let s = with_tail(
        r#""daemon":{"ok":true,"running":true,"pid":77,"model":{"enabled":false,"key_env":"OPENROUTER_API_KEY","reason":"OPENROUTER_API_KEY is not set in the daemon's environment"}}"#,
    );
    let why = "OPENROUTER_API_KEY is not set in the daemon's environment";
    assert_eq!(
        s.daemon.as_ref().unwrap().model,
        Some(PipelineStatusDaemonModel {
            enabled: false,
            key_env: Some("OPENROUTER_API_KEY".to_owned()),
            reason: Some(why.to_owned()),
            service: None,
        })
    );
    let issue = s
        .issues(now())
        .into_iter()
        .find(|i| i.title == "The daemon's decision model is off")
        .unwrap();
    assert_eq!(issue.severity, PipelineIssueSeverity::Warning);
    assert_eq!(issue.detail.as_deref(), Some(why));
}

#[test]
fn an_enabled_or_unreported_or_stale_model_is_no_warning() {
    for daemon in [
        r#"{"ok":true,"running":true,"model":{"enabled":true,"key_env":"OPENROUTER_API_KEY"}}"#,
        r#"{"ok":true,"running":true}"#,
        r#"{"ok":true,"running":false,"model":{"enabled":false,"reason":"x"}}"#,
    ] {
        let s = with_tail(&format!(r#""daemon":{daemon}"#));
        assert_eq!(s.issues(now()), [], "{daemon}");
    }
}

/// A model section in a shape this app does not know is no claim either way: the daemon
/// still reads as running, with no model state.
#[test]
fn a_malformed_model_section_does_not_hide_the_daemon() {
    for model in [r#""yes""#, r#"{"enabled":"maybe"}"#, "null", "[]"] {
        let s = with_tail(&format!(
            r#""daemon":{{"ok":true,"running":true,"pid":9,"model":{model}}}"#
        ));
        let daemon = s.daemon.unwrap();
        assert!(daemon.running, "{model}");
        assert_eq!(daemon.model, None, "{model}");
    }
}

// MARK: live progress

#[test]
fn live_progress_decodes_and_words_the_board() {
    let run = r#"{"ok":true,"state":"running","started_at":"2026-11-02T15:00:00Z","progress":{"ok":true,"stage":"listing","phase":"listing","index":2,"total":5,"done":1,"read":1,"listed":10,"ats":"gh","token":"acme","company":"Acme","updated_at":"2026-11-02T15:04:05Z"}}"#;
    let live = with_run(run).last_run.progress.unwrap();
    assert!(live.ok);
    assert_eq!(live.headline(), "Reading Acme");
    assert_eq!(live.line(), "2 of 5 · 1 read · 10 listed");
    assert_eq!(live.company, "Acme");
    assert_eq!(live.portal_id(), "gh:acme");
    assert_eq!(live.place_text(), "2 of 5");
    assert_eq!(live.counts_text(), "1 read · 10 listed");
    let meter = live.meter().unwrap();
    assert_eq!((meter.done, meter.total), (2, 5));
    assert_eq!(
        live.attention(),
        PipelineStatusLastRunProgressAttention::Calm
    );
    assert_eq!(
        live.now_text(),
        "Reading Acme · gh:acme · 2 of 5 · 1 read · 10 listed"
    );
    assert_eq!(live.added, None, "a missing added key is not zero");
    assert!(live.updated_at.is_some());
}

#[test]
fn live_progress_says_how_long_the_snapshot_has_sat() {
    let mut live = Progress {
        updated_at: Some(now()),
        ..progress("listing")
    };
    for (seconds, want) in [
        (1, "Updated just now."),
        // A clock a little ahead is not a negative age.
        (-30, "Updated just now."),
        (12, "Updated 12 s ago."),
        (89, "Updated 89 s ago."),
        (4 * 60, "Updated 4 min ago."),
        (3 * 3600, "Updated 3 h ago."),
    ] {
        assert_eq!(live.updated_text(at(seconds)), want, "{seconds}");
    }
    live.ok = false;
    assert_eq!(live.updated_text(now()), "");
    assert_eq!(progress("listing").updated_text(now()), "");
}

#[test]
fn live_progress_words_saving_triage_and_a_failed_read() {
    use PipelineStatusLastRunProgressAttention as Attention;
    let listing = |phase: &str, index: i64, company: &str, outcome: &str| Progress {
        phase: phase.to_owned(),
        index,
        total: 5,
        company: company.to_owned(),
        outcome: outcome.to_owned(),
        ..progress("listing")
    };
    let saving = Progress {
        done: 1,
        read: 1,
        listed: 10,
        ..listing("reconciling", 2, "Acme", "")
    };
    assert_eq!(saving.headline(), "Saving Acme");
    assert_eq!(
        saving.line(),
        "saving the listing · 2 of 5 · 1 read · 10 listed"
    );
    let done = Progress {
        done: 1,
        read: 1,
        listed: 10,
        ats: "gh".to_owned(),
        token: "acme".to_owned(),
        ..listing("done", 2, "", "")
    };
    assert_eq!(done.headline(), "Read gh:acme");
    assert_eq!(done.line(), "2 of 5 · 1 read · 10 listed");
    let missed = listing("done", 3, "Intel", "failed");
    assert_eq!(missed.headline(), "Could not read Intel");
    assert_eq!(missed.attention(), Attention::Problem);
    let limited = listing("done", 3, "Acme", "rate_limited");
    assert_eq!(limited.headline(), "Rate-limited Acme");
    assert_eq!(limited.attention(), Attention::Caution);
    let skipped = listing("done", 2, "Initech", "skipped");
    assert_eq!(skipped.headline(), "Skipped Initech");
    assert_eq!(listing("listing", 2, "", "").headline(), "Reading a board");
    let all = listing("", 0, "", "");
    assert_eq!(all.headline(), "Reading boards");
    assert_eq!(all.line(), "5 boards");
    let triage = Progress {
        attempted: 40,
        limit: 300,
        eligible: 900,
        ..progress("advance")
    };
    assert_eq!(triage.headline(), "Triaging postings");
    assert_eq!(triage.line(), "40 of 300 · 900 eligible");
    assert_eq!(triage.place_text(), "40 of 300 · 900 eligible");
    let meter = triage.meter().unwrap();
    assert_eq!((meter.done, meter.total), (40, 300));
    assert_eq!(progress("preparing").meter(), None);
    let failed = Progress {
        ok: false,
        reason: Some("live progress is from another run".to_owned()),
        total: 5,
        ..progress("listing")
    };
    assert_eq!(failed.meter(), None);
    assert_eq!(failed.headline(), "");
    assert_eq!(
        failed.now_text(),
        "Live progress could not be read: live progress is from another run"
    );
    assert_eq!(progress("teleporting").headline(), "teleporting");
    assert_eq!(progress("preparing").headline(), "Preparing the run");
}

#[test]
fn a_missing_progress_leaves_the_run_alone() {
    let last =
        with_run(r#"{"ok":true,"state":"running","started_at":"2026-11-02T15:00:00Z"}"#).last_run;
    assert_eq!(last.state, RunState::Running);
    assert_eq!(last.progress, None);
    let older = Reply::default().status().last_run;
    assert_eq!(older.progress, None);
    assert_eq!(older.state, RunState::Ok);
}

#[test]
fn a_corrupt_progress_does_not_fail_the_status() {
    let run = |progress: &str| {
        with_run(&format!(
            r#"{{"ok":true,"state":"running","progress":{progress}}}"#
        ))
        .last_run
    };
    for bad in [r#""nope""#, "[]", r#"{"ok":true,"index":"two"}"#] {
        let last = run(bad);
        assert_eq!(last.state, RunState::Running, "{bad}");
        let live = last.progress.unwrap();
        assert!(!live.ok, "{bad}");
        assert_eq!(
            live.reason.as_deref(),
            Some("Live progress could not be read"),
            "{bad}"
        );
        assert_eq!(live.headline(), "", "{bad}");
    }
    assert_eq!(run("null").progress, None);
}

#[test]
fn parallel_progress_and_advance_workers_decode() {
    let live = with_run(
        r#"{"ok":true,"state":"running","progress":{"ok":true,"stage":"listing","index":4,"total":20,"in_flight":6}}"#,
    )
    .last_run
    .progress
    .unwrap();
    assert_eq!(live.in_flight, 6);
    assert_eq!(live.parallel_note(), "6 boards in flight");

    let triage = with_run(
        r#"{"ok":true,"state":"running","progress":{"ok":true,"stage":"advance","attempted":10,"limit":50,"workers":4}}"#,
    )
    .last_run
    .progress
    .unwrap();
    assert_eq!(triage.workers, 4);
    assert_eq!(triage.parallel_note(), "4 parallel workers");

    let adv = with_run(
        r#"{"ok":true,"state":"ok","advance":{"eligible":50,"limit":50,"attempted":50,"unread":0,"failed":0,"deferred":0,"workers":4}}"#,
    )
    .last_run
    .advance
    .unwrap();
    assert_eq!(adv.workers, Some(4));
    assert_eq!(
        adv.parallel_note().as_deref(),
        Some("Triaged across 4 parallel workers.")
    );
}

// MARK: - RunFailuresTests
//
// Copy failures: the button's rule, the per-board line, and the call to
// `vani runs failures --json` whose text is what gets copied. The report text
// itself is vani's (Go tests hold its bounds); here it is only carried.

const OK_REPLY: &str = r#"{"version":1,"id":"20261022T090000.123Z-4242","source":"last","has_failures":true,"text":"Vani run report\nRun: 20261022T090000.123Z-4242\nFailed boards (1 of 3):\neightfold:microsoft (Microsoft): list: http 429\n"}"#;

#[test]
fn nothing_failed_hides_the_button() {
    let quiet = [
        r#"{"ok":true,"state":"ok"}"#,
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3,"items":[{"ats":"gh","token":"a","outcome":"read","listed":3}]}}"#,
        // Skipped is not failed; a cancelled run with no error is the owner's own stop.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":0,"failed":0,"skipped":1,"listed":0,"items":[{"ats":"pg","token":"a","outcome":"skipped","error":"disabled"}]}}"#,
        r#"{"ok":true,"state":"cancelled"}"#,
        r#"{"ok":true,"state":"running"}"#,
        r#"{"ok":true,"state":"none"}"#,
        r#"{"ok":true,"state":"ok","backend_errors":{"causes":[]}}"#,
        // A last run vani could not read has nothing to report; the facet says why.
        r#"{"ok":false,"reason":"run record is corrupt","state":"unknown"}"#,
        // A stage that ran and finished, including an empty object, is not a failure.
        r#"{"ok":true,"state":"ok","shadow":{}}"#,
        r#"{"ok":true,"state":"ok","exclusions":{"dropped":2,"reopened":1}}"#,
        r#"{"ok":true,"state":"ok","logos":{"fetched":1,"fresh":3}}"#,
        r#"{"ok":true,"state":"ok","near_dup":{"records":4,"compared":4}}"#,
        r#"{"ok":true,"state":"ok","log_dropped":0}"#,
        r#"{"ok":true,"state":"ok","semantic":{"ran":true,"scored":3,"cached":1}}"#,
        r#"{"ok":true,"state":"ok","semantic":{"ran":true,"note":"kept postings not warmed: semantic.warm_per_run was spent before the advance phase"}}"#,
        r#"{"ok":true,"state":"ok","advance":{"eligible":1,"limit":10,"attempted":1,"unread":0,"failed":0,"deferred":0,"fail_open":{"coverage_unknown":4}}}"#,
        r#"{"ok":true,"state":"ok","advance":{"eligible":1,"limit":10,"attempted":1,"unread":0,"failed":0,"deferred":0,"notes":{"below_floor":3,"budget_spent":2}}}"#,
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3,"deferred":4,"pay_skipped":2,"gone":1}}"#,
        // Postings held through an earlier mass absence, and rows the drop policy
        // rejected before a detail request, are shown and are not failures.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3,"held":42,"prefiltered":9,"stale_count":0}}"#,
        // Postings still in a mass hold (an attention line) and deaths that wait a read
        // after a long gap are shown and are not failures.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3,"held":20,"mass_held_count":1,"mass_held_postings":20,"deaths_deferred":4,"mass_held":[{"ats":"gh","token":"snap","held":20,"until":"2026-11-26T09:00:00Z"}]}}"#,
        // Ongoing board problems (an attention line, never a failure): stale boards,
        // a skipped board, a listing short for days and a deferred backlog with
        // the dates board health keeps for them.
        r#"{"ok":true,"state":"ok","boards":{"configured":3,"read":2,"failed":0,"skipped":1,"listed":3,"stale_count":2,"short":4,"deferred":1,"items":[{"ats":"wd","token":"a/B","outcome":"read","listed":3,"short":4,"short_since":"2026-11-08T09:00:00Z","deferred":1,"deferred_since":"2026-11-01T09:00:00Z"},{"ats":"pg","token":"h","outcome":"skipped"}]}}"#,
        // A new mass marking (a board that lists short marks what it leaves out every
        // day) and the deaths after a short listing's hold are an attention line, not
        // failures. Deaths after a true mass hold still are (below).
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":0,"mass":1,"mass_marked":42,"items":[{"ats":"wd","token":"snap/snap","outcome":"read","listed":0}]}}"#,
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":5,"short_dead":3}}"#,
        // A freeze a clock set back by days causes kills nothing: attention, not a failure
        // (vani counts it in clock_set_back, apart from the failing clock_behind).
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":0,"clock_set_back":1,"items":[{"ats":"gh","token":"x","outcome":"read","listed":0,"clock_behind":true,"clock_set_back":true}]}}"#,
        // A short listing is kept by design: shown, never a failure.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3,"short":12,"items":[{"ats":"wd","token":"a/B","outcome":"read","listed":3,"short":12}]}}"#,
        r#"{"ok":true,"state":"ok","near_dup":{"similarity_note":"vector cache off"}}"#,
        r#"{"ok":true,"state":"ok","shadow":{"errors":0,"busy_skips":0}}"#,
        r#"{"ok":true,"state":"ok","explain":{}}"#,
        r#"{"ok":true,"state":"ok","advance":{"eligible":0,"limit":0,"attempted":0,"unread":0,"failed":0,"deferred":0,"fail_open":{},"notes":{}}}"#,
    ];
    for json in quiet {
        assert!(!decode_run(json).has_failures(), "{json}");
    }
}

/// A board that listed fewer jobs than it counts is named with the count,
/// as `vani runs show` names it; boards past the bound and rows on boards the
/// record does not keep are counted, not dropped. No short listing, no line.
#[test]
fn short_listing_is_named_per_board() {
    let of = |json: &str| decode_run(json).boards.unwrap();
    let one = of(
        r#"{"ok":true,"state":"ok","boards":{"configured":2,"read":2,"failed":0,"skipped":0,"listed":187,"short":63,"items":[{"ats":"wd","token":"acme/External","company":"Acme","outcome":"read","listed":137,"short":63},{"ats":"gh","token":"fine","outcome":"read","listed":50}]}}"#,
    );
    assert_eq!(one.short, 63);
    assert_eq!(one.items[0].short, 63);
    assert_eq!(
        one.short_summary().as_deref(),
        Some("63 counted jobs not listed: wd:acme/External (Acme): 63")
    );
    assert_eq!(
        one.fetch_summary().as_deref(),
        Some("63 counted but not listed")
    );

    let item = |token: String, short: i64| {
        format!(r#"{{"ats":"wd","token":"{token}/S","outcome":"read","short":{short}}}"#)
    };
    let items: Vec<String> = (0..7).map(|i| item(format!("t{i}"), 2)).collect();
    let many = of(&r#"{"ok":true,"state":"ok","boards":{"configured":8,"read":8,"failed":0,"skipped":0,"listed":0,"short":23,"unrecorded":1,"items":[$I]}}"#
        .replace("$I", &items.join(",")));
    let summary = many.short_summary().unwrap();
    assert!(
        summary.starts_with("23 counted jobs not listed: wd:t0/S: 2"),
        "{summary}"
    );
    assert!(summary.contains("2 more boards: 4"), "{summary}");
    assert!(
        summary.contains("9 on boards the record does not keep"),
        "{summary}"
    );
    assert!(!summary.contains("t5/S"), "{summary}");

    let none = of(
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3}}"#,
    );
    assert_eq!(none.short_summary(), None);

    // The largest gap is named first, ahead of routine one-row gaps.
    let mut mixed: Vec<String> = (0..6).map(|i| item(format!("small{i}"), 1)).collect();
    mixed.push(item("big".to_owned(), 60));
    let ordered = of(&r#"{"ok":true,"state":"ok","boards":{"configured":7,"read":7,"failed":0,"skipped":0,"listed":0,"short":66,"items":[$I]}}"#
        .replace("$I", &mixed.join(",")));
    assert!(
        ordered
            .short_summary()
            .unwrap()
            .starts_with("66 counted jobs not listed: wd:big/S: 60, wd:small0/S: 1")
    );
}

/// Every number the listing line can carry, in vani's order.
#[test]
fn fetch_summary_names_each_count_and_its_plural() {
    let b = Boards {
        deferred: 4,
        pay_failed: 1,
        mass: 1,
        mass_marked: 42,
        clock_behind: 2,
        short_dead: 1,
        deaths_deferred: 3,
        mass_held_count: 1,
        mass_held_postings: 20,
        ..Boards::new(3, 3, 9)
    };
    assert_eq!(
        b.fetch_summary().as_deref(),
        Some(
            "4 deferred, 1 pay failed, 1 mass absence, 42 postings held, \
             2 boards not aged: events stamped ahead of the clock, \
             1 posting died after a short listing held them (expected: their boards list short), \
             3 deaths wait one more read, 20 postings on 1 board in a mass hold"
        )
    );
    assert_eq!(Boards::new(3, 3, 9).fetch_summary(), None);
}

#[test]
fn each_kind_of_failure_shows_the_button() {
    let failing = [
        r#"{"ok":true,"state":"failed","stage":"pipeline","error":"boom"}"#,
        r#"{"ok":true,"state":"failed"}"#,
        r#"{"ok":true,"state":"interrupted"}"#,
        r#"{"ok":true,"state":"cancelled","error":"context canceled"}"#,
        // A board that failed under a run that still counts as ok.
        r#"{"ok":true,"state":"ok","boards":{"configured":3,"read":2,"failed":1,"skipped":0,"listed":9,"items":[{"ats":"wd","token":"x","outcome":"failed","error":"429"}]}}"#,
        // A board a host's rate limit stopped, recorded by a vani whose counts omit it.
        r#"{"ok":true,"state":"ok","boards":{"configured":2,"read":1,"failed":0,"skipped":0,"listed":9,"items":[{"ats":"ef","token":"microsoft.com","outcome":"rate_limited","error":"rate limited by apply.careers.microsoft.com (HTTP 429), retry next run"}]}}"#,
        // The counts say a board failed though the items were bounded away.
        r#"{"ok":true,"state":"ok","boards":{"configured":3,"read":2,"failed":1,"skipped":0,"listed":9,"items":[]}}"#,
        r#"{"ok":true,"state":"ok","backend_errors":{"causes":[{"backend":"openrouter","count":2,"example":"402"}]}}"#,
        r#"{"ok":true,"state":"ok","backend_errors":{"unrecorded":3}}"#,
        r#"{"ok":true,"state":"ok","impressions_error":"could not record what the digest showed"}"#,
        r#"{"ok":true,"state":"ok","log_dropped":3}"#,
        r#"{"ok":true,"state":"ok","shadow":{"local":"bind: address in use"}}"#,
        r#"{"ok":true,"state":"ok","exclusions":{"unread":1}}"#,
        r#"{"ok":true,"state":"ok","exclusions":{"body_unavailable":2}}"#,
        r#"{"ok":true,"state":"ok","logos":{"failed":1,"example":"cdn.example"}}"#,
        r#"{"ok":true,"state":"ok","logos":{"state_reset":"state.json was unreadable"}}"#,
        r#"{"ok":true,"state":"ok","near_dup":{"partial":true}}"#,
        r#"{"ok":true,"state":"ok","near_dup":{"similarity_errors":2}}"#,
        r#"{"ok":true,"state":"ok","near_dup":{"similarity_off":"cosine off, shingles only"}}"#,
        r#"{"ok":true,"state":"ok","shadow":{"errors":1}}"#,
        r#"{"ok":true,"state":"ok","shadow":{"busy_skips":2}}"#,
        r#"{"ok":true,"state":"ok","shadow":{"note":"lappi disabled"}}"#,
        r#"{"ok":true,"state":"ok","semantic":{"unavailable":true}}"#,
        r#"{"ok":true,"state":"ok","semantic":{"failed":1}}"#,
        r#"{"ok":true,"state":"ok","semantic":{"canceled":true}}"#,
        r#"{"ok":true,"state":"ok","semantic":{"note":"marks could not be read: open"}}"#,
        r#"{"ok":true,"state":"ok","semantic_pre":{"note":"semantic matching not run: model"}}"#,
        r#"{"ok":true,"state":"ok","digest_warning":"rank weights missing"}"#,
        r#"{"ok":true,"state":"ok","explain":{"mode":"paused","note":"notes paused"}}"#,
        r#"{"ok":true,"state":"ok","explain":{"mode":"off","note":"notes off"}}"#,
        r#"{"ok":true,"state":"ok","advance":{"eligible":1,"limit":10,"attempted":1,"unread":0,"failed":0,"deferred":0,"fail_open":{"empty_description":1}}}"#,
        r#"{"ok":true,"state":"ok","advance":{"eligible":1,"limit":10,"attempted":1,"unread":0,"failed":0,"deferred":0,"notes":{"unknown_relevance":1}}}"#,
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3,"pay_failed":2}}"#,
        // A listing that aged nothing because the clock read behind the ledger needs a look.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":5,"clock_behind":1}}"#,
        // Postings that died at the end of a mass hold: the owner should see them.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":0,"mass_dead":20}}"#,
        // A true mass absence by the share rule (6 of 20 open postings, a full listing),
        // dead after the 14-day hold: the same failure, with the item naming the board.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":14,"mass_dead":6,"items":[{"ats":"gh","token":"acme","outcome":"read","listed":14,"mass_dead":6,"dead":6}]}}"#,
        // Postings an unreadable-row listing held that then died (counted in mass_dead).
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":9,"mass_dead":1,"items":[{"ats":"wd","token":"a/B","outcome":"read","listed":9,"mass_dead":1,"unreadable_dead":1}]}}"#,
        // A clock behind within the window (the older guard) still fails.
        r#"{"ok":true,"state":"ok","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":5,"clock_behind":1,"items":[{"ats":"gh","token":"x","outcome":"read","listed":5,"clock_behind":true}]}}"#,
    ];
    for json in failing {
        assert!(decode_run(json).has_failures(), "{json}");
    }
}

/// The owner's work could not be read, so every digested job-board posting was kept: a check that did
/// not run, which is a failure here as in `vani runs failures`, and the line says why. A store read in
/// part by key, and postings waiting for their survivor, are not failures.
#[test]
fn near_dup_owners_work_unread_is_a_failure() {
    let why = "owner's work unreadable, no digested job-board posting demoted: labels";
    let run = decode_run(
        r#"{"ok":true,"state":"ok","near_dup":{"compared":3,"worked_on_unread":"owner's work unreadable, no digested job-board posting demoted: labels"}}"#,
    );
    assert!(run.has_failures());
    let near_dup = run.near_dup.unwrap();
    assert_eq!(near_dup.worked_on_unread.as_deref(), Some(why));
    assert!(near_dup.is_failure());
    assert_eq!(near_dup.summary(), why);
    let fine = decode_run(
        r#"{"ok":true,"state":"ok","near_dup":{"compared":3,"worked_on_unread":"","worked_on_tolerated":"labels: 1 line(s) read by key","digested_board_waiting":2}}"#,
    );
    assert!(!fine.has_failures());
    let near_dup = fine.near_dup.unwrap();
    assert!(!near_dup.is_failure());
    assert_eq!(near_dup.summary(), "finished (3 compared)");
}

/// An older vani sends none of the newer fields: still decodes, and a failed run still has failures.
#[test]
fn older_vani_without_the_new_fields_decodes_leniently() {
    let old = decode_run(
        r#"{"ok":true,"state":"failed","started_at":"2026-10-19T12:00:00Z","error":"x"}"#,
    );
    assert!(old.has_failures());
    assert_eq!(old.boards, None);
    assert_eq!(old.backend_errors, None);
    assert_eq!(old.trigger, None);
    assert_eq!(old.near_dup, None);
    assert_eq!(old.exclusions, None);
    assert_eq!(old.logos, None);
    assert_eq!(old.shadow, None);
    assert_eq!(old.semantic, None);
    assert_eq!(old.semantic_pre, None);
    assert_eq!(old.explain, None);
    assert_eq!(old.digest_warning, None);
    assert_eq!(old.log_dropped, 0);
    let plain = decode_run(r#"{"ok":true,"state":"ok","started_at":"2026-10-19T12:00:00Z"}"#);
    assert!(!plain.has_failures());
    let ran = decode_run(
        r#"{"ok":true,"state":"ok","near_dup":{},"exclusions":{},"logos":{},"shadow":{}}"#,
    );
    assert!(!ran.has_failures());
    assert_eq!(ran.near_dup.unwrap().summary(), "finished (0 compared)");
    assert_eq!(ran.exclusions.unwrap().summary(), "finished");
    assert_eq!(ran.logos.unwrap().summary(), "0 fetched, 0 fresh");
    assert!(!ran.shadow.unwrap().is_failure());
}

/// What each stage's row says when the stage did not go as it should.
#[test]
fn stage_summaries_name_what_went_wrong() {
    let run = decode_run(
        r#"{"ok":true,"state":"ok","near_dup":{"partial":true,"similarity_errors":2,"note":"stopped\nearly"},"exclusions":{"unread":1,"body_unavailable":2},"logos":{"failed":2,"example":"cdn.example","state_reset":"unreadable"},"shadow":{"local":"bind: address in use","errors":1,"busy_skips":2},"semantic":{"failed":3,"scored":1},"semantic_pre":{"scored":4,"cached":5},"explain":{"mode":"paused"},"advance":{"eligible":1,"limit":1,"attempted":1,"unread":0,"failed":0,"deferred":0,"fail_open":{"title_unread":2,"other":1},"notes":{"below_floor":3}}}"#,
    );
    assert_eq!(
        run.near_dup.unwrap().summary(),
        "partial=true, 2 similarity error(s): stopped early"
    );
    assert_eq!(
        run.exclusions.unwrap().summary(),
        "2 description(s) could not be read back, 1 location check(s) could not run"
    );
    assert_eq!(
        run.logos.unwrap().summary(),
        "2 failed: cdn.example; state reset: unreadable"
    );
    assert_eq!(
        run.shadow.unwrap().summary(),
        "Local decision model not started: bind: address in use; 1 call(s) or slot(s) failed, 2 sampled posting(s) skipped while busy"
    );
    assert_eq!(run.semantic.unwrap().summary(), "scored 1, failed 3");
    assert_eq!(run.semantic_pre.unwrap().summary(), "scored 4, cached 5");
    assert_eq!(run.explain.unwrap().summary(), "Notes paused");
    let advance = run.advance.unwrap();
    assert_eq!(
        advance.fail_open.summary().as_deref(),
        Some("Could not check: 2 title unread, 1 other")
    );
    assert_eq!(
        advance.notes.summary().as_deref(),
        Some("Notes gate: 3 below the floor")
    );
}

// MARK: the board line

#[test]
fn board_copy_line_is_ats_token_company_error() {
    let item = failed_item(
        "eightfold",
        "microsoft",
        Some("Microsoft"),
        "list: http 429 (too many requests)",
    );
    assert_eq!(
        item.copy_line(),
        "eightfold:microsoft (Microsoft): list: http 429 (too many requests)"
    );
    assert_eq!(
        failed_item("wd", "t/External", Some(""), "x").copy_line(),
        "wd:t/External: x"
    );
    assert_eq!(
        Item::new("gh", "a", Outcome::Failed).copy_line(),
        "gh:a: none"
    );
}

/// An error is untrusted text: one line, control characters gone, and past vani's
/// own line bound it is cut, but the copy keeps more than the row shows.
#[test]
fn board_copy_line_is_one_bounded_line_but_longer_than_the_row() {
    let messy =
        failed_item("gh", "a", None, "first\nsecond\u{1B}[31m\t third \u{202E}").copy_line();
    assert!(!messy.contains(['\n', '\u{1B}', '\u{202E}']), "{messy:?}");
    assert!(messy.starts_with("gh:a: first second"), "{messy:?}");

    let long = failed_item("gh", "a", None, &"e".repeat(5000));
    assert!(long.copy_line().chars().count() <= FailureReport::MAX_LINE);
    let b = Boards {
        failed: 1,
        items: vec![failed_item("gh", "a", None, &"e".repeat(400))],
        ..Boards::new(1, 0, 0)
    };
    let line = b.problems(5).remove(0);
    assert_eq!(
        line.error.chars().count(),
        Boards::MAX_ERROR,
        "the row shows a bounded error"
    );
    assert!(
        line.copy_text.ends_with(&"e".repeat(400)),
        "Copy error copies the whole error"
    );
}

// MARK: the reply

#[test]
fn reply_decodes_and_older_or_newer_fields_are_ignored() {
    let r: FailureReport = serde_json::from_str(OK_REPLY).unwrap();
    assert_eq!(r.id, "20261022T090000.123Z-4242");
    assert!(r.has_failures);
    assert_eq!((r.cut_lines, r.shortened_lines), (0, 0));
    assert!(r.text.contains("eightfold:microsoft (Microsoft)"));
    let cut: FailureReport = serde_json::from_str(
        r#"{"version":1,"id":"i","has_failures":true,"text":"t","cut_lines":4,"shortened_lines":2,"future":{"a":1}}"#,
    )
    .unwrap();
    assert_eq!((cut.cut_lines, cut.shortened_lines), (4, 2));
    assert!(
        serde_json::from_str::<FailureReport>(r#"{"version":1,"id":"i","has_failures":true}"#)
            .is_err(),
        "a reply with no text is not a report"
    );
}

// MARK: - RunRequestTests

/// A whole `vani status --json` object with `extra` spliced in after `decide`.
fn status_json(extra: &str) -> PipelineStatus {
    let base = r#"{"version":1,"generated_at":"2026-10-20T00:00:00Z","state_dir":"/s","config":{"ok":true,"boards":1},"ledger":{"ok":true,"exists":true,"path":"/l","total":0,"by_status":{}},"last_run":{"ok":true,"state":"none"},"schedule":{"ok":true,"daily_at":"08:30","timezone":"UTC"},"backends":{"ok":true,"day":"2026-10-20","items":[]},"decide":{"ok":true,"local_configured":false,"lappi_configured":false}"#;
    decode(&format!("{base}{extra}}}"))
}

/// A vani from before run requests reports neither facet: both are `None`,
/// which the Pipeline tab reads as "no daemon known" (run-once, as before).
#[test]
fn older_status_has_no_daemon_facets() {
    let s = status_json("");
    assert_eq!(s.daemon, None);
    assert_eq!(s.run_request, None);
}

#[test]
fn daemon_and_run_request_decode() {
    let s = status_json(
        r#","daemon":{"ok":true,"running":true,"pid":4242,"since":"2026-10-19T08:00:00.123456789Z"},"run_request":{"ok":true,"pending":true,"requested_at":"2026-10-20T00:00:01.5Z","options":{"advance":7,"no_digest":true},"claimed":false}"#,
    );
    let daemon = s.daemon.unwrap();
    assert!(daemon.running);
    assert_eq!(daemon.pid, Some(4242));
    assert!(daemon.since.is_some());
    let r = s.run_request.unwrap();
    assert!(r.ok && r.pending && !r.claimed && !r.stale);
    assert_eq!(
        r.options,
        Some(ManualRunOptions {
            advance: 7,
            no_digest: true,
            ..Default::default()
        })
    );
    assert!(r.requested_at.is_some());

    let claimed = status_json(
        r#","daemon":{"ok":true,"running":false,"reason":"no daemon has announced itself"},"run_request":{"ok":true,"pending":false,"claimed":true,"claimed_requested_at":"2026-10-20T00:00:01Z"}"#,
    );
    assert!(!claimed.daemon.unwrap().running);
    let r = claimed.run_request.unwrap();
    assert!(r.claimed);
    assert!(r.claimed_requested_at.is_some());
}

/// A facet in a shape this app does not know is not ok, and never fails
/// the whole status read (the tab would go blank over a detail).
#[test]
fn malformed_facets_never_fail_the_read() {
    let s = status_json(
        r#","daemon":"yes","run_request":{"ok":"maybe","pending":1,"requested_at":"yesterday","options":"all"}"#,
    );
    let daemon = s.daemon.unwrap();
    assert!(!daemon.ok);
    assert!(
        !daemon.running,
        "an undecodable daemon facet is never read as running"
    );
    let r = s.run_request.unwrap();
    assert!(!r.ok);
    assert!(!r.pending);
    assert_eq!(r.requested_at, None);
    assert_eq!(r.options, None);
    let nulls = status_json(r#","daemon":null,"run_request":null"#);
    assert_eq!(nulls.daemon, None);
    assert_eq!(nulls.run_request, None);
}

// MARK: - ScheduleKeptTests
//
// The additive `schedule.kept` / `schedule.unkept` fields of `vani status --json`
// (cmd/vani/schedulekept.go): an older vani omits them, a newer one adds them,
// and the status version stays 1, so both must decode.

fn schedule(json: &str) -> PipelineStatusSchedule {
    serde_json::from_str(json).unwrap()
}

#[test]
fn an_older_vani_without_the_fields_is_neither_kept_nor_unkept() {
    let s = schedule(
        r#"{"ok":true,"daily_at":"08:30","timezone":"America/Los_Angeles","next_run":"2026-10-23T15:30:00Z"}"#,
    );
    assert_eq!(s.kept, None);
    assert_eq!(s.unkept, None);
    assert!(!s.is_unkept());
}

#[test]
fn a_kept_schedule_carries_no_details() {
    let s = schedule(r#"{"ok":true,"daily_at":"08:30","timezone":"UTC","kept":true}"#);
    assert_eq!(s.kept, Some(true));
    assert_eq!(s.unkept, None);
    assert!(!s.is_unkept());
    let help = ManualRunOptions::backlog_help_for_schedule(4000, s.kept, None);
    assert!(
        help.contains("This status does not say what advance_per_run is."),
        "{help}"
    );
}

#[test]
fn decodes_what_go_prints_for_an_unkept_schedule() {
    let s = schedule(
        r#"{"ok":true,"daily_at":"08:30","timezone":"America/Los_Angeles","next_run":"2026-10-23T15:30:00Z","kept":false,"unkept":{"why":"no daemon has announced itself","last_run_at":"2026-10-21T12:05:00.123456Z","due_at":"2026-10-22T15:30:00Z","overdue":true,"awaiting_triage":8525,"advance_per_run":750,"runs_needed":12,"hint":"a daemon keeps the schedule"}}"#,
    );
    assert!(s.is_unkept());
    let u = s.unkept.unwrap();
    assert_eq!(u.why.as_deref(), Some("no daemon has announced itself"));
    assert!(u.last_run_at.is_some());
    assert!(u.due_at.is_some());
    assert_eq!(u.overdue, Some(true));
    assert_eq!(u.awaiting_triage, Some(8525));
    assert_eq!(u.advance_per_run, Some(750));
    assert_eq!(u.runs_needed, Some(12));
    assert_eq!(u.hint.as_deref(), Some("a daemon keeps the schedule"));
    let help = ManualRunOptions::backlog_help_for_schedule(8525, s.kept, u.advance_per_run);
    assert!(
        help.contains("This pass advances at most 750 postings (advance_per_run)."),
        "{help}"
    );
    assert!(
        help.contains("At least 7,775 awaiting triage stay for a later run."),
        "{help}"
    );
}

/// The app points at its own switch, never at vani's terminal route: a hand-installed
/// launchd agent with the key written into its plist is the wrong advice in the app.
#[test]
fn the_app_hint_names_the_switch_not_the_terminal_route() {
    let s = schedule(
        r#"{"ok":true,"daily_at":"08:30","timezone":"UTC","kept":false,"unkept":{"awaiting_triage":3,"hint":"turn on Run on schedule ... Without the app, `vani launchd plist` prints an agent ... EnvironmentVariables"}}"#,
    );
    let hint = PipelineStatusScheduleUnkept::APP_HINT;
    assert!(hint.contains("Run on schedule"), "{hint}");
    for word in ["launchd", "plist", "EnvironmentVariables", "vani "] {
        assert!(!hint.contains(word), "the app hint names {word}: {hint}");
    }
    let summary = s.unkept.unwrap().summary(Some("08:30"), now());
    assert!(summary.contains("Turn on Run on schedule"), "{summary}");
    assert!(!summary.contains("launchd"), "{summary}");
}

/// Absent means unknown, not zero: a ledger vani could not count is not an empty one.
#[test]
fn absent_details_stay_none() {
    let u = schedule(
        r#"{"ok":true,"daily_at":"08:30","timezone":"UTC","kept":false,"unkept":{"hint":"h"}}"#,
    )
    .unkept
    .unwrap();
    assert_eq!(u.awaiting_triage, None);
    assert_eq!(u.overdue, None);
    assert_eq!(u.last_run_at, None);
}

/// A detail that does not decode never fails the whole status read.
#[test]
fn a_malformed_unkept_field_does_not_fail_the_status() {
    let u = schedule(
        r#"{"ok":true,"daily_at":"08:30","timezone":"UTC","kept":false,"unkept":{"awaiting_triage":"many","overdue":true,"hint":"h"}}"#,
    )
    .unkept
    .unwrap();
    assert_eq!(u.awaiting_triage, None);
    assert_eq!(u.overdue, Some(true));
    let not_an_object =
        schedule(r#"{"ok":true,"daily_at":"08:30","timezone":"UTC","kept":false,"unkept":"nope"}"#);
    assert_eq!(
        not_an_object.unkept,
        Some(PipelineStatusScheduleUnkept::default())
    );
}

/// A schedule vani could not read has nothing to keep: not unkept.
#[test]
fn an_unreadable_schedule_is_not_unkept() {
    let s = schedule(r#"{"ok":false,"reason":"the config could not be read","kept":false}"#);
    assert!(!s.is_unkept());
}

// MARK: - StatusAdditiveKeysTests
//
// Keys `vani status --json` added without a version bump (cmd/vani/statuscmd.go,
// summarycheck.go, boardhealthstatus.go, pidalive.go). This app reads only
// `target_summary` of them, so what is pinned is that a status carrying them still
// decodes, whole, and that the sections the app does read are untouched by them.

const ADDITIVE: &str = r#","target_summary":{"ok":true,"reason":"target_summary is empty: ranking uses the generic default target","generic_default":true},"knowledge_base":{"ok":true,"modified":"2026-10-01T09:00:00Z","age_days":42,"stale_after_days":30,"stale":true},"board_health":{"ok":true,"tracked":true,"updated":"2026-11-12T12:00:00Z","stale":[{"ats":"gh","token":"acme","last_ok":"2026-10-20T00:00:00Z","since":"2026-10-20T00:00:00Z","fails":4,"outcome":"timeout","error":"timed out"}],"stale_count":1,"untracked":["lv:beta"],"untracked_count":1,"empty":[{"ats":"ab","token":"gamma","closed":3,"held":1}],"empty_count":1,"lists_nothing":[{"ats":"gh","token":"delta","reads":5,"since":"2026-11-01T00:00:00Z"}],"lists_nothing_count":1,"lists_nothing_note":"the ledger could not be read"}"#;

fn daemon_and(daemon: &str, extra: &str) -> PipelineStatus {
    status_json(&format!(r#","daemon":{daemon}{extra}"#))
}

#[test]
fn a_status_with_every_additive_key_decodes_and_keeps_what_the_app_reads() {
    let s = daemon_and(
        r#"{"ok":true,"reason":"the daemon, pid 4242, is running a different vani binary: /opt/vani/bin/vani","running":true,"binary":"other","exe":"/opt/vani/bin/vani","pid":4242,"since":"2026-11-12T10:00:00Z"}"#,
        ADDITIVE,
    );
    assert_eq!(s.version, 1);
    assert_eq!(s.config.boards, Some(1));
    assert_eq!(s.schedule.daily_at.as_deref(), Some("08:30"));
    assert!(s.target_summary.unwrap().generic_default);
    let d = s.daemon.unwrap();
    assert!(d.ok);
    assert!(d.running, "a live daemon of another vani binary is running");
    assert_eq!(d.pid, Some(4242));
    assert!(d.since.is_some());
}

#[test]
fn the_daemon_of_this_binary_and_an_older_vani_without_the_keys_decode_too() {
    let this =
        r#"{"ok":true,"running":true,"binary":"this","pid":7,"since":"2026-11-12T10:00:00Z"}"#;
    assert!(daemon_and(this, "").daemon.unwrap().running);
    let old = r#"{"ok":true,"running":true,"pid":7,"since":"2026-11-12T10:00:00Z"}"#;
    assert!(daemon_and(old, "").daemon.unwrap().running);
    let gone = r#"{"ok":true,"reason":"the daemon recorded as pid 7 is gone (it did not exit cleanly)","running":false,"pid":7}"#;
    let gone = daemon_and(gone, ADDITIVE).daemon.unwrap();
    assert!(!gone.running);
    assert_eq!(
        gone.reason.as_deref(),
        Some("the daemon recorded as pid 7 is gone (it did not exit cleanly)")
    );
}

#[test]
fn a_board_health_section_that_is_not_what_this_app_expects_does_not_fail_the_status() {
    // An unknown section may change shape: it is not this app's to reject.
    let s = daemon_and(
        r#"{"ok":true,"running":false}"#,
        r#","board_health":"unreadable","target_summary":[],"knowledge_base":null"#,
    );
    assert_eq!(s.config.boards, Some(1));
}

/// TargetSummaryTests: the status facet.
#[test]
fn an_unreadable_target_summary_keeps_its_reason() {
    let s = status_json(
        r#","target_summary":{"ok":false,"reason":"identifying-words.txt does not exist"}"#,
    );
    let why = "identifying-words.txt does not exist".to_owned();
    assert_eq!(
        s.target_summary,
        Some(PipelineStatusTargetSummaryStatus::new(
            false,
            Some(why),
            false
        ))
    );
}

// MARK: - SupportBundleTests

/// Without warnings the key is absent; a reply that also carries the bundle still decodes.
#[test]
fn reply_without_warnings_or_with_an_echoed_bundle_decodes() {
    let plain: SupportBundleReply =
        serde_json::from_str(r#"{"version":1,"path":"/p","bytes":9}"#).unwrap();
    assert_eq!(plain.warnings, None);
    let echoed: SupportBundleReply =
        serde_json::from_str(r#"{"version":1,"bytes":9,"bundle":{"version":1}}"#).unwrap();
    assert_eq!(echoed.path, None);
    assert_eq!(echoed.bytes, 9);
}

// MARK: - The client, over a stand-in vani

/// Options vani would refuse never start it.
#[test]
fn a_refused_run_request_never_starts_vani() {
    let bad = ManualRunOptions {
        advance: -1,
        ..Default::default()
    };
    let client = client(Path::new("/nonexistent/vani"), PipelineClient::TIMEOUT);
    let err = client.request_run(&bad).unwrap_err().to_string();
    assert!(err.contains("advance cap"), "{err}");
}

/// A stand-in `vani` in its own folder: it appends its arguments and state folder to `calls.txt`, runs
/// `body`, then prints `reply` and exits with `status`.
#[cfg(unix)]
fn fake_vani(reply: &str, status: i32, body: &str) -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let vani = dir.path().join("vani");
    let script = format!(
        "#!/bin/sh\necho \"$*|$VANI_STATE_DIR|$VANI_CONFIG\" >> \"$(dirname \"$0\")/calls.txt\"\n{body}\ncat <<'EOF'\n{reply}\nEOF\nexit {status}\n"
    );
    std::fs::write(&vani, script).unwrap();
    std::fs::set_permissions(&vani, std::fs::Permissions::from_mode(0o700)).unwrap();
    (dir, vani)
}

fn client(vani: &Path, timeout: Duration) -> PipelineClient {
    PipelineClient::new(
        vani.to_owned(),
        Some("/tmp/c.json".to_owned()),
        Some("/tmp/state".to_owned()),
        timeout,
    )
}

#[cfg(unix)]
mod over_a_fake_vani {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn calls(dir: &tempfile::TempDir) -> String {
        std::fs::read_to_string(dir.path().join("calls.txt")).unwrap()
    }

    fn status_error(reply: &str, status: i32) -> String {
        let (_dir, vani) = fake_vani(reply, status, "");
        client(&vani, TIMEOUT).status().unwrap_err().to_string()
    }

    fn report_error(reply: &str, status: i32, body: &str, timeout: Duration) -> String {
        let (_dir, vani) = fake_vani(reply, status, body);
        client(&vani, timeout)
            .failure_report()
            .unwrap_err()
            .to_string()
    }

    #[test]
    #[ignore = "needs vani_process"]
    fn reads_status_and_passes_the_vani_paths() {
        let (dir, vani) = fake_vani(&Reply::default().json(), 0, "");
        let s = client(&vani, TIMEOUT).status().unwrap();
        assert_eq!(s.ledger.total, 812);
        assert_eq!(calls(&dir), "status --json|/tmp/state|/tmp/c.json\n");
    }

    #[test]
    #[ignore = "needs vani_process"]
    fn surfaces_an_error_reply() {
        assert_eq!(
            status_error(r#"{"error":"state dir is not readable"}"#, 1),
            "state dir is not readable"
        );
    }

    #[test]
    #[ignore = "needs vani_process"]
    fn rejects_a_too_old_vani_garbage_and_another_version() {
        let old = status_error("vani: flag provided but not defined: -json", 2);
        assert!(old.contains("too old"), "{old}");
        let garbage = status_error("not json at all", 0);
        assert!(garbage.contains("without a reply"), "{garbage}");
        // Valid JSON of the wrong shape is not a status either.
        status_error(r#"{"version":1}"#, 0);
        let newer = Reply {
            version: 2,
            ..Reply::default()
        };
        let newer = status_error(&newer.json(), 0);
        assert!(newer.contains("version 2"), "{newer}");
    }

    #[test]
    #[ignore = "needs vani_process"]
    fn reports_a_missing_binary_a_timeout_and_an_oversized_reply() {
        let missing = client(Path::new("/nonexistent/vani"), TIMEOUT)
            .status()
            .unwrap_err()
            .to_string();
        assert!(missing.contains("missing"), "{missing}");
        let (_dir, slow) = fake_vani(&Reply::default().json(), 0, "sleep 5");
        let started = std::time::Instant::now();
        let err = client(&slow, Duration::from_millis(400))
            .status()
            .unwrap_err()
            .to_string();
        assert!(err.contains("did not finish"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(4));
        let big = status_error(&"x".repeat(PipelineClient::MAX_OUTPUT_BYTES + 10), 0);
        assert!(big.contains("larger than"), "{big}");
    }

    #[test]
    #[ignore = "needs vani_process"]
    fn asks_for_the_latest_runs_failures_with_the_vani_paths() {
        let (dir, vani) = fake_vani(OK_REPLY, 0, "");
        let report = client(&vani, TIMEOUT).failure_report().unwrap();
        assert_eq!(report.id, "20261022T090000.123Z-4242");
        assert!(report.text.ends_with("http 429\n"));
        assert_eq!(calls(&dir), "runs failures --json|/tmp/state|/tmp/c.json\n");
    }

    /// Nothing to copy is an error with a reason, never an empty copy.
    #[test]
    #[ignore = "needs vani_process"]
    fn failures_are_errors_not_empty_copies() {
        // An older vani has no `runs`: exit 2, said as such.
        let old = report_error(
            "",
            2,
            "echo 'vani: unknown command \"runs\"' >&2; exit 2",
            TIMEOUT,
        );
        assert!(old.contains("cannot report failures"), "{old}");
        // vani's own refusal is passed on as it worded it.
        let refused = r#"{"error":"no run has been recorded yet"}"#;
        assert_eq!(
            report_error(refused, 1, "", TIMEOUT),
            "no run has been recorded yet"
        );
        let empty = r#"{"version":1,"id":"i","has_failures":false,"text":""}"#;
        let empty = report_error(empty, 0, "", TIMEOUT);
        assert!(empty.contains("empty failure report"), "{empty}");
        report_error("not json", 0, "", TIMEOUT);
        // A reply of another contract version is named as that.
        let newer = r#"{"version":2,"id":"i","has_failures":true,"text":"t"}"#;
        let newer = report_error(newer, 0, "", TIMEOUT);
        assert!(newer.contains("version 2"), "{newer}");
        // A vani that hangs is cut off at the timeout.
        let started = std::time::Instant::now();
        let slow = report_error(OK_REPLY, 0, "sleep 30", Duration::from_secs(1));
        assert!(slow.contains("did not finish within 1 s"), "{slow}");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(
            client(Path::new("/nonexistent/vani"), TIMEOUT)
                .failure_report()
                .is_err()
        );
    }

    #[test]
    #[ignore = "needs vani_process"]
    fn request_run_calls_run_request_and_decodes_the_reply() {
        let options = ManualRunOptions {
            advance: 7,
            ..Default::default()
        };
        let reply = r#"{"requested_at":"2026-10-20T00:00:01.25Z","options":{"advance":7},"daemon_pid":4242}"#;
        let (dir, vani) = fake_vani(reply, 0, "");
        let reply = client(&vani, TIMEOUT).request_run(&options).unwrap();
        assert_eq!(reply.daemon_pid, 4242);
        assert_eq!(reply.options, options);
        assert_eq!(
            calls(&dir),
            "run-request --advance 7 --json|/tmp/state|/tmp/c.json\n"
        );
    }

    /// vani's refusal ({"error"}, exit 1) is the error shown; a vani without
    /// run-request (exit 2) says to rebuild the app.
    #[test]
    #[ignore = "needs vani_process"]
    fn request_run_refusals() {
        for (reply, status, want) in [
            (
                r#"{"error":"no running vani daemon: the daemon recorded as pid 9 is gone"}"#,
                1,
                "no running vani daemon",
            ),
            ("", 2, "rebuild the app"),
        ] {
            let (_dir, vani) = fake_vani(reply, status, "");
            let err = client(&vani, TIMEOUT)
                .request_run(&ManualRunOptions::default())
                .unwrap_err()
                .to_string();
            assert!(err.contains(want), "{err}");
        }
    }

    #[test]
    #[ignore = "needs vani_process"]
    fn asks_for_the_bundle_and_decodes_the_path_reply() {
        let reply = r#"{"version":1,"path":"/tmp/out.json","bytes":2048,"warnings":["free text withheld"]}"#;
        let (dir, vani) = fake_vani(reply, 0, "");
        let got = client(&vani, TIMEOUT)
            .support_bundle("/tmp/out.json")
            .unwrap();
        assert_eq!(
            got,
            SupportBundleReply {
                version: 1,
                path: Some("/tmp/out.json".to_owned()),
                bytes: 2048,
                warnings: Some(vec!["free text withheld".to_owned()]),
            }
        );
        assert_eq!(
            calls(&dir),
            "support bundle --json --out /tmp/out.json|/tmp/state|/tmp/c.json\n"
        );
    }

    /// An older vani without the command, or one that refuses, is an error and never a saved file.
    #[test]
    #[ignore = "needs vani_process"]
    fn an_old_or_refusing_vani_makes_no_bundle() {
        for (reply, status) in [("vani: unknown command \"support\"", 2), ("not json", 0)] {
            let (_dir, vani) = fake_vani(reply, status, "");
            assert!(
                client(&vani, TIMEOUT)
                    .support_bundle("/tmp/o.json")
                    .is_err()
            );
        }
    }
}

// MARK: - Against the real vani

/// The Go vani at `VANI_BINARY`, else this checkout's build/vani. Without one the test that asked says it
/// checked nothing.
fn real_vani(test: &str) -> Option<PathBuf> {
    let vani = std::env::var_os("VANI_BINARY").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../build/vani"),
        PathBuf::from,
    );
    if vani.is_file() {
        return Some(vani);
    }
    eprintln!(
        "SKIPPED {test}: no Go vani at {}; build it or set VANI_BINARY. Nothing was checked.",
        vani.display()
    );
    None
}

/// What the real vani prints for `args` over `state`, run directly so that decoding its replies does not
/// wait on the client's process code.
fn real_reply(vani: &Path, state: &Path, args: &[&str]) -> String {
    let out = Command::new(vani)
        .args(args)
        .env_clear()
        .env("HOME", state)
        .env("VANI_NO_KEYCHAIN", "1")
        .env("VANI_CONFIG", state.join("none.json"))
        .env("VANI_STATE_DIR", state)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

/// A state folder whose last run is `record`, written as cmd/vani/runrecord.go writes it.
fn state_with(record: &str) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    write_record(state.path(), record);
    state
}

fn write_record(state: &Path, record: &str) {
    let last = RunFiles::record(state.to_str().unwrap());
    std::fs::create_dir_all(last.parent().unwrap()).unwrap();
    std::fs::write(last, record).unwrap();
}

/// The run-detail contract end to end: a run record holding an advance
/// report and backend errors, read back through the real `vani status`.
#[test]
fn run_detail_against_the_real_vani() {
    let Some(vani) = real_vani("run_detail_against_the_real_vani") else {
        return;
    };
    let state = state_with(
        r#"{"v":1,"pid":1,"started_at":"2026-10-19T12:00:00Z","finished_at":"2026-10-19T12:04:00Z","outcome":"failed","stage":"pipeline","error":"pipeline: no decision backend read 20 postings in a row","boards":{"configured":2,"read":1,"failed":1,"skipped":0,"listed":35,"items":[{"ats":"gh","token":"nvidia","outcome":"read","listed":35,"reconcile":{"new":35}},{"ats":"wd","token":"intel/External","company":"Intel","outcome":"failed","error":"http 500"}]},"advance":{"eligible":3027,"limit":300,"attempted":20,"unread":20,"failed":0,"deferred":3007,"stopped":"unread_streak"},"backend_errors":{"causes":[{"backend":"anthropic","count":2,"example":"anthropic: http 429 (request req_1): rate_limit_error"}],"unrecorded":3}}"#,
    );
    let status = || decode(&real_reply(&vani, state.path(), &["status", "--json"]));
    let run = status().last_run;
    assert_eq!(run.state, RunState::Failed);
    let boards = run.boards.unwrap();
    assert_eq!(
        strs(&boards.problems(5), |p| &p.board),
        ["Intel (wd intel/External)"]
    );
    assert_eq!(boards.listed, 35);
    assert_eq!(run.advance, Some(detail_advance()));
    assert_eq!(run.backend_errors, Some(detail_errors()));

    // A record from before the detail: both absent, still read.
    write_record(
        state.path(),
        r#"{"v":1,"pid":1,"started_at":"2026-10-19T12:00:00Z","finished_at":"2026-10-19T12:04:00Z","outcome":"ok"}"#,
    );
    let plain = status().last_run;
    assert_eq!(plain.state, RunState::Ok);
    assert_eq!(plain.boards, None);
    assert_eq!(plain.advance, None);
    assert_eq!(plain.backend_errors, None);
}

/// The failure report, the has_failures verdict and each board's line against the
/// real `vani`: the app's button rule and per-board copy equal vani's, for runs of
/// each shape.
#[test]
fn button_rule_and_board_lines_agree_with_the_real_vani() {
    let Some(vani) = real_vani("button_rule_and_board_lines_agree_with_the_real_vani") else {
        return;
    };
    let read = r#"{"ats":"gh","token":"nvidia","company":"NVIDIA","outcome":"read","listed":3}"#;
    let cases = [
        (
            "clean",
            "ok",
            r#","boards":{"configured":1,"read":1,"failed":0,"skipped":0,"listed":3,"items":[$READ]}"#,
        ),
        (
            "two failed boards",
            "ok",
            r#","boards":{"configured":3,"read":1,"failed":2,"skipped":0,"listed":3,"items":[$READ,{"ats":"eightfold","token":"microsoft","company":"Microsoft","outcome":"failed","error":"list: http 429 (too many requests)"},{"ats":"wd","token":"salesforce/External_Career_Site","company":"Salesforce","outcome":"failed","error":"list: page 41: workday pagination returned the same page twice"}]}"#,
        ),
        (
            "rate-limited board",
            "ok",
            r#","boards":{"configured":2,"read":1,"failed":1,"rate_limited":1,"skipped":0,"listed":3,"items":[$READ,{"ats":"ef","token":"microsoft.com","company":"Microsoft","outcome":"rate_limited","error":"rate limited by apply.careers.microsoft.com (HTTP 429), retry next run"}]}"#,
        ),
        (
            "failed run",
            "failed",
            r#","stage":"pipeline","error":"pipeline: no decision backend read 20 postings in a row""#,
        ),
        (
            "backend errors only",
            "ok",
            r#","backend_errors":{"causes":[{"backend":"openrouter","count":2,"example":"http 402"}],"unrecorded":1}"#,
        ),
        ("cancelled", "cancelled", ""),
        (
            "cancelled with error",
            "cancelled",
            r#","stage":"pipeline","error":"context canceled""#,
        ),
    ];
    for (name, outcome, extra) in cases {
        let record = r#"{"v":1,"pid":1,"started_at":"2026-10-22T09:00:00.123Z","finished_at":"2026-10-22T09:04:00Z","outcome":"$O"$X}"#
            .replace("$O", outcome)
            .replace("$X", &extra.replace("$READ", read));
        let state = state_with(&record);
        let run = decode(&real_reply(&vani, state.path(), &["status", "--json"])).last_run;
        let reply = real_reply(&vani, state.path(), &["runs", "failures", "--json"]);
        let report: FailureReport =
            serde_json::from_str(&reply).unwrap_or_else(|e| panic!("{name}: {e}\n{reply}"));
        assert_eq!(
            report.has_failures,
            run.has_failures(),
            "{name}: the button rule differs from vani's has_failures"
        );
        let names_record = format!(
            "Run record: {}",
            RunFiles::record(state.path().to_str().unwrap()).display()
        );
        assert!(
            report.text.contains(&names_record),
            "{name}: the report names the run record\n{}",
            report.text
        );
        for item in run.boards.map(|b| b.items).unwrap_or_default() {
            if !matches!(item.outcome, Outcome::Failed | Outcome::RateLimited) {
                continue;
            }
            let line = item.copy_line();
            assert!(
                report.text.lines().any(|l| l == line),
                "{name}: vani's report has no line equal to the row's copy\n{line}\n{}",
                report.text
            );
        }
        if !report.has_failures {
            assert!(report.text.contains("No failures in this run."), "{name}");
        }
    }
}

/// A finished run in the history is reported by its id.
#[test]
fn failures_by_id_against_the_real_vani() {
    let Some(vani) = real_vani("failures_by_id_against_the_real_vani") else {
        return;
    };
    let id = "20261021T090000.000Z-77";
    let state = tempfile::tempdir().unwrap();
    let history = RunFiles::history_folder(state.path().to_str().unwrap());
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(
        history.join(format!("{id}.json")),
        r#"{"v":1,"pid":77,"started_at":"2026-10-21T09:00:00Z","finished_at":"2026-10-21T09:01:00Z","outcome":"failed","stage":"pipeline","error":"older run failed"}"#,
    )
    .unwrap();
    let reply = real_reply(&vani, state.path(), &["runs", "failures", "--json", id]);
    let report: FailureReport = serde_json::from_str(&reply).unwrap();
    assert_eq!(report.id, id);
    assert!(report.has_failures);
    assert!(report.text.contains("Error: older run failed"));
}
