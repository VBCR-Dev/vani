//! JobIngestTests (its saved-search tests are in `watchlist`).
//!
//! Left out: testIngestCrossesAnXPCConnection, which crosses an NSXPCConnection; the agent's transport
//! is `agent`'s, and the agent's own code on either side of it is tested here.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::json;

use super::*;
use crate::agent::{AgentClient, XPCAgentClient};
use crate::bank_store::{BankStore, Source};
use crate::contacts::{self, JarvisLocation};
use crate::draft_settings::DraftSettings;
use crate::job_applied;
use crate::job_applied::tests::{AgentWithJobs, ask};
use crate::job_applied::{AgentJobsOps, JobMatch, JobsBackend};
use crate::jobs::JobsClientOptions;
use crate::jobs::tests::{FakeVani, event, missing_vani, real_vani, run_vani, state_with};

const INGEST_REPLY: &str = r#"{"queued":2,"duplicates":1,"rejected":[{"index":3,"reason":"url is not http(s)"}],"search":{"status":"added","ats":"pg","token":"careers-acme","company":"Acme"},"analysis":"daemon"}"#;

/// Records what it was asked and answers `reply`.
pub(crate) struct RecordingBackend {
    pub(crate) payloads: Mutex<Vec<Value>>,
    reply: Result<Vec<u8>, String>,
}

impl RecordingBackend {
    pub(crate) fn new(reply: Result<&str, &str>) -> RecordingBackend {
        RecordingBackend {
            payloads: Mutex::default(),
            reply: reply.map(|r| r.as_bytes().to_vec()).map_err(str::to_owned),
        }
    }
}

impl JobsBackend for RecordingBackend {
    fn find(&self, _url: &str) -> anyhow::Result<JobMatch> {
        bail!("unused")
    }

    fn mark_applied(&self, _key: &str) -> anyhow::Result<()> {
        bail!("unused")
    }

    fn ingest(&self, payload: &[u8]) -> anyhow::Result<Vec<u8>> {
        let sent = serde_json::from_slice(payload)?;
        self.payloads.lock().unwrap().push(sent);
        self.reply
            .clone()
            .map_err(|e| BankError::new(e, None).into())
    }
}

fn request() -> Value {
    json!({
        "op": "jobsIngest",
        "page": {"url": "https://careers.acme.com/search?q=engineer", "title": "Jobs at Acme"},
        "save_search": true,
        "jobs": [
            {"title": "Inference Engineer", "company": "Acme", "location": "Remote", "url": "https://careers.acme.com/jobs/1",
             "snippet": "Build things.", "posted": "2026-10-18T09:00:00Z"},
            {"title": "Staff Engineer", "url": "https://careers.acme.com/jobs/2"},
        ],
    })
}

/// `request()` with `fields` put over it; a null field is taken out.
fn with(fields: Value) -> Value {
    let mut req = request();
    let object = req.as_object_mut().unwrap();
    for (name, value) in fields.as_object().unwrap() {
        if value.is_null() {
            object.remove(name);
        } else {
            object.insert(name.clone(), value.clone());
        }
    }
    req
}

fn checked_payload(req: &Value) -> Result<Vec<u8>, String> {
    payload(req.as_object().unwrap()).map_err(|e| e.to_string())
}

/// The payload vani would be sent, read back.
fn sent(req: &Value) -> Value {
    serde_json::from_slice(&checked_payload(req).unwrap()).unwrap()
}

