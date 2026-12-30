//! `JobsServeTests`, `JobsServeFindTests` and `JobsServeFindRealTests`. Those ask through `JobsClient` and
//! `AgentJobsBackends`, which run the command when serve does not answer; here that is None. What those two
//! do then (the command's own reply, the reserve it needs, the page checks, the settings) is theirs to test.

use super::*;

const PAGE: &str = "https://boards.greenhouse.io/acme/jobs/1";

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

fn seconds(n: f64) -> Duration {
    Duration::from_secs_f64(n)
}

/// The text of the BankError a call failed with.
#[track_caller]
fn error(r: anyhow::Result<Option<JobsServeClientAnswer>>) -> String {
    r.unwrap_err().downcast::<BankError>().unwrap().to_string()
}

// Reading response lines.

fn read(line: &str, writes: bool, refusal: bool) -> anyhow::Result<Option<JobsServeClientAnswer>> {
    let name = if writes {
        "vani jobs export"
    } else {
        "vani jobs list"
    };
    JobsServeClient::answer(line.as_bytes(), "7", name, seconds(30.0), writes, refusal)
}

fn failure(code: &str) -> String {
    format!(
        r#"{{"id":"7","ok":false,"error":{{"code":"{code}","message":"why","retryable":true}}}}"#
    )
}

fn why() -> JobsServeClientAnswer {
    JobsServeClientAnswer::Failed {
        message: "why".into(),
    }
}

