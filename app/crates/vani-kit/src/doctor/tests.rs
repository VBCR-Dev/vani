//! Ports `DoctorTests.swift`: the golden reply Go writes (cmd/vani/doctorwire_test.go), the client against a fake vani,
//! and the words. No test reads the Keychain, a key or the owner's state, and nothing is sent anywhere.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::*;
use crate::agent::tests::fake_vani;
use crate::drafting::{DraftReply, DraftRunnerOptions};

/// `go test ./cmd/vani -run TestDoctorReplyGolden -update` writes it.
fn golden() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../macos/Tests/VaniApplyKitTests/Fixtures/doctor/reply.json");
    std::fs::read_to_string(path).expect("the golden reply")
}

const DRY: &str = r#"{"model":"claude-opus-5-5","runs_read":30,"boards_signaled":7,"board_reads_recovered_from_logs":1578,
"drops_sampled":40,"seed":"2026-W46","strata":[{"name":"dropped:title:other","pool":3996,"taken":7}],"worst_case_usd":1.21922,
"requests":{"boards":"24025 prompt bytes","drops":"79308 prompt bytes"},"sent":false}"#;

const ENVELOPE: &str = r#"{"error":"doctor: no model","code":"runtime"}"#;

fn decode(raw: &str) -> DoctorReply {
    serde_json::from_str(raw).expect("a reply")
}

// MARK: decoding