fn field_names(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

// MARK: the request

#[test]
fn a_valid_request_is_passed_through_without_its_op() {
    let mut want = request();
    want.as_object_mut().unwrap().remove("op");
    assert_eq!(sent(&request()), want);
}

#[test]
fn only_the_contracts_fields_reach_vani() {
    let out = sent(&with(json!({
        "extra": "x",
        "page": {"url": "https://careers.acme.com/s", "cookie": "secret"},
        "jobs": [{"title": "T", "url": "https://jobs.acme.com/1", "salary": "9", "html": "<b>"}],
    })));
    assert_eq!(field_names(&out), ["jobs", "page", "save_search"]);
    assert_eq!(field_names(&out["page"]), ["url"]);
    assert_eq!(field_names(&out["jobs"][0]), ["title", "url"]);
}

#[test]
fn save_search_defaults_to_false_and_null_optionals_read_as_absent() {
    let out = sent(&with(json!({
        "save_search": null,
        "page": {"url": "http://careers.acme.com/s", "title": null},
        "jobs": [{"title": "T", "url": "https://boards.greenhouse.io/acme/jobs/1", "company": null, "snippet": null, "posted": null}],
    })));
    assert_eq!(out["save_search"], false);
    assert_eq!(field_names(&out["page"]), ["url"]);
    assert_eq!(field_names(&out["jobs"][0]), ["title", "url"]);
}

/// A job at every byte bound.
fn largest_job() -> Value {
    json!({
        "title": "t".repeat(300), "company": "c".repeat(200), "location": "l".repeat(200),
        "url": format!("https://x.example/{}", "a".repeat(job_applied::MAX_URL_BYTES - 18)),
        "snippet": "s".repeat(4000), "posted": "p".repeat(64),
    })
}

/// 200 jobs of the largest size would be over 1 MiB, so 100 of them, and 200 small ones.
#[test]
fn the_largest_accepted_request_is_accepted() {
    let page = json!({"url": "https://x.example/s", "title": "t".repeat(300)});
    let large = with(json!({"page": page, "jobs": vec![largest_job(); 100]}));
    assert_eq!(sent(&large)["jobs"].as_array().unwrap().len(), 100);
    let small = json!({"title": "a", "url": "https://careers.acme.com/1"});
    sent(&with(json!({"jobs": vec![small; 200]})));
}

#[test]
fn every_bound_is_refused() {
    let long_url = format!(
        "https://x.example/{}",
        "a".repeat(job_applied::MAX_URL_BYTES)
    );
    let job = |fields: Value| {
        let mut job = json!({"title": "T", "url": "https://careers.acme.com/1"});
        let object = job.as_object_mut().unwrap();
        for (name, value) in fields.as_object().unwrap() {
            object.insert(name.clone(), value.clone());
        }
        json!({"jobs": [job]})
    };
    let cases = [
        json!({"page": null}),
        json!({"page": "https://x.example/"}),
        json!({"page": {"title": "x"}}),
        json!({"page": {"url": "javascript:alert(1)"}}),
        json!({"page": {"url": "ftp://x.example/a"}}),
        json!({"page": {"url": long_url}}),
        json!({"page": {"url": "http://careers.acme.com/s"}, "save_search": true}),
        json!({"page": {"url": "https://careers.acme.com/s", "title": "t".repeat(301)}}),
        json!({"page": {"url": "https://careers.acme.com/s", "title": 5}}),
        json!({"save_search": "true"}),
        json!({"save_search": 1}),
        json!({"jobs": null}),
        json!({"jobs": {"title": "T"}}),
        json!({"jobs": []}),
        json!({"jobs": vec![json!({"title": "T", "url": "https://careers.acme.com/1"}); 201]}),
        json!({"jobs": ["x"]}),
        json!({"jobs": [{"url": "https://careers.acme.com/1"}]}),
        json!({"jobs": [{"title": "T"}]}),
        job(json!({"title": ""})),
        job(json!({"title": "t".repeat(301)})),
        job(json!({"title": "é".repeat(151)})), // bytes, not characters
        job(json!({"title": 7})),
        job(json!({"url": "javascript:alert(1)"})),
        job(json!({"url": "file:///etc/passwd"})),
        job(json!({"url": "/jobs/1"})),
        job(json!({"url": "https://careers.acme.com/a b"})),
        job(json!({"url": long_url})),
        job(json!({"url": ["https://careers.acme.com/1"]})),
        job(json!({"company": "c".repeat(201)})),
        job(json!({"location": "l".repeat(201)})),
        job(json!({"snippet": "s".repeat(4001)})),
        job(json!({"posted": "p".repeat(65)})),
        job(json!({"posted": 20_261_018})),
        json!({"page": {"url": "https://x.example/s"}, "jobs": vec![largest_job(); 200]}), // over 1 MiB
    ];
    for case in cases {
        let name: String = case.to_string().chars().take(120).collect();
        let e = checked_payload(&with(case)).expect_err(&name);
        assert!(!e.is_empty(), "{name}");
    }
}

#[test]
fn a_refusal_names_the_rule_not_the_text() {
    let secret = format!("SECRET-TITLE-{}", "x".repeat(400));
    let e = checked_payload(&with(
        json!({"jobs": [{"title": secret, "url": "https://careers.acme.com/1"}]}),
    ))
    .unwrap_err();
    assert!(!e.contains("SECRET"), "{e}");
}

#[test]
fn a_job_url_is_on_the_pages_site_or_a_recognized_ats() {
    let posting = |page: &str, job: &str| {
        checked_payload(&with(json!({
            "page": {"url": page, "title": "Jobs"}, "jobs": [{"title": "Engineer", "url": job}],
        })))
    };
    let careers = "https://careers.acme.com/search";
    for (page, job) in [
        (careers, "https://careers.acme.com/jobs/1"),
        ("https://acme.com/careers", "https://jobs.acme.com/roles/1"),
        (
            "https://careers.acme.co.uk/search",
            "https://jobs.acme.co.uk/roles/1",
        ),
        (careers, "https://boards.greenhouse.io/acme/jobs/1"),
        (careers, "https://jobs.lever.co/acme/1"),
        (careers, "https://jobs.ashbyhq.com/acme/1"),
        (
            careers,
            "https://acme.wd5.myworkdayjobs.com/en-US/Careers/job/1",
        ),
        (
            careers,
            "https://wd5.myworkdaysite.com/recruiting/acme/Careers/job/1",
        ),
        (careers, "https://jobs.smartrecruiters.com/Acme/1"),
        (
            careers,
            "https://acme.fa.oraclecloud.com/hcmUI/CandidateExperience/en/sites/CX/job/1",
        ),
        (careers, "https://careers-acme.icims.com/jobs/1/eng/job"),
        (careers, "https://acme.bamboohr.com/careers/1"),
        (careers, "https://ats.rippling.com/acme/jobs/1"),
        (careers, "https://jobs.sapsf.com/acme/job/1"),
    ] {
        assert!(posting(page, job).is_ok(), "{page} {job}");
    }
    for (page, job) in [
        (careers, "https://evil.example/jobs/1"),
        (
            "https://careers.acme.co.uk/search",
            "https://evil.co.uk/jobs/1",
        ),
        (careers, "https://notgreenhouse.io/acme/jobs/1"),
        (
            careers,
            "https://boards.greenhouse.io.evil.example/acme/jobs/1",
        ),
        (careers, "https://acme.com.evil.example/jobs/1"),
        ("https://10.0.0.1/jobs", "https://9.0.0.1/jobs/1"),
    ] {
        let e = posting(page, job).unwrap_err();
        assert!(e.contains("host is not allowed"), "{job}: {e}");
        assert!(
            !e.contains("evil") && !e.contains("notgreenhouse"),
            "it must not quote the host: {e}"
        );
    }
}

// MARK: the op

#[test]
#[ignore = "needs native_protocol"]
fn the_op_sends_the_payload_and_returns_vanis_reply_unchanged() {
    let backend = Arc::new(RecordingBackend::new(Ok(INGEST_REPLY)));
    let reply = ask(request(), Some(backend.clone()));
    let want: Value = serde_json::from_str(INGEST_REPLY).unwrap();
    for (name, value) in want.as_object().unwrap() {
        assert_eq!(&reply[name], value);
    }
    let refused = ask(with(json!({"jobs": []})), Some(backend.clone()));
    assert_eq!(refused["code"], "bad_request");
    assert!(refused["error"].is_string());
    assert_eq!(
        *backend.payloads.lock().unwrap(),
        [sent(&request())],
        "a refused request never reaches vani"
    );
}

#[test]
#[ignore = "needs native_protocol"]
fn without_a_jobs_backend_the_op_is_unsupported_and_a_failure_is_coded_jobs() {
    // Even an invalid request answers unsupported first: nothing here can run it.
    for req in [request(), json!({"op": "jobsIngest"})] {
        assert_eq!(ask(req, None)["code"], "unsupported");
    }
    for reply in [
        Err("jobs ingest: the inbox is not writable"),
        Ok("[1,2]"),
        Ok("queued"),
    ] {
        let out = ask(request(), Some(Arc::new(RecordingBackend::new(reply))));
        assert_eq!(out["code"], "jobs");
        assert!(out.get("queued").is_none());
        if let Err(why) = reply {
            assert!(out["error"].as_str().unwrap().contains(why), "{out}");
        }
    }
}

// MARK: the CLI

fn valid_payload() -> Vec<u8> {
    checked_payload(&request()).unwrap()
}

#[test]
#[ignore = "needs vani_process"]
fn the_client_sends_the_request_on_stdin_and_returns_vanis_reply_unchanged() {
    let fake = FakeVani::replying(INGEST_REPLY, 0);
    let out = fake.client().ingest(&valid_payload()).unwrap();
    assert_eq!(String::from_utf8(out).unwrap().trim(), INGEST_REPLY);
    assert_eq!(fake.argv().unwrap(), ["jobs", "ingest", "--json"]);
    let stdin = std::fs::read(fake.dir.path().join("stdin")).unwrap();
    assert_eq!(
        stdin,
        valid_payload(),
        "the request JSON, not argv, carries the jobs"
    );
}

#[test]
#[ignore = "needs vani_process"]
fn the_client_refuses_what_is_not_a_json_object_and_reports_failures() {
    let huge = format!(
        "{{{}}}",
        " ".repeat(JobsClient::MAX_INGEST_REPLY_BYTES + 1000)
    );
    for (reply, status, says) in [
        ("queued 2", 0, ""),
        ("[1]", 0, ""),
        ("", 0, ""),
        ("", 2, ""),
        (
            r#"{"error":"jobs ingest: no job is valid"}"#,
            1,
            "no job is valid",
        ),
        (&huge, 0, "larger than"),
    ] {
        let fake = FakeVani::replying(reply, status);
        let e = fake.client().ingest(&valid_payload()).unwrap_err();
        assert!(e.to_string().contains(says), "{e}");
    }
    assert!(missing_vani().ingest(&valid_payload()).is_err());
    let slow = FakeVani::script("sleep 5");
    let started = Instant::now();
    let cut = slow
        .client()
        .ingest_within(&valid_payload(), Duration::from_secs(1));
    assert!(cut.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "a hung vani is cut off"
    );
}

/// A vani that records the Jarvis variables it was given, and a Jarvis it can be pointed at.
fn with_jarvis() -> (FakeVani, JarvisLocation, String) {
    let fake = FakeVani::script(&format!(
        "printf 'BIN=%s\\nROOT=%s\\nBANK=%s\\n' \"$VANI_JARVIS_BINARY\" \"$VANI_JARVIS_ROOT\" \"$VANI_JARVIS_BANK\" > \"$DIR/env\"\necho '{INGEST_REPLY}'"
    ));
    let at = |name: &str| fake.dir.path().join(name).to_str().unwrap().to_owned();
    let jarvis = JarvisLocation {
        binary: at("jarvis"),
        root: at("jarvis-root"),
        bank: at("jarvis-bank.json"),
    };
    crate::jobs::tests::write_script(Path::new(&jarvis.binary), "#!/bin/sh\nexit 0\n");
    std::fs::create_dir(&jarvis.root).unwrap();
    std::fs::write(&jarvis.bank, "{}").unwrap();
    let want = format!(
        "BIN={}\nROOT={}\nBANK={}\n",
        jarvis.binary, jarvis.root, jarvis.bank
    );
    (fake, jarvis, want)
}

#[test]
#[ignore = "needs vani_process"]
fn a_configured_jarvis_reaches_vanis_environment() {
    let (fake, jarvis, want) = with_jarvis();
    let options = JobsClientOptions {
        jarvis: JarvisLocationState::Configured(jarvis),
        ..JobsClientOptions::default()
    };
    JobsClient::new(&fake.binary, options)
        .ingest(&valid_payload())
        .unwrap();
    let recorded = std::fs::read_to_string(fake.dir.path().join("env")).unwrap();
    assert_eq!(recorded, want);
}

#[test]
fn a_broken_jarvis_is_refused_without_starting_vani() {
    let fake = FakeVani::replying(INGEST_REPLY, 0);
    let options = JobsClientOptions {
        jarvis: JarvisLocationState::Broken("jarvis.json is not a valid JSON object".to_owned()),
        ..JobsClientOptions::default()
    };
    let client = JobsClient::new(&fake.binary, options);
    let e = client.ingest(&valid_payload()).unwrap_err();
    assert!(e.to_string().contains("Jarvis"), "{e}");
    let code = e.downcast_ref::<BankError>().unwrap().code.as_deref();
    assert_eq!(code, Some("unavailable"));
    assert_eq!(
        fake.argv(),
        None,
        "vani must not start when Jarvis is broken"
    );
}

#[test]
#[ignore = "needs native_protocol"]
fn the_op_keeps_the_unavailable_code() {
    let options = JobsClientOptions {
        jarvis: JarvisLocationState::Broken("not readable".to_owned()),
        ..JobsClientOptions::default()
    };
    let client = JobsClient::new("/nonexistent/vani", options);
    let reply = ask(request(), Some(Arc::new(client)));
    assert_eq!(reply["code"], "unavailable");
}

/// `DraftSettings::jobs_backend` loads jarvis.json, and refuses when `contacts-copied` exists without it.
#[test]
#[ignore = "needs draft_settings vani_process"]
fn the_saved_jarvis_reaches_ingest() {
    let (fake, jarvis, want) = with_jarvis();
    let settings = tempfile::tempdir().unwrap();
    let ingest = || {
        let timeout = Duration::from_secs(5);
        DraftSettings::jobs_backend(settings.path(), &fake.binary, timeout, false, false)
            .ingest(&valid_payload())
    };
    let saved = json!({"binary": jarvis.binary, "root": jarvis.root, "bank": jarvis.bank});
    let file = settings.path().join(JarvisLocation::FILE_NAME);
    std::fs::write(&file, saved.to_string()).unwrap();
    ingest().unwrap();
    let env = fake.dir.path().join("env");
    assert_eq!(std::fs::read_to_string(&env).unwrap(), want);

    std::fs::remove_file(&env).unwrap();
    std::fs::remove_file(&file).unwrap();
    contacts::write(settings.path());
    let e = ingest().unwrap_err();
    let code = e.downcast_ref::<BankError>().unwrap().code.as_deref();
    assert_eq!(code, Some("unavailable"));
    assert!(!env.exists());
}

// MARK: Safari: through the agent

#[test]
fn the_agent_checks_the_request_again_before_running_vani() {
    let backend = Arc::new(RecordingBackend::new(Ok(INGEST_REPLY)));
    let ops = AgentJobsOps::new(backend.clone());
    let too_big = vec![0; MAX_PAYLOAD_BYTES + 1];
    for bad in [
        &b""[..],
        b"not json",
        b"[]",
        br#"{"op":"jobsIngest"}"#,
        br#"{"page":{"url":"javascript:x"},"jobs":[{"title":"T","url":"https://x.example/1"}]}"#,
        &too_big,
    ] {
        assert!(ops.ingest(bad).is_err());
    }
    assert!(backend.payloads.lock().unwrap().is_empty());
    assert_eq!(
        ops.ingest(&valid_payload()).unwrap(),
        INGEST_REPLY.as_bytes()
    );
}

#[test]
#[ignore = "needs native_protocol"]
fn safari_reaches_ingest_through_the_agent() {
    for (reply, field, want) in [
        (Ok(INGEST_REPLY), "analysis", "daemon"),
        (Err("jobs: boom"), "code", "jobs"),
    ] {
        let ops = AgentJobsOps::new(Arc::new(RecordingBackend::new(reply)));
        let agent = Arc::new(AgentWithJobs { ops });
        let client: Arc<dyn AgentClient> = agent.clone();
        let store = tempfile::tempdir().unwrap();
        let bank = BankStore::new(store.path(), 512 * 1024, Duration::from_secs(5));
        let out = crate::job_applied::tests::call(
            request(),
            &bank,
            Source::Safari,
            Some(agent),
            Some(client),
        );
        assert_eq!(out[field], want);
    }
}

#[test]
#[ignore = "needs agent"]
fn an_unreachable_agent_fails_ingest_with_an_error() {
    let client = XPCAgentClient::new("com.example.no-such-service");
    let started = Instant::now();
    assert!(client.ingest(&valid_payload()).is_err());
    assert!(
        started.elapsed() < XPCAgentClient::INGEST_CALL_TIMEOUT,
        "an unreachable agent is not waited out"
    );
}

#[test]
fn the_real_vani_takes_the_payload() {
    let Some(vani) = real_vani() else { return };
    let line = event(
        "gh:a:1",
        "Engineer",
        "digested",
        "2026-10-18T12:00:00Z",
        json!({}),
    );
    let state = state_with(&[line]);
    let config = state.path().join("no-config.json");
    std::fs::write(config, r#"{"version":1,"watchlist":[],"allowed_hosts":[],"schedule":{"daily_at":"08:00","timezone":"UTC"}}"#).unwrap();
    let args = crate::jobs::strings(&["jobs", "ingest", "--json"]);
    let mut req = request();
    req["save_search"] = false.into();
    let body = checked_payload(&req).unwrap();
    let reply = run_vani(&vani, state.path(), &args, Some(&body)).unwrap();
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["queued"], 2, "{reply}");
}
