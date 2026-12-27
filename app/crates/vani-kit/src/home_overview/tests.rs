//! HomeOverviewTests. A negative limit is left out: a limit is a `usize` here.

use std::collections::BTreeMap;

use super::*;
use crate::jobs::{JobMark, JobReason};
use crate::pipeline::{PipelineStatusLastRunBoards, PipelineStatusLastRunProgress};
use crate::pipeline_board::{PipelineBoard, PipelineBoardCountValue};

fn now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_792_000_000).unwrap()
}

fn at(seconds: i64) -> OffsetDateTime {
    now() + time::Duration::seconds(seconds)
}

const CONFIG: &str = r#"{"ok":true,"boards":42}"#;
const LEDGER: &str = r#"{"ok":true,"exists":true,"path":"/s","total":812,"by_status":{}}"#;
/// Three hours before `now`.
const LAST_RUN: &str = r#"{"ok":true,"state":"ok","finished_at":"2026-10-14T14:46:40Z","postings_before":780,"postings_after":812}"#;

/// A `vani status --json` reply; each facet can be swapped for a bad one.
fn status(config: &str, ledger: &str, last_run: &str) -> PipelineStatus {
    let json = r#"{"version":1,"generated_at":"2026-10-14T17:46:40Z","state_dir":"/s","config":$CONFIG,"ledger":$LEDGER,"last_run":$RUN,"schedule":{"ok":true},"backends":{"ok":true,"day":"2026-10-14","items":[]},"decide":{"ok":true,"local_configured":false,"lappi_configured":false}}"#
        .replace("$CONFIG", config)
        .replace("$LEDGER", ledger)
        .replace("$RUN", last_run);
    serde_json::from_str(&json).unwrap()
}

fn healthy() -> PipelineStatus {
    status(CONFIG, LEDGER, LAST_RUN)
}

fn job(key: &str) -> Job {
    Job::new(key, "Co", format!("T {key}"), "")
}

fn ranked(key: &str, priority: Option<f64>, relevance: Option<f64>) -> Job {
    Job {
        priority,
        relevance,
        ..job(key)
    }
}

fn hidden(mut job: Job) -> Job {
    job.set_mark(Some(JobMark::Hidden));
    job
}

fn keys(jobs: &[Job]) -> Vec<&str> {
    jobs.iter().map(|j| j.key.as_str()).collect()
}

fn counts(new: i64) -> Reading<JobCounts> {
    Reading::Ready(JobCounts::new(new, 0, 0, false))
}

fn line(jobs: &Reading<JobCounts>, pipeline: &Reading<PipelineStatus>) -> String {
    status_line(jobs, pipeline, now(), &|_| "6:02 AM".to_owned())
}

// MARK: status line

#[test]
fn status_line_healthy() {
    assert_eq!(
        line(&counts(12), &Reading::Ready(healthy())),
        "12 new roles · pipeline healthy · last run 6:02 AM"
    );
}

#[test]
fn status_line_distinguishes_unloaded_failed_and_zero() {
    for (jobs, want) in [
        (Reading::Pending, "Loading roles"),
        (Reading::Failed("boom".to_owned()), "Roles unavailable"),
        (counts(0), "No new roles"),
    ] {
        let line = line(&jobs, &Reading::Pending);
        assert!(line.starts_with(want), "{line}");
    }
}

#[test]
fn status_line_singular_and_pipeline_failure() {
    assert_eq!(
        line(&counts(1), &Reading::Failed("vani missing".to_owned())),
        "1 new role · pipeline status unavailable"
    );
}