/// Go's golden reply fills every field; reading it proves each one maps.
#[test]
fn the_golden_reply_decodes_whole() {
    let r = decode(&golden());
    assert_eq!(
        (r.model.as_str(), r.runs_read, r.boards_signaled),
        ("claude-opus-5-5", 30, 3)
    );
    assert_eq!(r.run_problems, ["r9.json: unreadable"]);
    assert_eq!(
        (
            r.recovered_from_logs,
            r.runs_with_unnamed_boards_and_no_log,
            r.drops_sampled
        ),
        (1578, 1, 3)
    );
    assert_eq!(r.seed.as_deref(), Some("2026-W46"));
    assert_eq!(
        r.strata.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["title:staff_plus", "model:role_fit"]
    );
    assert_eq!(
        r.drops_left_out,
        BTreeMap::from([("sponsorship".to_owned(), 5)])
    );
    assert!((r.worst_case_usd - 1.234567).abs() < 1e-9);
    assert_eq!(r.requests.keys().collect::<Vec<_>>(), ["boards", "drops"]);
    assert_eq!(
        r.report.as_deref(),
        Some("/state/doctor/20261112T143005Z.md")
    );
    assert!(r.sent && r.error.is_some());
    assert_eq!(r.code.as_deref(), Some("runtime"));

    let rep = r.result.expect("a report");
    assert_eq!(rep.at, time::macros::datetime!(2026-11-12 14:30:05 UTC));
    assert_eq!(
        rep.through,
        Some(time::macros::datetime!(2026-11-12 12:30:05 UTC))
    );
    assert_eq!((rep.boards.asked, rep.boards.answered), (3, 2));
    assert_eq!(rep.boards.raw_reply.as_deref(), Some(r#"{"boards":["#));
    assert_eq!(rep.boards.patterns[0].refs, ["wd:snapchat/snap"]);
    assert_eq!(
        rep.boards.patterns[0].fix,
        "treat Listed:0 with Total>0 as a failure"
    );
    assert_eq!(rep.board_findings[0].next_step, "re-read the board by hand");
    assert_eq!(rep.boards_not_examined, ["gh:canva"]);
    assert_eq!(
        rep.drops.error.as_deref(),
        Some("doctor: a key was not sent")
    );
    assert_eq!(
        rep.drop_findings
            .iter()
            .map(|f| f.key.as_str())
            .collect::<Vec<_>>(),
        ["gh:acme:1", "lv:beta:2"]
    );
    assert_eq!(rep.drops_not_examined, ["ab:gamma:3"]);
    assert_eq!(rep.drops_sent.len(), 3);
    assert!(rep.sampled("ab:gamma:3").expect("sampled").body_missing);
    assert_eq!(
        rep.sampled("gh:acme:1").expect("sampled").title,
        "Staff Engineer"
    );
    let s = rep.signal("wd:snapchat/snap").expect("a signal");
    assert_eq!(s.company.as_deref(), Some("Snap"));
    assert_eq!(s.signals, ["zero_after_nonzero", "mass_missed"]);
    let counts = [
        s.runs,
        s.runs_from_log,
        s.reads,
        s.zero_reads,
        s.failures,
        s.median_listed,
        s.max_missed,
    ];
    assert_eq!(counts, [3, 1, 3, 1, 1, 46, 42]);
    assert_eq!(
        s.latest_listed,
        Some(0),
        "a latest listing of 0 is a count, not an absence"
    );
    assert_eq!(s.listed_series, [46, 46, 0, -1]);
    assert_eq!(s.last_error.as_deref(), Some("context deadline exceeded"));
    assert_eq!(s.raw_details.len(), 1);
    let logs = &rep.logs;
    assert_eq!(logs.lines[0].count, 3);
    let counts = [
        logs.logs_read,
        logs.lines_seen,
        logs.distinct,
        logs.left_out,
        logs.withheld,
        logs.too_long,
    ];
    assert_eq!(counts, [30, 41, 12, 1, 2, 1]);
    assert_eq!(
        (&logs.unreadable[..], &logs.tail_only_for[..]),
        (&["gone.log".to_owned()][..], &["big.log".to_owned()][..])
    );
    assert_eq!(
        (rep.unrecorded_boards_newest_run, rep.recovered_from_logs),
        (4, 1578)
    );
    assert_eq!(
        (
            rep.run_problems.len(),
            rep.runs_with_unnamed_boards_and_no_log
        ),
        (1, 1)
    );
    assert!(!rep.complete());
}

/// Go writes a nil slice as null; a list read as null or absent is empty, never a decode failure.
#[test]
fn null_and_absent_lists_read_as_empty() {
    let r = decode(
        r#"{"model":"m","worst_case_usd":0,"sent":true,"strata":null,"run_problems":null,
         "result":{"at":"2026-11-12T14:30:05.123456789Z","model":"m","boards":{"asked":1,"answered":1,"patterns":[{"title":"t","refs":null}]},
          "drops":{"asked":0,"answered":0},"board_findings":null,"signals":[{"board":"gh:x","signals":null,"listed_series":null}],
          "logs":{"lines":null,"unreadable":null,"tail_only_for":null}}}"#,
    );
    let rep = r.result.expect("a report");
    assert!(
        r.strata.is_empty()
            && r.run_problems.is_empty()
            && rep.board_findings.is_empty()
            && rep.logs.lines.is_empty()
    );
    assert!(rep.boards.patterns[0].refs.is_empty());
    assert_eq!((rep.signals[0].latest_listed, rep.through), (None, None));
    assert!(rep.complete());
}

/// A reply from a vani too old to say whether it sent anything is not read as "nothing sent".
#[test]
fn a_reply_without_sent_is_not_a_reply() {
    let old = r#"{"model":"m","runs_read":1,"worst_case_usd":1.0,"report":"/x.md"}"#;
    let sent_text = r#"{"model":"m","worst_case_usd":1.0,"sent":"no"}"#;
    for raw in [old, sent_text, ENVELOPE, "[]", ""] {
        assert!(serde_json::from_str::<DoctorReply>(raw).is_err(), "{raw}");
    }
}

// MARK: the client, on an outcome

fn output(stdout: &str, status: i32, stderr: &str) -> DraftRunnerInvocation {
    DraftRunnerInvocation::Output(VaniProcessOutcome {
        status: Some(status),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
        ..Default::default()
    })
}

#[test]
fn arguments_are_exact() {
    assert_eq!(
        DoctorClient::arguments(true, None, None),
        ["doctor", "--json", "--dry-run"]
    );
    let run = DoctorClient::arguments(false, Some(1.75), Some("2026-W46"));
    assert_eq!(
        run,
        [
            "doctor",
            "--json",
            "--budget-usd",
            "1.75",
            "--seed",
            "2026-W46"
        ]
    );
    assert_eq!(
        DoctorClient::arguments(false, Some(2.0), Some("")),
        ["doctor", "--json", "--budget-usd", "2.00"]
    );
}

/// A partial review exits 1 with its report: the reply is kept beside the failure, so the report is shown.
#[test]
fn a_partial_reviews_report_is_read_before_its_failure() {
    let (reply, status) = DoctorClient::read(output(&golden(), 1, "")).expect("a reply");
    assert_eq!((status, reply.result.is_some()), (1, true));
    let f = DoctorClient::failure(&reply);
    assert_eq!(f.code, "runtime");
    assert!(f.message.contains("judged 2 of the 3"), "{}", f.message);
}

#[test]
fn a_bare_envelope_a_cut_reply_or_a_refusal_to_start_has_no_reply() {
    let read = |invocation| DoctorClient::read(invocation).expect_err("no reply");
    let f = read(output(ENVELOPE, 1, ""));
    assert_eq!(
        (f.code.as_str(), f.message.as_str()),
        ("runtime", "doctor: no model")
    );
    let cut = VaniProcessOutcome {
        status: Some(0),
        stdout: golden().into_bytes(),
        truncated: true,
        ..Default::default()
    };
    assert_eq!(read(DraftRunnerInvocation::Output(cut)).code, "too_large");
    let refused = DraftReply::failure("settings", "unreadable");
    assert_eq!(
        read(DraftRunnerInvocation::Failure(refused)).code,
        "settings"
    );
}

// MARK: the client, against a fake vani

struct Fake {
    dir: tempfile::TempDir,
    vani: PathBuf,
}

fn fake(reply: &str, status: i32, stderr: &str, sleep: u32) -> Fake {
    let dir = tempfile::tempdir().expect("tempdir");
    let pause = if sleep > 0 {
        format!("exec sleep {sleep}")
    } else {
        String::new()
    };
    let body = format!(
        r#"#!/bin/sh
d='{}'
: > "$d/argv"
for a in "$@"; do printf '%s\n' "$a" >> "$d/argv"; done
printf 'key=%s nokeychain=%s\n' "${{ANTHROPIC_API_KEY:+set}}" "${{VANI_NO_KEYCHAIN:-unset}}" > "$d/env"
{pause}
cat "$d/stderr" >&2
cat "$d/reply.json"
exit "$(cat "$d/status")"
"#,
        dir.path().display()
    );
    let vani = fake_vani(dir.path(), &body);
    let f = Fake { dir, vani };
    f.reply(reply, status, stderr);
    f
}

impl Fake {
    fn reply(&self, reply: &str, status: i32, stderr: &str) {
        for (name, text) in [
            ("reply.json", reply),
            ("status", &status.to_string()),
            ("stderr", stderr),
        ] {
            std::fs::write(self.dir.path().join(name), text).expect("write");
        }
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(name)).ok()
    }

    fn argv(&self) -> Vec<String> {
        self.read("argv")
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn client(&self, timeout: u64) -> DoctorClient {
        let options = DraftRunnerOptions {
            key: Arc::new(|| Ok(Some("sk-test-anthropic".into()))),
            decision_key: Some(Arc::new(|| Ok(None))),
            ..Default::default()
        };
        let timeout = Duration::from_secs(timeout);
        DoctorClient::new(
            DraftRunner::new(self.vani.clone(), options),
            timeout,
            timeout,
        )
    }

    fn run(&self, budget: f64, seed: Option<&str>) -> DoctorRunOutcome {
        self.client(10).run(budget, seed, None)
    }
}

fn failed(outcome: DoctorRunOutcome) -> (RetriageFailure, Option<DoctorReply>) {
    match outcome {
        DoctorRunOutcome::Failed { failure, reply } => (failure, reply),
        other => panic!("not a failure: {other:?}"),
    }
}

#[test]
fn the_estimate_sends_no_key_and_asks_a_dry_run() {
    let f = fake(DRY, 0, "", 0);
    let RetriageOutcome::Success(plan) = f.client(10).plan(None) else {
        panic!("no plan")
    };
    assert_eq!(f.argv(), ["doctor", "--json", "--dry-run"]);
    assert_eq!(
        f.read("env").as_deref(),
        Some("key= nokeychain=1\n"),
        "no key, and vani reads no Keychain"
    );
    assert!(!plan.sent && !plan.nothing_to_ask());
    assert_eq!(plan.drops_sampled, 40);
    f.reply("not json", 2, "");
    let RetriageOutcome::Failure(g) = f.client(10).plan(None) else {
        panic!("garbage read as a plan")
    };
    assert_eq!(g.code, "no_reply");
    assert!(g.message.contains("rebuild the app"), "{}", g.message);
}

#[test]
fn the_run_passes_the_budget_and_the_seed_it_was_priced_with() {
    let f = fake(&golden(), 0, "", 0);
    let DoctorRunOutcome::Finished(r) = f.run(1.75, Some("2026-W46")) else {
        panic!("not finished")
    };
    assert!(r.result.is_some());
    assert_eq!(
        f.argv(),
        [
            "doctor",
            "--json",
            "--budget-usd",
            "1.75",
            "--seed",
            "2026-W46"
        ]
    );
    assert_eq!(f.read("env").as_deref(), Some("key=set nokeychain=1\n"));

    f.reply(&golden(), 1, "");
    let (_, reply) = failed(f.run(2.0, None));
    assert!(
        reply.expect("the reply").result.is_some(),
        "the partial report survives the failure"
    );

    let refused = r#"{"model":"m","worst_case_usd":3.5,"sent":false,"code":"runtime",
        "error":"doctor: the worst case $3.5000 is over --budget-usd $1.0000; nothing was sent"}"#;
    f.reply(refused, 1, "");
    let (failure, reply) = failed(f.run(1.0, None));
    let reply = reply.expect("the reply");
    assert!(!reply.sent && reply.result.is_none());
    assert!(failure.message.contains("over --budget-usd"));
}

