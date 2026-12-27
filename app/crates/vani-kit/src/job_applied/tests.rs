//! JobAppliedTests, JobMatchMarkAttackBreaksTests, JobMatchMarkAttackTests and JobMatchUnknownMarkTests.
//!
//! Left out: testTheJobsCallsCrossAnXPCConnection and testSimilarCrossesAnXPCConnection, which cross an
//! NSXPCConnection; the transport is `agent`'s and the similar route is `similar`'s.

use std::time::Instant;

use serde_json::json;

use super::*;
use crate::agent::AgentClient;
use crate::bank_store::{BankStore, Source};
use crate::jobs::JobsClientOptions;
use crate::jobs::tests::{FakeVani, decode, event, missing_vani, real_vani, run_vani, state_with};
use crate::native_protocol::{self, NativeProtocolOptions};

const PAGE: &str = "https://boards.greenhouse.io/acme/jobs/1";
const FOUND_REPLY: &str = r#"{"url":"https://boards.greenhouse.io/acme/jobs/1","matches":1,"job":{"key":"gh:acme:1","company":"Acme","title":"Inference Engineer","status":"digested","matched_on":"url"},"ledger":"/state/ledger","records":12}"#;
const MARKED_REPLY: &str = r#"{"key":"gh:acme:1","company":"Acme","title":"Inference Engineer","status":"digested","mark":"applied","marked_at":"2026-10-19T09:00:00Z","first_seen":"2026-10-18T21:15:20Z"}"#;

/// Answers `jobs find` and `jobs mark` from fixed replies, and records its arguments.
fn fake_jobs(find: &str, mark: &str, status: i32) -> FakeVani {
    let fake = FakeVani::script(&format!(
        "printf '%s\\n' \"$@\" > \"$DIR/argv\"\ncat \"$DIR/$2\"\nexit {status}"
    ));
    std::fs::write(fake.dir.path().join("find"), find).unwrap();
    std::fs::write(fake.dir.path().join("mark"), mark).unwrap();
    fake
}

pub(crate) fn call(
    request: Value,
    store: &BankStore,
    source: Source,
    jobs: Option<Arc<dyn JobsBackend>>,
    agent: Option<Arc<dyn AgentClient>>,
) -> Value {
    let options = NativeProtocolOptions {
        jobs,
        agent,
        ..NativeProtocolOptions::default()
    };
    Value::Object(native_protocol::handle(
        &request, store, source, &options, None,
    ))
}

/// One request from Chrome on a store of its own, whose log must say nothing of the page or the jobs.
pub(crate) fn ask(request: Value, jobs: Option<Arc<dyn JobsBackend>>) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let store = BankStore::new(dir.path(), 512 * 1024, Duration::from_secs(5));
    let reply = call(request, &store, Source::Chrome, jobs, None);
    let log = std::fs::read_to_string(dir.path().join("activity.jsonl")).unwrap_or_default();
    for word in ["acme", "greenhouse", "Inference", "Staff"] {
        assert!(
            !log.contains(word),
            "the log holds only events and counts: {log}"
        );
    }
    reply
}

/// An agent client whose Jobs calls run the agent's own code, without its transport.
pub(crate) struct AgentWithJobs {
    pub(crate) ops: AgentJobsOps,
}

impl AgentClient for AgentWithJobs {
    fn start(&self, _kind: &str, _request: &[u8]) -> Map<String, Value> {
        Map::new()
    }

    fn result(&self, _job: &str) -> Map<String, Value> {
        Map::new()
    }
}

impl JobsBackend for AgentWithJobs {
    fn find(&self, url: &str) -> anyhow::Result<JobMatch> {
        let found = self.ops.find(url).map_err(|e| BankError::new(e, None))?;
        Ok(serde_json::from_slice(&found)?)
    }

    fn mark_applied(&self, key: &str) -> anyhow::Result<()> {
        Ok(self
            .ops
            .mark_applied(key)
            .map_err(|e| BankError::new(e, None))?)
    }

    fn ingest(&self, payload: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(self
            .ops
            .ingest(payload)
            .map_err(|e| BankError::new(e, None))?)
    }
}

