//! Ports `RetriageTests.swift` and the client half of `RetriageStopAttackTests.swift`: decoding, the client against a
//! stand-in `vani`, stopping a paid call, and the words. Every key lookup is injected and nothing is sent anywhere.
//! Left out: what those files say of `VaniProcess` and of Resume Studio (in `vani_process` and `resume_studio`), and the
//! number of open descriptors after a stop (also `vani_process`'s).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use time::macros::datetime;

use super::*;
use crate::agent::tests::{fake_vani, poll_until, script};
use crate::drafting::{DraftRunnerKeySource, DraftRunnerOptions, KeyLookup};
use crate::jobs::{JobsPage, ScoreFactor, ScoreFactors};

const DRY: &str = r#"{"key":"gh:acme:1","dry_run":true,"model":"claude-sonnet-5-5",
 "estimate":{"input_tokens":1800,"typical_output_tokens":150,"max_output_tokens":1280,
  "typical_usd":0.0053,"max_usd":0.0164,"price_source":"Anthropic's published rates for claude-sonnet-5-5",
  "daily_cap_usd":20,"spent_usd":1.25,"remaining_usd":18.75,"cap_reached":false,"future":1},
 "manual_triage":{"slots":{"role_fit":"adjacent","seniority":"mid","sponsorship":"not_stated","work_mode":"remote"},
  "model":"claude-sonnet-5-5","at":"2026-10-24T09:00:00Z","current":true}}"#;

const RESULT: &str = r#"{"key":"gh:acme:1","model":"claude-sonnet-5-5","status":"scored",
 "before":{"slots":{"role_fit":{"value":"adjacent","backend":"d1-ultra","p":0.61},"seniority":{"value":"mid"},
   "sponsorship":{},"work_mode":{"value":"remote","backend":"escalate"}},"relevance":71.2,"priority":55.1},
 "after":{"slots":{"role_fit":{"value":"strong_fit","backend":"manual"},"seniority":{"value":"mid","backend":"manual"},
   "sponsorship":{"value":"not_stated","backend":"manual"},"work_mode":{"value":"remote","backend":"manual"}},
   "relevance":74.0,"priority":60.2,"model":"claude-sonnet-5-5","at":"2026-10-24T10:00:00Z"},
 "cost":{"input_tokens":1790,"output_tokens":212,"usd":0.0072},"unknown":{"x":1}}"#;

/// What `retriageErrorReply` (cmd/vani/jobsretriage.go) writes when the owner stops a call after the model answered
/// and was paid.
const PAID: &str = r#"{"error":"cancelled","code":"cancelled","cost":{"input_tokens":1790,"output_tokens":212,"usd":0.0072}}"#;

const CLEARED: &str =
    r#"{"key":"gh:acme:1","cleared":true,"had_manual":true,"relevance":71.2,"priority":55.1}"#;

fn cost(input_tokens: Option<i64>, output_tokens: Option<i64>, usd: Option<f64>) -> RetriageCost {
    RetriageCost {
        input_tokens,
        output_tokens,
        usd,
    }
}

fn paid_cost() -> RetriageCost {
    cost(Some(1790), Some(212), Some(0.0072))
}

fn failure_of<T: fmt::Debug>(outcome: RetriageOutcome<T>) -> RetriageFailure {
    match outcome {
        RetriageOutcome::Failure(failure) => failure,
        other => panic!("not a failure: {other:?}"),
    }
}

fn success<T: fmt::Debug>(outcome: RetriageOutcome<T>) -> T {
    match outcome {
        RetriageOutcome::Success(value) => value,
        other => panic!("not a success: {other:?}"),
    }
}

// MARK: decoding

fn job(extra: &str) -> Job {
    let raw = format!(
        r#"{{"key":"gh:acme:1","company":"Acme","title":"Engineer","status":"scored"{extra}}}"#
    );
    serde_json::from_str(&raw).expect("a job")
}

fn manual(object: &str) -> Option<ManualTriage> {
    job(&format!(r#","manual_triage":{object}"#)).manual_triage()
}

#[test]
fn a_manual_triage_decodes_and_an_absent_one_is_none() {
    let full = r#"{"slots":{"role_fit":"strong_fit","seniority":"mid","sponsorship":"not_stated","work_mode":"remote"},
        "model":"claude-sonnet-5-5","at":"2026-10-24T10:00:00Z","current":true,"future":[1]}"#;
    let m = manual(full).expect("a reading");
    assert_eq!(m.value(RetriageSlot::RoleFit), Some("strong_fit"));
    assert_eq!(m.value(RetriageSlot::WorkMode), Some("remote"));
    assert_eq!(
        (m.model.as_deref(), m.at),
        (
            Some("claude-sonnet-5-5"),
            Some(datetime!(2026-10-24 10:00 UTC))
        )
    );
    assert!(m.current && m.stale_reason.is_none());

    let minimal = manual(r#"{"slots":{"role_fit":"adjacent"}}"#).expect("a reading");
    assert!(
        !minimal.current,
        "a reading vani did not call current is not shown as current"
    );
    assert_eq!(
        (minimal.slots.len(), minimal.model, minimal.at),
        (1, None, None)
    );
    assert_eq!(job("").manual_triage(), None);

    let stale = manual(
        r#"{"slots":{"role_fit":"adjacent"},"current":false,"stale_reason":"text_changed"}"#,
    );
    assert_eq!(
        stale.expect("a reading").stale_reason.as_deref(),
        Some("text_changed")
    );
}

/// A malformed object must read as no reading and never fail the job, let alone the list.
#[test]
fn a_malformed_manual_triage_never_fails_the_job_or_the_list() {
    for bad in [
        r#""nope""#,
        "42",
        "[1,2]",
        "null",
        "{}",
        r#"{"slots":"x"}"#,
        r#"{"slots":{}}"#,
        r#"{"slots":{"role_fit":7,"seniority":null}}"#,
        r#"{"slots":{"bogus":"x"}}"#,
        r#"{"slots":[1]}"#,
        "true",
    ] {
        assert_eq!(manual(bad), None, "{bad}");
    }
    // A field of the wrong type costs only that field.
    let mixed = r#"{"slots":{"role_fit":"adjacent","work_mode":3},"model":9,"at":"yesterday","current":"yes","stale_reason":5}"#;
    assert_eq!(
        manual(mixed),
        Some(reading(&[("role_fit", "adjacent")], false, None))
    );

    let page = r#"{"view":"new","jobs":[{"key":"a","company":"A","title":"T","status":"scored","manual_triage":"x"},
         {"key":"b","company":"B","title":"T","status":"scored","manual_triage":{"slots":{"role_fit":"adjacent"},"current":true}}],
         "total":2,"shown":2,"counts":{}}"#;
    let page: JobsPage = serde_json::from_str(page).expect("a page");
    let read: Vec<bool> = page
        .jobs
        .iter()
        .map(|j| j.manual_triage().is_some())
        .collect();
    assert_eq!(read, [false, true]);
}

