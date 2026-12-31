//! Ports `RetriageBatchTests.swift` and the batch tests of `RetriageStopAttackTests.swift`: decoding, the line splitter,
//! the client against a fake vani, and the words. `VaniProcessStreamTests` is in `vani_process`. A negative size for the
//! list has no test: it is a `usize`.

use std::path::PathBuf;
use std::sync::mpsc;

use super::*;
use crate::agent::tests::fake_vani;
use crate::drafting::DraftRunnerOptions;
use crate::retriage::ManualTriage;
use crate::retriage::tests::{stopped, waiting_vani};

fn item(key: &str) -> String {
    format!(
        r#"{{"event":"item","key":"{key}","result":{{"key":"{key}","model":"claude-sonnet-5-5","status":"scored","before":{{"slots":{{"role_fit":{{"value":"adjacent"}}}},"relevance":50,"priority":40}},"after":{{"slots":{{"role_fit":{{"value":"strong_fit","backend":"manual"}}}},"relevance":60,"priority":45}},"cost":{{"input_tokens":1000,"output_tokens":100,"usd":0.004}}}}}}"#
    )
}

const PLAN: &str = r#"{"batch":true,"dry_run":true,"model":"claude-sonnet-5-5","max_keys":500,"eligible":99,"already_read":99,
 "items":[{"key":"gh:a:1"},{"key":"gh:a:2","read":"current"},{"key":"gh:a:3","read":"stale"},
  {"key":"gh:a:4","skip":"untriaged","reason":"no run has triaged it yet"},{"key":"gh:a:5","skip":"text_gone","reason":"no text"}],
 "estimate":{"input_tokens":3300,"typical_usd":0.012,"max_usd":0.045,"daily_cap_usd":30,"spent_usd":10,"remaining_usd":20,
  "cap_reached":false,"postings":3,"fit_at_max":3},
 "estimate_unread":{"input_tokens":2200,"typical_usd":0.008,"max_usd":0.03,"daily_cap_usd":30,"spent_usd":10,"remaining_usd":20,
  "cap_reached":false,"postings":2,"fit_at_max":2}}"#;

const DONE: &str = r#"{"event":"done","summary":{"kept":1,"failed":0,"not_asked":2,"skipped":0,"changed":1,"usd":0.0072,"stopped":"cancelled","message":"m"}}"#;

fn plan(raw: &str) -> RetriageBatchPlan {
    serde_json::from_str(raw).expect("a plan")
}

fn keys(names: &[&str]) -> Vec<String> {
    names.iter().map(|k| k.to_string()).collect()
}

fn failure_of<T: std::fmt::Debug>(outcome: RetriageOutcome<T>) -> RetriageFailure {
    match outcome {
        RetriageOutcome::Failure(failure) => failure,
        other => panic!("not a failure: {other:?}"),
    }
}

// MARK: decoding

#[test]
fn a_plan_decodes_and_recounts_from_its_items() {
    let p = plan(PLAN);
    assert_eq!(
        (p.items.len(), p.eligible),
        (5, 3),
        "counted from the items, not the reply's own (99)"
    );
    assert_eq!(p.already_read, 1, "only a current reading counts as read");
    assert_eq!(p.keys_to_ask(false), ["gh:a:1", "gh:a:2", "gh:a:3"]);
    assert_eq!(p.keys_to_ask(true), ["gh:a:1", "gh:a:3"]);
    let postings = |skip_read| p.estimate(skip_read).and_then(|e| e.postings);
    assert_eq!((postings(false), postings(true)), (Some(3), Some(2)));

    let unpriced = r#"{"batch":true,"items":[{"key":"a","read":"current"},{"key":"b"}],"estimate":{"max_usd":0.02}}"#;
    let p = plan(unpriced);
    assert_eq!(p.estimate(true), None, "unknown, not the full one");
    assert!(p.estimate(false).is_some());
}

#[test]
fn a_single_postings_reply_or_one_without_an_estimate_is_not_a_plan() {
    for raw in [
        r#"{"key":"gh:a:1","dry_run":true,"estimate":{"max_usd":0.01}}"#,
        r#"{"batch":true,"items":[]}"#,
        r#"{"batch":false,"items":[],"estimate":{}}"#,
        "[]",
        "",
    ] {
        assert!(
            serde_json::from_str::<RetriageBatchPlan>(raw).is_err(),
            "{raw}"
        );
    }
}