/// Answers from a fixed match, and counts how often it was asked.
struct Fixed {
    find: Result<JobMatch, String>,
    asked: std::sync::Mutex<Vec<String>>,
}

impl Fixed {
    fn new(find: Result<&str, &str>) -> Arc<Fixed> {
        Arc::new(Fixed {
            find: find.map(decode).map_err(str::to_owned),
            asked: std::sync::Mutex::default(),
        })
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn answer<T>(&self, what: &str, reply: impl FnOnce(&JobMatch) -> T) -> anyhow::Result<T> {
        self.asked.lock().unwrap().push(what.to_owned());
        match &self.find {
            Ok(found) => Ok(reply(found)),
            Err(e) => bail!(BankError::new(e.clone(), None)),
        }
    }
}

impl JobsBackend for Fixed {
    fn find(&self, url: &str) -> anyhow::Result<JobMatch> {
        self.answer(url, JobMatch::clone)
    }

    fn mark_applied(&self, key: &str) -> anyhow::Result<()> {
        self.answer(key, |_| ())
    }

    fn ingest(&self, _payload: &[u8]) -> anyhow::Result<Vec<u8>> {
        bail!("unused")
    }
}

/// A one-match reply whose job has `extra` fields.
fn found_with(extra: &str) -> JobMatch {
    decode(&format!(
        r#"{{"url":"https://x.example/a","matches":1,"job":{{"key":"gh:acme:3","company":"Acme","title":"T","status":"digested","matched_on":"url"{extra}}}}}"#
    ))
}

fn bridged(found: &JobMatch) -> Value {
    Value::Object(found.as_json_object())
}

// MARK: what the extension is told

#[test]
fn a_find_answers_with_the_job_and_nothing_else() {
    let out = bridged(&decode(FOUND_REPLY));
    assert_eq!(out["found"], true);
    let job = &out["job"];
    assert_eq!(
        (&job["key"], &job["company"], &job["matchedOn"]),
        (&json!("gh:acme:1"), &json!("Acme"), &json!("url"))
    );
    assert!(job.get("mark").is_none(), "an unmarked job carries no mark");
    assert!(
        out.get("ledger").is_none(),
        "the state folder stays on this side"
    );
}

#[test]
fn a_find_passes_the_repeat_apply_note_through_and_omits_it_when_absent() {
    let note = json!({
        "count": 2, "window_days": 60, "latest_key": "ab:acme:2", "latest_title": "Staff Data Engineer",
        "latest_at": "2026-10-13T12:00:00Z", "text": "You applied to 2 other roles at Acme in the last 60 days.",
    });
    let out = bridged(&found_with(&format!(r#","repeat_apply":{note}"#)));
    assert_eq!(out["job"]["repeatApply"], note);
    assert_eq!(
        out["job"]["key"], "gh:acme:3",
        "the note rides beside the job, never in place of it"
    );
    // A vani that says nothing about it (an older build, or nothing to warn of) yields no key.
    assert!(bridged(&found_with(""))["job"].get("repeatApply").is_none());
}

#[test]
fn a_find_passes_the_apply_form_note_through_and_drops_anything_else() {
    let note = "Application form: 4 of 6 questions required; sponsorship: only a yes/no on being authorized without it.";
    let out = bridged(&found_with(&format!(r#","apply_form_note":"{note}""#)));
    assert_eq!(out["job"]["applyFormNote"], note);
    // Absent (an older vani, or a form with nothing flagged), empty or mistyped: no key, and the find still answers.
    for extra in [
        "",
        r#","apply_form_note":"""#,
        r#","apply_form_note":7"#,
        r#","apply_form_note":{"text":"x"}"#,
        r#","apply_form_note":null"#,
    ] {
        let quiet = bridged(&found_with(extra));
        assert!(quiet["job"].get("applyFormNote").is_none(), "{extra}");
        assert_eq!(quiet["job"]["key"], "gh:acme:3", "{extra}");
    }
}

#[test]
fn a_find_reports_the_mark_so_the_extension_can_skip_applied_jobs() {
    let out = bridged(&found_with(r#","closed":true,"mark":"applied""#));
    assert_eq!(out["job"]["mark"], "applied");
    assert_eq!(out["job"]["closed"], true);
}

#[test]
fn no_match_and_an_ambiguous_one_offer_no_job() {
    let none = bridged(&decode(
        r#"{"url":"https://x.example/a","matches":0,"ledger":"/s","records":3}"#,
    ));
    assert_eq!(
        (&none["found"], &none["matches"]),
        (&json!(false), &json!(0))
    );
    assert!(none.get("job").is_none());
    let two = bridged(&decode(
        r#"{"url":"https://x.example/a","matches":2,"ambiguous":true}"#,
    ));
    assert_eq!(
        (&two["found"], &two["ambiguous"]),
        (&json!(false), &json!(true))
    );
    assert!(two.get("job").is_none());
}

/// The extension bridge reads `jobs find`; a mark from a newer vani must not fail the whole find.
/// Unknown, absent and empty marks all read as no mark, and compare equal as values.
#[test]
fn an_unknown_mark_is_no_mark() {
    let none = found_with("");
    for odd in ["\"starred\"", "\"pinned\"", "\"\"", "7", "null", "{}"] {
        let mut found = found_with(&format!(r#","mark":{odd}"#));
        assert_eq!(found, none, "{odd}");
        assert!(bridged(&found)["job"].get("mark").is_none());
        let encoded = serde_json::to_value(&found).unwrap();
        assert!(!encoded["job"]["mark"].is_string(), "{encoded}");
        let job = found.job.as_mut().unwrap();
        assert_eq!((job.key.as_str(), job.mark()), ("gh:acme:3", None));
        job.set_mark(Some(JobMark::Applied));
        assert_eq!(job.mark(), Some(JobMark::Applied));
        job.set_mark(None);
        assert_eq!(found, none);
    }
    let known = found_with(r#","mark":"applied""#);
    assert_eq!(known.job.unwrap().mark(), Some(JobMark::Applied));
}

// MARK: what a page may send

/// URLs refused before vani starts.
fn bad_urls() -> Vec<Value> {
    let long = format!("https://x.example/{}", "a".repeat(MAX_URL_BYTES));
    let text = [
        "",
        "   ",
        "javascript:alert(1)",
        "data:text/html,x",
        "ftp://x.example/a",
        "file:///etc/passwd",
        "//x.example/a",
        "/a",
        "https://",
        "https://x.example/a b",
        "https://x.example/a\nb",
        "https://x.example/a\u{1b}[2J",
        "https://x.example/<b>",
        "https://x.example/a\\b",
        "https://x.example/a\u{202e}b",
        &long,
    ];
    let mut bad: Vec<Value> = text.map(Value::from).to_vec();
    bad.extend([json!(42), json!(true), json!([PAGE]), Value::Null]);
    bad
}

fn bad_keys() -> Vec<Value> {
    let long = format!("gh:{}", "a".repeat(MAX_KEY_BYTES));
    let text = [
        "",
        "-json",
        "--url",
        "nocolon",
        "gh:acme: 1",
        "gh:acme:1\n",
        "gh:acme:1\u{1b}[2J",
        &long,
    ];
    let mut bad: Vec<Value> = text.map(Value::from).to_vec();
    bad.extend([json!(7), json!(["gh:a:1"]), Value::Null]);
    bad
}

/// The page URL is one argument to vani: no shell reads it, so $(…), `…`, ; and & stay text.
const HOSTILE: &str = "https://x.example/$(touch${IFS}/tmp/x);`id`&&x|y;--url=-json";

#[test]
fn only_a_whole_web_url_and_a_whole_key_are_taken() {
    for url in bad_urls() {
        assert_eq!(checked_url(Some(&url)), None, "{url}");
    }
    assert_eq!(checked_url(None), None);
    // The longest accepted URL is accepted.
    let edge = format!("https://x.example/{}", "a".repeat(MAX_URL_BYTES - 18));
    for good in [PAGE, HOSTILE, &edge] {
        assert_eq!(checked_url(Some(&good.into())), Some(good));
    }
    assert_eq!(checked_url_str(&format!("{edge}a")), None);
    for key in bad_keys() {
        assert_eq!(checked_key(Some(&key)), None, "{key}");
    }
    assert_eq!(checked_key(None), None);
    assert_eq!(checked_key_str("gh:acme:1"), Some("gh:acme:1"));
}

#[test]
fn the_agent_checks_what_it_is_asked_even_when_the_caller_did() {
    let backend = Fixed::new(Ok(FOUND_REPLY));
    let ops = AgentJobsOps::new(backend.clone());
    for url in bad_urls().iter().filter_map(Value::as_str) {
        assert!(ops.find(url).is_err(), "{url}");
    }
    for key in bad_keys().iter().filter_map(Value::as_str) {
        assert!(ops.mark_applied(key).is_err(), "{key}");
    }
    assert!(backend.asked().is_empty());
    let found: JobMatch = serde_json::from_slice(&ops.find(PAGE).unwrap()).unwrap();
    assert_eq!(found, decode(FOUND_REPLY));
    ops.mark_applied("gh:acme:1").unwrap();
    assert_eq!(backend.asked(), [PAGE, "gh:acme:1"]);
    let refused = AgentJobsOps::new(Fixed::new(Err("jobs: no ledger")));
    assert!(refused.find(PAGE).unwrap_err().contains("no ledger"));
    let e = refused.mark_applied("gh:a:1").unwrap_err();
    assert!(e.contains("no ledger"), "{e}");
}

// MARK: the client over vani

#[test]
#[ignore = "needs vani_process"]
fn a_find_only_finds_and_a_mark_sets_applied() {
    let fake = fake_jobs(FOUND_REPLY, MARKED_REPLY, 0);
    let c = fake.client();
    for url in [PAGE, HOSTILE] {
        assert_eq!(c.find(url).unwrap(), decode(FOUND_REPLY));
        assert_eq!(
            fake.argv().unwrap(),
            ["jobs", "find", "--json", "--url", url]
        );
    }
    c.mark_applied("gh:acme:1").unwrap();
    assert_eq!(
        fake.argv().unwrap(),
        ["jobs", "mark", "--json", "gh:acme:1", "applied"]
    );
    let unmarked = r#"{"key":"gh:acme:1","company":"Acme","title":"T","status":"digested"}"#;
    let e = fake_jobs("", unmarked, 0)
        .client()
        .mark_applied("gh:acme:1")
        .unwrap_err();
    assert!(e.to_string().contains("did not record"), "{e}");
}

#[test]
#[ignore = "needs vani_process"]
fn vanis_failures_are_reported_and_timeouts_are_bounded() {
    let refused = fake_jobs(
        r#"{"error":"jobs: read the ledger: no such file"}"#,
        r#"{"error":"jobs: no posting \"gh:a:typo\" in the ledger"}"#,
        1,
    );
    let e = refused.client().find(PAGE).unwrap_err().to_string();
    assert!(e.contains("read the ledger"), "{e}");
    let e = refused.client().mark_applied("gh:a:typo").unwrap_err();
    assert!(e.to_string().contains("no posting"), "{e}");
    assert!(missing_vani().find(PAGE).is_err());
    let slow = FakeVani::script("sleep 5");
    let options = JobsClientOptions {
        timeout: Duration::from_secs(1),
        ..JobsClientOptions::default()
    };
    let started = Instant::now();
    assert!(JobsClient::new(&slow.binary, options).find(PAGE).is_err());
    assert!(started.elapsed() < Duration::from_secs(4));
}

// MARK: the ops

#[test]
#[ignore = "needs native_protocol"]
fn the_ops_answer_from_the_jobs_backend() {
    let backend = Fixed::new(Ok(FOUND_REPLY));
    let ask = |req: Value| ask(req, Some(backend.clone()));
    let found = ask(json!({"op": "jobFind", "url": PAGE}));
    assert_eq!(
        (&found["found"], &found["job"]["key"]),
        (&json!(true), &json!("gh:acme:1"))
    );
    // Any other mark, or none, in the request changes nothing: a browser can only say "applied".
    for (field, value) in [
        ("x", "y"),
        ("mark", "hidden"),
        ("mark", "clear"),
        ("status", "saved"),
    ] {
        let reply = ask(json!({"op": "jobMark", "key": "gh:acme:1", field: value}));
        assert_eq!(
            (&reply["ok"], &reply["mark"], &reply["key"]),
            (&json!(true), &json!("applied"), &json!("gh:acme:1"))
        );
    }
    assert_eq!(backend.asked().len(), 5);
    let mut bad: Vec<Value> = bad_urls()
        .into_iter()
        .map(|url| json!({"op": "jobFind", "url": url}))
        .collect();
    bad.extend(
        bad_keys()
            .into_iter()
            .map(|key| json!({"op": "jobMark", "key": key})),
    );
    bad.extend([json!({"op": "jobFind"}), json!({"op": "jobMark"})]);
    for req in bad {
        assert_eq!(ask(req.clone())["code"], "bad_request", "{req}");
    }
    assert_eq!(backend.asked().len(), 5, "vani was never started");
}

#[test]
#[ignore = "needs native_protocol"]
fn failures_are_coded_and_no_backend_is_unsupported() {
    for req in [
        json!({"op": "jobFind", "url": PAGE}),
        json!({"op": "jobMark", "key": "gh:a:1"}),
    ] {
        let reply = ask(req.clone(), Some(Fixed::new(Err("jobs: no posting"))));
        assert_eq!(reply["code"], "jobs");
        assert!(reply["error"].as_str().unwrap().contains("no posting"));
        assert!(reply.get("ok").is_none());
        assert_eq!(ask(req, None)["code"], "unsupported");
    }
}

/// Safari's ops go through the agent as its Jobs backend. An agent alone is not used when there is no
/// backend, and with both the backend is the one asked.
#[test]
#[ignore = "needs native_protocol"]
fn a_jobs_backend_wins_and_an_agent_alone_is_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let store = BankStore::new(dir.path(), 512 * 1024, Duration::from_secs(5));
    let (via_agent, direct) = (Fixed::new(Ok(FOUND_REPLY)), Fixed::new(Ok(FOUND_REPLY)));
    let agent = Arc::new(AgentWithJobs {
        ops: AgentJobsOps::new(via_agent.clone()),
    });
    let find = |jobs: Option<Arc<dyn JobsBackend>>| {
        let req = json!({"op": "jobFind", "url": PAGE});
        call(req, &store, Source::Safari, jobs, Some(agent.clone()))
    };
    assert_eq!(find(None)["code"], "unsupported");
    assert_eq!(find(Some(direct.clone()))["found"], true);
    assert!(via_agent.asked().is_empty());
    assert_eq!(find(Some(agent.clone()))["job"]["key"], "gh:acme:1");
    assert_eq!((via_agent.asked().len(), direct.asked().len()), (1, 1));
}

#[test]
#[ignore = "needs agent"]
fn an_unreachable_agent_fails_the_jobs_ops_quickly() {
    let client = XPCAgentClient::new("com.example.no-such-service");
    let started = Instant::now();
    assert!(client.find(PAGE).is_err());
    assert!(client.mark_applied("gh:a:1").is_err());
    let bound = 2 * XPCAgentClient::CALL_TIMEOUT + Duration::from_secs(1);
    assert!(started.elapsed() < bound);
}

#[test]
fn the_real_vanis_find_decodes() {
    let Some(vani) = real_vani() else { return };
    let extra = json!({"posting": {"url": PAGE}});
    let state = state_with(&[event(
        "gh:acme:1",
        "Engineer",
        "digested",
        "2026-10-18T12:00:00Z",
        extra,
    )]);
    let find = |url: &str| -> JobMatch {
        let args = strings(&["jobs", "find", "--json", "--url", url]);
        decode(&run_vani(&vani, state.path(), &args, None).unwrap())
    };
    let job = find(PAGE).job.unwrap();
    assert_eq!(
        (job.key.as_str(), job.matched_on.as_str()),
        ("gh:acme:1", "url")
    );
    assert!(job.row.is_some());
    let none = find("https://boards.greenhouse.io/acme/jobs/2");
    assert_eq!((none.matches, none.job), (0, None));
}
