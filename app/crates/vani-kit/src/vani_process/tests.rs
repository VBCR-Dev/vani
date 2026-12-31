//! `VaniProcessTests`, `…BoundsTests`, `…AdversarialTests`, `…DecodeTests`, `…DecodeAdversarialTests`,
//! `VaniExitTests` and `VaniExitAttackTests`, and what the retriage, manual run and schedule agent tests say
//! about a child by itself. Their fakes are shell scripts, so all but the pure parts are for macOS and Linux.
//!
//! Negative and infinite timeouts have no tests: a `Duration` is neither.

use super::*;

/// The vani that tests of real replies run; None, said aloud, when there is none.
pub(crate) fn real_vani() -> Option<PathBuf> {
    let given = std::env::var_os("VANI_TEST_BINARY").map(PathBuf::from);
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../build/vani");
    let found = given.into_iter().chain([built]).find(|p| is_executable(p));
    if found.is_none() {
        // Past the test runner, which keeps what a passing test prints to itself.
        let _ = writeln!(
            io::stderr(),
            "SKIPPED, NOT PASSED: no vani at build/vani, and VANI_TEST_BINARY names none"
        );
    }
    found
}

#[test]
fn only_scripts_and_mach_o_programs_run_on_a_mac() {
    for head in [
        &b"#!/b"[..],
        b"#!",
        b"\xcf\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xca\xfe\xba\xbe",
    ] {
        assert!(is_runnable_on_a_mac(head), "{head:?}");
    }
    for head in [
        &b""[..],
        b"#",
        b"\xcf\xfa\xed",
        b"\x7f\x01\x02\x03",
        b"\x7fELF",
        b"echo",
    ] {
        assert!(!is_runnable_on_a_mac(head), "{head:?}");
    }
}

fn reading(status: Option<i32>, stderr: &[u8]) -> VaniExitReading {
    read(status, stderr)
}