#[test]
fn every_event_kind_decodes() {
    let event = |line: &str| RetriageBatchEvent::decode(line.as_bytes()).expect("an event");
    let skipped = RetriageBatchItem {
        key: "gh:a:9".into(),
        skip: Some("untriaged".into()),
        ..Default::default()
    };
    assert_eq!(
        event(
            r#"{"event":"start","model":"m","total":2,"parallel":3,"skipped":[{"key":"gh:a:9","skip":"untriaged"}]}"#
        ),
        RetriageBatchEvent::Start {
            model: Some("m".into()),
            total: 2,
            skipped: vec![skipped]
        }
    );
    let RetriageBatchEvent::Item {
        key,
        outcome: Ok(r),
    } = event(&item("gh:a:1"))
    else {
        panic!("an item with a result")
    };
    assert_eq!(
        (key.as_str(), r.cost.and_then(|c| c.usd)),
        ("gh:a:1", Some(0.004))
    );
    let cost = Some(RetriageCost {
        usd: Some(0.003),
        ..Default::default()
    });
    assert_eq!(
        event(
            r#"{"event":"item","key":"gh:a:2","error":"declined","code":"refused","cost":{"usd":0.003}}"#
        ),
        RetriageBatchEvent::Item {
            key: "gh:a:2".into(),
            outcome: Err(RetriageFailure {
                cost,
                ..RetriageFailure::new("refused", "declined")
            })
        }
    );
    let done = r#"{"event":"done","summary":{"kept":1,"failed":1,"not_asked":2,"skipped":1,"changed":1,"usd":0.007,
        "stopped":"cap_reached","message":"cap","not_asked_keys":["x","y"]}}"#;
    assert_eq!(
        event(done),
        RetriageBatchEvent::Done(RetriageBatchSummary {
            kept: 1,
            failed: 1,
            not_asked: 2,
            skipped: 1,
            changed: 1,
            usd: Some(0.007),
            stopped: Some("cap_reached".into()),
            message: Some("cap".into()),
            not_asked_keys: keys(&["x", "y"]),
        })
    );
    let odd = r#"{"kept":-1,"failed":"two","usd":-5,"stopped":""}"#;
    assert_eq!(
        serde_json::from_str::<RetriageBatchSummary>(odd).expect("a summary"),
        RetriageBatchSummary::default()
    );
}

