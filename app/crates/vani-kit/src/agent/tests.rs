//! Ports `AgentTests.swift`, `AgentIdentityTests.swift` and the `BundleMember` and `AgentCopy` tests of
//! `ScheduleAgentTests.swift`. The transport is tested on the one this system has: the Unix socket here, XPC in
//! `xpc/tests.rs` on a Mac. Left out: `testAnAgentFromBeforeIdentityFailsTheCall`'s Swift double, whose case (an agent
//! that does not know a call) is `a_call_the_agent_does_not_know_fails_and_is_not_waited_out`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::mpsc;

use serde_json::json;

use super::*;
use crate::bank_store::{BankStore, Source};
use crate::contacts::{self, ContactsRunning, JarvisLocation};
use crate::drafting::{DraftRunnerKeySource, DraftRunnerOptions, KeyLookup};
use crate::job_applied::JobsBackend;
use crate::native_protocol::{self, NativeProtocolOptions};
use crate::vani_process;

thread_local! {
    /// Stands in for `$XDG_RUNTIME_DIR` on the thread that asks.
    pub(crate) static RUNTIME_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Writes an executable script. A child does the writing, so no other test's fork can hold the file open for writing
/// when it is run ("text file busy").
pub(crate) fn script(path: &Path, body: &str) {
    use std::io::Write;
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("sh");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(body.as_bytes())
        .expect("write the script");
    assert!(child.wait().expect("wait").success());
}

/// A stand-in for `vani` in `dir`.
pub(crate) fn fake_vani(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("vani");
    script(&path, body);
    path
}

pub(crate) fn poll_until(limit: Duration, condition: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    condition()
}

const SHORT: Duration = Duration::from_secs(5);

fn table(runner: impl Fn(JobKind, &[u8]) -> Vec<u8> + Send + Sync + 'static) -> AgentJobs {
    AgentJobs::new(
        AgentJobs::TTL,
        Arc::new(OffsetDateTime::now_utc),
        Arc::new(runner),
    )
}

fn wait_done(jobs: &AgentJobs, id: &str) -> AgentJobsResult {
    let end = Instant::now() + SHORT;
    loop {
        match jobs.result(id) {
            AgentJobsResult::Pending if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5))
            }
            AgentJobsResult::Pending => panic!("job never finished"),
            done => return done,
        }
    }
}

fn failure(jobs: &AgentJobs, kind: &str, request: &[u8]) -> String {
    jobs.start(kind, request).expect_err("refused")
}

// MARK: the job table

#[test]
fn refuses_bad_jobs_before_running() {
    let ran = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&ran);
    let jobs = table(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        b"{}".to_vec()
    });
    assert_eq!(failure(&jobs, "rm", b"{}"), "unknown job kind rm");
    assert_eq!(
        failure(&jobs, &"é".repeat(50), b"{}"),
        format!("unknown job kind {}", "é".repeat(40))
    );
    assert_eq!(
        failure(&jobs, "draft", b""),
        "draft request must be 1..65536 bytes"
    );
    let huge = vec![b' '; JobKind::Draft.max_request_bytes() + 1];
    assert_eq!(
        failure(&jobs, "draft", &huge),
        "draft request must be 1..65536 bytes"
    );
    for bad in [&b"[1]"[..], b"{nope", b"\xff\xfe", b"{} {}"] {
        assert_eq!(
            failure(&jobs, "draft", bad),
            "draft request is not a JSON object"
        );
    }
    let deep = [&b"{\"a\":"[..], &b"[".repeat(60_000)].concat();
    assert_eq!(
        failure(&jobs, "draft", &deep),
        "draft request is not a JSON object"
    );
    assert!(
        matches!(jobs.result("no-such-job"), AgentJobsResult::Error(why) if why.starts_with("no such job"))
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    assert!(!jobs.has_work());
}