fn crashed(status: i32, stderr: &[u8]) -> String {
    match reading(Some(status), stderr) {
        VaniExitReading::Crashed { line } => line,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_exit_codes_are_vanis() {
    assert_eq!((USAGE, CRASH), (2, 70));
}

#[test]
fn a_reading_is_bounded_and_has_no_control_characters() {
    let long = crashed(
        70,
        format!("vani: crashed: {}\n", "a".repeat(5000)).as_bytes(),
    );
    assert_eq!(long, "a".repeat(MAX_CRASH_LINE) + "...");
    let bidi = crashed(
        70,
        format!("vani: crashed: {}\n", "\u{202E}😀".repeat(500)).as_bytes(),
    );
    assert!(prefix_characters(&bidi, MAX_CRASH_LINE + 3) == bidi);
    assert_eq!(crashed(70, b"vani: crashed: a\x1B[31mb\n"), "a [31mb");
    assert_eq!(crashed(70, b""), "no reason given");
    crashed(70, b"\xFF\xFE\n"); // invalid UTF-8 does not hide a crash
    assert_eq!(
        crashed(
            2,
            b"panic: \xFF\xFE\0\x1B[31m bad\ngoroutine 1 [running]:\n"
        ),
        "\u{FFFD}\u{FFFD}  [31m bad"
    );
    assert_eq!(reading(None, b"panic: x"), VaniExitReading::Other);
    assert_eq!(reading(Some(0), b""), VaniExitReading::Other);
    assert_eq!(
        reading(Some(2), b"a panic: in the middle of a line"),
        VaniExitReading::TooOld
    );
}

/// The word "panic:" in an ordinary message, with no goroutine report after it, is not a crash.
#[test]
fn a_go_panic_is_known_by_its_goroutine_report() {
    for err in [
        "retry after panic: x\n",
        "panic: x\n",
        "fatal error: x\n",
        "panic: x\ngoroutine x [running]:\n",
        "panic: x\ngoroutine 1 running\n",
        "goroutine 1 [running]:\nthen later panic: x\n",
        "goroutine 1 [running]:\nmain.main()\n",
        "",
    ] {
        assert_eq!(
            reading(Some(2), err.as_bytes()),
            VaniExitReading::TooOld,
            "{err:?}"
        );
    }
    for (err, line) in [
        ("   panic: indented\n\ngoroutine 1 [running]:\n", "indented"),
        (
            "fetching 12/40...panic: boom\n\ngoroutine 1 [running]:\n",
            "boom",
        ),
        (
            "loading...fatal error: all goroutines are asleep - deadlock!\n\ngoroutine 1 [chan receive]:\n",
            "fatal error: all goroutines are asleep - deadlock!",
        ),
        // The report before the stack is the one shown.
        (
            "worker: panic: handled elsewhere\nstarting\npanic: first [recovered]\n\tpanic: second\n\ngoroutine 1 [running]:\nmain.f()\n\ngoroutine 7 [select]:\n",
            "second",
        ),
    ] {
        assert_eq!(crashed(2, err.as_bytes()), line);
    }
}

#[test]
fn the_failure_code_names_a_crash() {
    let code_of = |status, stderr: &str| {
        code(&VaniProcessOutcome {
            status: Some(status),
            stderr: stderr.into(),
            ..Default::default()
        })
    };
    assert_eq!(
        code_of(70, "vani: crashed: x\n"),
        "crash",
        "as vani's own envelope spells it"
    );
    assert_eq!(code_of(70, ""), "crash");
    assert_eq!(code_of(2, "panic: x\n\ngoroutine 1 [running]:\n"), "crash");
    assert_eq!(code_of(2, ""), "no_reply");
}

// What a reply that does not decode is called.

#[derive(Debug, Deserialize)]
struct Item {
    n: i64,
}
#[derive(Debug, Deserialize)]
struct Reply {
    version: i64,
    items: Vec<Item>,
}

/// `Reply` read as a reply written under version 1.
fn versioned(reply: &str) -> Result<Reply, String> {
    read_reply(reply.as_bytes(), "vani x", Some(1), unreadable).map_err(|e| e.to_string())
}

fn plain<T: DeserializeOwned>(reply: &str) -> Result<T, String> {
    read_reply(reply.as_bytes(), "vani x", None, unreadable).map_err(|e| e.to_string())
}

fn unreadable() -> BankError {
    BankError::new("without a reply", None)
}

#[test]
fn another_contract_version_wins_over_the_shape() {
    for (version, seen) in [("7", "7"), ("2.0", "2")] {
        assert_eq!(
            versioned(&format!(r#"{{"version":{version},"surprise":[1]}}"#)).unwrap_err(),
            format!(
                "vani x reports reply version {seen}; this app reads version 1. Rebuild the app."
            )
        );
    }
    for bad in [r#""2""#, "1.5", "99999999999999999999999", "true"] {
        assert_eq!(
            versioned(&format!(r#"{{"version":{bad},"items":[]}}"#)).unwrap_err(),
            "vani x sent a reply this app cannot read: version is not an integer this app can hold. Rebuild the app."
        );
    }
    let missing = versioned(r#"{"items":[]}"#).unwrap_err();
    assert_eq!(
        missing,
        "vani x sent a reply this app cannot read: version is missing"
    );
    assert_eq!(versioned("not json").unwrap_err(), "without a reply");
    let ok = versioned(r#"{"version":1,"items":[{"n":3.0}]}"#).unwrap();
    assert_eq!((ok.version, ok.items[0].n), (1, 3));
}

#[test]
fn a_wrong_shape_names_its_place_and_not_its_value() {
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Nested {
        items: Vec<Vec<Item>>,
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Keyed {
        counts: BTreeMap<String, Item>,
    }
    let read = |r: Result<Nested, String>| {
        r.unwrap_err()
            .strip_prefix("vani x sent a reply this app cannot read: ")
            .map(str::to_owned)
    };
    for (reply, place) in [
        (
            r#"{"items":[[{"n":1}],[{"n":2},{"n":"TOPSECRET"}]]}"#,
            "items[1][1].n has the wrong type",
        ),
        (r#"{"items":[[{}]]}"#, "items[0][0].n is missing"),
        (
            r#"{"items":[[{"n":null}]]}"#,
            "items[0][0].n is missing a value",
        ),
        (r#"{"items":{"SECRET":1}}"#, "items has the wrong type"),
        (r#""SECRET""#, "the reply has the wrong type"),
        ("null", "the reply is missing a value"),
        ("{}", "items is missing"),
    ] {
        assert_eq!(read(plain(reply)).as_deref(), Some(place), "{reply}");
    }
    // A reply typed as a dictionary puts its data keys in the place: no reply type of the app decodes
    // a dictionary keyed by personal data.
    let keyed = plain::<Keyed>(r#"{"counts":{"alice@example.com":{"n":"x"}}}"#).unwrap_err();
    assert!(keyed.contains("counts.alice@example.com.n"), "{keyed}");
}

/// A type that places its own errors says the same as a derived one, under the place it stands at.
#[test]
fn a_type_read_through_wire_keeps_its_place() {
    #[derive(Debug)]
    #[allow(dead_code)]
    struct Wired(i64);
    impl<'de> Deserialize<'de> for Wired {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            crate::wire::read_object(d, |c| {
                if c.contains("refuse") {
                    return Err(WireError::refused("SECRET"));
                }
                c.required_date("at").ok();
                c.required("n").map(Wired)
            })
        }
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Outer {
        rows: Vec<Wired>,
    }
    for (reply, says) in [
        (
            r#"{"rows":[{"n":1},{}]}"#,
            "vani x sent a reply this app cannot read: rows[1].n is missing",
        ),
        (
            r#"{"rows":[{"n":"S"}]}"#,
            "vani x sent a reply this app cannot read: rows[0].n has the wrong type",
        ),
        (
            r#"{"rows":[3]}"#,
            "vani x sent a reply this app cannot read: rows[0] has the wrong type",
        ),
        (r#"{"rows":[{"refuse":1}]}"#, "without a reply"),
    ] {
        assert_eq!(plain::<Outer>(reply).unwrap_err(), says);
    }
}

#[test]
fn vanis_own_error_is_returned_as_it_wrote_it() {
    let e = read_reply::<Reply>(
        br#"{"error":"boom","code":"c"}"#,
        "vani x",
        None,
        unreadable,
    )
    .unwrap_err();
    assert_eq!(
        (e.to_string().as_str(), e.code.as_deref()),
        ("boom", Some("c"))
    );
}

/// Both the version and the shape are read over a whole large body without trouble.
#[test]
fn a_ten_megabyte_reply() {
    let body = r#"{"n":1},"#.repeat(1_250_000);
    let reply = |v| format!(r#"{{"version":{v},"items":[{body}{{"n":1}}]}}"#);
    assert_eq!(versioned(&reply(1)).unwrap().items.len(), 1_250_001);
    assert!(versioned(&reply(7)).unwrap_err().contains("version 7"));
}

// The environment and the paths.

#[test]
fn the_app_store_build_shares_the_app_groups_folder() {
    let dir = app_group::vani_directory(&app_group::identifier());
    let mas = DistributionChannel::MacAppStore;
    let (config, state) = (default_config_path_for(mas), default_state_dir_for(mas));
    assert_eq!(Path::new(&config), dir.join("config.json"));
    assert_eq!(Path::new(&state), dir.join("state"));
    let env = environment(None, Some(""), Some(mas), None);
    assert_eq!(
        (&env["VANI_CONFIG"], &env["VANI_STATE_DIR"]),
        (&config, &state)
    );
    let env = environment(None, Some(""), Some(DistributionChannel::Direct), None);
    assert!(!env.contains_key("VANI_CONFIG") && !env.contains_key("VANI_STATE_DIR"));
}

#[test]
fn a_child_gets_a_built_environment() {
    let env = environment(
        Some("/c.json"),
        Some("/s"),
        Some(DistributionChannel::Direct),
        None,
    );
    assert_eq!(
        (env["VANI_CONFIG"].as_str(), env["VANI_STATE_DIR"].as_str()),
        ("/c.json", "/s")
    );
    assert!(!env.contains_key("VANI_NO_KEYCHAIN"));
    let known = [
        "PATH",
        "HOME",
        "USER",
        "TMPDIR",
        "USERNAME",
        "VANI_CONFIG",
        "VANI_STATE_DIR",
    ];
    for name in env.keys() {
        assert!(
            known.contains(&name.as_str()) || PASSED_ON.contains(&name.as_str()),
            "{name}"
        );
    }
    #[cfg(unix)]
    {
        assert_eq!(env["HOME"], shown(home_directory()));
        assert!(env["TMPDIR"].ends_with('/') && !env["TMPDIR"].ends_with("//"));
        let path: Vec<&str> = env["PATH"].split(':').collect();
        // Homebrew's come last, so nothing there shadows a system tool.
        assert_eq!(path[0], "/usr/bin");
        assert_eq!(path[4..], ["/opt/homebrew/bin", "/usr/local/bin"]);
    }
}

#[test]
#[cfg(target_os = "linux")]
fn the_default_paths_are_the_go_clis() {
    let home = Path::new("/home/x");
    let paths = |config: &str, state: &str| {
        let (c, s) = (PathBuf::from(config), PathBuf::from(state));
        let var = move |name: &str| match name {
            "XDG_CONFIG_HOME" => Some(c.clone()),
            "XDG_STATE_HOME" => Some(s.clone()),
            _ => None,
        };
        let (config, state) = direct_paths(&var, home);
        (shown(config), shown(state))
    };
    let of = |c: &str, s: &str| (c.to_owned(), s.to_owned());
    assert_eq!(paths("/c", "/s"), of("/c/vani/config.json", "/s/vani"));
    // A relative one is no path to follow, as in Go.
    assert_eq!(
        paths("c", ""),
        of(
            "/home/x/.config/vani/config.json",
            "/home/x/.local/state/vani"
        )
    );
}

#[test]
#[cfg(target_os = "macos")]
fn the_default_paths_are_the_go_clis() {
    let (config, state) = direct_paths(&|_| None, Path::new("/Users/x"));
    assert_eq!(
        shown(config),
        "/Users/x/Library/Application Support/Vani/config.json"
    );
    assert_eq!(
        shown(state),
        "/Users/x/Library/Application Support/Vani/state"
    );
}

#[test]
#[cfg(unix)]
fn the_helpers_folder_never_trusts_argv0() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let exe = root.join("vani-apply-agent");
    std::fs::write(&exe, "").unwrap();
    let link = root.join("link");
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    let relative = "Contents/Helpers/vani-apply-agent";
    assert_eq!(helpers_directory(relative, Some(&exe)), root);
    assert_eq!(helpers_directory(relative, Some(&link)), root);
    assert_eq!(
        helpers_directory("/opt/x/vani-apply-host", None),
        Path::new("/opt/x")
    );
    assert!(helpers_directory(relative, None).is_absolute());
}

/// An error is told in the system's words alone.
#[test]
fn an_error_text_has_no_number() {
    let text = os_error_text(&io::Error::from_raw_os_error(2));
    assert!(!text.contains("os error") && !text.is_empty(), "{text}");
    assert_eq!(os_error_text(&io::Error::other("plain")), "plain");
}

#[cfg(unix)]
pub(crate) use children::script;

#[cfg(unix)]
mod children {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Weak;

    use serde_json::json;

    use super::*;

    const PAID: &str = r#"{"error":"cancelled","code":"cancelled","cost":{"input_tokens":1790,"output_tokens":212,"usd":0.0072}}"#;

    /// An executable shell script. It is written by another process: a program this one still had open for
    /// writing, in a child another test's thread is just then starting, could not be run ("text file busy").
    pub(crate) fn script(folder: &Path, name: &str, body: &str) -> PathBuf {
        let (source, path) = (folder.join(format!("{name}.source")), folder.join(name));
        std::fs::write(&source, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
        let copied = Command::new("cp")
            .arg("-p")
            .arg(&source)
            .arg(&path)
            .status()
            .unwrap();
        assert!(copied.success());
        path
    }

    fn sh(
        script: &str,
        timeout: f64,
        input: Option<&[u8]>,
        max: usize,
    ) -> (VaniProcessOutcome, f64) {
        let started = Instant::now();
        let out = run(
            Path::new("/bin/sh"),
            &["-c", script],
            &environment(None, None, None, None),
            input,
            Duration::from_secs_f64(timeout),
            max,
            None,
            None,
        );
        (out, started.elapsed().as_secs_f64())
    }

    /// The most a call may outlast its timeout by: both graces, and room for a loaded machine.
    const OVER: f64 = 2.0 + 1.5;

    #[test]
    fn large_stderr_before_stdout_does_not_deadlock() {
        let (out, _) = sh(
            "head -c 200000 /dev/zero | tr '\\0' e >&2; printf ok",
            20.0,
            None,
            1 << 20,
        );
        assert_eq!(
            (out.status, out.timed_out, out.truncated),
            (Some(0), false, false)
        );
        assert_eq!(out.stdout, b"ok");
        assert_eq!(
            out.stderr.len(),
            STDERR_HEAD + STDERR_CUT_MARKER.len() + STDERR_TAIL
        );
        assert_eq!(
            &out.stderr[STDERR_HEAD..][..STDERR_CUT_MARKER.len()],
            STDERR_CUT_MARKER
        );
    }

    /// The line a crashing vani writes last is not lost behind earlier logging.
    #[test]
    fn long_stderr_keeps_its_head_and_its_tail() {
        let (out, _) = sh(
            "printf 'HEAD\\n' >&2; head -c 300000 /dev/zero | tr '\\0' e >&2; printf '\\nTAIL\\n' >&2",
            20.0,
            None,
            1 << 20,
        );
        assert!(out.stderr.starts_with(b"HEAD\n") && out.stderr.ends_with(b"\nTAIL\n"));
        let (out, _) = sh(
            "printf 'first\\n' >&2; head -c 65000 /dev/zero | tr '\\0' m >&2; printf '\\nlast\\n' >&2",
            20.0,
            None,
            1 << 20,
        );
        assert_eq!(
            out.stderr.len(),
            6 + 65000 + 6,
            "what fits is kept whole, with no marker"
        );
        assert!(out.stderr.starts_with(b"first\n") && out.stderr.ends_with(b"\nlast\n"));
    }

    #[test]
    fn large_input_with_large_output_before_reading_does_not_deadlock() {
        let (out, _) = sh(
            "head -c 200000 /dev/zero | tr '\\0' o; wc -c | tr -d ' ' >&2",
            20.0,
            Some(&[b'i'; 300_000]),
            1 << 20,
        );
        assert_eq!((out.status, out.stdout.len()), (Some(0), 200_000));
        assert_eq!(
            out.stderr, b"300000\n",
            "the child received all of its input"
        );
    }

    /// EPIPE, not SIGPIPE; the run reports the child's own exit.
    #[test]
    fn a_child_that_ignores_its_input_does_not_kill_this_process() {
        let (out, _) = sh("exit 7", 20.0, Some(&vec![0; 10 << 20]), 1 << 20);
        assert_eq!((out.status, out.timed_out), (Some(7), false));
    }

    #[test]
    fn both_streams_flooded_at_once() {
        let (out, _) = sh(
            "(head -c 400000 /dev/zero | tr '\\0' x) & (head -c 400000 /dev/zero | tr '\\0' y >&2) & wait; exit 3",
            20.0,
            None,
            1000,
        );
        assert_eq!(
            (out.status, out.stdout.len(), out.truncated),
            (Some(3), 1000, true)
        );
        assert!(out.stderr.len() > STDERR_HEAD + STDERR_TAIL);
    }

    #[test]
    fn the_ceiling_is_exact() {
        for (wrote, truncated) in [(999, false), (1000, false), (1001, true), (5_000_000, true)] {
            let (out, _) = sh(&format!("head -c {wrote} /dev/zero"), 20.0, None, 1000);
            assert_eq!(
                (out.stdout.len(), out.truncated),
                (wrote.min(1000), truncated),
                "{wrote}"
            );
        }
    }

    #[test]
    fn every_chunk_is_shown_past_the_ceiling_too() {
        let seen = Arc::new(Mutex::new(0));
        let count = Arc::clone(&seen);
        let out = run(
            Path::new("/bin/sh"),
            &["-c", "head -c 300000 /dev/zero"],
            &BTreeMap::new(),
            None,
            Duration::from_secs(20),
            10,
            None,
            Some(Arc::new(move |chunk| *count.lock().unwrap() += chunk.len())),
        );
        assert_eq!((out.stdout.len(), *seen.lock().unwrap()), (10, 300_000));
    }

    #[test]
    fn a_timeout_ends_the_child_and_keeps_no_output() {
        for (script, timeout) in [
            ("printf partial; sleep 30", 0.5),
            ("sleep 5", 0.0),
            // Both pipes end at once, and the child runs on.
            ("exec 1>&- 2>&-; exec sleep 30", 0.5),
        ] {
            let (out, seconds) = sh(script, timeout, None, 1 << 20);
            assert_eq!(
                (out.timed_out, out.status, out.stdout.len()),
                (true, None, 0),
                "{script}"
            );
            assert!(seconds < timeout + OVER, "{script}: {seconds}");
        }
    }

    #[test]
    fn a_timeout_too_long_to_count_is_none() {
        let env = environment(None, None, None, None);
        let forever = Duration::MAX;
        let out = run(
            Path::new("/bin/sh"),
            &["-c", "printf ok"],
            &env,
            None,
            forever,
            10,
            None,
            None,
        );
        assert_eq!((out.status, out.stdout.as_slice()), (Some(0), &b"ok"[..]));
    }

    /// Whether `pid` still runs; one that does is ended, for the test to leave nothing behind.
    fn outlived(pid_file: &Path) -> bool {
        let pid: i32 = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // A grandchild is reaped by init, which may take a moment.
        let deadline = Instant::now() + Duration::from_secs(2);
        while running(pid) {
            if Instant::now() > deadline {
                unsafe { libc::kill(pid, libc::SIGKILL) };
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// A process that has ended but that nobody has reaped is not running.
    fn running(pid: i32) -> bool {
        let out = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        !state.is_empty() && !state.starts_with('Z')
    }

    /// SIGTERM alone does not stop a child that ignores it: it is killed, not left running.
    #[test]
    fn a_child_that_ignores_sigterm_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        for (i, rest) in ["exec sleep 30", "while :; do :; done"].iter().enumerate() {
            let pid = dir.path().join(i.to_string());
            let (out, seconds) = sh(
                &format!("echo $$ > {}; trap '' TERM; {rest}", pid.display()),
                0.5,
                None,
                10,
            );
            assert!(out.timed_out && seconds < 0.5 + OVER, "{seconds}");
            assert!(!outlived(&pid), "{rest}");
        }
    }

    #[test]
    fn a_timed_out_child_leaves_no_grandchild_running() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("gc");
        let (out, _) = sh(
            &format!("sleep 40 & echo $! > {}; wait", pid.display()),
            0.5,
            None,
            10,
        );
        assert!(out.timed_out);
        assert!(!outlived(&pid));
    }

    /// A grandchild that inherits the pipes and outlives the child holds up neither the call nor its threads.
    #[test]
    fn no_reader_outlives_its_call() {
        for (script, timeout) in [
            ("printf ok", 20.0),
            ("(trap '' TERM; exec sleep 8) & exit 0", 0.5),
            ("trap '' TERM; sleep 8 & sleep 8", 0.3),
        ] {
            // Held by the reader thread for as long as it runs.
            let held: StdoutCallback = Arc::new(|_| {});
            let weak: Weak<_> = Arc::downgrade(&held);
            let started = Instant::now();
            let out = run(
                Path::new("/bin/sh"),
                &["-c", script],
                &environment(None, None, None, None),
                None,
                Duration::from_secs_f64(timeout),
                10,
                None,
                Some(held),
            );
            assert_eq!(out.timed_out, timeout < 1.0, "{script}");
            assert!(started.elapsed().as_secs_f64() < timeout + OVER, "{script}");
            // The thread lets go of it just after it has handed its output over.
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(
                weak.strong_count(),
                0,
                "a reader is still running: {script}"
            );
        }
    }

    /// 10 MB of stdin to a child that never reads: the call ends at its timeout, and the writer with it.
    #[test]
    fn unread_input_does_not_strand_the_writer() {
        let (out, seconds) = sh("sleep 30", 0.5, Some(&vec![0; 10 << 20]), 10);
        assert!(out.timed_out && seconds < 0.5 + OVER, "{seconds}");
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let stops = PumpStops::default();
        stops.child_gone.set();
        feed(&vec![0; 10 << 20], child.stdin.take().unwrap(), &stops);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn unstartable_binaries_are_errors_not_hangs() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8], mode| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            path
        };
        let start = |path: &Path| {
            let none: [&str; 0] = [];
            let out = run(
                path,
                &none,
                &BTreeMap::new(),
                None,
                Duration::from_secs(5),
                10,
                None,
                None,
            );
            assert_eq!(
                (out.status, out.timed_out),
                (None, false),
                "{}",
                path.display()
            );
            out.launch_error.unwrap()
        };
        let nope = dir.path().join("nope");
        assert_eq!(
            start(&nope),
            format!("the vani binary is missing at {}", nope.display())
        );
        start(&file("plain", b"x", 0o644));
        for path in [
            dir.path().to_owned(),
            file("bad", b"#!/nonexistent/interpreter\n", 0o755),
            file("garbage", b"\x7f\x01\x02\x03\x04", 0o755),
        ] {
            let why = start(&path);
            assert!(
                why.starts_with("could not start vani: ") && !why.contains("os error"),
                "{why}"
            );
        }
    }

    /// Children that end right at the timeout, and right at the end of the grace, never make the call hang or
    /// overrun, and a bystander is never signalled.
    #[test]
    fn children_ending_at_the_timeouts_edge() {
        let mut bystander = Command::new("sleep").arg("60").spawn().unwrap();
        for i in 0..40 {
            let nap = 0.03 + f64::from(i % 10) * 0.004;
            // A TERM-ignoring child costs the whole grace.
            let script = if i % 20 == 1 {
                format!("trap '' TERM; sleep {}", nap + 1.0)
            } else {
                format!("sleep {nap}")
            };
            let (out, seconds) = sh(&script, 0.05 + f64::from(i % 7) * 0.005, None, 10);
            assert!(out.timed_out || out.status.is_some());
            assert!(seconds < 0.1 + OVER, "{seconds}");
        }
        assert!(
            bystander.try_wait().unwrap().is_none(),
            "an unrelated process was signalled"
        );
        bystander.kill().unwrap();
        bystander.wait().unwrap();
    }

    #[test]
    fn a_signals_number_is_the_status() {
        assert_eq!(sh("kill -9 $$", 20.0, None, 10).0.status, Some(9));
    }

    // Stopping a call.

    /// Runs `body` as a child told to stop once it has made `ready`.
    fn stopped(body: &str, input: Option<&[u8]>, max: usize) -> (VaniProcessOutcome, f64) {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let vani = script(
            dir.path(),
            "vani",
            &body.replace("READY", &format!("echo up > '{}'", ready.display())),
        );
        let cancel = CancelFlag::new();
        std::thread::scope(|s| {
            let none: [&str; 0] = [];
            let env = BTreeMap::from([("PATH".to_owned(), CHILD_PATH.to_owned())]);
            let (vani, cancel) = (&vani, &cancel);
            let call = s.spawn(move || {
                run(
                    vani,
                    &none,
                    &env,
                    input,
                    Duration::from_secs(30),
                    max,
                    Some(cancel),
                    None,
                )
            });
            wait_for(&ready);
            let began = Instant::now();
            cancel.set();
            (call.join().unwrap(), began.elapsed().as_secs_f64())
        })
    }

    fn wait_for(file: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !file.exists() {
            assert!(Instant::now() < deadline, "the fake never started");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    const LOOP: &str = "READY\nwhile true; do sleep 0.1; done";

    /// A shell trap that writes the reply of a stopped, paid call after `before`.
    fn paid_on_term(before: &str) -> String {
        format!("paid() {{ {before} printf '%s' '{PAID}'; exit 1; }}\ntrap paid TERM\n{LOOP}")
    }

    #[test]
    fn a_stop_keeps_the_childs_reply_and_still_says_cancelled() {
        for before in ["", "head -c 4000000 /dev/zero >&2;"] {
            let (out, seconds) = stopped(&paid_on_term(before), None, 64 << 10);
            assert_eq!(
                (out.cancelled, out.timed_out, out.status),
                (true, false, None)
            );
            assert_eq!(String::from_utf8_lossy(&out.stdout), PAID);
            assert!(seconds < OVER, "{seconds}");
        }
    }

    #[test]
    fn a_stopped_child_that_ignores_sigterm_is_killed_within_the_grace() {
        let (out, seconds) = stopped(&format!("trap '' TERM\n{LOOP}"), None, 64 << 10);
        assert!(
            out.cancelled && out.stdout.is_empty() && seconds < OVER,
            "{seconds}"
        );
        let wrote = format!("trap '' TERM\nprintf '%s' '{PAID}'\n{LOOP}");
        let (out, _) = stopped(&wrote, None, 64 << 10);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            PAID,
            "what it wrote before is kept"
        );
    }

    #[test]
    fn output_over_the_ceiling_during_a_stop_is_cut() {
        let flood = "bye() { head -c 20000000 /dev/zero; exit 1; }\ntrap bye TERM\n";
        let (out, _) = stopped(&format!("{flood}{LOOP}"), None, 1024);
        assert!(out.cancelled && out.truncated);
        assert_eq!(out.stdout.len(), 1024);
    }

    /// The stopped child wrote its whole reply before it ended: a grandchild that still holds the pipe costs
    /// neither the reply nor the time, and one that never stops writing cannot keep the stop going.
    #[test]
    fn a_grandchild_holding_the_pipes_does_not_hold_up_a_stop() {
        let held = format!("(trap '' TERM; exec sleep 6) &\n{}", paid_on_term(""));
        let (out, seconds) = stopped(&held, None, 64 << 10);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            PAID,
            "after {seconds} s"
        );
        assert!(seconds < 2.5, "{seconds}");
        let flooding = format!("(trap '' TERM; exec timeout 6 yes) &\ntrap 'exit 1' TERM\n{LOOP}");
        let (out, seconds) = stopped(&flooding, None, 1024);
        assert!(
            out.cancelled && out.stdout.len() <= 1024 && seconds < OVER,
            "{seconds}"
        );
    }

    #[test]
    fn a_stop_during_a_huge_unread_input_is_bounded() {
        let (out, seconds) = stopped("READY\nexec sleep 60", Some(&vec![b'a'; 16 << 20]), 10);
        assert!(
            out.cancelled && out.stdout.is_empty() && seconds < OVER,
            "{seconds}"
        );
    }

    #[test]
    fn a_stop_racing_the_childs_own_exit_never_returns_a_partial_reply() {
        let dir = tempfile::tempdir().unwrap();
        let vani = script(
            dir.path(),
            "vani",
            &format!("sleep 0.05\nprintf '%s' '{PAID}'\nexit 1"),
        );
        for offset in [0, 10, 30, 50, 80, 120] {
            let cancel = CancelFlag::new();
            let out = std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(Duration::from_millis(offset));
                    cancel.set();
                });
                let env = environment(None, None, None, None);
                run(
                    &vani,
                    &["x"],
                    &env,
                    None,
                    Duration::from_secs(30),
                    64 << 10,
                    Some(&cancel),
                    None,
                )
            });
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(text.is_empty() || text == PAID, "{offset} ms: {text}");
            assert!(out.cancelled || out.status == Some(1));
        }
    }

    #[test]
    fn a_flag_set_before_the_call_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let made = dir.path().join("made");
        let vani = script(dir.path(), "vani", &format!("touch '{}'", made.display()));
        let cancel = CancelFlag::new();
        cancel.set();
        let env = environment(None, None, None, None);
        let out = run(
            &vani,
            &["x"],
            &env,
            None,
            Duration::from_secs(5),
            10,
            Some(&cancel),
            None,
        );
        assert!(out.cancelled && !made.exists());
    }

    // A command's reply, or what is said for want of one.

    /// What `call` and `call_raw` say of a vani that writes `out` and `err` and exits `status`.
    fn failures(out: &str, err: &str, status: i32) -> [BankError; 2] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out"), out).unwrap();
        std::fs::write(dir.path().join("err"), err).unwrap();
        let folder = dir.path().display();
        let vani = script(
            dir.path(),
            "vani",
            &format!("cat '{folder}/out'\ncat '{folder}/err' >&2\nexit {status}"),
        );
        #[derive(Debug, Deserialize)]
        struct Ok {
            #[allow(dead_code)]
            ok: bool,
        }
        let (ten, max) = (Duration::from_secs(10), 1 << 20);
        let typed = call::<Ok>(
            &vani,
            &["x", "--json"],
            None,
            None,
            None,
            ten,
            max,
            "too old",
            None,
        );
        let raw = call_raw(
            &vani,
            &["x"],
            None,
            None,
            None,
            ten,
            max,
            "too old",
            &BTreeMap::new(),
        );
        [typed.unwrap_err().downcast().unwrap(), raw.unwrap_err()]
    }

    #[test]
    fn an_exit_without_a_reply_is_accounted_for() {
        let noise = "progress line\n".repeat(8_000);
        let ok = "{\"ok\":true}\n";
        for (out, err, status, says) in [
            ("", "vani: panic: boom\ngoroutine 1 [running]:\nvani: crashed: boom\n".into(), 70, "vani x crashed: boom"),
            ("", "vani: unknown command \"x\"\n".into(), 2, "vani x exited 2 without a reply (too old)"),
            ("", String::new(), 2, "vani x exited 2 without a reply (too old)"),
            ("", "usage line\n".repeat(20_000), 2, "vani x exited 2 without a reply (too old)"),
            ("", "boom\n".into(), 1, "vani x exited 1 without a reply"),
            (
                "",
                "panic: runtime error: index out of range [3] with length 2\n\ngoroutine 1 [running]:\nmain.f()\n".into(),
                2,
                "vani x crashed: runtime error: index out of range [3] with length 2",
            ),
            // Past the head of the capture, so read from its tail.
            ("", format!("{noise}panic: boom\n\ngoroutine 1 [running]:\n"), 2, "vani x crashed: boom"),
            ("", format!("{noise}vani: crashed: the real reason\n"), 70, "vani x crashed: the real reason"),
            // A whole reply followed by a crash is a failure.
            (ok, "vani: crashed: late\n".into(), 70, "vani x crashed: late"),
            ("{\"ok\":tr", "vani: crashed: x\n".into(), 70, "vani x crashed: x"),
            ("not json", String::new(), 0, "vani x exited 0 without a reply"),
        ] {
            for e in failures(out, &err, status) {
                assert_eq!((e.to_string().as_str(), e.code), (says, None));
            }
        }
    }

    /// A relative VANI_CONFIG is refused with exit 2 and a coded reply on stdout: its message and code are
    /// shown, never "too old".
    #[test]
    fn a_coded_reply_is_shown_as_written() {
        let refusal = r#"config: relative path in environment: VANI_CONFIG="rel/config.json" is relative; set an absolute path"#;
        for (error, code, status) in [
            (refusal, "relative_path", 2),
            ("crashed: boom", CRASH_CODE, 70),
        ] {
            let reply = json!({"error": error, "code": code}).to_string();
            for e in failures(&reply, "vani: config: relative path\n", status) {
                assert_eq!(
                    (e.to_string().as_str(), e.code.as_deref()),
                    (error, Some(code))
                );
            }
        }
    }

    #[test]
    fn a_raw_reply_is_one_object_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let vani = script(
            dir.path(),
            "vani",
            r#"printf '{ "b": %s, "a": 2.0 }\n' "$EXTRA""#,
        );
        let extra = |v: &str| BTreeMap::from([("EXTRA".to_owned(), v.to_owned())]);
        let ask = |timeout, max, v: &str| {
            call_raw(
                &vani,
                &["jobs", "x", "y"],
                None,
                None,
                None,
                Duration::from_secs(timeout),
                max,
                "",
                &extra(v),
            )
        };
        assert_eq!(ask(10, 100, "1").unwrap(), b"{ \"b\": 1, \"a\": 2.0 }\n");
        assert_eq!(
            ask(10, 100, "").unwrap_err().to_string(),
            "vani jobs x exited 0 without a reply"
        );
        assert_eq!(
            ask(10, 5, "1").unwrap_err().to_string(),
            "vani's reply was larger than 0 KB"
        );
        assert_eq!(
            ask(0, 100, "1").unwrap_err().to_string(),
            "vani jobs x did not finish within 0 s"
        );
    }

    /// Whatever the child wrote, a call that was stopped has no reply.
    #[test]
    fn a_stopped_call_is_cancelled_whatever_the_child_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let body = format!(
            "trap 'echo {{}}; exit 0' TERM\ntouch '{}'\nwhile true; do sleep 0.1; done",
            ready.display()
        );
        let vani = script(dir.path(), "vani", &body);
        let cancel = CancelFlag::new();
        let result = std::thread::scope(|s| {
            let call = s.spawn(|| {
                let thirty = Duration::from_secs(30);
                call::<Value>(
                    &vani,
                    &["run"],
                    None,
                    None,
                    None,
                    thirty,
                    1024,
                    "old",
                    Some(&cancel),
                )
            });
            wait_for(&ready);
            cancel.set();
            call.join().unwrap()
        });
        let e: VaniCallCancelled = result.unwrap_err().downcast().unwrap();
        assert_eq!(e.to_string(), "vani run was cancelled");
    }

    // Jobs that outlive a call.

    struct Launched {
        job: LaunchedJob,
        exit: mpsc::Receiver<i32>,
    }

    fn launched(
        program: &Path,
        args: &[&str],
        log: &Path,
        append: bool,
    ) -> anyhow::Result<Launched> {
        let (done, exit) = mpsc::channel();
        let done = Mutex::new(done);
        let on_exit = Arc::new(move |status| done.lock().unwrap().send(status).unwrap());
        let env = environment(None, None, None, None);
        launch(program, args, &env, log, append, on_exit).map(|job| Launched { job, exit })
    }

    impl Launched {
        fn status(&self) -> i32 {
            self.exit
                .recv_timeout(Duration::from_secs(10))
                .expect("the job did not end")
        }
    }

    #[test]
    fn a_job_writes_its_log_and_reports_its_exit() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("runs/manual.log");
        let vani = script(
            dir.path(),
            "vani",
            "echo \"args: $*\"; echo 'vani: failed' >&2; exit 3",
        );
        let l = launched(&vani, &["run-once", "--advance", "3"], &log, false).unwrap();
        assert_eq!(
            (l.status(), l.job.exit_status(), l.job.is_running()),
            (3, Some(3), false)
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "args: run-once --advance 3\nvani: failed\n"
        );
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&log), mode(log.parent().unwrap())), (0o600, 0o700));
        assert_eq!((l.job.log, l.job.pid > 0), (log, true));
    }

    #[test]
    fn append_keeps_earlier_output_and_the_default_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("l.log");
        for (say, append, want) in [
            ("one", true, "one\n"),
            ("two", true, "one\ntwo\n"),
            ("three", false, "three\n"),
        ] {
            launched(Path::new("/bin/echo"), &[say], &log, append)
                .unwrap()
                .status();
            assert_eq!(std::fs::read_to_string(&log).unwrap(), want);
        }
    }

    #[test]
    fn a_log_that_is_a_link_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (target, log) = (dir.path().join("elsewhere"), dir.path().join("l.log"));
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, &log).unwrap();
        for append in [true, false] {
            let e = launched(Path::new("/bin/echo"), &["x"], &log, append)
                .err()
                .unwrap()
                .to_string();
            assert!(e.starts_with("cannot open the run log "), "{e}");
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn a_missing_program_makes_no_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("runs/l.log");
        let e = launched(Path::new("/nonexistent/vani"), &["x"], &log, false)
            .err()
            .unwrap();
        assert_eq!(
            e.to_string(),
            "the vani binary is missing at /nonexistent/vani"
        );
        assert!(!log.parent().unwrap().exists());
    }

    #[test]
    fn a_job_is_stopped_or_killed() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("l.log");
        for (i, (trap, force, status)) in [
            ("echo 'vani: run cancelled' >&2; exit 1", false, 1),
            ("", true, 9),
        ]
        .into_iter()
        .enumerate()
        {
            let ready = dir.path().join(format!("ready{i}"));
            let body = format!(
                "trap \"{trap}\" TERM\ntouch '{}'\nwhile :; do sleep 0.1; done",
                ready.display()
            );
            let vani = script(dir.path(), &format!("vani{i}"), &body);
            let l = launched(&vani, &[], &log, true).unwrap();
            wait_for(&ready);
            assert!(l.job.is_running());
            if force {
                l.job.force_stop()
            } else {
                l.job.stop()
            }
            assert_eq!(l.status(), status);
            // Nothing once it has exited.
            l.job.stop();
            l.job.force_stop();
        }
        // A shell may first say that its own child was ended.
        assert!(
            std::fs::read_to_string(&log)
                .unwrap()
                .ends_with("vani: run cancelled\n")
        );
    }
}

#[test]
fn a_log_with_no_line_of_vanis_has_no_last_one() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("l.log");
    assert_eq!(last_vani_line(&log, 300), None);
    std::fs::write(&log, "old line\nnot vani: this\n").unwrap();
    assert_eq!(last_vani_line(&log, 300), None);
}

/// Only the log's tail is read, and the line is bounded to one line.
#[test]
fn the_last_vani_line_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("l.log");
    let text = format!(
        "vani: early line\n{}\nvani: {}\u{202E}\nafter\n",
        "é".repeat(20_001),
        "y".repeat(1000)
    );
    std::fs::write(&log, text).unwrap();
    let line = last_vani_line(&log, 50).unwrap();
    assert!(
        line.starts_with("yyy") && line.chars().count() == 50,
        "{line}"
    );
}