#[test]
fn an_account_refusal_on_stderr_is_named_and_a_warning_is_not_one() {
    let f = fake(
        "",
        1,
        "anthropic-account: account org500 is not allowed to use this workspace\n",
        0,
    );
    let (failure, reply) = failed(f.run(1.0, None));
    assert_eq!((failure.code.as_str(), reply), ("account", None));
    assert!(
        failure
            .message
            .starts_with("anthropic-account: account org500"),
        "{}",
        failure.message
    );
    f.reply("", 1, "anthropic-account: warning: cache is stale\n");
    assert_eq!(failed(f.run(1.0, None)).0.code, "no_reply");
}

#[test]
fn a_budget_out_of_range_starts_nothing() {
    let f = fake(DRY, 0, "", 0);
    for budget in [0.0, -1.0, 20.01, f64::NAN, f64::INFINITY] {
        let (failure, reply) = failed(f.run(budget, None));
        assert_eq!(
            (failure.code.as_str(), reply),
            ("bad_request", None),
            "{budget}"
        );
    }
    assert_eq!(f.read("argv"), None, "nothing started");
}

#[test]
fn stopping_a_run_is_not_a_failure_and_outliving_its_bound_is() {
    let f = fake(DRY, 0, "", 30);
    let cancel = Arc::new(CancelFlag::new());
    let later = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        later.set();
    });
    let started = std::time::Instant::now();
    assert_eq!(
        f.client(20).run(1.0, None, Some(cancel)),
        DoctorRunOutcome::Cancelled
    );
    assert_eq!(failed(f.client(1).run(1.0, None, None)).0.code, "timeout");
    assert!(started.elapsed() < Duration::from_secs(12));
}