#[test]
fn a_line_is_routed_without_being_parsed() {
    let result = r#"{"view":"new","jobs":[{"title":"a > b"}]}"#;
    let line = format!(r#"{{"id":"12","ok":true,"result":{result}}}"#);
    let ok = |line: &str, id| {
        JobsServeClient::ok_result(line.as_bytes(), id)
            .map(|r| String::from_utf8_lossy(r).into_owned())
    };
    assert_eq!(
        JobsServeClient::line_id(line.as_bytes()).as_deref(),
        Some("12")
    );
    assert_eq!(ok(&line, "12").as_deref(), Some(result));
    assert_eq!(
        ok(&line, "1"),
        None,
        "another id is not this request's result"
    );
    assert_eq!(ok(r#"{"id":"12","ok":false,"error":{}}"#, "12"), None);
    assert_eq!(
        ok(r#"{"id":"12","ok":true,"result":"#, "12"),
        None,
        "a cut line"
    );
    let long = format!(r#"{{"id":"{}""#, "9".repeat(40));
    for bad in ["", "not json", r#"{"op":"x"}"#, r#"{"id":12}"#, &long] {
        assert_eq!(JobsServeClient::line_id(bad.as_bytes()), None, "{bad}");
    }
}

#[test]
fn a_request_is_one_line() {
    let params = Map::from_iter([("input".to_owned(), "a\nb".into())]);
    let line = JobsServeClient::request_line("3", "note", &params);
    assert_eq!(line, br#"{"id":"3","op":"note","params":{"input":"a\nb"}}"#);
}

#[test]
fn a_reads_line_is_its_answer_or_leaves_it_to_the_command() {
    assert_eq!(
        read(&failure("E_COMMAND"), false, false).unwrap(),
        Some(why())
    );
    let e = read(&failure("E_SUPERSEDED"), false, false).unwrap_err();
    assert_eq!(
        e.downcast::<VaniCallCancelled>().unwrap().command,
        "vani jobs list"
    );
    let e = error(read(&failure("E_TIMEOUT"), false, false));
    assert_eq!(e, "vani jobs list did not finish within 30 s");
    for code in [
        "E_BUSY",
        "E_BAD_REQUEST",
        "E_INTERNAL",
        "E_TOO_LARGE",
        "E_SOMETHING_NEW",
    ] {
        assert_eq!(read(&failure(code), false, false).unwrap(), None, "{code}");
    }
    assert_eq!(
        read(&failure("E_BAD_REQUEST"), false, true).unwrap(),
        Some(why()),
        "a find's refusal"
    );
    let other = failure("E_COMMAND").replace("\"7\"", "\"8\"");
    assert_eq!(
        read(&other, false, false).unwrap(),
        None,
        "another request's line"
    );
    // A success in a layout ok_result does not read still yields the result's value.
    let spaced = r#"{ "ok": true, "id": "7", "result": {"a": [1, 2]} }"#;
    let reply = JobsServeClientAnswer::Reply(br#"{"a":[1,2]}"#.to_vec());
    assert_eq!(read(spaced, false, false).unwrap(), Some(reply));
}

/// A write serve took and did not settle is an error; only a refusal made before the command ran lets the
/// command run it.
#[test]
fn a_writes_line_never_leaves_it_to_the_command_once_taken() {
    assert_eq!(
        read(&failure("E_COMMAND"), true, false).unwrap(),
        Some(why())
    );
    for code in ["E_BUSY", "E_BAD_REQUEST", "E_TOO_LARGE"] {
        assert_eq!(read(&failure(code), true, false).unwrap(), None, "{code}");
    }
    assert_eq!(
        error(read(&failure("E_TIMEOUT"), true, false)),
        "vani jobs export did not finish in vani jobs serve (why); nothing was written",
        "serve's deadline, not this wait's"
    );
    for line in [
        &failure("E_INTERNAL"),
        &failure("E_SOMETHING_NEW"),
        "not json",
        r#"{"id":"7","ok":true}"#,
    ] {
        assert!(
            error(read(line, true, false)).contains("did not settle"),
            "{line}"
        );
    }
    for (name, exported) in [("vani jobs export", true), ("vani jobs mark", false)] {
        let text = JobsServeClient::unsettled(name, "why").to_string();
        assert_eq!(text.contains("exported"), exported, "{text}");
    }
}

// The client's rules, against a transport of the test's.

type ScriptedAnswer = Box<dyn Fn(&Value) -> Option<Value> + Send + Sync>;

/// A serve that is a closure from a request line to its response.
struct Scripted {
    replies: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    lines: Mutex<mpsc::Receiver<Vec<u8>>>,
    answer: ScriptedAnswer,
}

impl ServeTransport for Scripted {
    fn send_line(&self, line: &[u8], _: Duration) -> Result<(), SendError> {
        let request: Value = serde_json::from_slice(line).unwrap();
        let replies = lock(&self.replies);
        let sender = replies.as_ref().ok_or(SendError::Closed)?;
        if let Some(answer) = (self.answer)(&request) {
            sender.send(answer.to_string().into_bytes()).unwrap();
        }
        Ok(())
    }
    fn next_line(&self, _: usize) -> Option<Vec<u8>> {
        lock(&self.lines).recv().ok()
    }
    fn close(&self) {
        lock(&self.replies).take();
    }
}

fn scripted(
    answer: impl Fn(&Value) -> Option<Value> + Clone + Send + Sync + 'static,
) -> ServeLauncher {
    Arc::new(move |_| {
        let (replies, lines) = mpsc::channel();
        Ok(Arc::new(Scripted {
            replies: Mutex::new(Some(replies)),
            lines: Mutex::new(lines),
            answer: Box::new(answer.clone()),
        }))
    })
}

fn launched_by(launcher: ServeLauncher, find_only: bool) -> Arc<JobsServeClient> {
    JobsServeClient::new_with_launcher(Path::new("/x/vani"), None, None, find_only, launcher)
}

fn hello(request: &Value, protocol: i64, ops: &[&str]) -> Option<Value> {
    (request["op"] == "hello").then(
        || json!({"id": request["id"], "ok": true, "result": {"protocol": protocol, "ops": ops}}),
    )
}

/// Polls `condition` for up to 10 s.
#[track_caller]
fn eventually(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + seconds(10.0);
    while !condition() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A serve of any form is asked through its transport alone, the bridge's as the child's.
#[test]
fn a_launcher_is_all_a_client_needs() {
    let client = launched_by(
        scripted(|r| {
            hello(r, 1, &["list", "stats", "gaps", "show", "find"])
                .or_else(|| Some(json!({"id": r["id"], "ok": true, "result": r["params"]["args"]})))
        }),
        true,
    );
    let answer = client
        .find(&args(&["--url", PAGE]), seconds(4.0), None)
        .unwrap();
    let reply = json!(["--url", PAGE]).to_string().into_bytes();
    assert_eq!(answer, Some(JobsServeClientAnswer::Reply(reply)));
    client.stop();
    assert!(!client.is_ready());
}

#[test]
fn a_serve_of_another_protocol_or_without_the_ops_needed_is_not_asked() {
    let all: &[&str] = &["list", "stats", "gaps", "show"];
    for (protocol, ops, find_only, says) in [
        (2, all, false, "speaks protocol 2; this app speaks 1"),
        (1, &["list"], false, "speaks protocol 1"),
        (1, all, true, "does not offer find"),
    ] {
        let ops: &'static [&str] = ops;
        let client = launched_by(scripted(move |r| hello(r, protocol, ops)), find_only);
        assert_eq!(client.find(&[], seconds(4.0), None).unwrap(), None);
        eventually("not disabled", || client.unavailable().is_some());
        let why = client.unavailable().unwrap();
        assert!(why.contains(says), "{why}");
        assert_eq!(
            client
                .ask("list", &[], None, false, seconds(4.0), None)
                .unwrap(),
            None
        );
    }
}

#[test]
fn an_op_serve_does_not_answer_starts_nothing() {
    let client = launched_by(Arc::new(|_| panic!("serve was started")), false);
    assert_eq!(
        client
            .ask("ingest", &[], None, false, seconds(1.0), None)
            .unwrap(),
        None
    );
    let cancelled = CancelFlag::new();
    cancelled.set();
    let e = client
        .ask("list", &[], None, false, seconds(1.0), Some(&cancelled))
        .unwrap_err();
    assert!(e.is::<VaniCallCancelled>());
    assert!(
        client
            .find(&[], seconds(1.0), Some(&cancelled))
            .unwrap_err()
            .is::<VaniCallCancelled>()
    );
}

/// A read that runs out of time is the command's timeout; a write is unsettled; and serve goes on answering.
#[test]
fn a_request_serve_never_answers_ends_with_its_own_time() {
    let client = launched_by(
        scripted(|r| {
            hello(r, 1, &["list", "stats", "gaps", "show", "mark"]).or_else(|| {
                (r["op"] == "show").then(|| json!({"id": r["id"], "ok": true, "result": {}}))
            })
        }),
        false,
    );
    client.start();
    eventually("no hello", || client.is_ready());
    let ask = |op, writes, cancel| client.ask(op, &[], None, writes, seconds(1.0), cancel);
    assert_eq!(
        error(ask("list", false, None)),
        "vani jobs list did not finish within 1 s"
    );
    let e = error(ask("mark", true, None));
    assert!(
        e.starts_with("vani jobs mark did not settle (it did not answer within 1 s)."),
        "{e}"
    );
    let cancel = Arc::new(CancelFlag::new());
    let later = Arc::clone(&cancel);
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(seconds(0.2));
        later.set();
    });
    assert!(
        ask("list", false, Some(&cancel))
            .unwrap_err()
            .is::<VaniCallCancelled>()
    );
    canceller.join().unwrap();
    assert!(ask("show", false, None).unwrap().is_some());
    assert!(
        lock(&client.state).pending.is_empty(),
        "a request given up on is still waited for"
    );
}

/// Letting the client go ends its serve and threads.
#[test]
fn a_dropped_client_closes_its_serve() {
    let closed = Arc::new(());
    let held = Arc::clone(&closed);
    let client = launched_by(
        scripted(move |r| {
            let _held = &held;
            hello(r, 1, &["list", "stats", "gaps", "show"])
        }),
        false,
    );
    client.start();
    eventually("no hello", || client.is_ready());
    drop(client);
    // The launcher's is gone with the client, and the transport's with its reader.
    eventually("the serve is still held", || {
        Arc::strong_count(&closed) == 1
    });
}

#[cfg(unix)]
mod children {
    use std::collections::BTreeMap;
    use std::process::Command;

    use super::*;
    use crate::vani_process;
    use crate::vani_process::tests::{real_vani, script};

    const ALL: &[&str] = &[
        "export", "find", "gaps", "hello", "list", "mark", "note", "show", "stats",
    ];
    const VIEWS: &[&str] = &["gaps", "hello", "list", "show", "stats"];
    const FOUND: &str = r#"{"url":"https://boards.greenhouse.io/acme/jobs/1","matches":1}"#;
    const REPLY: &str = r#"printf '{"id":"%s","ok":true,"result":%s}\n' "$id" "$found""#;
    const BUSY: &str =
        r#"printf '{"id":"%s","ok":false,"error":{"code":"E_BUSY","message":"busy"}}\n' "$id""#;
    const BAD: &str = r#"printf '{"id":"%s","ok":false,"error":{"code":"E_BAD_REQUEST","message":"fake"}}\n' "$id""#;
    const FAILED: &str = r#"printf '{"id":"%s","ok":false,"error":{"code":"E_COMMAND","message":"jobs find: read the ledger: fake"}}\n' "$id""#;

    /// A fake vani in a folder of its own, whose `jobs serve` notes its state folder (`starts`), its pid
    /// (`pids`), each request line (`requests`) and the end of its stdin (`eof`).
    struct Fake {
        dir: tempfile::TempDir,
        vani: PathBuf,
        /// The serves the clients of `client` started.
        started: Arc<Mutex<Vec<Arc<ChildTransport>>>>,
    }

    /// What a fake's serve does: said in shell, so a test shows the serve it is about.
    #[derive(Clone, Copy)]
    struct Serve<'a> {
        ops: &'a [&'a str],
        /// Run before serve reads anything.
        first: &'a str,
        /// Run after its hello.
        greeted: &'a str,
        /// Run for each request but hello, `$id` and `$line` being its own and `$n` counting them.
        on_request: &'a str,
        /// Run once its stdin has ended.
        last: &'a str,
    }

    const SERVE: Serve = Serve {
        ops: ALL,
        first: ":",
        greeted: ":",
        on_request: REPLY,
        last: ":",
    };

    fn fake(serve: Serve) -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let ops = serve
            .ops
            .iter()
            .map(|o| format!("\"{o}\""))
            .collect::<Vec<_>>()
            .join(",");
        let Serve {
            first,
            greeted,
            on_request,
            last,
            ..
        } = serve;
        let body = format!(
            r#"d='{}'; found='{FOUND}'; n=0
printf 's:%s\n' "$VANI_STATE_DIR" >> "$d/starts"
echo $$ >> "$d/pids"
{first}
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$d/requests"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"op":"hello"'*) printf '{{"id":"%s","ok":true,"result":{{"protocol":1,"ops":[{ops}]}}}}\n' "$id"
      {greeted} ;;
    *) n=$((n+1)); {on_request} ;;
  esac
done
echo eof >> "$d/eof"
{last}"#,
            dir.path().display()
        );
        let vani = script(dir.path(), "vani", &body);
        Fake {
            dir,
            vani,
            started: Arc::default(),
        }
    }

    impl Fake {
        fn lines(&self, name: &str) -> Vec<String> {
            let text = std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default();
            text.lines().map(str::to_owned).collect()
        }
        fn starts(&self) -> Vec<String> {
            self.lines("starts")
                .iter()
                .map(|l| l[2..].to_owned())
                .collect()
        }
        /// The requests but hello.
        fn requests(&self) -> Vec<String> {
            let mut lines = self.lines("requests");
            lines.retain(|l| !l.contains(r#""op":"hello""#));
            lines
        }
        fn fresh(&self) -> Vec<bool> {
            self.requests()
                .iter()
                .map(|l| l.contains("\"--fresh\""))
                .collect()
        }

        fn client(&self) -> Arc<JobsServeClient> {
            let started = Arc::clone(&self.started);
            let launcher: ServeLauncher = Arc::new(move |key| {
                let child = ChildTransport::launch(key)?;
                lock(&started).push(Arc::clone(&child));
                Ok(child)
            });
            JobsServeClient::new_with_launcher(&self.vani, None, None, false, launcher)
        }

        /// A client whose serve has said hello.
        fn ready(&self) -> Arc<JobsServeClient> {
            let client = self.client();
            client.start();
            eventually("serve never said hello", || client.is_ready());
            client
        }

        /// The pid of the last serve started.
        fn pid(&self) -> i32 {
            lock(&self.started).last().unwrap().pid()
        }
    }

    fn find(client: &JobsServeClient) -> anyhow::Result<Option<JobsServeClientAnswer>> {
        client.find(&args(&["--url", PAGE]), seconds(4.0), None)
    }

    fn found() -> Option<JobsServeClientAnswer> {
        Some(JobsServeClientAnswer::Reply(FOUND.into()))
    }

    /// Whether a process has this pid: a child of ours that has ended has until it is reaped.
    fn exists(pid: i32) -> bool {
        unsafe { libc::kill(pid, 0) == 0 }
    }

    fn back_off() {
        std::thread::sleep(JobsServeClient::RESTART_BACKOFF + seconds(0.2));
    }

    /// At its end, whatever a test left: a serve that ignores its stdin and SIGTERM included.
    impl Drop for Fake {
        fn drop(&mut self) {
            for child in lock(&self.started).drain(..) {
                if exists(child.pid()) && !child.process.wait_exit(Duration::ZERO) {
                    unsafe { libc::kill(-child.pid(), libc::SIGKILL) };
                }
            }
        }
    }

    // Find through serve.

    #[test]
    fn a_find_goes_to_a_serve_that_offers_it() {
        let f = fake(SERVE);
        let c = f.client();
        assert_eq!(find(&c).unwrap(), found());
        assert_eq!(find(&c).unwrap(), found());
        assert_eq!((c.answered(), f.starts().len()), (2, 1));
        assert_eq!(
            f.fresh(),
            [false, false],
            "nothing was written, so no find asks for a fresh view"
        );
    }

    /// A serve from before an op (its hello does not offer it) stays in use for the views; the op is not
    /// asked of it.
    #[test]
    fn an_op_serve_does_not_offer_is_not_asked() {
        let f = fake(Serve {
            ops: VIEWS,
            ..SERVE
        });
        let c = f.ready();
        assert_eq!(find(&c).unwrap(), None);
        for op in ["export", "mark", "note"] {
            assert_eq!(
                c.ask(op, &[], None, true, seconds(4.0), None).unwrap(),
                None,
                "{op}"
            );
        }
        assert!(f.requests().is_empty());
        assert!(
            c.ask("list", &[], None, false, seconds(4.0), None)
                .unwrap()
                .is_some()
        );
        assert_eq!((c.is_ready(), c.unavailable()), (true, None));
    }

    /// A find that arrives while serve is starting waits for its hello and asks it, however many arrive at once.
    #[test]
    fn finds_wait_for_a_starting_serve() {
        let f = fake(Serve {
            first: "sleep 1",
            ..SERVE
        });
        let c = f.client();
        let started = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| assert_eq!(find(&c).unwrap(), found()));
            }
        });
        assert!(
            started.elapsed() >= seconds(0.9),
            "answered before serve said hello"
        );
        assert_eq!((f.starts().len(), f.requests().len()), (1, 3));
    }

    #[test]
    fn a_find_ends_with_its_own_time_while_serve_starts() {
        let f = fake(Serve {
            first: "sleep 5",
            ..SERVE
        });
        let c = f.client();
        let started = Instant::now();
        let e = error(c.find(&[], seconds(1.5), None));
        assert_eq!(e, "vani jobs find did not finish within 1 s");
        assert!(started.elapsed() < seconds(4.0));
        assert!(f.requests().is_empty(), "serve was asked before its hello");
        assert_eq!(f.starts().len(), 1);
    }

    /// The app's views do not wait for a starting serve: the command answers.
    #[test]
    fn ask_does_not_wait_for_a_starting_serve() {
        let f = fake(Serve {
            first: "sleep 10",
            ..SERVE
        });
        let c = f.client();
        let started = Instant::now();
        for _ in 0..2 {
            assert_eq!(
                c.ask("list", &[], None, false, seconds(8.0), None).unwrap(),
                None
            );
        }
        assert!(started.elapsed() < seconds(5.0) && !c.is_ready());
        eventually("ask began no start", || f.starts().len() == 1);
    }

    /// Serves that die before their hello are not waited on: two starts, then serve is not started again.
    #[test]
    fn serve_is_started_at_most_twice() {
        let f = fake(Serve {
            first: "sleep 0.1; exit 1",
            ..SERVE
        });
        let c = f.client();
        for _ in 0..3 {
            let started = Instant::now();
            assert_eq!(find(&c).unwrap(), None);
            assert!(
                started.elapsed() < seconds(3.5),
                "waited past serve's death"
            );
            assert_eq!(find(&c).unwrap(), None, "within the backoff");
            back_off();
        }
        assert_eq!(f.starts().len(), JobsServeClient::MAX_STARTS);
        assert!(c.unavailable().unwrap().contains("stopped twice"));
    }

    #[test]
    fn a_serve_killed_between_requests_is_started_once_more() {
        let f = fake(SERVE);
        let c = f.ready();
        for start in 1..=2 {
            assert_eq!(find(&c).unwrap(), found(), "start {start}");
            unsafe { libc::kill(f.pid(), libc::SIGKILL) };
            let answered = c.answered();
            assert_eq!(find(&c).unwrap(), None, "a dead serve answered");
            assert_eq!((c.answered(), f.starts().len()), (answered, start));
            back_off();
        }
        assert_eq!(find(&c).unwrap(), None);
        assert!(c.unavailable().is_some() && !c.is_ready());
    }

    /// A read serve died with runs the command; a write may have been made, so it is an error.
    #[test]
    fn a_serve_that_dies_with_a_request_open() {
        let f = fake(Serve {
            on_request: "exit 1",
            ..SERVE
        });
        let c = f.ready();
        assert_eq!(find(&c).unwrap(), None);
        assert_eq!((c.answered(), f.requests().len()), (0, 1));
        back_off();
        c.start();
        eventually("serve was not started again", || c.is_ready());
        let e = error(c.ask(
            "mark",
            &args(&["gh:a:1", "saved"]),
            None,
            true,
            seconds(4.0),
            None,
        ));
        assert!(
            e.contains("did not settle (vani jobs serve stopped before it answered)"),
            "{e}"
        );
    }

    /// The Go host stops answering with a read and a mark open: the read runs the command, the mark says that it did
    /// not settle and is not made again, and the next serve is this program as a child.
    #[test]
    fn a_host_that_fails_is_replaced_by_a_child() {
        let f = fake(SERVE);
        let bridge = crate::bridge::Bridge::new();
        let host = {
            let bridge = Arc::clone(&bridge);
            std::thread::spawn(move || {
                let go = || Ok(());
                let session = bridge.next_session(&go).unwrap().unwrap();
                let mut taken = Vec::new();
                while taken.len() < 2 {
                    let line = bridge.next_request(session.id, &go).unwrap().unwrap();
                    let request: Value = serde_json::from_slice(&line).unwrap();
                    match hello(&request, 1, ALL) {
                        Some(hello) => {
                            bridge
                                .answer(session.id, hello.to_string().as_bytes(), &go)
                                .unwrap();
                        }
                        None => taken.push(request["op"].as_str().unwrap().to_owned()),
                    }
                }
                bridge.host_gone();
                taken.sort();
                taken
            })
        };
        let launcher = launcher_for(&f.vani, Some(&f.vani), Some(Arc::clone(&bridge)));
        let c =
            JobsServeClient::new_with_launcher(&f.vani, None, None, false, Arc::clone(&launcher));
        c.start();
        eventually("the host never said hello", || c.is_ready());
        assert!(f.starts().is_empty(), "a child was started beside the host");

        let mark = {
            let c = Arc::clone(&c);
            let args = args(&["gh:a:1", "saved"]);
            std::thread::spawn(move || c.ask("mark", &args, None, true, seconds(10.0), None))
        };
        assert_eq!(find(&c).unwrap(), None);
        let e = error(mark.join().unwrap());
        assert!(
            e.contains("did not settle (vani jobs serve stopped before it answered)"),
            "{e}"
        );
        assert_eq!(host.join().unwrap(), ["find", "mark"]);

        back_off();
        assert_eq!(find(&c).unwrap(), found());
        assert_eq!(
            (f.starts().len(), f.requests().len()),
            (1, 1),
            "the mark was made again"
        );
        bridge.shut_down();
        assert!(c.stop_and_wait(vani_process::TERMINATION_GRACE));
        let key = ServeKey {
            binary: f.vani.clone(),
            environment: Default::default(),
        };
        assert!(launcher(&key).is_err(), "a closed window started a serve");
    }

    /// E_BUSY is asked once more after a pause; busy again, the command answers. Never a loop.
    #[test]
    fn a_busy_serve_is_asked_a_find_once_more() {
        let once = format!("if [ $n = 1 ]; then {BUSY}; else {REPLY}; fi");
        for (on_request, answer) in [(once.as_str(), found()), (BUSY, None)] {
            let f = fake(Serve {
                on_request,
                ..SERVE
            });
            assert_eq!(find(&f.client()).unwrap(), answer);
            assert_eq!(f.requests().len(), 2);
        }
    }

    /// Whatever is longer than serve reads is not sent.
    #[test]
    fn an_oversized_request_is_not_sent() {
        let f = fake(SERVE);
        let c = f.ready();
        let long = "k".repeat(JobsServeClient::MAX_REQUEST_BYTES);
        assert_eq!(
            c.ask("export", &[], Some(&long), true, seconds(4.0), None)
                .unwrap(),
            None
        );
        assert!(f.requests().is_empty());
        assert_eq!(find(&c).unwrap(), found());
    }

    /// Each request on its own line, whole, however many threads ask, and each gets its own answer.
    #[test]
    fn requests_made_at_once_are_not_mixed() {
        let echo = r#"printf '{"id":"%s","ok":true,"result":"%s"}\n' "$id" "$(printf '%s' "$line" | sed -n 's/.*"args":\["\([^"]*\)".*/\1/p')""#;
        let f = fake(Serve {
            on_request: echo,
            ..SERVE
        });
        let c = f.ready();
        std::thread::scope(|s| {
            for i in 0..16 {
                let c = &c;
                s.spawn(move || {
                    let mine = format!("{i}-{}", "x".repeat(20_000));
                    let answer = c.ask(
                        "show",
                        std::slice::from_ref(&mine),
                        None,
                        false,
                        seconds(20.0),
                        None,
                    );
                    let want = JobsServeClientAnswer::Reply(format!("\"{mine}\"").into_bytes());
                    assert!(answer.unwrap() == Some(want), "{i}");
                });
            }
        });
        assert_eq!(c.answered(), 16);
    }

    // Read your writes.

    /// After a write outside serve the next find carries --fresh, and only that one; two writes need one.
    #[test]
    fn a_find_after_a_write_asks_for_a_fresh_view() {
        let f = fake(SERVE);
        let c = f.client();
        for writes in [0, 1, 0, 2, 0] {
            (0..writes).for_each(|_| c.ledger_written());
            assert_eq!(find(&c).unwrap(), found());
        }
        assert_eq!(f.fresh(), [false, true, false, true, false]);
    }

    /// Only an answer covers a write: a busy serve, a refusal and a failure leave the next find fresh. A
    /// refusal and a failure are the find's answer, so the command never runs for them.
    #[test]
    fn a_find_not_answered_leaves_the_next_one_fresh() {
        let failed = |message: &str| {
            Some(JobsServeClientAnswer::Failed {
                message: message.into(),
            })
        };
        for (on_request, answer, asked) in [
            (BUSY, None, 4),
            (BAD, failed("fake"), 2),
            (FAILED, failed("jobs find: read the ledger: fake"), 2),
        ] {
            let f = fake(Serve {
                on_request,
                ..SERVE
            });
            let c = f.client();
            c.ledger_written();
            assert_eq!(find(&c).unwrap(), answer);
            assert_eq!(find(&c).unwrap(), answer);
            assert_eq!(f.fresh(), vec![true; asked]);
        }
    }

    // A serve that does not read, or is slow.

    /// A find whose request cannot be written (serve stopped reading and its stdin is full) ends by its
    /// deadline, as does one queued behind that write: serve is taken as hung and ended, and later finds
    /// follow the rules for a serve that died.
    #[test]
    fn a_serve_that_stopped_reading_is_taken_as_hung() {
        let f = fake(Serve {
            greeted: "exec sleep 30",
            ..SERVE
        });
        let c = f.ready();
        let pid = f.pid();
        let timed = |url: &str, timeout: f64| {
            let started = Instant::now();
            let e = error(c.find(&args(&["--url", url]), seconds(timeout), None));
            assert!(started.elapsed() < seconds(timeout + 1.0), "{e}");
            assert_eq!(
                e,
                format!("vani jobs find did not finish within {} s", timeout as u64)
            );
        };
        std::thread::scope(|s| {
            s.spawn(|| timed(&"a".repeat(1 << 20), 2.0)); // far past a pipe's buffer
            std::thread::sleep(seconds(0.3)); // the first write fills the pipe and blocks
            s.spawn(|| timed(PAGE, 0.5));
        });
        eventually("the serve that stopped reading was left running", || {
            !exists(pid)
        });
        assert_eq!(find(&c).unwrap(), None, "within the backoff");
        assert_eq!(f.starts().len(), 1);
        back_off();
        let _ = c.find(&[], seconds(0.5), None);
        assert_eq!(f.starts().len(), 2);
    }

    /// A serve that is slow to answer but still reads its stdin is not taken as hung.
    #[test]
    fn a_slow_serve_that_still_reads_is_not_stopped() {
        let f = fake(Serve {
            on_request: &format!("sleep 2; {REPLY}"),
            ..SERVE
        });
        let c = f.ready();
        let pid = f.pid();
        assert!(error(c.find(&[], seconds(0.5), None)).contains("did not finish within"));
        assert!(c.find(&[], seconds(8.0), None).unwrap().is_some());
        assert_eq!((f.pid(), f.starts().len(), c.unavailable()), (pid, 1, None));
    }

    /// A line past what is read ends serve: nothing after it could be told from it.
    #[test]
    fn a_line_over_the_limit_ends_the_transport() {
        let f = fake(Serve {
            first: "head -c 5000 /dev/zero | tr '\\0' x; echo; echo short",
            ..SERVE
        });
        let key = ServeKey {
            binary: f.vani.clone(),
            environment: vani_process::environment(None, None, None, None)
                .into_iter()
                .collect(),
        };
        let child = ChildTransport::launch(&key).unwrap();
        assert_eq!(child.next_line(1000), None);
        eventually("serve was left running", || !exists(child.pid()));
        assert_eq!(child.send_line(b"{}", seconds(1.0)), Err(SendError::Closed));
        let child = ChildTransport::launch(&key).unwrap();
        assert_eq!(child.next_line(5000).unwrap().len(), 5000);
        assert_eq!(child.next_line(5000).unwrap(), b"short");
        child.close();
        assert_eq!(child.next_line(5000), None);
        assert!(
            !exists(child.pid()),
            "the end was told before serve had exited"
        );
    }

    #[test]
    fn a_vani_that_cannot_be_started_is_a_death() {
        let c = JobsServeClient::new(Path::new("/nonexistent/vani"), None, None, false);
        assert_eq!(find(&c).unwrap(), None);
        assert_eq!((c.unavailable(), lock(&c.state).starts), (None, 1));
        assert!(lock(&c.state).died_at.is_some());
    }

    // The serve's end.

    /// Serve's stdin is closed and it exits by itself, even with another child of this process alive that
    /// could have inherited the pipe.
    #[test]
    fn a_stop_ends_serve_through_its_stdin() {
        let f = fake(SERVE);
        let c = f.ready();
        let mut sibling = Command::new("sleep").arg("10").spawn().unwrap();
        assert!(c.stop_and_wait(TERMINATION_GRACE));
        assert_eq!(f.lines("eof").len(), 1, "serve was signalled, not asked");
        assert!(!exists(f.pid()), "serve outlived the stop");
        assert!(sibling.try_wait().unwrap().is_none());
        sibling.kill().unwrap();
        sibling.wait().unwrap();
        assert!(c.stop_and_wait(TERMINATION_GRACE), "nothing left to stop");
    }

    /// A caller waiting on a serve that is stopped is told at once, not when its time runs out.
    #[test]
    fn a_stop_lets_go_of_waiting_requests() {
        let f = fake(Serve {
            on_request: "sleep 1",
            ..SERVE
        });
        let c = f.ready();
        std::thread::scope(|s| {
            let waiting = s.spawn(|| c.find(&[], seconds(20.0), None));
            eventually("serve was not asked", || !f.requests().is_empty());
            c.stop();
            assert_eq!(waiting.join().unwrap().unwrap(), None);
        });
    }

    #[test]
    fn a_serve_that_ignores_its_stdin_is_terminated() {
        let f = fake(Serve {
            last: "while :; do sleep 0.1; done",
            ..SERVE
        });
        let c = f.ready();
        assert!(c.stop_and_wait(TERMINATION_GRACE));
        assert_eq!(f.lines("eof").len(), 1);
        assert!(!exists(f.pid()));
    }

    /// A serve that ignores SIGTERM too is not killed: the wait gives up within its bound and says so.
    #[test]
    fn a_serve_that_ignores_sigterm_is_reported_not_killed() {
        let f = fake(Serve {
            last: "trap '' TERM; while :; do sleep 0.1; done",
            ..SERVE
        });
        let c = f.ready();
        let started = Instant::now();
        assert!(
            !c.stop_and_wait(TERMINATION_GRACE),
            "a serve still running was reported gone"
        );
        assert!(started.elapsed() < seconds(3.0));
        std::thread::sleep(seconds(0.5));
        assert!(exists(f.pid()), "serve was killed");
    }

    /// A request whose write is blocked on a serve that stopped reading does not hold up a stop, and is released.
    #[test]
    fn a_stop_is_bounded_while_a_write_is_blocked() {
        for waits in [true, false] {
            let f = fake(Serve {
                greeted: "exec sleep 30",
                ..SERVE
            });
            let c = f.ready();
            std::thread::scope(|s| {
                let blocked = s.spawn(|| c.find(&["a".repeat(1 << 20)], seconds(60.0), None));
                std::thread::sleep(seconds(0.5)); // the write fills the pipe and blocks
                assert!(!blocked.is_finished(), "the write did not block");
                let started = Instant::now();
                if waits {
                    assert!(c.stop_and_wait(TERMINATION_GRACE));
                } else {
                    c.stop();
                }
                assert!(started.elapsed() < seconds(2.0), "past the stop's bound");
                eventually("the serve outlived the stop", || !exists(f.pid()));
                assert_eq!(blocked.join().unwrap().unwrap(), None);
            });
        }
    }

    // The process's one serve.

    /// One test at a time has it, and leaves none running and starts allowed again.
    struct Only(#[allow(dead_code)] MutexGuard<'static, ()>);

    fn only() -> Only {
        static ONE: Mutex<()> = Mutex::new(());
        Only(lock(&ONE))
    }

    impl Drop for Only {
        fn drop(&mut self) {
            JobsServeClient::stop_shared(TERMINATION_GRACE, false);
            JobsServeClient::clear_exiting();
        }
    }

    fn shared(f: &Fake, state: &str) -> Arc<JobsServeClient> {
        JobsServeClient::shared(&f.vani, None, Some(state), true)
    }

    /// Asking for other settings replaces the serve; a client a caller still holds starts no serve that
    /// nothing would track.
    #[test]
    fn a_replaced_client_starts_no_serve() {
        let _only = only();
        let f = fake(SERVE);
        let old = shared(&f, "/one");
        assert!(Arc::ptr_eq(&old, &shared(&f, "/one")));
        assert_eq!(find(&old).unwrap(), found());
        let new = shared(&f, "/two");
        eventually("the old serve was not asked to exit", || {
            f.lines("eof").len() == 1
        });
        old.start();
        assert_eq!(find(&old).unwrap(), None);
        assert!(old.unavailable().unwrap().contains("replaced"));
        assert_eq!(find(&new).unwrap(), found());
        assert_eq!(f.starts(), ["/one", "/two"]);
    }

    /// Once the process has begun stopping serve to exit, neither a client handed out before nor one asked
    /// for after starts another.
    #[test]
    fn no_serve_starts_once_the_process_is_exiting() {
        let _only = only();
        let f = fake(SERVE);
        let held = shared(&f, "/s");
        assert_eq!(find(&held).unwrap(), found());
        let pid: i32 = f.lines("pids")[0].parse().unwrap();
        assert!(JobsServeClient::stop_shared(TERMINATION_GRACE, true));
        assert!(!exists(pid));
        let after = shared(&f, "/s");
        for c in [&held, &after] {
            c.start();
            assert_eq!(find(c).unwrap(), None);
            assert!(c.unavailable().unwrap().contains("exiting"));
        }
        JobsServeClient::warm_shared(&f.vani, None, Some("/s"), true);
        std::thread::sleep(seconds(0.5));
        assert_eq!(f.starts().len(), 1);
    }

    /// A warm-up holding settings read before a change neither stops the serve started since for the new
    /// ones nor starts one for the old. With none current, it starts the one its settings name.
    #[test]
    fn a_stale_warm_up_does_not_replace_the_current_serve() {
        let _only = only();
        let f = fake(Serve {
            first: "sleep 0.5",
            ..SERVE
        });
        let current = shared(&f, "/new");
        assert_eq!(find(&current).unwrap(), found());
        JobsServeClient::warm_shared(&f.vani, None, Some("/old"), true);
        std::thread::sleep(seconds(0.5));
        assert_eq!(
            (f.starts(), f.lines("eof").len()),
            (vec!["/new".to_owned()], 0)
        );
        assert_eq!(
            (find(&current).unwrap(), current.unavailable()),
            (found(), None)
        );
        assert!(JobsServeClient::stop_shared(TERMINATION_GRACE, false));
        let started = Instant::now();
        JobsServeClient::warm_shared(&f.vani, None, Some("/old"), true);
        assert!(
            started.elapsed() < seconds(0.4),
            "the warm-up waited for serve"
        );
        eventually("the warm-up started nothing", || {
            f.starts() == ["/new", "/old"]
        });
        assert_eq!(find(&shared(&f, "/old")).unwrap(), found());
        assert_eq!(f.starts().len(), 2);
    }

    /// In the agent, a serve that does not offer find is of no use: it is stopped at its hello and not
    /// started again.
    #[test]
    fn a_find_only_client_stops_a_serve_that_does_not_offer_find() {
        let _only = only();
        let f = fake(Serve {
            ops: VIEWS,
            ..SERVE
        });
        let c = shared(&f, "/s");
        assert_eq!(find(&c).unwrap(), None);
        let pid: i32 = f.lines("pids")[0].parse().unwrap();
        eventually("the serve without find was left running", || !exists(pid));
        back_off();
        c.start();
        assert_eq!(find(&c).unwrap(), None);
        assert_eq!((f.starts().len(), f.requests().len()), (1, 0));
    }

    // The real vani, over a synthetic ledger.

    struct Real {
        _dir: tempfile::TempDir,
        vani: PathBuf,
        config: String,
        state: PathBuf,
    }

    fn event(key: &str, url: &str, at: &str) -> String {
        json!({
            "v": 1, "at": at, "key": key, "status": "digested", "reason": "new",
            "posting": {"key": key, "ats": "gh", "company": "Acme", "title": format!("Engineer {key}"),
                "description": "Go and Rust on Kubernetes. Pay: $150,000 - $200,000 per year.", "url": url, "seen_at": at},
            "annotations": {"triage.role_fit": "strong_fit"},
        })
        .to_string()
            + "\n"
    }

    fn real() -> Option<Real> {
        let vani = real_vani()?;
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join("ledger")).unwrap();
        // No config there, so vani's defaults: never the owner's.
        let config = dir
            .path()
            .join("absent/config.json")
            .to_str()
            .unwrap()
            .to_owned();
        let real = Real {
            _dir: dir,
            vani,
            config,
            state,
        };
        real.append("gh:acme:1", PAGE, "2026-10-10T12:00:00Z");
        Some(real)
    }

    impl Real {
        fn state(&self) -> Option<&str> {
            self.state.to_str()
        }
        fn append(&self, key: &str, url: &str, at: &str) {
            let events = self.state.join("ledger/events.jsonl");
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(events)
                .unwrap();
            file.write_all(event(key, url, at).as_bytes()).unwrap();
        }
        /// A client whose vani never reads the owner's key.
        fn client(&self) -> Arc<JobsServeClient> {
            let launcher: ServeLauncher = Arc::new(|key| {
                let mut key = key.clone();
                key.environment
                    .insert("VANI_NO_KEYCHAIN".into(), "1".into());
                Ok(ChildTransport::launch(&key)?)
            });
            JobsServeClient::new_with_launcher(
                &self.vani,
                Some(&self.config),
                self.state(),
                false,
                launcher,
            )
        }
        /// What the command itself prints for the same request.
        fn command(&self, op: &str, args: &[&str]) -> Value {
            let words = [&["jobs", op, "--json"], args].concat();
            let keyless = BTreeMap::from([("VANI_NO_KEYCHAIN".to_owned(), "1".to_owned())]);
            let (config, state) = (Some(self.config.as_str()), self.state());
            let sixty = seconds(60.0);
            let reply = vani_process::call_raw(
                &self.vani,
                &words,
                config,
                state,
                None,
                sixty,
                16 << 20,
                "",
                &keyless,
            );
            serde_json::from_slice(&reply.unwrap()).unwrap()
        }
    }

    fn value(answer: Option<JobsServeClientAnswer>) -> Value {
        match answer {
            Some(JobsServeClientAnswer::Reply(reply)) => serde_json::from_slice(&reply).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_real_serve_answers_as_the_command() {
        let Some(real) = real() else { return };
        for i in 2..12 {
            real.append(
                &format!("gh:co{}:{i}", i % 3),
                &format!("https://x.example/{i}"),
                "2026-10-11T12:00:00Z",
            );
        }
        let c = real.client();
        c.start();
        let deadline = Instant::now() + seconds(60.0);
        while !c.is_ready() {
            assert!(Instant::now() < deadline, "no hello: {:?}", c.unavailable());
            std::thread::sleep(Duration::from_millis(20));
        }
        let served = lock(&c.state).served.clone();
        for op in JobsServeClient::OPS {
            assert!(served.contains(op), "the real serve does not offer {op}");
        }
        for (op, words) in [
            ("list", &["--view", "new"][..]),
            ("list", &["--view", "all", "--sort", "company"]),
            ("stats", &["--view", "new"]),
            ("gaps", &["--view", "new"]),
            ("show", &["gh:acme:1"]),
        ] {
            let served = c
                .ask(op, &args(words), None, false, seconds(60.0), None)
                .unwrap();
            assert_eq!(value(served), real.command(op, words), "{op} {words:?}");
        }
        let missing = c
            .ask(
                "show",
                &args(&["gh:nope:1"]),
                None,
                false,
                seconds(60.0),
                None,
            )
            .unwrap();
        assert!(
            matches!(missing, Some(JobsServeClientAnswer::Failed { .. })),
            "{missing:?}"
        );
        let marked = c
            .ask(
                "mark",
                &args(&["gh:acme:1", "saved"]),
                None,
                true,
                seconds(60.0),
                None,
            )
            .unwrap();
        assert_eq!(value(marked)["mark"], "saved");
        assert_eq!(real.command("show", &["gh:acme:1"])["mark"], "saved");
        assert!(
            c.stop_and_wait(TERMINATION_GRACE),
            "the real serve outlived its stop"
        );
    }

    #[test]
    fn the_real_serve_reads_the_agents_writes() {
        let Some(real) = real() else { return };
        let c = real.client();
        let find = |url: &str| c.find(&args(&["--url", url]), seconds(60.0), None).unwrap();
        let first = value(find(PAGE));
        assert_eq!(
            (&first["job"]["key"], &first),
            (&json!("gh:acme:1"), &real.command("find", &["--url", PAGE]))
        );
        let added = "https://boards.greenhouse.io/acme/jobs/2";
        assert_eq!(value(find(added))["matches"], 0);
        real.append("gh:acme:2", added, "2026-10-11T12:00:00Z");
        c.ledger_written();
        assert_eq!(
            value(find(added))["job"]["key"],
            "gh:acme:2",
            "the find after the write did not see it"
        );
        // Refused by Go's own reading of the URL: the answer, not a reason to run the command.
        let refused = find("https://x.example/a%zz");
        let Some(JobsServeClientAnswer::Failed { message }) = refused else {
            panic!("{refused:?}")
        };
        assert!(message.contains("not a usable http(s) URL"), "{message}");
    }
}

#[test]
fn only_this_very_program_is_served_through_the_bridge() {
    let dir = tempfile::tempdir().unwrap();
    let (this, other) = (dir.path().join("vani"), dir.path().join("other"));
    std::fs::write(&this, "").unwrap();
    std::fs::write(&other, "").unwrap();
    let bridge = crate::bridge::Bridge::new();
    let sessions = |binary: &Path, program: Option<&Path>| {
        let before = bridge.open_sessions();
        let key = crate::bridge::ServeKey {
            binary: binary.to_owned(),
            environment: Default::default(),
        };
        let _serve = launcher_for(binary, program, Some(Arc::clone(&bridge)))(&key);
        bridge.open_sessions() - before
    };
    assert_eq!(sessions(&this, Some(&this)), 1);
    assert_eq!(
        sessions(&other, Some(&this)),
        0,
        "a vani the settings name answers for itself"
    );
    assert_eq!(sessions(&this, None), 0);
    assert_eq!(
        sessions(&dir.path().join("gone"), Some(&dir.path().join("gone"))),
        0
    );
}