#[test]
fn lines_that_are_not_events_are_skipped() {
    let foreign =
        item("gh:a:1").replace(r#"{"key":"gh:a:1","model""#, r#"{"key":"gh:a:2","model""#);
    for line in [
        "",
        "not json",
        "[]",
        r#"{"event":"later_kind"}"#,
        r#"{"event":"item","error":"x"}"#,
        r#"{"event":"item","key":"","error":"x"}"#,
        r#"{"event":"item","key":"gh:a:1"}"#,
        r#"{"event":"done"}"#,
        &foreign, // a result for another key
    ] {
        assert_eq!(RetriageBatchEvent::decode(line.as_bytes()), None, "{line}");
    }
}

// MARK: the line splitter

#[test]
fn lines_split_across_chunks_and_empty_lines_are_left_out() {
    let mut s = LineSplitter::new(100);
    assert!(s.feed(b"ab").is_empty());
    assert_eq!(s.feed(b"c\n\nde\nf"), [b"abc".to_vec(), b"de".to_vec()]);
    assert_eq!(s.feed(b"g\n"), [b"fg".to_vec()]);
    assert_eq!(s.tail(), b"");
    assert!(s.feed(b"{\"event\":\"st").is_empty());
    assert_eq!(
        s.tail(),
        b"{\"event\":\"st",
        "a torn last line stays in the tail"
    );
}

#[test]
fn an_oversized_line_is_dropped_whole_and_the_next_one_still_reads() {
    let mut s = LineSplitter::new(4);
    assert!(s.feed(b"abc").is_empty());
    assert!(
        s.feed(b"defgh").is_empty(),
        "past the ceiling: the line is being dropped"
    );
    assert_eq!(s.feed(b"ij\nok\n"), [b"ok".to_vec()]);
    assert_eq!(s.dropped(), 1);
    assert_eq!(
        s.feed(b"12345\nyes\n1234\n"),
        [b"yes".to_vec(), b"1234".to_vec()]
    );
    assert_eq!(s.dropped(), 2);
}

// MARK: the client, on keys and on an outcome

#[test]
fn arguments_are_exact() {
    let args = |names: &[&str], dry_run, skip_read| {
        RetriageBatchClient::arguments(&keys(names), dry_run, skip_read).join(" ")
    };
    assert_eq!(
        args(&["a", "b"], true, false),
        "jobs retriage --json --batch --dry-run a b"
    );
    assert_eq!(
        args(&["a"], false, true),
        "jobs retriage --json --batch --skip-read a"
    );
}

#[test]
fn bad_keys_are_never_passed() {
    let f = fake(&[PLAN], &[], false, 0);
    let too_many = vec!["k".to_owned(); RetriageBatchClient::MAX_KEYS + 1];
    for bad in [
        vec![],
        keys(&["ok", "-flag"]),
        keys(&["ok", "bad\nkey"]),
        too_many,
    ] {
        assert_eq!(failure_of(f.client().plan(&bad, None)).code, "bad_request");
        assert_eq!(
            failure_of(f.client().run(&bad, false, None, Arc::new(|_| {}))).code,
            "bad_request"
        );
    }
    assert_eq!(f.read("argv"), "", "vani was started");
}

#[test]
fn the_run_ceiling_scales_with_the_batch_and_is_bounded() {
    let runner = DraftRunner::new("/nonexistent/vani", DraftRunnerOptions::default());
    let c = RetriageBatchClient::new(runner, Duration::from_secs(90), Duration::from_secs(5));
    let seconds = [0, 1, 3, 4, 10_000, usize::MAX].map(|n| c.run_timeout(n).as_secs());
    assert_eq!(seconds, [150, 150, 150, 240, 5 * 3600, 5 * 3600]);
}

/// A stopped batch's output is kept only when it is a whole stream ending in `done`.
#[test]
fn only_a_whole_stream_ends_with_a_summary() {
    let ends = |stdout: String, truncated| {
        let out = VaniProcessOutcome {
            stdout: stdout.into_bytes(),
            truncated,
            ..Default::default()
        };
        RetriageBatchClient::ends_with_summary(&out)
    };
    assert!(ends(format!("{}\n{DONE}\n", item("gh:a:1")), false));
    assert!(!ends(format!("{DONE}\n"), true), "cut short");
    assert!(!ends(DONE.to_owned(), false), "torn: no newline");
    assert!(!ends(format!("{DONE}\n{}\n", item("gh:a:1")), false));
    assert!(!ends(
        format!(
            "{}\n{DONE}\n",
            "x".repeat(RetriageBatchClient::MAX_LINE_BYTES + 1)
        ),
        false
    ));
    assert!(!ends(String::new(), false));
}

// MARK: the client, against a fake vani

struct Fake {
    dir: tempfile::TempDir,
    vani: PathBuf,
}

/// Records argv, prints `out`, optionally waits for a `go` file before printing `after`, then exits with `status`.
fn fake(out: &[&str], after: &[&str], wait: bool, status: i32) -> Fake {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, lines) in [("out", out), ("after", after)] {
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(dir.path().join(name), text).expect("write");
    }
    let pause = if wait {
        r#"i=0; while [ ! -f "$d/go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done"#
    } else {
        ""
    };
    let body = format!(
        r#"#!/bin/sh
d='{}'
: > "$d/argv"
for a in "$@"; do printf '%s ' "$a" >> "$d/argv"; done
printf 'key=%s nokeychain=%s' "${{ANTHROPIC_API_KEY:+set}}" "${{VANI_NO_KEYCHAIN:-unset}}" > "$d/env"
cat "$d/out"
{pause}
cat "$d/after"
exit {status}
"#,
        dir.path().display()
    );
    let vani = fake_vani(dir.path(), &body);
    Fake { dir, vani }
}