#[test]
fn a_dry_run_decodes_leniently_but_needs_an_estimate() {
    let d: RetriageDryRun = serde_json::from_str(DRY).expect("a dry run");
    assert_eq!(
        (d.key.as_deref(), d.model.as_deref()),
        (Some("gh:acme:1"), Some("claude-sonnet-5-5"))
    );
    let e = &d.estimate;
    assert_eq!(
        (e.input_tokens, e.typical_usd, e.max_usd),
        (Some(1800), Some(0.0053), Some(0.0164))
    );
    assert_eq!(
        (e.daily_cap_usd, e.spent_usd, e.remaining_usd),
        (Some(20.0), Some(1.25), Some(18.75))
    );
    assert!(!e.cap_reached && !d.store_full && d.manual_triage.is_some());

    let raw = r#"{"estimate":{"typical_usd":"x","max_usd":-1,"cap_reached":true}}"#;
    let d: RetriageDryRun = serde_json::from_str(raw).expect("a dry run");
    // A number of the wrong type is absent, not zero, and an unreadable spend is never 0.
    assert_eq!(
        d.estimate,
        RetriageEstimate {
            cap_reached: true,
            ..Default::default()
        }
    );
    assert_eq!((d.key, d.manual_triage), (None, None));
    assert!(
        serde_json::from_str::<RetriageDryRun>(r#"{"key":"k"}"#).is_err(),
        "no estimate, no cost to confirm"
    );
}

#[test]
fn a_result_decodes_with_before_after_and_cost() {
    let r: RetriageResult = serde_json::from_str(RESULT).expect("a result");
    assert_eq!(r.status.as_deref(), Some("scored"));
    let before = r.before.expect("before").slots;
    let role = &before[&RetriageSlot::RoleFit];
    assert_eq!(
        (role.value.as_deref(), role.p),
        (Some("adjacent"), Some(0.61))
    );
    assert_eq!(
        before[&RetriageSlot::Sponsorship].value,
        None,
        "a slot with no reading has no value"
    );
    assert_eq!(
        before[&RetriageSlot::WorkMode].backend.as_deref(),
        Some("escalate")
    );
    assert_eq!(
        r.after.slots[&RetriageSlot::RoleFit].backend.as_deref(),
        Some("manual")
    );
    assert_eq!(
        (r.after.relevance, r.after.model.as_deref()),
        (Some(74.0), Some("claude-sonnet-5-5"))
    );
    assert_eq!(r.cost, Some(paid_cost()));

    let minimal: RetriageResult =
        serde_json::from_str(r#"{"after":{"slots":{}}}"#).expect("a result");
    assert_eq!(minimal, RetriageResult::default());
}

#[test]
fn a_fit_factor_from_the_manual_tier_names_who_read_it() {
    let j = job(
        r#","score_factors":[{"name":"fit","value":1,"weight":0.3,"known":true,"backend":"manual","reading":"strong_fit"},
        {"name":"gate","value":1,"weight":0,"known":true,"backend":3}]"#,
    );
    let factors = j.score_factors.expect("factors");
    let [fit, gate] = &factors.items[..] else {
        panic!("{factors:?}")
    };
    assert_eq!(
        (fit.backend.as_deref(), fit.reading.as_deref()),
        (Some("manual"), Some("strong_fit"))
    );
    assert_eq!(fit.source_note().as_deref(), Some("read by Manual triage"));
    // A mistyped backend is dropped, the factor stays.
    assert_eq!((gate.backend.as_deref(), gate.source_note()), (None, None));
    let read_by = |backend: &str| {
        ScoreFactor {
            backend: Some(backend.into()),
            ..ScoreFactor::new("fit", 1.0)
        }
        .source_note()
    };
    assert_eq!(
        read_by("escalate").as_deref(),
        Some("read by the escalation model")
    );
    assert_eq!(
        read_by("d1-ultra"),
        None,
        "a primary backend is not called out"
    );
    // The encoding keeps what was read, so a copied job round-trips.
    let again: ScoreFactors =
        serde_json::from_str(&serde_json::to_string(&factors).expect("json")).expect("factors");
    assert_eq!(again.items[0].backend.as_deref(), Some("manual"));
}

// MARK: the client, on a key and on an outcome

#[test]
fn arguments_are_exact() {
    let args = |mode| RetriageClient::arguments("gh:acme:1", mode).join(" ");
    assert_eq!(
        args(RetriageClientMode::Estimate),
        "jobs retriage --json --dry-run gh:acme:1"
    );
    assert_eq!(
        args(RetriageClientMode::Run),
        "jobs retriage --json gh:acme:1"
    );
    assert_eq!(
        args(RetriageClientMode::Clear),
        "jobs retriage --json --clear gh:acme:1"
    );
}

#[test]
fn a_key_vani_could_not_have_issued_is_never_passed() {
    let f = fake(DRY, 0);
    let client = f.client();
    for bad in [
        "",
        "--clear",
        "-x",
        "a\nb",
        "a\0b",
        "a\u{85}b",
        &"k".repeat(600),
    ] {
        for code in [
            failure_of(client.estimate(bad, None)).code,
            failure_of(client.run(bad, None)).code,
            failure_of(client.clear(bad, None)).code,
        ] {
            assert_eq!(code, "bad_request", "{bad:?}");
        }
    }
    assert_eq!(f.argv(), None, "vani never started");
}

fn decoded<T: DeserializeOwned + RetriageKeyed>(
    status: i32,
    stdout: &str,
    key: &str,
) -> RetriageOutcome<T> {
    let out = VaniProcessOutcome {
        status: Some(status),
        stdout: stdout.as_bytes().to_vec(),
        ..Default::default()
    };
    RetriageClient::decode(&out, key, true)
}

fn ran(status: i32, stdout: &str) -> RetriageOutcome<RetriageResult> {
    decoded(status, stdout, "gh:acme:1")
}

#[test]
fn every_code_vani_defines_comes_back_with_its_code() {
    for code in [
        "bad_request",
        "unknown_key",
        "text_gone",
        "untriaged",
        "no_llm",
        "no_key",
        "cap_reached",
        "provider",
        "refused",
        "unsure",
        "unreadable",
        "busy",
        "store",
        "store_full",
        "config",
    ] {
        let reply = format!(r#"{{"error":"plain words","code":"{code}","cost":{{"usd":0.0072}}}}"#);
        let want = RetriageFailure {
            cost: Some(cost(None, None, Some(0.0072))),
            ..RetriageFailure::new(code, "plain words")
        };
        assert_eq!(
            failure_of(ran(1, &reply)),
            want,
            "the money is never hidden"
        );
    }
    for unknown in [
        r#"{"error":"new"}"#,
        r#"{"error":"new","code":""}"#,
        r#"{"error":"new","code":7}"#,
    ] {
        assert_eq!(
            failure_of(ran(1, unknown)),
            RetriageFailure::new("unknown", "new")
        );
    }
}

/// vani ending itself on our SIGTERM is the owner's stop, not a failure to show, unless the call was paid for.
#[test]
fn a_stop_that_cost_nothing_is_a_plain_cancel_and_a_paid_one_says_so() {
    for cost in [
        "",
        r#","cost":{}"#,
        r#","cost":null"#,
        r#","cost":"0.01""#,
        r#","cost":{"usd":0}"#,
        r#","cost":{"usd":0,"input_tokens":0,"output_tokens":0}"#,
        r#","cost":{"usd":-0.5}"#,
        r#","cost":{"usd":"NaN","input_tokens":-3}"#,
    ] {
        let reply = format!(r#"{{"error":"cancelled","code":"cancelled"{cost}}}"#);
        assert_eq!(ran(1, &reply), RetriageOutcome::Cancelled, "{reply}");
    }
    let paid = failure_of(ran(1, PAID));
    assert_eq!(
        (paid.code.as_str(), &paid.cost),
        ("cancelled", &Some(paid_cost()))
    );
    let text = error_text(&paid, None).expect("a paid stop is not a silent cancel");
    assert_eq!(text.message, "Stopped after the triage model answered.");
    let charged = "The triage model was asked and charged $0.007 before you stopped it.";
    assert_eq!(
        (text.cost_note.as_deref(), text.can_retry),
        (Some(charged), false)
    );

    let note = |cost: &str| {
        let f = failure_of(ran(
            1,
            &format!(r#"{{"error":"cancelled","code":"cancelled","cost":{cost}}}"#),
        ));
        error_text(&f, None)
            .and_then(|t| t.cost_note)
            .expect("a note")
    };
    let tokens = note(r#"{"input_tokens":1790,"output_tokens":212}"#);
    let want = "The triage model was asked before you stopped it: 1,790 input and 212 output tokens. Vani reported no price.";
    assert_eq!(tokens, want, "no price was reported, so none is claimed");
    // A price with a junk token count still reads as the price.
    let priced = note(r#"{"usd":0.004,"input_tokens":"many"}"#);
    assert_eq!(
        priced,
        "The triage model was asked and charged $0.004 before you stopped it."
    );
}

#[test]
fn a_reply_that_is_not_this_postings_success_is_refused() {
    let kept = failure_of(ran(0, r#"{"key":"k","cost":{"usd":0.01}}"#));
    assert_eq!(kept.code, "unreadable_reply");
    assert_eq!(
        kept.cost,
        Some(cost(None, None, Some(0.01))),
        "the call was paid for"
    );
    for garbage in [
        "not json",
        "",
        "[]",
        RESULT.replace("gh:acme:1", "gh:other:9").as_str(),
    ] {
        assert_eq!(
            failure_of(ran(0, garbage)).code,
            "unreadable_reply",
            "{garbage}"
        );
    }
    let nested = format!(
        r#"{{"code":"cancelled","cost":{{"usd":0.5}},"x":{}{}}}"#,
        "[".repeat(30_000),
        "]".repeat(30_000)
    );
    assert_eq!(
        failure_of(ran(0, &nested)).code,
        "unreadable_reply",
        "too deep to read, and not a crash"
    );
    let cut = VaniProcessOutcome {
        status: Some(1),
        stdout: PAID.into(),
        truncated: true,
        ..Default::default()
    };
    let cut: RetriageOutcome<RetriageResult> = RetriageClient::decode(&cut, "gh:acme:1", true);
    assert_eq!(
        failure_of(cut).code,
        "too_large",
        "a cut reply is never read for a cost"
    );
}

#[test]
fn a_clear_needs_cleared_true() {
    let clear = |reply: &str| decoded::<RetriageCleared>(0, reply, "gh:acme:1");
    for bad in [
        r#"{"key":"gh:acme:1","cleared":false}"#,
        r#"{"key":"gh:acme:1"}"#,
        r#"{"cleared":"yes"}"#,
    ] {
        assert_eq!(failure_of(clear(bad)).code, "unreadable_reply", "{bad}");
    }
    let c = success(clear(CLEARED));
    assert_eq!((c.had_manual, c.relevance), (Some(true), Some(71.2)));
}

// MARK: the client, against a stand-in vani

struct Fake {
    dir: tempfile::TempDir,
    vani: PathBuf,
}

/// Records its argv and the environment that matters, then prints the reply and exit status a test chose.
fn fake(reply: &str, status: i32) -> Fake {
    let dir = tempfile::tempdir().expect("tempdir");
    let body = format!(
        r#"#!/bin/sh
if [ "$1 $2" = "config models" ]; then
  echo '{{"decision":{{"provider":"openrouter","model":"m","choices":[]}},"llm":{{"provider":"anthropic","model":"","triage_model":"","choices":[]}}}}'
  exit 0
fi
d='{}'
: > "$d/argv"
for a in "$@"; do printf '%s\n' "$a" >> "$d/argv"; done
printf 'key=%s nokeychain=%s decision=%s cfg=%s state=%s' "${{ANTHROPIC_API_KEY:+set}}" "${{VANI_NO_KEYCHAIN:-unset}}" "${{OPENROUTER_API_KEY:+set}}" "${{VANI_CONFIG:-none}}" "${{VANI_STATE_DIR:-none}}" > "$d/env"
cat "$d/reply.json"
exit "$(cat "$d/status")"
"#,
        dir.path().display()
    );
    let vani = fake_vani(dir.path(), &body);
    let f = Fake { dir, vani };
    f.reply(reply, status);
    f
}

impl Fake {
    fn reply(&self, reply: &str, status: i32) {
        std::fs::write(self.dir.path().join("reply.json"), reply).expect("write");
        std::fs::write(self.dir.path().join("status"), status.to_string()).expect("write");
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(name)).ok()
    }

    fn argv(&self) -> Option<String> {
        self.read("argv")
            .map(|text| text.trim_end().replace('\n', " "))
    }

    fn client(&self) -> RetriageClient {
        client(&self.vani)
    }

    fn with(&self, options: DraftRunnerOptions) -> RetriageClient {
        with_runner(DraftRunner::new(self.vani.clone(), options))
    }
}

fn with_runner(runner: DraftRunner) -> RetriageClient {
    RetriageClient::new(
        runner,
        RetriageClient::RUN_TIMEOUT,
        RetriageClient::QUICK_TIMEOUT,
    )
}

fn client(vani: &Path) -> RetriageClient {
    let (key, decision_key) = (lookup(None, &counter()), Some(lookup(None, &counter())));
    with_runner(DraftRunner::new(
        vani,
        DraftRunnerOptions {
            key,
            decision_key,
            ..Default::default()
        },
    ))
}

fn counter() -> Arc<AtomicUsize> {
    Arc::default()
}

/// A Keychain-shaped lookup that counts, so a test can say none happened.
fn lookup(value: Option<&'static str>, hits: &Arc<AtomicUsize>) -> KeyLookup {
    let hits = Arc::clone(hits);
    Arc::new(move || {
        hits.fetch_add(1, Ordering::SeqCst);
        Ok(value.map(str::to_owned))
    })
}

#[test]
fn only_a_run_is_given_the_key_and_none_reads_the_decision_key() {
    let f = fake(DRY, 0);
    let (key, decision) = (counter(), counter());
    let client = f.with(DraftRunnerOptions {
        config_path: Some("/cfg.json".into()),
        state_dir: Some("/state".into()),
        key: lookup(Some("sk-test-anthropic"), &key),
        decision_key: Some(lookup(Some("sk-test-openrouter"), &decision)),
        ..Default::default()
    });
    let keyless = "key= nokeychain=1 decision= cfg=/cfg.json state=/state";

    let dry = success(client.estimate("gh:acme:1", None));
    assert_eq!(dry.estimate.typical_usd, Some(0.0053));
    assert_eq!(
        f.argv().as_deref(),
        Some("jobs retriage --json --dry-run gh:acme:1")
    );
    assert_eq!(
        (f.read("env").as_deref(), key.load(Ordering::SeqCst)),
        (Some(keyless), 0),
        "an estimate takes no key"
    );

    f.reply(CLEARED, 0);
    success(client.clear("gh:acme:1", None));
    assert_eq!(
        f.argv().as_deref(),
        Some("jobs retriage --json --clear gh:acme:1")
    );
    assert_eq!(
        (f.read("env").as_deref(), key.load(Ordering::SeqCst)),
        (Some(keyless), 0)
    );

    f.reply(RESULT, 0);
    let result = success(client.run("gh:acme:1", None));
    assert_eq!(
        result.after.slots[&RetriageSlot::RoleFit].value.as_deref(),
        Some("strong_fit")
    );
    assert_eq!(f.argv().as_deref(), Some("jobs retriage --json gh:acme:1"));
    assert_eq!(
        f.read("env").as_deref(),
        Some("key=set nokeychain=1 decision= cfg=/cfg.json state=/state")
    );
    assert_eq!(
        key.load(Ordering::SeqCst),
        1,
        "the key is read once, the way a draft reads it"
    );
    assert_eq!(
        decision.load(Ordering::SeqCst),
        0,
        "the OpenRouter key is never read for a re-triage"
    );
}

#[test]
fn the_key_comes_from_anthropic_account_only_for_a_run() {
    let f = fake(RESULT, 0);
    let config = f.dir.path().join("config.json");
    std::fs::write(&config, r#"{"llm":{"provider":"anthropic"}}"#).expect("write");
    let launcher = f.dir.path().join("anthropic-account");
    let log = f.dir.path().join("launcher");
    let body = format!(
        r#"#!/bin/sh
printf '%s key=%s' "$*" "${{ANTHROPIC_API_KEY:-unset}}" > '{}'
while [ "$1" != "--" ]; do shift; done
shift
ANTHROPIC_API_KEY=sk-from-launcher exec "$@"
"#,
        log.display()
    );
    script(&launcher, &body);
    let hits = counter();
    let client = f.with(DraftRunnerOptions {
        config_path: Some(config.to_string_lossy().into_owned()),
        keys: DraftRunnerKeySource::AnthropicAccount(Some(launcher)),
        account: Some("org500".into()),
        key: lookup(Some("must-not-be-read"), &hits),
        decision_key: Some(lookup(Some("must-not-be-read"), &hits)),
        ..Default::default()
    });
    f.reply(DRY, 0);
    success(client.estimate("gh:acme:1", None));
    f.reply(CLEARED, 0);
    success(client.clear("gh:acme:1", None));
    assert!(
        !log.exists(),
        "an estimate and a clear never start the launcher"
    );
    assert!(
        f.read("env")
            .expect("env")
            .starts_with("key= nokeychain=1 decision= ")
    );

    f.reply(RESULT, 0);
    success(client.run("gh:acme:1", None));
    let vani = f.vani.display();
    let want = format!("exec --account org500 -- {vani} jobs retriage --json gh:acme:1 key=unset");
    assert_eq!(
        std::fs::read_to_string(&log).expect("started"),
        want,
        "the launcher is handed no key"
    );
    assert!(
        f.read("env")
            .expect("env")
            .starts_with("key=set nokeychain=1 decision= ")
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[test]
fn a_runner_that_refuses_or_has_no_vani_starts_nothing() {
    let f = fake(DRY, 0);
    let refusal = Some(DraftReply::failure(
        "settings",
        "draft-settings.json is unreadable",
    ));
    let refusing = f.with(DraftRunnerOptions {
        refusal,
        ..Default::default()
    });
    let codes = [
        failure_of(refusing.estimate("k", None)).code,
        failure_of(refusing.run("k", None)).code,
        failure_of(refusing.clear("k", None)).code,
    ];
    assert_eq!(codes, ["settings"; 3]);
    assert_eq!(f.argv(), None, "vani never started");
    assert_eq!(
        failure_of(client(Path::new("/nonexistent/vani")).estimate("k", None)).code,
        "config"
    );
}

#[test]
fn no_reply_is_reported_with_its_exit_status_and_a_too_old_vani_is_said() {
    let f = fake("panic: boom", 1);
    let broken = failure_of(f.client().run("k", None));
    assert_eq!(broken.code, "no_reply");
    assert!(
        broken.message.contains("exited 1 without a reply"),
        "{}",
        broken.message
    );
    f.reply("usage: vani jobs", 2);
    let old = failure_of(f.client().estimate("k", None));
    assert!(old.message.contains("rebuild the app"), "{}", old.message);
    f.reply(
        &format!(r#"{{"error":"{}","code":"provider"}}"#, "x".repeat(70_000)),
        1,
    );
    assert_eq!(failure_of(f.client().run("k", None)).code, "too_large");
}

#[cfg(unix)]
#[test]
fn the_real_vanis_estimates_and_refusals_decode() {
    use crate::jobs::JobsClientOptions;
    use crate::retriage_batch::RetriageBatchClient;
    let Some((_world, vani, config_path, state_dir)) = crate::schedule_agent::tests::demo() else {
        return;
    };
    let (jobs_config, jobs_state) = (config_path.clone(), state_dir.clone());
    let jobs = JobsClient::new(
        vani.clone(),
        JobsClientOptions {
            config_path: jobs_config,
            state_dir: jobs_state,
            ..Default::default()
        },
    );
    let page = jobs
        .list(crate::jobs::JobView::All, Default::default())
        .expect("a list");
    let key = page
        .jobs
        .iter()
        .find(|j| !j.is_untriaged())
        .expect("a triaged role")
        .key
        .clone();
    let runner = DraftRunner::new(
        vani,
        DraftRunnerOptions {
            config_path,
            state_dir,
            ..Default::default()
        },
    );
    let batch = RetriageBatchClient::new(
        runner.clone(),
        RetriageClient::RUN_TIMEOUT,
        RetriageClient::QUICK_TIMEOUT,
    );
    let client = with_runner(runner);

    let dry = success(client.estimate(&key, None));
    assert_eq!(dry.key.as_deref(), Some(key.as_str()));
    assert!(dry.estimate.max_usd.is_some(), "{dry:?}");
    assert_eq!(
        failure_of(client.estimate("gh:nowhere:0", None)).code,
        "unknown_key"
    );
    success(client.clear(&key, None));
    let plan = success(batch.plan(&[key], None));
    assert_eq!((plan.items.len(), plan.eligible), (1, 1));
}

// MARK: timeouts and stops

/// A `vani` in `dir` that runs `before`, then makes `ready` and waits in short sleeps. On SIGTERM it runs `on_term` (a
/// shell fragment without single quotes); with none it ignores the signal.
pub(crate) fn waiting_vani(dir: &Path, before: &str, on_term: Option<&str>) -> PathBuf {
    let ready = dir.join("ready");
    let trap = on_term.map_or("''".to_owned(), |body| format!("'{body}'"));
    let body = format!(
        "#!/bin/sh\ntrap {trap} TERM\n{before}\necho $$ > '{0}.part'; mv '{0}.part' '{0}'\nwhile :; do sleep 0.05; done\n",
        ready.display()
    );
    fake_vani(dir, &body)
}

/// Starts `work`, waits until the child in `dir` is up, sets the flag, and returns what `work` returned, how long the
/// stop took, and the child's pid.
pub(crate) fn stopped<T: Send + 'static>(
    dir: &Path,
    work: impl FnOnce(Arc<CancelFlag>) -> T + Send + 'static,
) -> (T, Duration, i32) {
    let ready = dir.join("ready");
    let cancel = Arc::new(CancelFlag::new());
    let (send, done) = mpsc::channel();
    let flag = Arc::clone(&cancel);
    std::thread::spawn(move || send.send(work(flag)));
    assert!(
        poll_until(Duration::from_secs(10), || ready.exists()),
        "the fake never started"
    );
    let pid = std::fs::read_to_string(&ready)
        .expect("ready")
        .trim()
        .parse()
        .expect("a pid");
    let began = Instant::now();
    cancel.set();
    let value = done
        .recv_timeout(Duration::from_secs(12))
        .expect("a stopped call did not return");
    (value, began.elapsed(), pid)
}

/// The outcome of a run whose child writes `reply` when it is stopped.
fn run_replying(reply: &str) -> RetriageOutcome<RetriageResult> {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("reply.json");
    std::fs::write(&file, reply).expect("write");
    let c = client(&waiting_vani(
        dir.path(),
        "",
        Some(&format!("cat {}; exit 1", file.display())),
    ));
    stopped(dir.path(), move |cancel| c.run("k", Some(cancel))).0
}

#[test]
fn a_stop_after_a_paid_answer_carries_what_was_charged() {
    for reply in [
        PAID.to_owned(),
        format!("{PAID}\n"),
        format!("  \n{PAID}\n"),
        format!("\t{PAID}"),
    ] {
        assert_eq!(
            failure_of(run_replying(&reply)).cost,
            Some(paid_cost()),
            "{reply:?}"
        );
    }
}

#[test]
fn a_garbage_partial_or_foreign_reply_to_a_stop_is_a_plain_cancel() {
    let paid = r#"{"error":"cancelled","code":"cancelled","cost":{"usd":0.0072}"#;
    for reply in [
        "",
        "not json at all",
        r#"{"error":"cancelled","code":"cancelled"}"#,
        paid,
        &format!("[{paid}}}]"),
        &format!("{paid}}} trailing"),
        r#"{"error":"boom","code":"provider","cost":{"usd":0.0072}}"#,
        r#"{"error":"cancelled","cost":{"usd":0.0072}}"#,
        r#"{"error":"cancelled","code":7,"cost":{"usd":0.0072}}"#,
        &format!(r#"{paid},"pad":"{}"}}"#, "x".repeat(200_000)),
        &format!(
            r#"{{"code":"cancelled","cost":{{"usd":0.5}},"x":{}{}}}"#,
            "[".repeat(30_000),
            "]".repeat(30_000)
        ),
    ] {
        assert_eq!(
            run_replying(reply),
            RetriageOutcome::Cancelled,
            "{}",
            &reply[..reply.len().min(80)]
        );
    }
}

/// An estimate and a clear spend nothing, so a "cancelled with cost" reply there is not a paid stop.
#[test]
fn an_estimate_or_clear_stopped_with_a_cost_looking_reply_is_a_plain_cancel() {
    for estimate in [true, false] {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("reply.json");
        std::fs::write(&file, PAID).expect("write");
        let c = client(&waiting_vani(
            dir.path(),
            "",
            Some(&format!("cat {}; exit 1", file.display())),
        ));
        let (cancelled, ..) = stopped(dir.path(), move |cancel| match estimate {
            true => c.estimate("k", Some(cancel)) == RetriageOutcome::Cancelled,
            false => c.clear("k", Some(cancel)) == RetriageOutcome::Cancelled,
        });
        assert!(cancelled, "estimate: {estimate}");
    }
}

#[cfg(unix)]
#[test]
fn a_stop_ends_and_reaps_the_child_even_one_that_ignores_sigterm() {
    for on_term in [Some("exit 0"), None] {
        let dir = tempfile::tempdir().expect("tempdir");
        let c = client(&waiting_vani(dir.path(), "", on_term));
        let (outcome, took, pid) = stopped(dir.path(), move |cancel| c.run("k", Some(cancel)));
        assert_eq!(outcome, RetriageOutcome::Cancelled);
        assert!(
            took < vani_process::TERMINATION_GRACE * 2 + Duration::from_millis(1500),
            "{took:?}"
        );
        // SAFETY: signal 0 only asks whether the process exists; it succeeds on a zombie.
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "the child is terminated and reaped, not left a zombie"
        );
    }
}

#[test]
fn a_stop_before_the_start_starts_nothing_and_a_repeated_one_is_harmless() {
    let f = fake(RESULT, 0);
    let cancel = Arc::new(CancelFlag::new());
    cancel.set();
    assert_eq!(
        f.client().run("k", Some(cancel)),
        RetriageOutcome::Cancelled
    );
    assert_eq!(f.argv(), None, "nothing started");

    let dir = tempfile::tempdir().expect("tempdir");
    let c = client(&waiting_vani(dir.path(), "", Some("exit 1")));
    let (outcome, ..) = stopped(dir.path(), move |cancel| {
        for _ in 0..4 {
            let cancel = Arc::clone(&cancel);
            std::thread::spawn(move || {
                poll_until(Duration::from_secs(10), || cancel.is_set());
                cancel.set();
            });
        }
        c.run("k", Some(cancel))
    });
    assert_eq!(outcome, RetriageOutcome::Cancelled);
}

#[test]
fn a_call_that_outlives_its_bound_is_a_timeout_not_a_cancel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vani = waiting_vani(dir.path(), "", Some("exit 0"));
    let second = Duration::from_secs(1);
    let c = RetriageClient::new(client(&vani).runner, second, second);
    let started = Instant::now();
    assert_eq!(failure_of(c.run("k", None)).code, "timeout");
    assert_eq!(
        failure_of(c.estimate("k", None)).code,
        "timeout",
        "the estimate is bounded as well"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        (
            RetriageClient::RUN_TIMEOUT.as_secs(),
            RetriageClient::QUICK_TIMEOUT
        ),
        (90, JobsClient::TIMEOUT)
    );
}

// MARK: the words

fn reading(slots: &[(&str, &str)], current: bool, stale_reason: Option<&str>) -> ManualTriage {
    ManualTriage {
        slots: slots
            .iter()
            .map(|(slot, value)| (slot.to_string(), value.to_string()))
            .collect(),
        model: None,
        at: None,
        current,
        stale_reason: stale_reason.map(str::to_owned),
    }
}

fn dry(estimate: RetriageEstimate) -> RetriageDryRun {
    RetriageDryRun {
        model: Some("claude-sonnet-5-5".into()),
        estimate,
        ..Default::default()
    }
}

fn priced(typical: f64, max: f64) -> RetriageEstimate {
    RetriageEstimate {
        typical_usd: Some(typical),
        max_usd: Some(max),
        ..Default::default()
    }
}

#[test]
fn money_rounding() {
    for (v, want) in [
        (0.0053, "$0.005"),
        (0.0164, "$0.016"),
        (0.0072, "$0.007"),
        (18.75, "$18.75"),
        (20.0, "$20"),
        (0.00004, "<$0.001"),
        (0.99996, "$1"),
        (0.0, "$0"),
        (f64::NAN, "$0"),
    ] {
        assert_eq!(money(v), want, "{v}");
    }
}

#[test]
fn the_cost_text_the_owner_sees() {
    let c = confirmation(&serde_json::from_str(DRY).expect("a dry run"));
    let want =
        "About $0.005 typically, at most $0.016 · 1,800 input tokens · daily cap $20, $18.75 left";
    assert_eq!(c.cost_text, want);
    assert!(c.can_confirm && c.blocked_reason.is_none());
    assert_eq!(
        c.price_source.as_deref(),
        Some("Anthropic's published rates for claude-sonnet-5-5")
    );
    assert!(
        c.replaces_text.is_some(),
        "an existing reading is replaced, and the sheet says so"
    );
    for said in [
        "claude-sonnet-5-5",
        "target summary",
        "name",
        "contact",
        "work authorization",
    ] {
        assert!(c.sent_text.contains(said), "{said}");
    }
}

#[test]
fn a_spent_cap_an_unpriced_call_and_a_full_store_cannot_be_confirmed() {
    let spent = RetriageEstimate {
        daily_cap_usd: Some(20.0),
        spent_usd: Some(20.0),
        remaining_usd: Some(0.0),
        cap_reached: true,
        ..priced(0.0053, 0.0164)
    };
    let c = confirmation(&dry(spent));
    assert!(
        !c.can_confirm && c.cost_text.contains("the daily cap of $20 is spent"),
        "{}",
        c.cost_text
    );
    assert!(
        c.blocked_reason
            .is_some_and(|why| why.contains("already spent"))
    );

    let c = confirmation(&dry(RetriageEstimate::default()));
    assert!(!c.can_confirm && c.blocked_reason.is_some());
    assert!(
        c.cost_text.starts_with("Vani did not estimate the cost"),
        "{}",
        c.cost_text
    );
    let most = RetriageEstimate {
        max_usd: Some(0.02),
        ..Default::default()
    };
    assert!(
        confirmation(&dry(most))
            .cost_text
            .starts_with("At most $0.020")
    );

    let full: RetriageDryRun = serde_json::from_str(
        &DRY.replace(r#""dry_run":true,"#, r#""dry_run":true,"store_full":true,"#),
    )
    .expect("a dry run");
    let c = confirmation(&full);
    assert_eq!(
        (c.can_confirm, c.blocked_reason.as_deref()),
        (false, Some(STORE_FULL_REASON))
    );
}

#[test]
fn an_unread_spend_is_said_not_shown_as_zero() {
    let e = RetriageEstimate {
        input_tokens: Some(1),
        daily_cap_usd: Some(20.0),
        ..priced(0.0053, 0.0164)
    };
    let c = confirmation(&dry(e));
    let want = "About $0.005 typically, at most $0.016 · 1 input token · daily cap $20, today's spend could not be read";
    assert_eq!(c.cost_text, want);
    assert!(
        c.can_confirm,
        "an unread spend is not a spent cap: vani still holds the cap"
    );
    assert!(
        confirmation(&dry(priced(0.01, 0.02)))
            .cost_text
            .contains("today's spend could not be read")
    );
}

fn ranking(slots: [Option<&str>; 4]) -> RetriageRanking {
    let read = |value: Option<&str>| RetriageReading {
        value: value.map(str::to_owned),
        ..Default::default()
    };
    RetriageRanking {
        slots: RetriageSlot::ALL_CASES
            .into_iter()
            .zip(slots.map(read))
            .collect(),
        ..Default::default()
    }
}

#[test]
fn diff_rows_use_labels_and_say_no_reading() {
    let before = ranking([Some("adjacent"), Some("mid"), None, Some("none")]);
    let after = ranking([
        Some("strong_fit"),
        Some("mid"),
        Some("not_stated"),
        Some("remote"),
    ]);
    let rows = |before: Option<&RetriageRanking>| -> Vec<(&str, String, String, bool)> {
        diff_rows(before, &after)
            .into_iter()
            .map(|r| (r.title(), r.before, r.after, r.changed))
            .collect()
    };
    let row = |title, before: &str, after: &str, changed| {
        (title, before.to_owned(), after.to_owned(), changed)
    };
    assert_eq!(
        rows(Some(&before)),
        [
            row("Role fit", "Adjacent", "Strong fit", true),
            row("Seniority", "Mid-level", "Mid-level", false),
            row("Sponsorship", "no reading", "Not stated", true),
            row("Work mode", "no reading", "Remote", true), // "none" is no reading
        ]
    );
    assert!(
        rows(None)
            .iter()
            .all(|(_, before, _, changed)| before == "no reading" && *changed)
    );
    assert!(!rows(Some(&after)).iter().any(|(.., changed)| *changed));

    let values = value_rows(&reading(
        &[("role_fit", "strong_fit"), ("work_mode", "hybrid")],
        true,
        None,
    ));
    let values: Vec<String> = values.into_iter().map(|r| r.value).collect();
    assert_eq!(values, ["Strong fit", "no reading", "no reading", "Hybrid"]);
}

#[test]
fn the_header_and_relative_time() {
    let now = datetime!(2026-12-15 12:00 UTC);
    let ago = |seconds| relative(now - time::Duration::seconds(seconds), now);
    for (seconds, want) in [
        (2, "just now"),
        (-4, "just now"),
        (30, "30 seconds ago"),
        (120, "2 minutes ago"),
        (3_600, "1 hour ago"),
        (3 * 86_400, "3 days ago"),
        (15 * 86_400, "2 weeks ago"),
        (75 * 86_400, "2 months ago"),
        (800 * 86_400, "2 years ago"),
        (-3 * 86_400, "in 3 days"),
    ] {
        assert_eq!(ago(seconds), want, "{seconds}");
    }
    let at = Some(now - time::Duration::seconds(120));
    assert_eq!(header(at, None, now), "Manual triage · 2 minutes ago");
    assert_eq!(header(None, None, now), "Manual triage");
    assert_eq!(
        header(at, Some("gemini-4-hydrogen"), now),
        "gemini-4-hydrogen (manual) · 2 minutes ago"
    );
}

#[test]
fn score_lines_and_the_order_note() {
    for (before, after, want) in [
        (Some(71.2), Some(74.0), Some("Relevance 71 → 74")),
        (Some(74.2), Some(73.9), Some("Relevance 74 (unchanged)")),
        (None, Some(74.0), Some("Relevance 74")),
        (Some(71.0), None, None),
        (Some(71.0), Some(f64::NAN), None),
    ] {
        assert_eq!(score_line("Relevance", before, after).as_deref(), want);
    }
    let ranked = |relevance, priority| RetriageRanking {
        relevance: Some(relevance),
        priority: Some(priority),
        ..Default::default()
    };
    let (a, b) = (ranked(74.0, 60.2), ranked(71.2, 55.1));
    assert_eq!(order_note(Some(&b), &a), "The list has been re-sorted.");
    assert_eq!(
        order_note(Some(&a), &a),
        "The list has been refreshed; its order did not change."
    );
    assert_eq!(order_note(None, &a), "The list has been refreshed.");
}

#[test]
fn stale_wording_never_presents_an_old_reading_as_current() {
    let slots = [("role_fit", "adjacent")];
    let note = |reason, model: Option<&str>| {
        stale_note(&ManualTriage {
            model: model.map(str::to_owned),
            ..reading(&slots, false, reason)
        })
        .expect("a note")
    };
    let changed = |who: &str| {
        format!(
            "This reading is out of date: the posting text changed since {who} read it. Ranking ignores it."
        )
    };
    assert_eq!(
        note(Some("text_changed"), None),
        changed("the triage model")
    );
    assert_eq!(
        note(Some("text_changed"), Some("gemini-4-hydrogen")),
        changed("gemini-4-hydrogen")
    );
    assert!(note(Some("text_gone"), None).contains("text is gone"));
    assert_eq!(
        note(None, None),
        "This reading is out of date. Ranking ignores it."
    );
    assert_eq!(stale_note(&reading(&slots, true, None)), None);
}

#[test]
fn rule_seven_and_the_dropped_note() {
    let rule = "A manual reading only changes the order. It never drops a posting or brings a dropped one back.";
    assert_eq!(rule_notes(Some("scored")), [rule]);
    assert_eq!(rule_notes(None), [rule]);
    assert_eq!(
        rule_notes(Some("dropped")),
        [
            rule,
            "This posting is dropped, and this reading does not bring it back."
        ]
    );
}

#[test]
fn the_cost_summary() {
    let said = |cost: RetriageCost| cost_summary(Some(&cost));
    assert_eq!(
        said(paid_cost()).as_deref(),
        Some("Charged $0.007 · 1,790 input and 212 output tokens")
    );
    assert_eq!(
        said(cost(None, None, Some(0.0072))).as_deref(),
        Some("Charged $0.007")
    );
    assert_eq!(
        (said(RetriageCost::default()), cost_summary(None)),
        (None, None)
    );
}

#[test]
fn an_untriaged_posting_is_never_offered_busy_or_not() {
    let mut j = job("");
    assert_eq!(blocked_reason(&j, false), None);
    assert!(
        blocked_reason(&j, true).is_some_and(|why| why.contains("Another re-triage is running"))
    );
    j.set_untriaged(Some(true));
    for busy in [false, true] {
        assert_eq!(blocked_reason(&j, busy).as_deref(), Some(UNTRIAGED_REASON));
    }
}

fn said(code: &str, message: &str) -> RetriageErrorText {
    error_text(&RetriageFailure::new(code, message), None).expect("words")
}

#[test]
fn every_code_has_plain_words_except_cancelled() {
    for (code, words) in [
        (
            "no_key",
            "No API key is available. Add it in Settings, then try again.",
        ),
        (
            "cap_reached",
            "Today's daily language-model cap is spent (decide.daily_usd.llm in Vani's config). Try again tomorrow.",
        ),
        (
            "provider",
            "The triage model could not be reached, or did not answer in time. Nothing was saved.",
        ),
        (
            "refused",
            "The triage model declined to read this posting. Nothing was saved.",
        ),
        (
            "unsure",
            "The triage model could not tell on at least one of the four readings, so nothing was saved.",
        ),
        (
            "unreadable",
            "The triage model's reply could not be used. Nothing was saved.",
        ),
        (
            "busy",
            "Another re-triage is already running. Wait for it to finish, then try again.",
        ),
        (
            "text_gone",
            "The posting's text was cleared after the role closed, so there is nothing to send to the triage model.",
        ),
        (
            "untriaged",
            "No run has triaged this posting yet. Let a run read it first, then re-triage it.",
        ),
        (
            "unknown_key",
            "Vani no longer has this posting in its ledger. Refresh the list.",
        ),
        (
            "no_llm",
            "No language-model provider is configured. Set llm.provider in Vani's config, then try again.",
        ),
        ("store_full", STORE_FULL_REASON),
        (
            "timeout",
            "The triage model did not answer within 90 s. Nothing was saved.",
        ),
    ] {
        assert_eq!(said(code, "raw vani text").message, words, "{code}");
    }
    let named = error_text(
        &RetriageFailure::new("provider", "raw"),
        Some("gemini-4-hydrogen"),
    )
    .expect("words");
    assert_eq!(
        named.message,
        "gemini-4-hydrogen could not be reached, or did not answer in time. Nothing was saved."
    );
    for code in [
        "bad_request",
        "config",
        "account",
        "keychain",
        "settings",
        "too_large",
        "no_reply",
        "unreadable_reply",
        "store",
    ] {
        assert!(
            said(code, "raw vani text")
                .message
                .contains("raw vani text"),
            "{code}"
        );
    }
    let cancelled = RetriageFailure::new("cancelled", "cancelled");
    assert_eq!(
        error_text(&cancelled, None),
        None,
        "a cancel is not an error banner"
    );
}

#[test]
fn a_retry_is_offered_only_where_it_makes_sense() {
    for code in [
        "provider",
        "timeout",
        "unreadable",
        "busy",
        "store",
        "no_reply",
        "too_large",
        "unreadable_reply",
        "keychain",
    ] {
        assert!(said(code, "m").can_retry, "{code}");
    }
    for code in [
        "no_key",
        "no_llm",
        "cap_reached",
        "text_gone",
        "untriaged",
        "unknown_key",
        "refused",
        "unsure",
        "bad_request",
        "config",
        "mystery",
        "store_full",
    ] {
        assert!(!said(code, "m").can_retry, "{code}");
    }
    // A store failure after a paid call would be paid for again by a retry.
    let paid = RetriageFailure {
        cost: Some(paid_cost()),
        ..RetriageFailure::new("store", "m")
    };
    assert!(!error_text(&paid, None).expect("words").can_retry);
}

#[test]
fn an_unknown_code_shows_its_text_clipped() {
    let long = said("ungrounded", &format!("  {}  ", "é".repeat(1000))).message;
    assert_eq!(long, format!("{}…", "é".repeat(240)));
    assert_eq!(said("odd", "").message, "Re-triage failed (odd).");
    assert_eq!(said("odd", "new thing").message, "new thing");
}

#[test]
fn a_paid_but_unusable_failure_shows_what_was_charged() {
    let note = |code: &str, cost| {
        error_text(
            &RetriageFailure {
                cost,
                ..RetriageFailure::new(code, "m")
            },
            None,
        )
        .expect("words")
        .cost_note
    };
    let want = "The triage model was asked and charged $0.007 but the reply could not be used.";
    for code in ["refused", "unsure", "unreadable", "store"] {
        assert_eq!(
            note(code, Some(paid_cost())).as_deref(),
            Some(want),
            "{code}"
        );
    }
    assert_eq!(note("provider", None), None, "no cost reported, none shown");
    assert_eq!(note("refused", Some(cost(None, None, Some(0.0)))), None);
}