#[test]
fn last_reads_the_newest_report_or_none() {
    let f = fake("{}", 0, "", 0);
    let last = || match f.client(10).last(None) {
        RetriageOutcome::Success(last) => Ok(last),
        RetriageOutcome::Failure(failure) => Err(failure),
        RetriageOutcome::Cancelled => panic!("cancelled"),
    };
    assert_eq!(last(), Ok(DoctorLast::default()));
    assert_eq!(f.argv(), ["doctor", "--last", "--json"]);
    assert_eq!(f.read("env").as_deref(), Some("key= nokeychain=1\n"));

    let reply: Value = serde_json::from_str(&golden()).expect("json");
    f.reply(
        &json!({"report": "/state/doctor/a.md", "result": reply["result"]}).to_string(),
        0,
        "",
    );
    let newest = last().expect("a report");
    assert_eq!(newest.report.as_deref(), Some("/state/doctor/a.md"));
    assert_eq!(newest.result.expect("a report").drops_sent.len(), 3);

    f.reply(r#"{"error":"doctor: the newest report 29991231T235959Z.json is unreadable","code":"runtime"}"#, 1, "");
    assert!(
        last()
            .expect_err("an unreadable report read as none")
            .message
            .contains("unreadable")
    );
}

#[cfg(unix)]
#[test]
fn the_real_vanis_plan_and_newest_report_decode() {
    let Some((_world, vani, config_path, state_dir)) = crate::schedule_agent::tests::demo() else {
        return;
    };
    let options = DraftRunnerOptions {
        config_path,
        state_dir,
        ..Default::default()
    };
    let client = DoctorClient::new(
        DraftRunner::new(vani, options),
        DoctorClient::QUICK_TIMEOUT,
        DoctorClient::RUN_TIMEOUT,
    );
    match client.plan(None) {
        RetriageOutcome::Success(plan) => assert!(!plan.sent, "{plan:?}"),
        other => panic!("{other:?}"),
    }
    match client.last(None) {
        RetriageOutcome::Success(last) => assert_eq!(last.report.is_some(), last.result.is_some()),
        other => panic!("{other:?}"),
    }
}

// MARK: the words

#[test]
fn the_suggested_budget_covers_the_worst_case_and_stays_under_the_ceiling() {
    for (worst, want) in [
        (1.21922, 1.75),
        (0.001, 0.25),
        (0.0, 0.25),
        (19.9, 20.0),
        (20.0, 20.0),
    ] {
        assert_eq!(suggested_budget(worst), Some(want), "{worst}");
    }
    for bad in [20.0001, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(suggested_budget(bad), None, "{bad}");
    }
    for step in 0..=145 {
        let worst = f64::from(step) * 0.137;
        let budget = suggested_budget(worst).expect("under the ceiling");
        assert!(covers(budget, worst), "{worst} -> {budget}");
    }
}

#[test]
fn covers_checks_the_budget_as_it_is_passed() {
    assert!(covers(1.22, 1.21922));
    assert!(
        !covers(1.214, 1.21922),
        "passed as 1.21, under the worst case"
    );
    assert!(!covers(25.0, 1.0) && !covers(0.0, 0.0) && !covers(f64::NAN, 0.0));
}

#[test]
fn a_partial_report_says_what_was_not_judged() {
    let rep = decode(&golden()).result.expect("a report");
    assert_eq!(
        headline(&rep),
        "2 of 3 boards judged, 1 failing; 2 of 3 drops judged, 1 wrong"
    );
    let said = gaps(&rep);
    assert_eq!(said.len(), 2);
    assert!(
        said[0].starts_with("The board review did not complete"),
        "{}",
        said[0]
    );
    assert_eq!(ordered_boards(&rep)[0].verdict, "silent_failure");
    assert_eq!(ordered_drops(&rep)[0].verdict, "wrong_drop");
}

/// A run without a words file is refused before anything is sent, so the reply carries no word-list warning.
#[test]
fn warnings_carry_no_word_list_line_and_run_problems_come_first() {
    let w = warnings(&decode(&golden()));
    assert_eq!(w.len(), 3);
    assert!(!w.iter().any(|line| line.contains("identifying-words")));
    assert!(w[0].contains("unreadable and left out"));
    assert!(w[2].contains("5 dropped postings are never sampled"));
    assert!(warnings(&decode(DRY)).is_empty());
}

/// Go's enumerations are the source: every verdict, cause and signal it can write has words here.
#[test]
fn the_words_cover_gos_enumerations() {
    let source = |name: &str| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../internal/doctor")
            .join(name);
        std::fs::read_to_string(path).expect("Go source")
    };
    let values = |text: &str, pattern: &str| -> Vec<String> {
        let re = regex::Regex::new(pattern).expect("a pattern");
        re.captures_iter(text).map(|c| c[1].to_owned()).collect()
    };
    let doctor = source("doctor.go");
    let verdicts = values(&doctor, r#"Verdict[A-Za-z]+\s*=\s*"([a-z_]+)""#);
    let signals = values(&source("signals.go"), r#"Sig[A-Za-z]+\s*=\s*"([a-z_]+)""#);
    let causes = values(
        &values(&doctor, r"dropCauses\s*=\s*\[\]string\{([^}]*)\}")[0],
        r#""([a-z_]+)""#,
    );
    assert_eq!([verdicts.len(), signals.len(), causes.len()], [6, 7, 7]);
    for v in &verdicts {
        assert_ne!(board_verdict(v).0, v);
    }
    for v in ["correct_drop", "wrong_drop", "unclear"] {
        assert_ne!(drop_verdict(v).0, v);
    }
    for s in &signals {
        assert_ne!(signal(s), s);
    }
    for c in causes.iter().filter(|c| *c != "none") {
        assert_ne!(cause(c).expect("words"), c);
    }
    assert_eq!(cause("none"), None);
    assert_eq!(
        board_verdict("silent_failure").1,
        DoctorPresentationTone::Problem
    );
    assert_eq!(board_verdict("truly_empty").1, DoctorPresentationTone::Fine);
    // One this app does not know is shown as is, and never as fine.
    assert_eq!(
        board_verdict("newer"),
        ("newer", DoctorPresentationTone::Watch)
    );
}

#[test]
fn money_has_two_to_four_decimals() {
    for (v, want) in [
        (1.22, "$1.22"),
        (0.0123, "$0.0123"),
        (0.0, "$0.00"),
        (1.5, "$1.50"),
        (1234.5, "$1,234.50"),
    ] {
        assert_eq!(usd(v), want);
    }
}
