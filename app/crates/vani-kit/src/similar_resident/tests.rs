// SimilarResidentTests, against a fake vani: the resident answers and is kept; every failure falls back
// to the one-shot once, within the same budget; a process that does not answer by the hard limit is
// killed and the next request starts a fresh one; a replaced binary is never asked; the off switch; and
// the process ends with its owner. No model is loaded: the fake is a shell script.

use serde_json::json;

use super::*;

#[test]
fn only_an_explicit_false_turns_it_off() {
    for on in [
        None,
        Some(json!(true)),
        Some(json!("no")),
        Some(json!(0)),
        Some(json!(null)),
    ] {
        assert!(SimilarResident::is_enabled(on.as_ref()), "{on:?}");
    }
    assert!(!SimilarResident::is_enabled(Some(&json!(false))));
}

/// The hello this client accepts, and the ones it does not.
#[test]
fn hello_problems() {
    let hello = |l: &str| SimilarResident::hello_problem(l.as_bytes());
    assert_eq!(
        hello(r#"{"id":"hello","ok":true,"result":{"protocol":1,"ops":["hello","similar"]}}"#),
        None
    );
    for bad in [
        r#"{"id":"hello","ok":true,"result":{"protocol":2,"ops":["similar"]}}"#,
        r#"{"id":"hello","ok":true,"result":{"protocol":1,"ops":["hello"]}}"#,
        r#"{"id":"hello","ok":true,"result":{"protocol":1}}"#,
        r#"{"id":"hello","ok":false,"error":{"code":"E_BAD_REQUEST","message":"x"}}"#,
        r#"{"id":"hello","ok":true,"result":{"protocol":"1","ops":["similar"]}}"#,
        "not json",
        "[]",
        "",
    ] {
        assert!(hello(bad).is_some(), "{bad}");
    }
}

/// A newline-terminated line over MAX_LINE_BYTES, read whole in one go, is never handed on as a line.
#[test]
fn an_oversized_complete_line_is_never_handed_on() {
    let soon = || Instant::now() + Duration::from_secs(1);
    let long = "x".repeat(SimilarResident::MAX_LINE_BYTES + 1);
    let most = "y".repeat(SimilarResident::MAX_LINE_BYTES);
    for (payload, want) in [
        (
            format!("{{\"id\":\"a\"}}\n{long}\n{{\"id\":\"b\"}}\n"),
            SimilarResidentLinesNext::TooLong,
        ),
        (
            format!("{{\"id\":\"a\"}}\n{long}"),
            SimilarResidentLinesNext::TooLong,
        ),
        (
            format!("{{\"id\":\"a\"}}\n{most}\n"),
            SimilarResidentLinesNext::Line(most.into_bytes()),
        ),
        (
            "{\"id\":\"a\"}\n{\"id\":\"b\"".to_owned(),
            SimilarResidentLinesNext::Eof,
        ),
    ] {
        let lines = SimilarResidentLines::new();
        SimilarResident::read(&mut payload.as_bytes(), &lines);
        let first = SimilarResidentLinesNext::Line(br#"{"id":"a"}"#.to_vec());
        assert_eq!(lines.next(soon(), "a"), first, "the first line was lost");
        assert!(lines.next(soon(), "b") == want);
    }
}

#[test]
fn an_earlier_requests_late_line_is_dropped_and_the_first_end_is_kept() {
    let lines = SimilarResidentLines::new();
    let late = Instant::now() + Duration::from_millis(20);
    assert_eq!(lines.next(late, "s2"), SimilarResidentLinesNext::TimedOut);
    lines.push(br#"{"id":"s1","ok":true}"#.to_vec());
    lines.push(br#"{"id":"s2","ok":true}"#.to_vec());
    let mine = SimilarResidentLinesNext::Line(br#"{"id":"s2","ok":true}"#.to_vec());
    assert_eq!(lines.next(late, "s2"), mine);
    lines.finish(SimilarResidentLinesNext::TooLong);
    lines.finish(SimilarResidentLinesNext::Eof);
    assert_eq!(lines.next(late, "s3"), SimilarResidentLinesNext::TooLong);
}

#[cfg(unix)]
mod process {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::super::*;
    use super::json;
    use crate::similar_labels::tests::write_script;
    use crate::similar_labels::{
        PROCESS_SECONDS, SimilarBackend, SimilarLabels, SimilarLabelsOptions, SimilarOpTiming,
        SimilarOpTimingVia, VANI_SECONDS,
    };

    /// The shared registry is one per process, so its tests take turns.
    static REGISTRY: Mutex<()> = Mutex::new(());

    const REPLY: &str = r#"{"available":true,"model":"m","split":1,"private":true,"pairs":[{"a":0,"b":1,"cos":0.93,"tier":"possible"}]}"#;

    /// As `answers serve` it appends its pid to `pids` and its arguments to
    /// `serveargs`, answers hello as the file `hello` says (ok, held: once the file `hellorelease` exists, stubborn: ignores SIGTERM and
    /// stays a while after its stdin closes, mute: never answers and is as stubborn, proto2, nosimilar, die), and each similar request as the file `mode` says
    /// at that moment (answer, held: once the file `release` exists, die, hangterm, malformed, error,
    /// restart), appending the request line to `requests`; its first answer says warm false, the later ones true. As `answers similar` it
    /// appends its arguments to `oneshots` and prints the reply.
    const SCRIPT: &str = r#"#!/bin/sh
# fake vani version @VERSION@
d='@DIR@'
answer() { printf '{"id":"%s","ok":true,"result":%s,"warm":%s}\n' "$id" '@REPLY@' "$w"; }
hi() { printf '{"id":"%s","ok":true,"result":{"protocol":%s,"ops":[%s],"idle_exit_ms":120000}}\n' "$id" "$1" "$2"; }
if [ "$2" = serve ]; then
  echo $$ >> "$d/pids"
  printf '%s\n' "$*" >> "$d/serveargs"
  hello=$(cat "$d/hello" 2>/dev/null || echo ok)
  case "$hello" in stubborn|mute) trap '' TERM ;; esac
  n=0
  while IFS= read -r line; do
    id=$(printf '%s' "$line" | sed -n 's/^{"id":"\([^"]*\)".*/\1/p')
    case "$line" in
      *'"op":"hello"'*)
        case "$hello" in
          ok|stubborn) hi 1 '"hello","similar"' ;;
          mute) ;;
          held) while [ ! -f "$d/hellorelease" ]; do sleep 0.02; done; hi 1 '"hello","similar"' ;;
          proto2) hi 2 '"hello","similar"' ;;
          nosimilar) hi 1 '"hello"' ;;
          die) exit 1 ;;
        esac ;;
      *'"op":"similar"'*)
        printf '%s\n' "$line" >> "$d/requests"
        mode=$(cat "$d/mode" 2>/dev/null || echo answer)
        w=false; [ $n -gt 0 ] && w=true; n=$((n+1))
        case "$mode" in
          answer) answer ;;
          held) while [ ! -f "$d/release" ]; do sleep 0.05; done; answer ;;
          die) exit 1 ;;
          hangterm) trap '' TERM; exec sleep 30 ;;
          malformed) echo 'not json' ;;
          noreply) printf '{"id":"%s","ok":true}\n' "$id" ;;
          error) printf '{"id":"%s","ok":false,"error":{"code":"E_INTERNAL","message":"fake"}}\n' "$id" ;;
          restart) printf '{"id":"%s","ok":false,"error":{"code":"E_RESTART","message":"fake","retryable":true}}\n' "$id"; exit 0 ;;
        esac ;;
    esac
  done
  echo eof >> "$d/eof"
  case "$hello" in stubborn|mute) exec sleep 30 ;; esac
  exit 0