#[test]
fn status_line_says_how_the_last_run_stands() {
    let of = |run: &str| {
        line(
            &Reading::Pending,
            &Reading::Ready(status(CONFIG, LEDGER, run)),
        )
    };
    let no_time = of(r#"{"ok":true,"state":"ok"}"#);
    assert!(!no_time.contains("last run"), "{no_time}");
    for (run, want) in [
        (r#"{"ok":true,"state":"none"}"#, "no run recorded"),
        (
            r#"{"ok":false,"state":"unknown","reason":"torn"}"#,
            "last run unreadable",
        ),
        (r#"{"ok":true,"state":"running"}"#, "run in progress"),
        (
            r#"{"ok":true,"state":"running","progress":{"ok":true,"stage":"listing","phase":"listing","index":2,"total":5,"company":"Acme","ats":"gh","token":"acme"}}"#,
            "Reading Acme · 2 of 5",
        ),
    ] {
        let line = of(run);
        assert!(line.ends_with(want), "{line}");
    }
}

#[test]
fn huge_counts_are_grouped_and_negatives_clamp() {
    assert_eq!(count(1_234_567_890), "1,234,567,890");
    assert_eq!(count(-5), "0");
    assert_eq!(count(i64::MAX), "9,223,372,036,854,775,807");
    assert_eq!(JobCounts::new(-3, -1, -2, false).new, 0);
    let line = line(&counts(1_000_000), &Reading::Pending);
    assert!(line.contains("1,000,000"), "{line}");
}

#[test]
fn job_counts_from_page_treats_missing_views_as_zero_and_keeps_torn() {
    let page = JobsPage {
        counts: BTreeMap::from([("new".to_owned(), 4), ("saved".to_owned(), 2)]),
        torn: Some(true),
        ..serde_json::from_str(r#"{"view":"new","jobs":[],"total":0,"shown":0,"counts":{}}"#)
            .unwrap()
    };
    assert_eq!(JobCounts::from_page(&page), JobCounts::new(4, 2, 0, true));
}

#[test]
fn greeting_by_hour() {
    for (hour, want) in [
        (8, "Good morning"),
        (12, "Good afternoon"),
        (19, "Good evening"),
        (3, "Welcome back"),
        (-1, "Welcome back"),
        (99, "Welcome back"),
    ] {
        assert_eq!(greeting(hour), want, "{hour}");
    }
}

// MARK: top roles

#[test]
fn top_roles_ranks_by_priority_then_relevance_and_keeps_ties() {
    let jobs = [
        ranked("a", Some(40.0), None),
        ranked("b", None, Some(90.0)),
        ranked("c", Some(40.0), None),
        job("d"),
        ranked("e", Some(95.0), Some(1.0)),
    ];
    assert_eq!(keys(&top_roles(&jobs, 10)), ["e", "b", "a", "c", "d"]);
}

#[test]
fn top_roles_skips_marked_closed_and_duplicates() {
    let closed = Job {
        closed: Some(true),
        ..ranked("b", Some(20.0), None)
    };
    let jobs = [
        hidden(ranked("a", Some(10.0), None)),
        closed.clone(),
        ranked("c", Some(5.0), None),
        ranked("c", Some(99.0), None),
        ranked("d", Some(7.0), None),
    ];
    let top = top_roles(&jobs, 10);
    assert_eq!(keys(&top), ["d", "c"]);
    assert_eq!(
        top[1].priority,
        Some(5.0),
        "the first copy of a duplicate wins"
    );
    assert_eq!(top_roles(&[hidden(job("a")), closed], 3), []);
}

#[test]
fn top_roles_empty_and_limits() {
    assert_eq!(top_roles(&[], 3), []);
    assert_eq!(top_roles(&[job("a")], 0), []);
    assert_eq!(keys(&top_roles(&[job("a"), job("b")], 1)), ["a"]);
    assert_eq!(top_roles(&[job("a")], usize::MAX).len(), 1);
}

#[test]
fn top_roles_treats_non_finite_scores_as_missing() {
    let jobs = [
        ranked("nan", Some(f64::NAN), None),
        ranked("inf", Some(f64::INFINITY), Some(30.0)),
        ranked("real", Some(50.0), None),
    ];
    assert_eq!(keys(&top_roles(&jobs, 3)), ["real", "inf", "nan"]);
}

#[test]
fn top_roles_of_a_huge_list_is_bounded() {
    let jobs: Vec<Job> = (0..20_000)
        .map(|i| ranked(&format!("k{i}"), Some(f64::from(i % 100)), None))
        .collect();
    let top = top_roles(&jobs, 5);
    assert_eq!(top.len(), 5);
    assert!(top.iter().all(|j| j.priority == Some(99.0)));
}

#[test]
#[ignore = "needs jobs"]
fn fit_note_joins_label_and_reason_and_bounds_untrusted_text() {
    let mut j = job("a");
    assert_eq!(fit_note(&j, 80), None);
    j.triage = Some(BTreeMap::from([(
        "role_fit".to_owned(),
        "strong_fit".to_owned(),
    )]));
    assert_eq!(fit_note(&j, 80).as_deref(), Some("Strong fit"));
    j.reason_list = Some(vec![
        JobReason::new(JobReasonKind::Gap, "no Rust", None),
        JobReason::new(
            JobReasonKind::Fits,
            format!("Platform\nwork {}", "x".repeat(500)),
            None,
        ),
    ]);
    let note = fit_note(&j, 40).unwrap();
    assert!(note.starts_with("Strong fit · Platform work x"), "{note}");
    assert!(!note.contains('\n'));
    assert!(note.chars().count() <= "Strong fit · ".chars().count() + 40);
    assert!(note.ends_with('…'));
}

// MARK: setup checklist

use HomeOverviewSetupItemState::{Done, Problem, Todo, Unknown};

/// The checklist of an install with everything in place but what `pipeline` says.
fn inputs(pipeline: Reading<PipelineStatus>) -> HomeOverviewSetupInputs {
    HomeOverviewSetupInputs {
        store_error: None,
        answer_count: 12,
        pipeline,
        browsers: HomeOverviewBrowserLink::Connected,
        agent_enabled: true,
    }
}

fn states(i: &HomeOverviewSetupInputs) -> Vec<(String, HomeOverviewSetupItemState)> {
    setup_items(i)
        .into_iter()
        .map(|i| (i.id, i.state))
        .collect()
}

fn all(states: [HomeOverviewSetupItemState; 6]) -> Vec<(String, HomeOverviewSetupItemState)> {
    ["bank", "config", "ledger", "run", "browsers", "agent"]
        .map(str::to_owned)
        .into_iter()
        .zip(states)
        .collect()
}

#[test]
fn setup_everything_done() {
    let items = states(&inputs(Reading::Ready(healthy())));
    assert_eq!(items, all([Done; 6]));
}

#[test]
fn setup_fresh_install() {
    let fresh = status(
        CONFIG,
        r#"{"ok":true,"exists":false,"path":"/s","total":0,"by_status":{}}"#,
        r#"{"ok":true,"state":"none"}"#,
    );
    let i = HomeOverviewSetupInputs {
        answer_count: 0,
        browsers: HomeOverviewBrowserLink::NotConnected,
        agent_enabled: false,
        ..inputs(Reading::Ready(fresh))
    };
    assert_eq!(states(&i), all([Todo, Done, Todo, Todo, Todo, Todo]));
}

#[test]
fn setup_zero_boards_is_todo_and_one_board_is_done() {
    for (config, want) in [
        (r#"{"ok":true,"boards":0}"#, Todo),
        (r#"{"ok":true,"boards":1}"#, Done),
    ] {
        let items = states(&inputs(Reading::Ready(status(config, LEDGER, LAST_RUN))));
        assert_eq!(items[1], ("config".to_owned(), want));
    }
}

#[test]
fn setup_an_unreadable_source_is_never_done() {
    for pipeline in [Reading::Pending, Reading::Failed("no vani".to_owned())] {
        let i = HomeOverviewSetupInputs {
            browsers: HomeOverviewBrowserLink::Unknown,
            ..inputs(pipeline)
        };
        assert_eq!(
            states(&i),
            all([Done, Unknown, Unknown, Unknown, Unknown, Done])
        );
    }
}

#[test]
fn setup_store_error_is_a_problem_not_empty() {
    let i = HomeOverviewSetupInputs {
        store_error: Some("corrupt bank".to_owned()),
        answer_count: 0,
        ..inputs(Reading::Pending)
    };
    assert_eq!(states(&i)[0], ("bank".to_owned(), Problem));
}

#[test]
fn setup_bad_config_ledger_and_run() {
    let bad = status(
        r#"{"ok":false,"reason":"no such file"}"#,
        r#"{"ok":false,"reason":"corrupt","exists":true,"path":"/s","total":0,"by_status":{}}"#,
        r#"{"ok":true,"state":"failed","stage":"digest"}"#,
    );
    let i = inputs(Reading::Ready(bad));
    assert_eq!(
        states(&i),
        all([Done, Problem, Problem, Problem, Done, Done])
    );
    assert_eq!(setup_items(&i)[1].target, HomeTarget::Settings);
}

#[test]
fn setup_huge_answer_count_and_singular() {
    let bank = |answer_count| {
        setup_items(&HomeOverviewSetupInputs {
            answer_count,
            ..inputs(Reading::Pending)
        })
        .remove(0)
    };
    assert_eq!(bank(1).detail, "1 answer saved");
    assert_eq!(bank(usize::MAX).state, Done);
}

#[test]
fn browser_links() {
    use ChromeConnectorStatus as Chrome;
    use HomeOverviewBrowserLink::{Connected, NotConnected, Unknown};
    for (chrome, safari, want) in [
        (vec![Chrome::Connected], None, Connected),
        (vec![], Some(true), Connected),
        (
            vec![Chrome::NotConnected, Chrome::BrowserNotFound],
            None,
            Unknown,
        ),
        (
            vec![Chrome::Stale("moved".to_owned())],
            Some(false),
            NotConnected,
        ),
        (vec![], None, Unknown),
    ] {
        assert_eq!(browser_link(&chrome, safari), want);
    }
}

// MARK: pipeline headline

#[test]
fn run_headlines() {
    let headline = |run: &PipelineStatusLastRun| run_headline(run, now());
    assert_eq!(
        headline(&healthy().last_run),
        "Succeeded 3 h ago · +32 postings"
    );
    let shrunk = PipelineStatusLastRun {
        finished_at: Some(at(-60)),
        postings_before: Some(100),
        postings_after: Some(90),
        ..PipelineStatusLastRun::new(State::Ok)
    };
    assert_eq!(
        headline(&shrunk),
        "Succeeded under 2 min ago · -10 postings"
    );
    let failed = PipelineStatusLastRun {
        finished_at: Some(now()),
        stage: Some("digest".to_owned()),
        ..PipelineStatusLastRun::new(State::Failed)
    };
    assert_eq!(headline(&failed), "Failed under 2 min ago (digest)");
    for (state, want) in [
        (State::Never, "No run recorded yet"),
        (State::Running, "Running now"),
        // No timestamp: no invented age.
        (State::Ok, "Succeeded"),
    ] {
        assert_eq!(headline(&PipelineStatusLastRun::new(state)), want);
    }
    let reading = PipelineStatusLastRun {
        progress: Some(PipelineStatusLastRunProgress {
            stage: "listing".to_owned(),
            phase: "listing".to_owned(),
            index: 2,
            total: 5,
            ats: "gh".to_owned(),
            token: "acme".to_owned(),
            company: "Acme".to_owned(),
            ..PipelineStatusLastRunProgress::new(true)
        }),
        ..PipelineStatusLastRun::new(State::Running)
    };
    assert_eq!(headline(&reading), "Reading Acme · 2 of 5");
    let torn = PipelineStatusLastRun {
        ok: false,
        reason: Some("torn\nfile".to_owned()),
        ..PipelineStatusLastRun::new(State::Unknown)
    };
    assert_eq!(headline(&torn), "Last run unreadable: torn file");
    let future = PipelineStatusLastRun {
        finished_at: Some(at(9999)),
        ..PipelineStatusLastRun::new(State::Ok)
    };
    assert_eq!(
        headline(&future),
        "Succeeded under 2 min ago",
        "clock skew must not print a negative age"
    );
}

#[test]
fn a_missing_added_count_keeps_the_ledger_line() {
    let counted = PipelineStatusLastRun {
        finished_at: Some(at(-3 * 3600)),
        postings_before: Some(780),
        postings_after: Some(812),
        boards: Some(PipelineStatusLastRunBoards::new(5, 4, 10)),
        ..PipelineStatusLastRun::new(State::Ok)
    };
    assert_eq!(
        run_headline(&counted, now()),
        "Succeeded 3 h ago · +32 postings"
    );
    let board = PipelineBoard::present(&counted).unwrap();
    let added = board.counts.iter().find(|c| c.id == "added").unwrap();
    assert_eq!(added.value, PipelineBoardCountValue::Unavailable);
    assert_eq!(board.ledger_line.as_deref(), Some("+32 postings"));
}

// MARK: activity

fn entry(
    at: &str,
    source: Source,
    event: ActivityEntryEvent,
    host: Option<&str>,
    counts: &[(&str, i64)],
) -> ActivityEntry {
    let counts: BTreeMap<_, _> = counts.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect();
    ActivityEntry::new(
        at.to_owned(),
        source,
        event,
        host.map(str::to_owned),
        (!counts.is_empty()).then_some(counts),
    )
}

#[test]
fn recent_activity_rows_and_timestamps() {
    let entries = [
        entry(
            "2026-10-14T10:00:00.123Z",
            Source::Chrome,
            ActivityEntryEvent::Fill,
            Some("jobs.lever.co"),
            &[("filled", 7), ("skipped", 1)],
        ),
        entry(
            "2026-10-14T09:00:00Z",
            Source::App,
            ActivityEntryEvent::Edit,
            None,
            &[],
        ),
        entry(
            "yesterday-ish",
            Source::Safari,
            ActivityEntryEvent::Capture,
            Some("a\nb"),
            &[],
        ),
        entry("", Source::App, ActivityEntryEvent::Resume, None, &[]),
    ];
    let rows = recent_activity(&entries, 3);
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [0, 1, 2]);
    assert_eq!(rows[0].title, "Filled a form on jobs.lever.co");
    assert_eq!(rows[0].detail, "Chrome · filled 7 · skipped 1");
    assert_eq!(rows[0].symbol, "globe");
    assert!(rows[0].at.is_some(), "fractional seconds parse");
    assert!(rows[1].at.is_some(), "plain seconds parse");
    assert_eq!(rows[2].at, None, "garbage is no time, not a guessed one");
    assert_eq!(rows[2].title, "Saved answers on a b");
}

#[test]
fn recent_activity_empty_and_limits() {
    let edit = entry("", Source::App, ActivityEntryEvent::Edit, None, &[]);
    assert_eq!(recent_activity(&[], 5), []);
    assert_eq!(recent_activity(std::slice::from_ref(&edit), 0), []);
    assert_eq!(recent_activity(&[edit], usize::MAX).len(), 1);
}

/// The compact Home row names only counts that happened; zero counters are noise there
/// (the Activity pane keeps the full record).
#[test]
fn recent_activity_drops_zero_counts() {
    for (source, event, counts, want) in [
        (
            Source::Safari,
            ActivityEntryEvent::Capture,
            &[("added", 4), ("skippedEmpty", 0), ("skippedSecret", 0)][..],
            "Safari · added 4",
        ),
        (
            Source::Chrome,
            ActivityEntryEvent::Fill,
            &[("filled", 0), ("skipped", 0)],
            "Chrome",
        ),
        (
            Source::App,
            ActivityEntryEvent::Edit,
            &[("changed", -3)],
            "App",
        ),
        (
            Source::App,
            ActivityEntryEvent::Import,
            &[("answers", 2_000_000_000)],
            "App · answers 2,000,000,000",
        ),
    ] {
        let rows = recent_activity(&[entry("", source, event, None, counts)], 1);
        assert_eq!(rows[0].detail, want);
    }
}