fn client(vani: &PathBuf) -> RetriageBatchClient {
    let options = DraftRunnerOptions {
        key: Arc::new(|| Ok(Some("sk-test".into()))),
        decision_key: Some(Arc::new(|| Ok(None))),
        ..Default::default()
    };
    let seconds = Duration::from_secs(5);
    RetriageBatchClient::new(DraftRunner::new(vani, options), seconds, seconds)
}

impl Fake {
    fn client(&self) -> RetriageBatchClient {
        client(&self.vani)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name))
            .unwrap_or_default()
            .trim_end()
            .to_owned()
    }

    fn run(&self, names: &[&str]) -> RetriageOutcome<RetriageBatchSummary> {
        self.client()
            .run(&keys(names), false, None, Arc::new(|_| {}))
    }
}

#[test]
fn a_plan_asks_with_no_key_and_only_about_the_roles_named() {
    let f = fake(&[PLAN], &[], false, 0);
    let all = keys(&["gh:a:1", "gh:a:2", "gh:a:3", "gh:a:4", "gh:a:5"]);
    let RetriageOutcome::Success(p) = f.client().plan(&all, None) else {
        panic!("no plan")
    };
    assert_eq!(p.eligible, 3);
    assert_eq!(
        f.read("argv"),
        format!("jobs retriage --json --batch --dry-run {}", all.join(" "))
    );
    assert_eq!(
        f.read("env"),
        "key= nokeychain=1",
        "an estimate is given no key"
    );
    assert_eq!(
        failure_of(f.client().plan(&all[..1], None)).code,
        "unreadable_reply",
        "it names a role not asked about"
    );

    let no_llm = fake(
        &[r#"{"error":"no llm provider","code":"no_llm"}"#],
        &[],
        false,
        1,
    );
    let f = failure_of(no_llm.client().plan(&all, None));
    assert_eq!(f, RetriageFailure::new("no_llm", "no llm provider"));
    let old = failure_of(fake(&[], &[], false, 2).client().plan(&all, None));
    assert_eq!(old.code, "no_reply");
    assert!(old.message.contains("rebuild the app"), "{}", old.message);
}

/// The events reach the caller while vani is still running: the fake prints the start and one item, then waits for a
/// file this test writes only after it has seen them.
#[test]
fn a_run_streams_its_events_before_it_ends() {
    let done = r#"{"event":"done","summary":{"kept":2,"failed":0,"not_asked":0,"skipped":0,"changed":2,"usd":0.008}}"#;
    let f = fake(
        &[
            r#"{"event":"start","model":"m","total":2}"#,
            &item("gh:a:1"),
        ],
        &[&item("gh:a:2"), done],
        true,
        0,
    );
    let (send, events) = mpsc::channel();
    let send = Mutex::new(send);
    let c = f.client();
    let running = std::thread::spawn(move || {
        let on_event =
            Arc::new(move |event| send.lock().expect("lock").send(event).expect("heard"));
        c.run(&keys(&["gh:a:1", "gh:a:2"]), true, None, on_event)
    });
    for _ in 0..2 {
        events
            .recv_timeout(Duration::from_secs(4))
            .expect("an event before the end");
    }
    std::fs::write(f.dir.path().join("go"), "").expect("write");
    let RetriageOutcome::Success(summary) = running.join().expect("returned") else {
        panic!("no summary")
    };
    assert_eq!((summary.kept, events.try_iter().count()), (2, 2));
    assert_eq!(
        f.read("argv"),
        "jobs retriage --json --batch --skip-read gh:a:1 gh:a:2"
    );
    assert_eq!(
        f.read("env"),
        "key=set nokeychain=1",
        "a run gets the draft key, and vani reads no Keychain of its own"
    );
}

#[test]
fn an_item_for_a_key_not_asked_is_dropped() {
    let f = fake(
        &[&item("gh:other:1"), &item("gh:a:1"), "garbage", DONE],
        &[],
        false,
        0,
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    let on_event = Arc::new(move |event| {
        if let RetriageBatchEvent::Item { key, .. } = event {
            kept.lock().expect("lock").push(key);
        }
    });
    f.client().run(&keys(&["gh:a:1"]), false, None, on_event);
    assert_eq!(*seen.lock().expect("lock"), ["gh:a:1"]);
}

#[test]
fn a_batch_that_stopped_itself_still_reports_its_summary() {
    let done = r#"{"event":"done","summary":{"kept":1,"failed":1,"not_asked":3,"stopped":"cap_reached","message":"cap"}}"#;
    let f = fake(
        &[r#"{"event":"start","total":5}"#, &item("gh:a:1"), done],
        &[],
        false,
        1,
    );
    let RetriageOutcome::Success(s) = f.run(&["gh:a:1"]) else {
        panic!("no summary")
    };
    assert_eq!(
        (s.stopped.as_deref(), s.not_asked),
        (Some("cap_reached"), 3)
    );
}

#[test]
fn a_batch_without_a_summary_fails_with_vanis_code_or_no_reply() {
    let run = |lines: &[&str], status| fake(lines, &[], false, status).run(&["gh:a:1"]);
    assert_eq!(
        failure_of(run(
            &[r#"{"error":"another reading is being asked","code":"busy"}"#],
            1
        ))
        .code,
        "busy"
    );
    assert_eq!(
        failure_of(run(
            &[r#"{"event":"start","total":1}"#, r#"{"event":"ite"#],
            0
        ))
        .code,
        "no_reply"
    );
    let stop = |cost: &str| {
        run(
            &[&format!(
                r#"{{"error":"cancelled","code":"cancelled"{cost}}}"#
            )],
            1,
        )
    };
    let paid = failure_of(stop(
        r#","cost":{"input_tokens":1790,"output_tokens":212,"usd":0.0072}"#,
    ));
    assert_eq!(paid.code, "cancelled");
    let note = retriage::error_text(&paid, None).and_then(|t| t.cost_note);
    let charged = "The triage model was asked and charged $0.007 before you stopped it.";
    assert_eq!(note.as_deref(), Some(charged), "a paid stop is not dropped");
    for free in ["", r#","cost":{"usd":0}"#, r#","cost":{"usd":"NaN"}"#] {
        assert_eq!(stop(free), RetriageOutcome::Cancelled, "{free}");
    }
}

/// vani --batch answers a stop with item lines and a done summary (jobsretriagebatch.go), not one object. A stream with
/// no summary, or whose last line was torn, is a plain cancel.
#[test]
fn a_stopped_batch_keeps_its_summary_only_when_the_stream_is_whole() {
    let start = r#"{"event":"start","total":3}"#;
    for (reply, whole) in [
        (format!("{DONE}\n"), true),
        (DONE.to_owned(), false),
        (format!("{start}\n"), false),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("reply");
        std::fs::write(&file, &reply).expect("write");
        let before = format!("printf '%s\\n' '{start}'");
        let c = client(&waiting_vani(
            dir.path(),
            &before,
            Some(&format!("cat {}; exit 1", file.display())),
        ));
        let (outcome, ..) = stopped(dir.path(), move |cancel| {
            c.run(
                &keys(&["gh:a:1", "gh:a:2", "gh:a:3"]),
                false,
                Some(cancel),
                Arc::new(|_| {}),
            )
        });
        match outcome {
            RetriageOutcome::Success(s) if whole => {
                assert_eq!(
                    (s.stopped.as_deref(), s.usd),
                    (Some("cancelled"), Some(0.0072))
                );
            }
            RetriageOutcome::Cancelled if !whole => {}
            other => panic!("{reply}: {other:?}"),
        }
    }
}

// MARK: the words

#[test]
fn the_confirmation_says_the_cost_skips_and_what_is_already_read() {
    let c = confirmation(&plan(PLAN), true);
    assert_eq!(
        (c.title.as_str(), &c.keys[..]),
        (
            "Ask claude-sonnet-5-5 about 2 roles",
            &keys(&["gh:a:1", "gh:a:3"])[..]
        )
    );
    let want =
        "About $0.008 typically, at most $0.030 · 2,200 input tokens · daily cap $30, $20 left";
    assert_eq!(c.cost_text, want);
    assert_eq!(
        c.already_read_text.as_deref(),
        Some("1 role already has a current manual reading.")
    );
    let skipped = [
        "1 role skipped: not triaged yet",
        "1 role skipped: no posting text left (the role closed)",
    ];
    assert_eq!(c.skipped_lines, skipped);
    assert!(c.can_confirm && c.cap_warning.is_none());

    let all = confirmation(&plan(PLAN), false);
    assert_eq!(all.title, "Ask claude-sonnet-5-5 about 3 roles");
    assert!(
        all.cost_text
            .starts_with("About $0.012 typically, at most $0.045")
    );
}

#[test]
fn too_little_cap_left_warns_and_a_spent_cap_blocks() {
    let tight = PLAN.replace(
        r#""postings":3,"fit_at_max":3"#,
        r#""postings":3,"fit_at_max":1"#,
    );
    let c = confirmation(&plan(&tight), false);
    assert!(c.can_confirm);
    assert!(
        c.cap_warning
            .is_some_and(|w| w.starts_with("At their most, only 1 of 3 fit"))
    );
    let c = confirmation(
        &plan(&PLAN.replace(r#""cap_reached":false,"#, r#""cap_reached":true,"#)),
        false,
    );
    assert!(!c.can_confirm);
    assert!(
        c.blocked_reason
            .is_some_and(|why| why.contains("daily language-model cap is spent"))
    );
}

/// The fixture asks gh:a:1 (no reading), gh:a:2 (current) and gh:a:3 (stale): only gh:a:1 needs a place in the store.
#[test]
fn a_store_with_too_little_room_warns_and_a_full_one_blocks() {
    let p = plan(PLAN);
    assert_eq!(
        (p.store_room, p.new_to_ask(false)),
        (None, 1),
        "a vani that does not say is not a full store"
    );
    assert!(confirmation(&p, false).can_confirm);

    let no_room = PLAN.replace(
        r#""max_keys":500,"#,
        r#""max_keys":500,"new":1,"store_room":0,"#,
    );
    let c = confirmation(&plan(&no_room), false);
    assert!(
        c.can_confirm,
        "the roles that already have a reading can still be read"
    );
    assert!(
        c.cap_warning
            .is_some_and(|w| w.contains("room for only 0 of the 1 role with no reading yet"))
    );

    let two_new = |room| {
        let raw = r#"{"batch":true,"items":[{"key":"a"},{"key":"b"}],"estimate":{"max_usd":0.01,"typical_usd":0.004},"new":2,"store_room":"#;
        confirmation(&plan(&format!("{raw}{room}}}")), false)
    };
    assert_eq!(
        two_new(0).blocked_reason.as_deref(),
        Some(retriage::STORE_FULL_REASON)
    );
    let c = two_new(2);
    assert!(c.can_confirm && c.cap_warning.is_none());
}

#[test]
fn nothing_left_to_ask_is_blocked_and_says_how() {
    let raw = r#"{"batch":true,"items":[{"key":"a","read":"current"},{"key":"b","skip":"untriaged"}],
        "estimate":{"max_usd":0.01,"typical_usd":0.004},"estimate_unread":{}}"#;
    let c = confirmation(&plan(raw), true);
    assert_eq!(
        (c.can_confirm, c.title.as_str()),
        (false, "Nothing to ask the triage model")
    );
    assert!(
        c.blocked_reason
            .is_some_and(|why| why.contains("Read them again"))
    );
    let none = r#"{"batch":true,"items":[{"key":"b","skip":"untriaged"}],"estimate":{}}"#;
    let c = confirmation(&plan(none), true);
    assert_eq!(
        c.blocked_reason.as_deref(),
        Some("None of the selected roles can be read.")
    );
}

fn job(key: &str, current: Option<bool>, untriaged: bool) -> Job {
    let mut j = Job::new(key, "A", "T", "");
    let slots = [("role_fit".to_owned(), "adjacent".to_owned())];
    let reading = |current| ManualTriage {
        slots: slots.into(),
        model: None,
        at: None,
        current,
        stale_reason: None,
    };
    j.set_manual_triage(current.map(reading));
    j.set_untriaged(untriaged.then_some(true));
    j
}

fn jobs(count: usize) -> Vec<Job> {
    (0..count)
        .map(|i| job(&format!("k:{i}"), None, false))
        .collect()
}

#[test]
fn the_selection_is_counted_and_blocked_honestly() {
    let waiting = || job("c", None, true);
    let s = selection(&[
        job("a", Some(true), false),
        job("b", Some(false), false),
        waiting(),
    ]);
    assert_eq!(
        s,
        RetriageBatchPresentationSelection {
            total: 3,
            untriaged: 1,
            already_read: 1
        }
    );
    assert_eq!(
        selection_line(&s),
        "3 roles selected · 1 not triaged · 1 already re-triaged"
    );
    assert_eq!(action_title(&s, None), "Re-triage 2 roles…");
    assert_eq!(
        action_title(&s, Some("gemini-4-hydrogen")),
        "Re-triage 2 roles with gemini-4-hydrogen…"
    );
    assert_eq!(blocked_reason(&s, false), None);
    assert!(blocked_reason(&s, true).is_some());
    assert!(blocked_reason(&selection(&[waiting(), waiting()]), false).is_some());
    assert!(blocked_reason(&selection(&[]), false).is_some());
    let over = blocked_reason(&selection(&jobs(1001)), false);
    assert_eq!(
        over.as_deref(),
        Some("Select at most 1000 roles; 1001 are selected.")
    );
}

#[test]
fn command_a_offers_the_top_of_the_list_up_to_one_batch() {
    assert_eq!(RetriageBatchClient::MAX_KEYS, 1000);
    assert_eq!(TOP_SIZES, [100, 250, 500, 1000]);
    let prompt = top_prompt(1000);
    assert_eq!(prompt.title, "Re-triage the top roles");
    assert!(prompt.message.contains("nothing is spent"));
    let labels = |shown| {
        top_prompt(shown)
            .choices
            .into_iter()
            .map(|c| c.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(1000), ["Top 100", "Top 250", "Top 500", "Top 1,000"]);
    assert_eq!(labels(600), ["Top 100", "Top 250", "Top 500", "All 600"]);
    assert_eq!(labels(100), ["Top 100"]);
    assert_eq!(
        (labels(40), labels(1)),
        (keys(&["All 40"]), keys(&["All 1"]))
    );
    assert!(labels(0).is_empty());
    // A list longer than one batch still stops at the cap: there is no "All 2,500".
    assert_eq!(labels(2500), labels(1000));

    let list = jobs(1200);
    assert_eq!(top_jobs(&list, 100), &list[..100]);
    assert_eq!(
        [0, 1000, 5000].map(|limit| top_jobs(&list, limit).len()),
        [0, 1000, 1000]
    );
    assert!(top_jobs(&[], 100).is_empty());
    assert_eq!(
        blocked_reason(&selection(top_jobs(&list, 1001)), false),
        None
    );
}

#[test]
fn the_summary_says_what_changed_failed_and_why_it_stopped() {
    let stopped = Some("cap_reached".to_owned());
    let s = RetriageBatchSummary {
        kept: 9,
        failed: 1,
        not_asked: 2,
        skipped: 3,
        changed: 4,
        usd: Some(0.04),
        stopped,
        ..Default::default()
    };
    assert_eq!(
        summary_line(&s, None),
        "The triage model read 9 of 12 roles · role fit changed on 4"
    );
    assert_eq!(
        summary_line(&s, Some("gemini-4-hydrogen")),
        "gemini-4-hydrogen read 9 of 12 roles · role fit changed on 4"
    );
    let want = [
        "1 role could not be read; nothing was saved for it.",
        "2 roles not asked: today's daily language-model cap was reached (decide.daily_usd.llm).",
        "3 roles skipped before asking.",
        "Charged about $0.040 in all.",
        retriage::RULE_SEVEN,
    ];
    assert_eq!(summary_details(&s), want);
    let two = RetriageBatchSummary {
        kept: 2,
        ..Default::default()
    };
    assert_eq!(
        summary_line(&two, None),
        "The triage model read 2 of 2 roles · no role fit changed"
    );
    assert_eq!(summary_details(&two)[0], "Vani did not report the cost.");
    let full = RetriageBatchSummary {
        not_asked: 2,
        stopped: Some("store_full".into()),
        ..two
    };
    assert!(summary_details(&full)[0].contains("store of manual triage readings is full"));
}

#[test]
fn the_progress_line() {
    assert_eq!(
        progress_line(6, 1, 12, 0.031),
        "7 of 12 read · 1 failed · $0.031 so far"
    );
    assert_eq!(progress_line(0, 0, 3, 0.0), "0 of 3 read");
}