#[test]
fn job_runs_once_and_its_result_is_handed_out_once() {
    let jobs = table(|kind, request| {
        json!({"kind": kind.raw_value(), "n": request.len()})
            .to_string()
            .into_bytes()
    });
    let id = jobs.start("suggest", br#"{"fields":[]}"#).expect("started");
    let AgentJobsResult::Data(data) = wait_done(&jobs, &id) else {
        panic!("no result")
    };
    assert_eq!(
        serde_json::from_slice::<Value>(&data).expect("json"),
        json!({"kind": "suggest", "n": 13})
    );
    assert!(
        matches!(jobs.result(&id), AgentJobsResult::Error(_)),
        "a fetched result is gone"
    );
    assert!(!jobs.has_work());
}

#[test]
fn one_job_at_a_time() {
    let (open, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let jobs = table(move |_, _| {
        let _ = gate.lock().expect("gate").recv_timeout(SHORT);
        b"{}".to_vec()
    });
    let first = jobs.start("draft", b"{}").expect("started");
    assert_eq!(failure(&jobs, "draft", b"{}"), "busy");
    assert_eq!(jobs.result(&first), AgentJobsResult::Pending);
    assert!(jobs.has_work());
    assert!(!jobs.is_finished(&first));
    open.send(()).expect("open");
    wait_done(&jobs, &first);
    assert!(
        jobs.start("draft", b"{}").is_ok(),
        "free again once finished"
    );
    open.send(()).expect("open");
}

#[test]
fn a_runner_that_panics_does_not_leave_the_agent_busy() {
    let runs = AtomicUsize::new(0);
    let jobs = table(move |_, _| {
        assert!(
            runs.fetch_add(1, Ordering::SeqCst) > 0,
            "the first run fails"
        );
        b"{}".to_vec()
    });
    let lost = jobs.start("draft", b"{}").expect("started");
    assert!(matches!(wait_done(&jobs, &lost), AgentJobsResult::Error(_)));
    let next = jobs.start("draft", b"{}").expect("not busy");
    assert_eq!(
        wait_done(&jobs, &next),
        AgentJobsResult::Data(b"{}".to_vec())
    );
}

#[test]
fn unfetched_results_expire_and_are_bounded() {
    let seconds = Arc::new(AtomicI64::new(1_000_000));
    let clock = Arc::clone(&seconds);
    let now =
        move || OffsetDateTime::from_unix_timestamp(clock.load(Ordering::SeqCst)).expect("time");
    let jobs = AgentJobs::new(
        Duration::from_secs(60),
        Arc::new(now),
        Arc::new(|_, _| b"{}".to_vec()),
    );
    let mut ids = Vec::new();
    for _ in 0..AgentJobs::MAX_JOBS {
        let id = jobs.start("draft", b"{}").expect("started");
        assert!(poll_until(SHORT, || jobs.is_finished(&id)));
        ids.push(id);
    }
    assert_eq!(failure(&jobs, "draft", b"{}"), "too many unfetched results");
    seconds.fetch_add(59, Ordering::SeqCst);
    assert!(jobs.has_work(), "kept within the ttl");
    seconds.fetch_add(1, Ordering::SeqCst);
    let gone = "no such job (it finished more than 60 s ago, or the agent restarted)";
    assert_eq!(
        jobs.result(&ids[0]),
        AgentJobsResult::Error(gone.to_owned())
    );
    assert!(!jobs.has_work());
}

#[test]
fn a_job_id_is_a_random_version_4_uuid() {
    let ids: Vec<String> = (0..200).map(|_| job_id()).collect();
    let shape =
        regex::Regex::new("^[0-9A-F]{8}-[0-9A-F]{4}-4[0-9A-F]{3}-[89AB][0-9A-F]{3}-[0-9A-F]{12}$")
            .expect("regex");
    assert!(ids.iter().all(|id| shape.is_match(id)), "{ids:?}");
    assert_eq!(
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        ids.len()
    );
}

#[test]
fn autofill_kind_bounds() {
    let kind = JobKind::from_raw_value("autofill").expect("a kind");
    assert_eq!(kind, JobKind::Autofill);
    // vani bounds the CLI at 150 s by default and the run 30 s past it: the job outlives both.
    assert!(kind.timeout() >= Duration::from_secs(180));
    assert_eq!(kind.max_request_bytes(), 768 * 1024);
    assert!(
        kind.max_request_bytes() < crate::native_messaging::MAX_REPLY_BYTES,
        "a request the browser can send in one message"
    );
    assert!(!kind.builds_resume());
    assert!(
        kind.uses_model(),
        "the manvi provider needs the account launcher"
    );
    // A CLI provider runs on its own login: no key, no launcher. Manvi or an unreadable request: the usual keys.
    // An omitted or empty "provider" is the default's.
    for (request, default, want) in [
        (r#"{"v":1,"provider":"claude-code"}"#, "claude-code", false),
        (r#"{"v":1,"provider":"antigravity"}"#, "claude-code", false),
        (r#"{"v":1,"provider":"manvi"}"#, "claude-code", true),
        (r#"{"v":1}"#, "claude-code", false),
        (r#"{"v":1,"provider":""}"#, "claude-code", false),
        (r#"{"v":1,"provider":7}"#, "claude-code", false),
        (r#"{"v":1}"#, "antigravity", false),
        (r#"{"v":1,"provider":""}"#, "antigravity", false),
        (r#"{"v":1}"#, "manvi", true),
        (r#"{"v":1,"provider":""}"#, "manvi", true),
        (r#"{"v":1,"provider":"claude-code"}"#, "manvi", false),
        (r#"{"v":1,"provider":"antigravity"}"#, "manvi", false),
        ("not json", "claude-code", true),
        ("", "claude-code", true),
        ("[]", "claude-code", true),
    ] {
        assert_eq!(
            kind.uses_model_for(request.as_bytes(), default),
            want,
            "{request} with {default}"
        );
    }
    let cli = br#"{"provider":"claude-code"}"#;
    assert!(
        JobKind::Draft.uses_model_for(cli, "claude-code"),
        "only autofill reads the provider"
    );
    let jobs = table(|_, _| b"{}".to_vec());
    assert!(jobs.start("autofill", br#"{"v":1}"#).is_ok());
    assert!(
        jobs.start("autofill", &vec![b' '; kind.max_request_bytes() + 1])
            .is_err()
    );
}

// MARK: the client's budgets

/// Records the waits of `body`'s calls, none of which is answered.
fn waits(body: impl FnOnce(&XPCAgentClient)) -> Vec<Duration> {
    thread_local!(static SEEN: RefCell<Vec<Duration>> = const { RefCell::new(Vec::new()) });
    REPLY_WAIT_HOOK.set(Some(Box::new(|timeout| {
        SEEN.with_borrow_mut(|seen| seen.push(timeout));
        false
    })));
    body(&XPCAgentClient::new("budget-probe"));
    REPLY_WAIT_HOOK.set(None);
    SEEN.take()
}

/// start and result wait out a cold launchd hop. identity and reachable stay on the short budget.
/// The hook records the wait these methods actually pass; nothing sleeps for 10 s.
#[test]
fn job_hop_waits_at_least_ten_seconds_and_identity_stays_at_five() {
    use XPCAgentClientHopBudget::{Ingest, Job, Short};
    assert_eq!(
        XPCAgentClient::CALL_TIMEOUT,
        Duration::from_secs(5),
        "identity and reachable keep the 5 s hop"
    );
    assert!(
        XPCAgentClient::JOB_CALL_TIMEOUT >= Duration::from_secs(10),
        "start and result use the job budget"
    );
    assert_eq!(
        XPCAgentClient::INGEST_CALL_TIMEOUT,
        JobsClient::INGEST_TIMEOUT + Duration::from_secs(5)
    );
    assert_eq!(
        XPCAgentClient::timeout(Job),
        XPCAgentClient::JOB_CALL_TIMEOUT
    );
    assert_eq!(XPCAgentClient::timeout(Short), XPCAgentClient::CALL_TIMEOUT);
    assert_eq!(
        XPCAgentClient::timeout(Ingest),
        XPCAgentClient::INGEST_CALL_TIMEOUT
    );

    let started = Instant::now();
    let seen = waits(|client| {
        assert_eq!(
            client.start("suggest", b"{}"),
            XPCAgentClient::unreachable()
        );
        assert_eq!(client.result("j")["code"], "agent");
        assert_eq!(client.identity(), None);
        assert!(!client.reachable());
    });
    let (job, short) = (
        XPCAgentClient::JOB_CALL_TIMEOUT,
        XPCAgentClient::CALL_TIMEOUT,
    );
    assert_eq!(seen, [job, job, short, short]);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the hook must not wait out either budget"
    );
}

/// ingest stays on its own budget. find and mark stay on the short hop.
#[test]
fn ingest_keeps_its_budget() {
    let seen = waits(|client| {
        assert!(client.ingest(b"").is_err());
        assert!(client.find("https://example.test/jobs/1").is_err());
        assert!(client.mark_applied("k").is_err());
    });
    let short = XPCAgentClient::CALL_TIMEOUT;
    assert_eq!(seen, [XPCAgentClient::INGEST_CALL_TIMEOUT, short, short]);
    assert_ne!(
        XPCAgentClient::INGEST_CALL_TIMEOUT,
        XPCAgentClient::JOB_CALL_TIMEOUT
    );
}

#[test]
fn contacts_wait_covers_the_draft_runner_budgets() {
    let request = |value: Value| value.as_object().expect("object").clone();
    let get = request(json!({"op": "get", "key": "email"}));
    let choose = request(json!({"op": "choose", "label": "Hobby", "kind": "text"}));
    let seen = waits(|client| {
        for request in [&get, &choose] {
            let reply = client.run(request);
            assert_eq!(
                (&reply["status"], &reply["code"]),
                (&json!("not_run"), &json!("agent"))
            );
            assert_eq!(reply["failure_scope"], "host");
        }
    });
    assert_eq!(
        seen,
        [contacts::SHORT_XPC_SECONDS, contacts::CHOOSE_XPC_SECONDS]
    );
    const { assert!(contacts::SHORT_XPC_SECONDS.as_secs() > contacts::SHORT_TIMEOUT.as_secs()) };
    const { assert!(contacts::CHOOSE_XPC_SECONDS.as_secs() > contacts::CHOOSE_TIMEOUT.as_secs()) };
}

// MARK: ReplyBox

#[test]
fn the_first_reply_wins_and_a_closed_box_ends_the_wait() {
    let reply = ReplyBox::new();
    reply.set(1);
    reply.set(2);
    reply.close();
    assert_eq!(
        reply.wait(Duration::ZERO),
        Some(1),
        "a value set before the connection failed is still the answer"
    );

    let closed: ReplyBox<i32> = ReplyBox::new();
    let started = Instant::now();
    let later = closed.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        later.close();
        later.set(3);
    });
    assert_eq!(closed.wait(SHORT), None);
    assert!(started.elapsed() < SHORT);
    assert_eq!(ReplyBox::<i32>::new().wait(Duration::from_millis(20)), None);
}

#[test]
fn replies_are_worded_for_the_browser() {
    let text = |s: &str| Some(s.to_owned());
    assert_eq!(
        Value::from(start_reply(text("ID"), None)),
        json!({"job": "ID"})
    );
    assert_eq!(
        Value::from(start_reply(None, text("busy"))),
        json!({"error": "busy", "code": "busy"})
    );
    let refused = json!({"error": "the agent refused the job", "code": "bad_request"});
    assert_eq!(Value::from(start_reply(None, None)), refused);

    let done = json!({"done": true, "reply": {"fields": []}});
    assert_eq!(
        Value::from(result_reply(
            Some(br#"{"fields":[]}"#.to_vec()),
            false,
            None
        )),
        done
    );
    assert_eq!(
        Value::from(result_reply(None, true, None)),
        json!({"pending": true})
    );
    let nothing = json!({"error": "the agent sent no result", "code": "agent"});
    for bad in [
        None,
        Some(b"[]".to_vec()),
        Some(b"nope".to_vec()),
        Some(Vec::new()),
    ] {
        assert_eq!(Value::from(result_reply(bad, false, None)), nothing);
    }
    assert_eq!(result_reply(None, false, text("gone"))["error"], "gone");
}

// MARK: the transport

/// Answers every call from a job table and echoes the rest, as the agent's service does.
pub(super) struct Echo(pub(super) AgentJobs);

impl Echo {
    pub(super) fn new() -> Arc<Echo> {
        Arc::new(Echo(table(|kind, request| {
            let request: Value = serde_json::from_slice(request).unwrap_or_default();
            json!({"kind": kind.raw_value(), "request": request})
                .to_string()
                .into_bytes()
        })))
    }
}

impl AgentXPC for Echo {
    fn start(
        &self,
        kind: &str,
        request: &[u8],
        reply: Box<dyn FnOnce(Option<String>, Option<String>) + Send>,
    ) {
        match self.0.start(kind, request) {
            Ok(id) => reply(Some(id), None),
            Err(error) => reply(None, Some(error)),
        }
    }

    fn result(
        &self,
        job: &str,
        reply: Box<dyn FnOnce(Option<Vec<u8>>, bool, Option<String>) + Send>,
    ) {
        match self.0.result(job) {
            AgentJobsResult::Data(data) => reply(Some(data), false, None),
            AgentJobsResult::Pending => reply(None, true, None),
            AgentJobsResult::Error(error) => reply(None, false, Some(error)),
        }
    }

    fn find(&self, url: &str, reply: AgentDataReply) {
        let url = url.to_owned();
        // From another thread, after the call returned.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            reply(Some(json!({"url": url}).to_string().into_bytes()), None);
        });
    }

    fn mark_applied(&self, key: &str, reply: Box<dyn FnOnce(Option<String>) + Send>) {
        reply((key != "good").then(|| format!("no job {key}")));
    }

    fn ingest(&self, payload: &[u8], reply: AgentDataReply) {
        reply(Some(payload.to_vec()), None);
    }

    fn similar(&self, _request: &[u8], reply: AgentDataReply) {
        drop(reply); // an agent that never answers
    }

    fn contacts(&self, request: &[u8], reply: AgentDataReply) {
        reply(Some(request.to_vec()), None);
    }

    fn export_diagnostic_bundle(&self, _payload: &[u8], reply: AgentDataReply) {
        reply(None, Some("the diagnostic bundle did not run".to_owned()));
    }

    fn identity(&self, reply: Box<dyn FnOnce(String) + Send>) {
        reply("/Applications/Vani Apply.app".to_owned());
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod over_the_socket {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    use super::*;

    /// A running agent and a client of it, on this thread.
    fn agent() -> (tempfile::TempDir, PathBuf, XPCAgentClient) {
        let dir = tempfile::tempdir().expect("tempdir");
        RUNTIME_DIR.set(Some(dir.path().to_owned()));
        let path = socket::path("test.agent").expect("path");
        socket::listen(&path, Echo::new()).expect("listening");
        (dir, path, XPCAgentClient::new("test.agent"))
    }

    fn frame(length: u32, body: &[u8]) -> Vec<u8> {
        [&length.to_le_bytes(), body].concat()
    }

    fn message(value: &Value) -> Vec<u8> {
        let body = value.to_string();
        frame(body.len() as u32, body.as_bytes())
    }

    #[test]
    fn a_job_crosses_the_socket_and_comes_back() {
        let (_dir, path, client) = agent();
        assert_eq!(
            std::fs::metadata(&path)
                .expect("socket")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(client.reachable());
        assert_eq!(
            client.identity().as_deref(),
            Some("/Applications/Vani Apply.app")
        );
        assert_eq!(client.start("rm", b"{}")["code"], "bad_request");
        assert_eq!(
            client.start("draft", b"not json")["error"],
            "draft request is not a JSON object"
        );
        let started = client.start("draft", r#"{"label":"Über \"us\""}"#.as_bytes());
        let id = started["job"].as_str().expect("a job id");
        let mut reply = client.result(id);
        while reply.contains_key("pending") {
            std::thread::sleep(Duration::from_millis(5));
            reply = client.result(id);
        }
        let want =
            json!({"done": true, "reply": {"kind": "draft", "request": {"label": "Über \"us\""}}});
        assert_eq!(Value::from(reply), want);
        assert_eq!(client.result(id)["code"], "agent", "handed out once");
    }

    #[test]
    fn the_other_calls_carry_their_payloads_and_errors() {
        type Data = (Option<Vec<u8>>, Option<String>);
        let (_dir, _, client) = agent();
        let ask = |body: fn(&dyn AgentXPC, AgentDataReply)| {
            client.call(SHORT, |agent, reply: ReplyBox<Data>| {
                body(agent, Box::new(move |data, error| reply.set((data, error))));
            })
        };
        assert_eq!(
            ask(|a, r| a.find("https://a.test/1", r)),
            Some((Some(br#"{"url":"https://a.test/1"}"#.to_vec()), None))
        );
        assert_eq!(
            ask(|a, r| a.ingest(br#"{"v":1,"n":[1.5,null]}"#, r)),
            Some((Some(br#"{"v":1,"n":[1.5,null]}"#.to_vec()), None))
        );
        assert_eq!(
            ask(|a, r| a.contacts(b"not json", r)),
            Some((Some(b"not json".to_vec()), None))
        );
        let refused = Some("the diagnostic bundle did not run".to_owned());
        assert_eq!(
            ask(|a, r| a.export_diagnostic_bundle(b"{}", r)),
            Some((None, refused))
        );
        // An agent that drops a call without answering ends the wait; the caller does not sit it out.
        let started = Instant::now();
        assert_eq!(ask(|a, r| a.similar(b"{}", r)), None);
        assert!(started.elapsed() < SHORT);
        let mark = |key: &str| {
            client.call(SHORT, |agent, reply: ReplyBox<Option<String>>| {
                agent.mark_applied(key, Box::new(move |error| reply.set(error)));
            })
        };
        assert_eq!(mark("good"), Some(None));
        assert_eq!(mark("bad"), Some(Some("no job bad".to_owned())));
    }

    /// The largest reply a kind may give (900 KiB, a PDF in base64) fits; the frame's cap does not widen for more.
    #[test]
    fn payloads_fit_up_to_the_kinds_caps_and_no_further_than_the_frame() {
        let (_dir, _, client) = agent();
        let send = |size: usize| {
            let payload = json!({"pdf": "A".repeat(size)}).to_string().into_bytes();
            client.call(SHORT, |agent, reply: ReplyBox<usize>| {
                agent.ingest(
                    &payload,
                    Box::new(move |data, _| reply.set(data.map_or(0, |d| d.len()))),
                );
            })
        };
        assert_eq!(send(900 * 1024), Some(900 * 1024 + 10));
        assert_eq!(send(socket::MAX_MESSAGE_BYTES), None);
    }

    #[test]
    fn a_missing_agent_is_coded_and_fast() {
        let dir = tempfile::tempdir().expect("tempdir");
        RUNTIME_DIR.set(Some(dir.path().to_owned()));
        let started = Instant::now();
        let client = XPCAgentClient::new("no-such-service");
        assert_eq!(
            client.start("suggest", b"{}"),
            XPCAgentClient::unreachable()
        );
        assert_eq!(client.identity(), None);
        RUNTIME_DIR.set(None);
        assert!(!client.reachable(), "no runtime folder");
        RUNTIME_DIR.set(Some("relative".into()));
        assert!(!client.reachable());
        assert!(started.elapsed() < Duration::from_secs(2));
        for bad in ["", "../agent", "a/b", "a\0b"] {
            RUNTIME_DIR.set(Some(dir.path().to_owned()));
            assert!(socket::path(bad).is_err(), "{bad:?}");
        }
    }

    /// An agent that takes the call and says nothing, or something that is not a reply.
    #[test]
    fn a_mute_or_garbled_agent_is_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("odd.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let replies = [
            frame(u32::MAX, b""),
            frame(8, b"nope"),
            frame(4, b"nope"),
            frame(0, b""),
            message(&json!([])),
            vec![1],
        ];
        let count = replies.len();
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let _ = stream.read(&mut [0; 256]);
                let _ = stream.write_all(&reply);
            }
            let held = listener.accept();
            std::thread::sleep(SHORT);
            drop(held);
        });
        let ask = |timeout| {
            socket::call(
                &path,
                timeout,
                ReplyBox::new(),
                |agent, reply: ReplyBox<String>| {
                    agent.identity(Box::new(move |bundle| reply.set(bundle)));
                },
            )
        };
        let started = Instant::now();
        for _ in 0..count {
            assert_eq!(ask(SHORT), None);
        }
        assert_eq!(
            ask(Duration::from_millis(200)),
            None,
            "a mute agent is waited for no longer than the budget"
        );
        assert!(started.elapsed() < SHORT);
    }

    #[test]
    fn a_call_the_agent_does_not_know_fails_and_is_not_waited_out() {
        let (_dir, path, client) = agent();
        let deep = [&b"{\"call\":"[..], &b"[".repeat(100_000)].concat();
        for bad in [
            message(&json!({"call": "shell", "kind": "draft"})),
            message(&json!({})),
            message(&json!({"call": 7})),
            message(&json!("identity")),
            frame(4, b"nope"),
            frame(deep.len() as u32, &deep),
            frame(u32::MAX, b"{}"),
        ] {
            let mut stream = UnixStream::connect(&path).expect("connect");
            stream.set_read_timeout(Some(SHORT)).expect("timeout");
            stream.write_all(&bad).expect("write");
            // The agent hangs up, so nothing (or a reset for what it left unread) is all that comes back.
            assert_eq!(stream.read(&mut [0; 16]).unwrap_or(0), 0);
        }
        assert!(client.reachable(), "the agent still answers");
    }

    #[test]
    fn a_crowd_of_idle_callers_is_capped_and_let_go() {
        let (_dir, path, client) = agent();
        let mut crowd: Vec<UnixStream> = (0..32)
            .map(|_| UnixStream::connect(&path).expect("connect"))
            .collect();
        let mut refused = UnixStream::connect(&path).expect("connect");
        refused.set_read_timeout(Some(SHORT)).expect("timeout");
        assert_eq!(
            refused.read(&mut [0; 1]).unwrap_or(0),
            0,
            "one past the cap is closed at once"
        );
        crowd.clear();
        assert!(poll_until(SHORT, || client.reachable()));
    }

    #[test]
    fn one_agent_listens_and_a_dead_ones_socket_is_replaced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.sock");
        drop(UnixListener::bind(&path).expect("bind")); // what an agent that was killed leaves
        socket::listen(&path, Echo::new()).expect("listening");
        let second = socket::listen(&path, Echo::new()).expect_err("one agent");
        assert_eq!(second.to_string(), "another agent is already running");

        let file = dir.path().join("b.sock");
        std::fs::write(&file, "mine").expect("write");
        assert!(
            socket::listen(&file, Echo::new()).is_err(),
            "a file that is not a socket is not removed"
        );
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "mine");
        assert!(socket::listen(&dir.path().join("missing/c.sock"), Echo::new()).is_err());
    }
}

// MARK: AgentIdentity
//
// The login agent is one launchd job per user, so the last copy of the app to register it
// owns it. A screenshot rig's copy (its `vani` a fixture that answers `jobs` only) once took
// it over while the agent still answered, and the owner's app kept it: both browsers then
// ran the fixture. These pin that an answering agent from another copy is replaced.

const OWN: &str = "/Users/someone/Code/apps/Vani/macos/build/Vani Apply.app";

fn kept(theirs: Option<&str>) -> Option<AgentIdentityReregister> {
    reregister(false, theirs, Path::new(OWN))
}

#[test]
fn the_bundle_is_the_app_around_the_helpers_folder() {
    for (helpers, want) in [
        (
            "/Applications/Vani Apply.app/Contents/Helpers",
            "/Applications/Vani Apply.app",
        ),
        (
            "/Applications/Vani Apply.app/Contents/Helpers/",
            "/Applications/Vani Apply.app",
        ),
        (
            "/Applications/x/../Vani Apply.app/Contents/Helpers",
            "/Applications/Vani Apply.app",
        ),
        // Not inside a bundle (a plain build product, or a look-alike folder): the folder itself.
        ("/no-such/build/debug", "/no-such/build/debug"),
        (
            "/no-such/NotAnApp/Contents/Helpers",
            "/no-such/NotAnApp/Contents/Helpers",
        ),
        (
            "/no-such/X.app/Resources/Helpers",
            "/no-such/X.app/Resources/Helpers",
        ),
        ("/", "/"),
    ] {
        assert_eq!(bundle_path(Path::new(helpers)), want, "{helpers}");
    }
}

#[cfg(unix)]
#[test]
fn the_bundle_resolves_symlinks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helpers = dir.path().join("Real.app/Contents/Helpers");
    std::fs::create_dir_all(&helpers).expect("folder");
    let link = dir.path().join("Link.app");
    std::os::unix::fs::symlink(dir.path().join("Real.app"), &link).expect("link");
    let real = bundle_path(&helpers);
    assert!(real.ends_with("/Real.app"), "{real}");
    assert_eq!(bundle_path(&link.join("Contents/Helpers")), real);
    assert_eq!(
        reregister(false, Some(&real), &link),
        None,
        "one bundle by two names is still this app"
    );
}

#[test]
fn an_agent_from_another_copy_is_replaced() {
    let look_alike = format!("{OWN}x");
    let rig = "/private/tmp/vani-rank-pkg/macos/build/Vani Apply.app";
    for foreign in [rig, "/Applications/Vani Apply.app", &look_alike, "/", ""] {
        assert_eq!(
            kept(Some(foreign)),
            Some(AgentIdentityReregister::Foreign(foreign.to_owned()))
        );
    }
}

#[test]
fn only_this_apps_own_answering_agent_is_kept() {
    assert_eq!(kept(Some(OWN)), None);
    assert_eq!(kept(Some(&format!("{OWN}/"))), None);
    assert_eq!(
        kept(Some(&OWN.replace("/Vani Apply.app", "/./Vani Apply.app"))),
        None
    );
    // Not answering (or an agent built before `identity`) reads as stale, never as this app's.
    assert_eq!(kept(None), Some(AgentIdentityReregister::Unreachable));
    // Register again always replaces it, even this app's own.
    assert_eq!(
        reregister(true, Some(OWN), Path::new(OWN)),
        Some(AgentIdentityReregister::Repair)
    );
    assert_eq!(
        reregister(true, None, Path::new(OWN)),
        Some(AgentIdentityReregister::Repair)
    );
}

#[test]
fn a_foreign_path_is_bounded_for_display() {
    let long = format!("/{}", "é".repeat(10_000));
    let Some(AgentIdentityReregister::Foreign(shown)) = kept(Some(&long)) else {
        panic!("a long foreign path is still foreign")
    };
    assert_eq!(shown.chars().count(), 512);
}

// MARK: BundleMember and AgentCopy (from ScheduleAgentTests)

#[cfg(unix)]
#[test]
fn place_refuses_paths_that_leave_the_bundle() {
    use std::fs::{create_dir_all, remove_dir_all, remove_file, write};
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("tempdir");
    let app = root.path().join("App.app");
    let relative = "Contents/Library/LaunchAgents/note.txt";
    let file = app.join(relative);
    let folder = file.parent().expect("folder");
    let at = |relative: &str| place(&app, relative);
    create_dir_all(folder).expect("folder");
    write(&file, "ok").expect("write");
    assert!(
        matches!(at(relative), BundleMemberPlace::File(_)),
        "a regular file inside the bundle"
    );
    let up = format!("Contents/../{relative}");
    let dot = "Contents/./Library/LaunchAgents/note.txt";
    let absolute = format!("/{relative}");
    for bad in [
        &up,
        dot,
        "Contents//Library/LaunchAgents/note.txt",
        "",
        "Contents/Library/a\0b",
        &absolute,
    ] {
        assert_eq!(at(bad), BundleMemberPlace::Absent, "{bad:?}");
    }
    assert_eq!(at("Contents/Library"), BundleMemberPlace::NotFile);

    for sibling in ["App.app.evil", "App.app2"] {
        let payload = root.path().join(sibling).join("payload");
        create_dir_all(payload.parent().expect("folder")).expect("folder");
        write(&payload, "no").expect("write");
        remove_file(&file).expect("remove");
        symlink(&payload, &file).expect("link");
        assert_eq!(at(relative), BundleMemberPlace::Outside, "{sibling}");
    }

    remove_file(&file).expect("remove");
    symlink("../../../../missing-outside", &file).expect("link");
    assert_eq!(
        at(relative),
        BundleMemberPlace::Outside,
        "a dangling relative link that climbs out is outside, not missing"
    );

    let contents = app.join("Contents");
    remove_dir_all(&contents).expect("remove");
    let evil = root.path().join("evil");
    create_dir_all(evil.join("Library/LaunchAgents")).expect("folder");
    write(
        evil.join("Library/LaunchAgents/note.txt"),
        vec![0; 1024 * 1024],
    )
    .expect("write");
    symlink(&evil, &contents).expect("link");
    assert_eq!(at(relative), BundleMemberPlace::Outside);
    remove_file(evil.join("Library/LaunchAgents/note.txt")).expect("remove");
    assert_eq!(
        at(relative),
        BundleMemberPlace::Outside,
        "the same link with nothing at the far end is still outside"
    );

    remove_file(&contents).expect("remove");
    create_dir_all(folder).expect("folder");
    symlink("note.txt", &file).expect("link");
    assert_eq!(
        at(relative),
        BundleMemberPlace::NotFile,
        "a link to itself is not a file"
    );
    // A bundle reached by a link is the bundle.
    remove_file(&file).expect("remove");
    write(&file, "ok").expect("write");
    let alias = root.path().join("Alias.app");
    symlink(&app, &alias).expect("link");
    assert!(matches!(
        place(&alias, relative),
        BundleMemberPlace::File(_)
    ));
}

#[cfg(unix)]
#[test]
fn a_member_is_read_within_its_cap_and_only_inside_the_bundle() {
    let root = tempfile::tempdir().expect("tempdir");
    let app = root.path().join("App.app");
    std::fs::create_dir_all(&app).expect("folder");
    let file = app.join("f");
    std::fs::write(&file, "12345").expect("write");
    assert_eq!(
        read(&file, &app, 5),
        BundleMemberMemberBytes::Data(b"12345".to_vec())
    );
    assert_eq!(read(&file, &app, 4), BundleMemberMemberBytes::Oversized);
    assert_eq!(
        read(&app.join("missing"), &app, 5),
        BundleMemberMemberBytes::Unreadable
    );
    assert_eq!(
        read(&app, &app, 5),
        BundleMemberMemberBytes::Unreadable,
        "a folder"
    );
    let other = root.path().join("App.app.evil");
    std::fs::write(&other, "x").expect("write");
    assert_eq!(read(&other, &app, 5), BundleMemberMemberBytes::Outside);
    assert_eq!(executable(&other, &app), BundleMemberMemberRun::Outside);
    let link = app.join("link");
    std::os::unix::fs::symlink(&file, &link).expect("link");
    assert_eq!(
        read(&link, &app, 5),
        BundleMemberMemberBytes::Unreadable,
        "the last component is not followed"
    );
    assert_eq!(executable(&file, &app), BundleMemberMemberRun::No);
    script(&app.join("run"), "#!/bin/sh\n");
    assert_eq!(
        executable(&app.join("run"), &app),
        BundleMemberMemberRun::Yes
    );
    // A pipe nobody writes to does not hold the caller.
    let pipe = app.join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("mkfifo")
            .success()
    );
    assert_eq!(read(&pipe, &app, 5), BundleMemberMemberBytes::Unreadable);
}

#[test]
fn containment_is_by_components_and_strict() {
    let inside = |file: &str, root: &str| contains(Path::new(file), Path::new(root));
    assert!(inside("/a/App.app/x", "/a/App.app"));
    assert!(!inside("/a/App.app", "/a/App.app"));
    assert!(!inside("/a/App.app.evil/x", "/a/App.app"));
    assert!(!inside("/a/App.app/../x", "/a/App.app"));
    assert!(inside("/private/var/f/x", "/var/f"));
    assert!(inside("/tmp/f/x", "/private/tmp/f"));
    assert!(!inside("/private/opt/f/x", "/opt/f"));
}

#[test]
fn a_sentence_is_one_bounded_line() {
    assert_eq!(sentence("a\r\n\nb\tc"), "a b\tc");
    assert_eq!(
        sentence("no\0pe\u{200B}\u{202E}!"),
        "nope!",
        "control and format characters are dropped"
    );
    assert_eq!(sentence(" \n\0 "), "The system refused.");
    assert_eq!(sentence(""), "The system refused.");
    let long = sentence(&"e\u{301}".repeat(500));
    assert_eq!(long, format!("{}…", "e\u{301}".repeat(CAP)));
    assert_eq!(sentence(&"x".repeat(CAP)).len(), CAP);
}

#[test]
fn not_found_line_prefers_a_bounded_error() {
    assert_eq!(
        not_found_line(Some("no\npe"), true),
        "Could not register the login agent: no pe"
    );
    let quiet = "Not registered yet. Vani Apply registers it when it opens.";
    assert_eq!(not_found_line(Some(""), true), quiet);
    assert_eq!(not_found_line(None, true), quiet);
    let rebuild = "Not found in this copy of the app; rebuild it with scripts/bundle.sh.";
    assert_eq!(not_found_line(None, false), rebuild);
    let long = not_found_line(Some(&"y".repeat(500)), false);
    assert_eq!(
        long,
        format!("Could not register the login agent: {}…", "y".repeat(CAP))
    );
}

// MARK: what the agent runs, and the protocol in front of it

fn runner(vani: &Path, options: DraftRunnerOptions) -> DraftRunner {
    DraftRunner::new(vani, options)
}

fn key(value: Option<&'static str>) -> KeyLookup {
    Arc::new(move || Ok(value.map(str::to_owned)))
}

fn reply_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("a JSON reply")
}

#[test]
fn run_job_runs_the_named_subcommand() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vani = fake_vani(
        dir.path(),
        r#"#!/bin/sh
cat >/dev/null
k=unset
[ "$OPENROUTER_API_KEY" = "or-test" ] && k=match
printf '{"fields":[{"id":"q1","status":"manual","sub":"%s","or":"%s"}]}\n' "$1" "$k"
"#,
    );
    // A config path that does not exist reads as decide.provider openrouter, whatever the
    // owner's own config chooses, so the key travels as OPENROUTER_API_KEY.
    let with = |decision_key: KeyLookup| {
        let config_path = Some("/nonexistent/vani-agent-test/config.json".to_owned());
        runner(
            &vani,
            DraftRunnerOptions {
                config_path,
                decision_key: Some(decision_key),
                ..Default::default()
            },
        )
    };
    let first = |runner: &DraftRunner, kind| {
        reply_of(&runner.run_job(kind, br#"{"fields":[]}"#))["fields"][0].clone()
    };
    let keyed = with(key(Some("or-test")));
    let suggest = first(&keyed, JobKind::Suggest);
    assert_eq!(
        (&suggest["sub"], &suggest["or"]),
        (&json!("suggest"), &json!("match"))
    );
    assert_eq!(
        first(&keyed, JobKind::Draft)["or"],
        "unset",
        "a draft never gets it"
    );
    // A Keychain refusal for the decision key is not fatal: vani falls back to Claude.
    let denied = with(Arc::new(|| {
        Err(crate::bank_validator::BankError::new("denied", None))
    }));
    assert_eq!(first(&denied, JobKind::Suggest)["or"], "unset");

    let garbage = fake_vani(dir.path(), "#!/bin/sh\ncat >/dev/null\necho nope\n");
    let quiet = || DraftRunnerOptions {
        decision_key: Some(key(None)),
        ..Default::default()
    };
    assert_eq!(
        reply_of(&runner(&garbage, quiet()).run_job(JobKind::Suggest, b"{}"))["code"],
        "provider"
    );
    let missing = runner(Path::new("/nonexistent/vani"), quiet());
    assert_eq!(
        reply_of(&missing.run_job(JobKind::Draft, b"{}"))["code"],
        "config"
    );
}

#[test]
fn an_unanswered_keychain_prompt_is_bounded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vani = fake_vani(
        dir.path(),
        "#!/bin/sh\ncat >/dev/null\necho '{\"fields\":[]}'\n",
    );
    let hang: KeyLookup = Arc::new(|| {
        std::thread::sleep(Duration::from_secs(5));
        Ok(Some("late".to_owned()))
    });
    let with = |key, decision_key| {
        let keychain_timeout = Duration::from_millis(300);
        runner(
            &vani,
            DraftRunnerOptions {
                keychain_timeout,
                key,
                decision_key: Some(decision_key),
                ..Default::default()
            },
        )
    };
    // The Anthropic key is required: a prompt nobody answers fails the job, quickly.
    let started = Instant::now();
    let required = with(Arc::clone(&hang), key(None));
    assert_eq!(
        reply_of(&required.run_job(JobKind::Suggest, b"{}"))["code"],
        "keychain"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    // The decision key is optional: a hung prompt only skips it.
    let optional = with(key(None), hang);
    assert!(reply_of(&optional.run_job(JobKind::Suggest, b"{}"))["fields"].is_array());
    // A lookup that answers in time, or fails, passes straight through.
    assert_eq!(
        DraftRunner::bounded(key(Some("k")), SHORT)
            .expect("answered")
            .as_deref(),
        Some("k")
    );
    let denied: KeyLookup = Arc::new(|| Err(crate::bank_validator::BankError::new("denied", None)));
    assert!(DraftRunner::bounded(denied, SHORT).is_err());
}

#[test]
fn helpers_directory_ignores_a_relative_argv0() {
    // launchd starts the agent with argv[0] = the plist's relative BundleProgram.
    let exe = Path::new("/Applications/Vani Apply.app/Contents/Helpers/vani-apply-agent");
    assert_eq!(
        vani_process::helpers_directory("Contents/Helpers/vani-apply-agent", Some(exe)),
        Path::new("/Applications/Vani Apply.app/Contents/Helpers")
    );
    // Without a known executable it falls back to argv[0].
    assert_eq!(
        vani_process::helpers_directory("/opt/x/vani-apply-host", None),
        Path::new("/opt/x")
    );
}

/// An AgentClient backed by an in-process job table, so the protocol is tested without a transport.
struct LocalAgent(AgentJobs);

impl AgentClient for LocalAgent {
    fn start(&self, kind: &str, request: &[u8]) -> Map<String, Value> {
        match self.0.start(kind, request) {
            Ok(id) => start_reply(Some(id), None),
            Err(error) => start_reply(None, Some(error)),
        }
    }

    fn result(&self, job: &str) -> Map<String, Value> {
        match self.0.result(job) {
            AgentJobsResult::Data(data) => result_reply(Some(data), false, None),
            AgentJobsResult::Pending => result_reply(None, true, None),
            AgentJobsResult::Error(error) => result_reply(None, false, Some(error)),
        }
    }
}

#[test]
fn protocol_job_ops_from_both_browsers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = BankStore::new(dir.path(), 1 << 20, Duration::from_secs(5));
    let agent = LocalAgent(table(|_, _| {
        br#"{"fields":[{"id":"q1","status":"drafted","draft":"Because."}]}"#.to_vec()
    }));
    let options = NativeProtocolOptions {
        agent: Some(Arc::new(agent)),
        ..Default::default()
    };
    let ask =
        |request: &Value, source| native_protocol::handle(request, &store, source, &options, None);
    let field = json!({"id": "q1", "label": "Why us?", "kind": "textarea"});
    for source in [Source::Safari, Source::Chrome] {
        let started = ask(
            &json!({"op": "jobStart", "kind": "suggest", "request": {"fields": [field.clone()]}}),
            source,
        );
        let id = started["job"].as_str().expect("a job id");
        let mut reply = started.clone();
        for _ in 0..200 {
            reply = ask(&json!({"op": "jobResult", "job": id}), source);
            if !reply.contains_key("pending") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(reply["done"], true, "{reply:?}");
        assert_eq!(reply["reply"]["fields"][0]["draft"], "Because.");
    }
    let raw = std::fs::read_to_string(dir.path().join("activity.jsonl")).expect("the log");
    assert!(!raw.contains("Why us"), "labels must not reach the log");

    for bad in [
        json!({"op": "jobStart", "kind": "shell", "request": {}}),
        json!({"op": "jobStart", "kind": "suggest"}),
        json!({"op": "jobStart", "kind": "suggest", "request": "text"}),
        json!({"op": "jobResult"}),
        json!({"op": "jobResult", "job": "x".repeat(65)}),
    ] {
        assert_eq!(ask(&bad, Source::Safari)["code"], "bad_request", "{bad}");
    }
    let none = NativeProtocolOptions::default();
    let request = json!({"op": "jobStart", "kind": "suggest", "request": {}});
    let reply = native_protocol::handle(&request, &store, Source::Safari, &none, None);
    assert_eq!(reply["code"], "unsupported", "no agent client, no jobs");
}

// MARK: contacts through the agent

#[test]
fn contacts_payloads_are_validated_and_an_unconfigured_jarvis_is_not_run() {
    let huge = " ".repeat(contacts::MAX_REQUEST_BYTES + 1);
    // Adversarial and malformed payloads are rejected before invoking vani.
    for bad in [
        "",
        "not json",
        "[]",
        r#"{"op":"delete","key":"email"}"#,
        r#"{"op":"get"}"#,
        r#"{"op":"get","key":""}"#,
        r#"{"op":"put","key":"email"}"#,
        r#"{"op":"put","key":"email","text":""}"#,
        r#"{"op":"choose","label":"","kind":"text"}"#,
        r#"{"op":"choose","label":"Hobby"}"#,
        r#"{"op":"import","items":"bad"}"#,
        r#"{"op":"import","items":[{"key":"","text":"x"}]}"#,
        &huge,
    ] {
        assert!(
            contacts::validated_request(bad.as_bytes()).is_none(),
            "{}",
            &bad[..bad.len().min(60)]
        );
    }
    // Valid payloads strip unexpected fields and keep allowed ones.
    let get = br#"{"op":"get","key":"email","extra":"ignored"}"#;
    assert_eq!(
        contacts::validated_request(get).map(Value::from),
        Some(json!({"op": "get", "key": "email"}))
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let ask = || {
        let reply = contacts::agent_reply(get, dir.path(), &Default::default(), || {
            panic!("the runner is not asked")
        });
        reply_of(&reply.expect("a reply"))
    };
    let unsupported = ask();
    assert_eq!(
        (&unsupported["code"], &unsupported["status"]),
        (&json!("unsupported"), &json!("not_run"))
    );
    assert_eq!(unsupported["failure_scope"], "host");
    // A broken jarvis.json is not read as "no Jarvis".
    let broken = r#"{"binary":"/nonexistent/jarvis","root":"/nonexistent"}"#;
    std::fs::write(dir.path().join(JarvisLocation::FILE_NAME), broken).expect("write");
    let unavailable = ask();
    assert_eq!(
        (&unavailable["code"], &unavailable["status"]),
        (&json!("unavailable"), &json!("not_run"))
    );
    assert_eq!(unavailable["failure_scope"], "host");
    assert_eq!(unavailable[contacts::JARVIS_OWNS_CONTACTS_KEY], true);
}

#[test]
fn contacts_failures_name_their_scope_and_keep_vanis_own() {
    let dir = tempfile::tempdir().expect("tempdir");
    let jarvis_binary = dir.path().join("jarvis");
    script(&jarvis_binary, "#!/bin/sh\nexit 0\n");
    let root = dir.path().join("jarvis-root");
    std::fs::create_dir(&root).expect("folder");
    let jarvis = JarvisLocation::new(jarvis_binary.to_string_lossy(), root.to_string_lossy(), "");
    let ask = |vani: &Path, jarvis: &JarvisLocation, request: Value, timeout: u64| {
        let options = DraftRunnerOptions {
            keys: DraftRunnerKeySource::NoKey,
            decision_key: Some(key(None)),
            ..Default::default()
        };
        let request = request.as_object().expect("object").clone();
        runner(vani, options).contacts(&request, jarvis, Some(Duration::from_millis(timeout)))
    };
    let choose = json!({"op": "choose", "label": "Hobby", "kind": "text"});
    let bad = JarvisLocation::new("/nonexistent/jarvis", "/nonexistent/root", "");
    let unconfigured = ask(Path::new("/nonexistent/vani"), &bad, choose.clone(), 2000);
    assert_eq!(
        (&unconfigured["status"], &unconfigured["failure_scope"]),
        (&json!("not_run"), &json!("host"))
    );

    // A timeout on choose is the model's; on get, the host's.
    let slow = fake_vani(dir.path(), "#!/bin/sh\nsleep 5\n");
    for (request, scope) in [
        (choose.clone(), "model"),
        (json!({"op": "get", "key": "email"}), "host"),
    ] {
        let reply = ask(&slow, &jarvis, request, 200);
        assert_eq!(
            (&reply["status"], &reply["code"]),
            (&json!("not_run"), &json!("timeout"))
        );
        assert_eq!(reply["failure_scope"], scope);
    }
    let own = r#"{"status":"not_run","detail":"decision","note":"the check did not run","failure_scope":"model"}"#;
    let preserved = ask(
        &fake_vani(dir.path(), &format!("#!/bin/sh\nprintf '%s' '{own}'\n")),
        &jarvis,
        choose.clone(),
        2000,
    );
    assert_eq!(
        (&preserved["detail"], &preserved["failure_scope"]),
        (&json!("decision"), &json!("model"))
    );
    let garbled = ask(
        &fake_vani(dir.path(), "#!/bin/sh\nprintf 'not-json'\n"),
        &jarvis,
        choose,
        2000,
    );
    assert_eq!(
        (&garbled["status"], &garbled["failure_scope"]),
        (&json!("not_run"), &json!("host"))
    );
}