fi
printf '%s\n' "$*" >> "$d/oneshots"
cat > /dev/null
printf '%s\n' '@REPLY@'
"#;

    struct Fake(tempfile::TempDir);

    impl Fake {
        fn new() -> Self {
            let f = Self(tempfile::tempdir().unwrap());
            f.replace("1");
            f
        }

        fn replace(&self, version: &str) {
            let text = SCRIPT
                .replace("@VERSION@", version)
                .replace("@DIR@", self.0.path().to_str().unwrap())
                .replace("@REPLY@", REPLY);
            write_script(&self.vani(), &text);
        }

        fn vani(&self) -> PathBuf {
            self.0.path().join("vani")
        }

        fn set(&self, name: &str, value: &str) {
            std::fs::write(self.0.path().join(name), format!("{value}\n")).unwrap();
        }

        fn lines(&self, name: &str) -> Vec<String> {
            let text = std::fs::read_to_string(self.0.path().join(name)).unwrap_or_default();
            text.lines().map(str::to_owned).collect()
        }

        fn pids(&self) -> Vec<i32> {
            self.lines("pids")
                .iter()
                .filter_map(|p| p.parse().ok())
                .collect()
        }

        fn resident(&self) -> Arc<SimilarResident> {
            Arc::new(make(
                self.vani(),
                None,
                None,
                vani_process::TERMINATION_GRACE,
            ))
        }

        fn shared(&self, state: &str) -> Option<Arc<SimilarResident>> {
            SimilarResident::shared_with(&self.vani(), None, Some(state), make)
        }
    }

    /// `SimilarResident::new` without `vani_process::environment`, which the fake does not need.
    fn make(vani: PathBuf, _: Option<&str>, _: Option<&str>, grace: Duration) -> SimilarResident {
        let environment = [("PATH".to_owned(), "/usr/bin:/bin".to_owned())].into();
        SimilarResident::with_environment(vani, environment, grace)
    }

    fn r3() -> SimilarOpRequest {
        SimilarOpRequest {
            texts: ["value", "option one", "option two"]
                .map(str::to_owned)
                .into(),
            split: 1,
            is_private: true,
            min_cos: 0.0,
        }
    }

    fn labels(f: &Fake, timeout: Duration, resident: &Arc<SimilarResident>) -> SimilarLabels {
        let resident = Some(Arc::clone(resident));
        SimilarLabels::new(
            f.vani(),
            SimilarLabelsOptions {
                timeout,
                resident,
                ..Default::default()
            },
        )
    }

    fn timing(reply: &Map<String, Value>) -> SimilarOpTiming {
        SimilarOpTiming::from_value(reply.get("timing")).expect("a timing")
    }

    /// Asks once: whether the model was warm, or why there was no answer.
    fn ask(r: &SimilarResident, limit: Duration) -> Result<bool, String> {
        match r.ask(&r3(), VANI_SECONDS, Instant::now() + limit) {
            SimilarResidentOutcome::Answered(reply, warm) => {
                assert_eq!(
                    Value::Object(reply),
                    serde_json::from_str::<Value>(REPLY).unwrap()
                );
                Ok(warm)
            }
            SimilarResidentOutcome::Failed(why) => Err(why),
        }
    }

    #[track_caller]
    fn eventually(what: &str, within: Duration, ready: impl Fn() -> bool) {
        assert!(poll(within, || ready().then_some(())).is_some(), "{what}");
    }

    /// Gone and reaped: kill(pid, 0) succeeds on a zombie, so ESRCH is the proof.
    #[track_caller]
    fn assert_gone(pid: i32, within: Duration) {
        eventually("the process was left running", within, || {
            // SAFETY: signal 0 only asks whether the process exists.
            let sent = unsafe { libc::kill(pid, 0) };
            sent == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        });
    }

    const SECS5: Duration = Duration::from_secs(5);

    #[test]
    fn the_resident_answers_and_keeps_its_process() {
        let f = Fake::new();
        let resident = f.resident();
        let labels = labels(&f, PROCESS_SECONDS, &resident);
        for warm in [false, true, true] {
            let r = labels.similar(&r3());
            assert_eq!(r["available"], true, "{r:?}");
            assert_eq!(r["pairs"].as_array().unwrap().len(), 1);
            let t = timing(&r);
            assert_eq!((t.via, t.warm), (SimilarOpTimingVia::Resident, Some(warm)));
        }
        assert_eq!(f.pids().len(), 1, "one process answered every request");
        assert_eq!(resident.starts(), 1);
        assert_eq!(resident.pid(), Some(f.pids()[0] as u32));
        assert_eq!(f.lines("oneshots"), [""; 0], "no one-shot ran");
        assert_eq!(f.lines("serveargs"), ["answers serve --timeout 5s"]);
        // The request's params are exactly the one-shot's stdin.
        let sent = String::from_utf8(similar_labels::data(&r3())).unwrap();
        let want = [1, 2, 3].map(|i| format!(r#"{{"id":"s{i}","op":"similar","params":{sent}}}"#));
        assert_eq!(f.lines("requests"), want);
    }

    const FAILURES: [(&str, &str, &str); 8] = [
        ("die", "answer", "ended before its hello"),
        ("proto2", "answer", "speaks protocol 2; this app speaks 1"),
        ("nosimilar", "answer", "does not offer similar"),
        ("ok", "die", "ended before it answered"),
        ("ok", "malformed", "not a response"),
        ("ok", "noreply", "without a reply"),
        ("ok", "error", "refused the request (E_INTERNAL)"),
        ("ok", "restart", "refused the request (E_RESTART)"),
    ];

    #[test]
    fn each_failure_says_why_and_only_a_refusal_keeps_the_process() {
        for (hello, mode, needle) in FAILURES {
            let f = Fake::new();
            f.set("hello", hello);
            f.set("mode", mode);
            let r = f.resident();
            let why = ask(&r, PROCESS_SECONDS).unwrap_err();
            assert!(why.contains(needle), "{hello} {mode}: {why}");
            if mode == "error" {
                assert!(r.pid().is_some());
            } else {
                assert_eq!(r.pid(), None, "{hello} {mode}");
                assert_gone(f.pids()[0], SECS5);
            }
        }
        let missing = make("/nonexistent/vani".into(), None, None, SECS5);
        assert_eq!(
            ask(&missing, SECS5),
            Err("the vani binary could not be read".into())
        );
        assert_eq!(missing.starts(), 0);
    }

    /// Each way the resident can fail is answered by the one-shot, run once, and the timing says fallback.
    #[test]
    fn each_failure_falls_back_once_to_the_one_shot() {
        for (hello, mode, _) in FAILURES {
            let f = Fake::new();
            f.set("hello", hello);
            f.set("mode", mode);
            let r = labels(&f, PROCESS_SECONDS, &f.resident()).similar(&r3());
            assert_eq!(r["available"], true, "{hello} {mode}: {r:?}");
            let t = timing(&r);
            assert_eq!(
                (t.via, t.warm),
                (SimilarOpTimingVia::Fallback, None),
                "{hello} {mode}"
            );
            assert_eq!(f.lines("oneshots").len(), 1, "{hello} {mode}: one one-shot");
            assert!(f.lines("oneshots")[0].starts_with("answers similar --json --timeout "));
        }
        // A binary that cannot start: both fail, and the reply says the check did not run.
        let resident = Arc::new(make("/nonexistent/vani".into(), None, None, SECS5));
        let options = SimilarLabelsOptions {
            resident: Some(resident),
            ..Default::default()
        };
        let r = SimilarLabels::new("/nonexistent/vani".into(), options).similar(&r3());
        assert_eq!(r["available"], false);
        assert_eq!(timing(&r).via, SimilarOpTimingVia::Fallback);
    }

    /// A resident that has not answered by the hard limit is stopped even when it ignores SIGTERM, the reply comes at
    /// the limit, and the next request starts a fresh process.
    #[test]
    fn a_process_that_misses_the_hard_limit_is_killed_and_the_next_starts_fresh() {
        let f = Fake::new();
        f.set("mode", "hangterm");
        let labels = labels(&f, Duration::from_secs(2), &f.resident());
        let started = Instant::now();
        let r = labels.similar(&r3());
        let took = started.elapsed().as_secs_f64();
        assert!((1.9..3.0).contains(&took), "the reply came after {took} s");
        assert_eq!(
            r["available"], false,
            "no time was left for the one-shot: {r:?}"
        );
        assert!(
            r["reason"]
                .as_str()
                .unwrap()
                .ends_with("no time was left to run vani on its own")
        );
        assert_eq!(timing(&r).via, SimilarOpTimingVia::Fallback);
        assert_eq!(f.lines("oneshots").len(), 0);
        assert_gone(f.pids()[0], SECS5);
        f.set("mode", "answer");
        assert_eq!(
            timing(&labels.similar(&r3())).via,
            SimilarOpTimingVia::Resident
        );
        assert_eq!(f.pids().len(), 2, "a fresh process answered");
    }

    /// A request that finds another in flight is not queued behind it.
    #[test]
    fn a_request_is_never_queued_behind_another() {
        let f = Fake::new();
        let r = f.resident();
        ask(&r, PROCESS_SECONDS).unwrap();
        f.set("mode", "held");
        std::thread::scope(|s| {
            let first = s.spawn(|| ask(&r, PROCESS_SECONDS));
            eventually("the first request", SECS5, || {
                f.lines("requests").len() == 2
            });
            let started = Instant::now();
            let why = ask(&r, PROCESS_SECONDS).unwrap_err();
            assert!(why.contains("answering another request"), "{why}");
            assert!(started.elapsed() < Duration::from_millis(500));
            f.set("release", "go"); // the first is answered only now, after the second was checked
            assert_eq!(first.join().unwrap(), Ok(true));
        });
        ask(&r, PROCESS_SECONDS).expect("the next request is taken");
    }

    /// A process started from a binary that has since been replaced is never asked: the next request stops it and starts
    /// one from the new file, and the agent's sweep stops one that no request reaches.
    #[test]
    fn a_replaced_binary_is_never_asked() {
        let f = Fake::new();
        let r = f.resident();
        ask(&r, PROCESS_SECONDS).unwrap();
        r.stop_if_replaced();
        assert_eq!(
            r.pid(),
            Some(f.pids()[0] as u32),
            "the sweep stopped a process whose binary is the same"
        );
        f.replace("2");
        assert_eq!(
            ask(&r, PROCESS_SECONDS),
            Ok(false),
            "the new process had no model loaded"
        );
        assert_eq!(f.pids().len(), 2);
        assert_gone(f.pids()[0], SECS5);

        f.replace("3");
        r.stop_if_replaced();
        assert_gone(f.pids()[1], SECS5);
        assert_eq!(r.pid(), None);
    }

    /// stop(), or a sweep after the file was replaced, while a start waits for its hello: the started process is ended,
    /// never published, and the request fails.
    #[test]
    fn a_stop_or_sweep_during_a_start_ends_the_started_process() {
        for sweep in [false, true] {
            let f = Fake::new();
            f.set("hello", "held");
            let r = f.resident();
            std::thread::scope(|s| {
                let request = s.spawn(|| ask(&r, PROCESS_SECONDS));
                eventually("the start did not spawn", SECS5, || !f.pids().is_empty());
                if sweep {
                    f.replace("2");
                    r.stop_if_replaced();
                } else {
                    r.stop();
                }
                f.set("hellorelease", "go");
                let why = request.join().unwrap().unwrap_err();
                assert!(why.contains("stopped while it started"), "{why}");
            });
            assert_eq!(
                r.pid(),
                None,
                "a process started before the stop was published after it"
            );
            assert_gone(f.pids()[0], SECS5);
        }
    }

    /// A stop() or a sweep that lands after ask() took the request and before its start began is seen: the process
    /// started after it is ended, never published. Neither retires the resident: the next request starts afresh.
    #[test]
    fn a_stop_or_sweep_before_the_start_begins_is_seen() {
        for sweep in [false, true] {
            let f = Arc::new(Fake::new());
            let r = f.resident();
            let (weak, fake) = (Arc::downgrade(&r), Arc::clone(&f));
            *locked(&r.before_start) = Some(Arc::new(move || {
                let r = weak.upgrade().unwrap();
                if sweep {
                    fake.replace("2");
                    r.stop_if_replaced();
                } else {
                    r.stop();
                }
            }));
            let why = ask(&r, PROCESS_SECONDS).unwrap_err();
            *locked(&r.before_start) = None;
            assert!(why.contains("stopped while it started"), "{why}");
            assert_eq!(r.pid(), None);
            assert_gone(f.pids()[0], SECS5);
            ask(&r, PROCESS_SECONDS).expect("a plain stop retired the resident");
            assert_eq!(f.pids().len(), 2);
        }
    }

    /// A start whose hello never comes fails by the hard limit, not two graces after it: the process, which ignores both
    /// its stdin closing and SIGTERM, is ended on a thread of its own, and is gone once the graces have run.
    #[test]
    fn a_failed_start_returns_by_the_hard_limit() {
        let f = Fake::new();
        f.set("hello", "mute");
        let r = f.resident();
        let limit = Duration::from_millis(800);
        let started = Instant::now();
        let why = ask(&r, limit).unwrap_err();
        let took = started.elapsed();
        assert!(why.contains("did not say hello by the hard limit"), "{why}");
        assert!(
            took < limit + Duration::from_millis(400),
            "held the caller {took:?}"
        );
        assert_eq!(r.pid(), None);
        assert_gone(f.pids()[0], SECS5);
    }

    #[test]
    fn a_dropped_resident_ends_its_process() {
        let f = Fake::new();
        let r = f.resident();
        ask(&r, PROCESS_SECONDS).unwrap();
        drop(r);
        assert_gone(f.pids()[0], Duration::from_millis(500));
        assert_eq!(
            f.lines("eof"),
            ["eof"],
            "it was asked to exit by its stdin closing"
        );
    }

    /// The agent's stop before it exits ends the shared resident (stdin closed, then signals) and starts none again;
    /// asking for other paths stops the old one.
    #[test]
    fn the_shared_process_ends_with_its_owner() {
        let _turn = locked(&REGISTRY);
        SimilarResident::clear_exiting();
        let f = Fake::new();
        let r = f.shared("/tmp/0").unwrap();
        assert!(
            Arc::ptr_eq(&r, &f.shared("/tmp/0").unwrap()),
            "one per binary and paths"
        );
        ask(&r, PROCESS_SECONDS).unwrap();
        SimilarResident::stop_shared(true, true);
        assert_gone(f.pids()[0], Duration::from_millis(500));
        assert_eq!(
            f.lines("eof"),
            ["eof"],
            "it was asked to exit by its stdin closing"
        );
        assert!(
            f.shared("/tmp/0").is_none(),
            "a resident started after the stop"
        );

        SimilarResident::clear_exiting();
        let a = f.shared("/tmp/a").unwrap();
        ask(&a, PROCESS_SECONDS).unwrap();
        let b = f.shared("/tmp/b").unwrap();
        assert_gone(f.pids()[1], SECS5);
        // Dropped by the registry, `a` never starts a process again for a caller that still holds it.
        assert!(ask(&a, PROCESS_SECONDS).unwrap_err().contains("retired"));
        ask(&b, PROCESS_SECONDS).unwrap();
        f.replace("2");
        SimilarResident::sweep_shared();
        assert_gone(f.pids()[2], SECS5);
        SimilarResident::stop_shared(false, true);
        assert!(ask(&b, PROCESS_SECONDS).unwrap_err().contains("retired"));
        assert_eq!(f.pids().len(), 3);
        SimilarResident::clear_exiting();
    }

    /// An ask() on a resident that stop_shared has dropped, landing after the registry lock is released and before the
    /// stop, is refused as retired and starts nothing.
    #[test]
    fn an_ask_in_stop_shareds_gap_starts_nothing() {
        let _turn = locked(&REGISTRY);
        SimilarResident::clear_exiting();
        let f = Fake::new();
        let a = f.shared("/tmp/gap").unwrap();
        let refused = Arc::new(AtomicBool::new(false));
        let saw = Arc::clone(&refused);
        *locked(&AFTER_UNREGISTER) = Some(Arc::new(move || {
            let why = ask(&a, PROCESS_SECONDS).err().unwrap_or_default();
            saw.store(why.contains("retired"), Ordering::SeqCst);
        }));
        SimilarResident::stop_shared(false, true);
        *locked(&AFTER_UNREGISTER) = None;
        assert!(
            refused.load(Ordering::SeqCst),
            "an ask in the gap was not refused as retired"
        );
        assert_eq!(f.pids().len(), 0, "an ask in the gap started a process");
        SimilarResident::clear_exiting();
    }

    /// Stopping without waiting does not hold the request behind a process that ignores its stdin closing and SIGTERM,
    /// and that process still ends.
    #[test]
    fn a_stop_that_does_not_wait_returns_at_once() {
        let _turn = locked(&REGISTRY);
        SimilarResident::clear_exiting();
        let f = Fake::new();
        f.set("hello", "stubborn");
        ask(&f.shared("/tmp/s").unwrap(), PROCESS_SECONDS).unwrap();
        let started = Instant::now();
        SimilarResident::stop_shared(false, false);
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_gone(f.pids()[0], Duration::from_secs(10));
        SimilarResident::clear_exiting();
    }

    /// The app's setting turns the resident off: every request is one-shot, and a resident already running is stopped
    /// off the request's path. The Chrome host's backend never keeps one, whatever the setting says.
    #[test]
    fn the_off_switch_forces_the_one_shot() {
        use crate::draft_settings::DraftSettings;
        let _turn = locked(&REGISTRY);
        SimilarResident::clear_exiting();
        let f = Fake::new();
        f.set("hello", "stubborn");
        let settings = tempfile::tempdir().unwrap();
        let state = f.0.path().join("state");
        let saved = json!({ "vaniStateDir": state }).to_string();
        std::fs::write(settings.path().join(DraftSettings::FILE_NAME), saved).unwrap();
        let backend = |resident, on| {
            DraftSettings::similar(settings.path(), &f.vani(), resident, Some(&json!(on)))
        };
        assert_eq!(
            timing(&backend(true, true).similar(&r3())).via,
            SimilarOpTimingVia::Resident
        );

        let started = Instant::now();
        let off = backend(true, false);
        assert!(
            started.elapsed() < Duration::from_millis(750),
            "waited for the resident to stop"
        );
        let r = off.similar(&r3());
        assert_eq!(
            (&r["available"], timing(&r).via),
            (&json!(true), SimilarOpTimingVia::Oneshot)
        );
        assert_gone(f.pids()[0], Duration::from_secs(10));
        assert_eq!(
            timing(&backend(false, true).similar(&r3())).via,
            SimilarOpTimingVia::Oneshot
        );
        assert_eq!((f.pids().len(), f.lines("oneshots").len()), (1, 2));
        SimilarResident::clear_exiting();
    }
}
