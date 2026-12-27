//! HostProcessTests: the built vani-apply-host binary, driven over real pipes as Chrome drives it.
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use vani_kit::chrome_connector::ChromeConnector;
use vani_kit::contacts::JARVIS_OWNS_CONTACTS_KEY;
use vani_kit::native_messaging::{frame, read_message, MAX_REQUEST_BYTES};

/// A folder of the test's own, removed with it.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("host-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn str(&self) -> &str {
        self.0.to_str().unwrap()
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    }

    /// A script, written by a child so that no other test's fork holds it open for writing when it is run.
    fn script(&self, name: &str, text: &str) -> String {
        let source = self.write(&format!("{name}.src"), text);
        let path = self.0.join(name).to_str().unwrap().to_owned();
        assert!(Command::new("cp").args([&source, &path]).status().unwrap().success());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn origin() -> String {
    format!("chrome-extension://{}/", ChromeConnector::DEFAULT_EXTENSION_ID)
}

/// Kills the host if a test ends before it does.
struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Host {
    fn start(args: &[&str]) -> Self {
        let mut host = Command::new(env!("CARGO_BIN_EXE_vani-apply-host"));
        host.args(args).env("VANI_NO_KEYCHAIN", "1").env("VANI_APPLY_TEST_INHERITED", "leaked");
        host.env("ANTHROPIC_API_KEY", "leaked-key");
        for name in ["VANI_JARVIS_BINARY", "VANI_JARVIS_ROOT", "VANI_JARVIS_BANK", "VANI_CONFIG", "VANI_STATE_DIR"] {
            host.env_remove(name);
        }
        host.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        Self(host.spawn().unwrap())
    }

    fn exit_code(&mut self) -> Option<i32> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.code();
            }
            assert!(Instant::now() < deadline, "the host did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Ran {
    status: Option<i32>,
    out: Vec<u8>,
    err: String,
}

impl Ran {
    fn replies(&self) -> Vec<Value> {
        let mut out = self.out.as_slice();
        std::iter::from_fn(|| read_message(&mut out).unwrap()).map(|m| serde_json::from_slice(&m).unwrap()).collect()
    }
}

fn run(args: &[&str], input: &[u8]) -> Ran {
    let mut host = Host::start(args);
    let (mut stdin, mut stdout, mut stderr) =
        (host.0.stdin.take().unwrap(), host.0.stdout.take().unwrap(), host.0.stderr.take().unwrap());
    let (out, err, status) = std::thread::scope(|s| {
        // A child that exits early is reported by its status below; the unread input is not an error here.
        s.spawn(move || stdin.write_all(input));
        let out = s.spawn(move || {
            let mut all = Vec::new();
            stdout.read_to_end(&mut all).map(|_| all)
        });
        let err = s.spawn(move || {
            let mut all = String::new();
            stderr.read_to_string(&mut all).map(|_| all)
        });
        let status = host.exit_code();
        (out.join().unwrap().unwrap(), err.join().unwrap().unwrap(), status)
    });
    Ran { status, out, err }
}

fn frames(requests: &[Value]) -> Vec<u8> {
    requests.iter().flat_map(|r| frame(r.to_string().as_bytes())).collect()
}

fn bank(keys: &[&str]) -> Value {
    let answers: Map<String, Value> = keys
        .iter()
        .map(|k| {
            let answer = json!({ "key": k, "labels": [k], "kind": "text", "value": ["Ada"], "sensitivity": "standard",
                "signatures": [], "uses": 1, "fills": 0, "updatedAt": "2026-10-01T00:00:00.000Z", "review": false });
            ((*k).to_owned(), answer)
        })
        .collect();
    json!({ "version": 1, "answers": answers, "settings": {} })
}

fn draft(question: &str) -> Value {
    json!({ "op": "draft", "request": { "question": question } })
}

/// A stand-in for `vani draft`: reports what it was given without echoing the key.
fn fake_vani(dir: &Dir) -> String {
    dir.script(
        "vani",
        r#"#!/bin/sh
if [ "$1" = "config" ]; then
  [ -n "$VANI_CONFIG" ] || exit 1
  echo '{"decision":{"provider":"openrouter","model":"d","choices":[]},"llm":{"provider":"anthropic","model":"m","triage_model":"m","choices":[]}}'
  exit 0
fi
[ "$1" = "draft" ] || { echo '{"error":"wrong subcommand","code":"bad_request"}'; exit 1; }
cat > /dev/null
k=unset
[ -n "$ANTHROPIC_API_KEY" ] && k=set
[ "$ANTHROPIC_API_KEY" = "launcher-key" ] && k=match
printf '{"draft":"key=%s cfg=%s state=%s ws=%s inherited=%s","model":"m","evidence_items":2}\n' \
  "$k" "${VANI_CONFIG:-none}" "${VANI_STATE_DIR:-none}" "${ANTHROPIC_WORKSPACE_ID:-none}" "${VANI_APPLY_TEST_INHERITED:-none}"
"#,
    )
}

/// A stand-in for Manvi's `anthropic-account`: it records its argv and what key environment it was handed
/// (one line each, in `args`), and for `exec` adds its own key and becomes the command after `--`.
fn fake_launcher(dir: &Dir) -> String {
    let args = dir.0.join("args");
    dir.script(
        "anthropic-account",
        &format!(
            r#"#!/bin/sh
printf 'key=%s ws=%s\n' "${{ANTHROPIC_API_KEY:-unset}}" "${{ANTHROPIC_WORKSPACE_ID:-unset}}" > '{0}'
for a in "$@"; do printf '%s\n' "$a" >> '{0}'; done
if [ "$1" = "list" ]; then echo '[{{"name":"org200"}},{{"name":"org500","workspace":"wrkspc_01Test"}}]'; exit 0; fi
[ "$1" = "exec" ] || exit 2
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
ANTHROPIC_API_KEY=launcher-key exec "$@"
"#,
            args.display()
        ),
    )
}

fn recorded(dir: &Dir) -> Option<Vec<String>> {
    Some(fs::read_to_string(dir.0.join("args")).ok()?.lines().map(str::to_owned).collect())
}

fn anthropic_config(dir: &Dir, name: &str) -> String {
    dir.write(name, r#"{"version":1,"watchlist":[],"llm":{"provider":"anthropic","model":"m"}}"#)
}

#[test]
fn a_host_that_exits_without_reading_its_input_says_its_version() {
    let r = run(&["--version"], &vec![0; 4 << 20]);
    assert_eq!((r.status, r.out.as_slice()), (Some(0), b"vani-apply-host protocol 1\n".as_slice()), "{}", r.err);
}

#[test]
fn refuses_to_run_without_a_chrome_origin() {
    // No origin, and origins Chrome's allowed_origins could never name: the
    // host refuses each before reading a request or opening the store.
    let store = Dir::new();
    let firefox = origin().replace("chrome", "moz");
    for args in [&[][..], &["https://evil.test/"], &[&firefox], &["--store-dir", store.str()], &[""]] {
        let r = run(args, &[]);
        assert_eq!(r.status, Some(1), "{args:?}");
        assert!(r.out.is_empty(), "nothing may reach stdout but replies: {args:?}");
        assert!(r.err.contains("chrome-extension://"), "{args:?}: {}", r.err);
    }
    assert_eq!(fs::read_dir(&store.0).unwrap().count(), 0);
}

#[test]
#[ignore = "needs bank_store"]
fn refuses_relative_paths() {
    let store = Dir::new();
    for flag in ["--store-dir", "--vani", "--anthropic-account"] {
        let mut args = vec![origin(), flag.to_owned(), "relative".to_owned()];
        if flag != "--store-dir" {
            args.extend(["--store-dir".to_owned(), store.str().to_owned()]);
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let r = run(&args, &[]);
        assert_eq!((r.status, r.out.len()), (Some(1), 0));
        assert!(r.err.contains(&format!("{flag} needs an absolute path")), "{}", r.err);
    }
}

#[test]
#[ignore = "needs bank_store, vani_process, drafting, draft_settings, contacts"]
fn answers_a_session_and_exits_at_end_of_input() {
    let store = Dir::new();
    let mut input = frames(&[
        json!({ "op": "ping" }),
        json!({ "op": "put", "baseRev": 0, "bank": bank(&["first name"]) }),
        json!({ "op": "put", "baseRev": 0, "bank": bank(&[]) }),
        json!({ "op": "get" }),
    ]);
    input.extend(frame(b"not json"));
    let r = run(&[&origin(), "--store-dir", store.str()], &input);
    assert_eq!(r.status, Some(0), "{}", r.err);
    let got = r.replies();
    assert_eq!(got.len(), 5);
    assert_eq!((&got[0]["rev"], &got[1]["rev"], &got[2]["conflict"]), (&json!(0), &json!(1), &json!(true)));
    assert!(got[3]["bank"]["answers"]["first name"].is_object());
    assert!(got[4]["error"].is_string());
    assert!(store.0.join("bank.json").exists());
}

/// The extension's persistent port matches replies to requests by position alone, so this is the
/// contract it leans on: pipelined requests are answered one each, in order, and the host stays up
/// until its input ends.
#[test]
#[ignore = "needs bank_store, vani_process, drafting, draft_settings, contacts"]
fn pipelined_frames_get_one_reply_each_in_order_and_the_host_exits_only_at_end_of_input() {
    let store = Dir::new();
    let mut host = Host::start(&[&origin(), "--store-dir", store.str()]);
    // Each put is accepted only at the revision the previous one produced, so the reply's rev
    // identifies which request it answers.
    let puts: Vec<Value> = (0..50).map(|i| json!({ "op": "put", "baseRev": i, "bank": bank(&[]) })).collect();
    let mut stdin = host.0.stdin.take().unwrap();
    stdin.write_all(&frames(&puts)).unwrap();
    let replies = replies_of(&mut host);
    for i in 0..50 {
        assert_eq!(next(&replies)["rev"], i + 1, "reply {i} answered a different request");
    }
    assert!(host.0.try_wait().unwrap().is_none(), "the host exited before its input ended");
    drop(stdin);
    assert_eq!(host.exit_code(), Some(0));
    assert!(replies.recv_timeout(Duration::from_secs(5)).is_err(), "extra frames after the last reply");
}

/// The host's replies as they come, so a hung host fails the test instead of stalling it.
fn replies_of(host: &mut Host) -> mpsc::Receiver<Value> {
    let mut stdout = host.0.stdout.take().unwrap();
    let (send, replies) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(Some(m)) = read_message(&mut stdout) {
            if send.send(serde_json::from_slice(&m).unwrap()).is_err() {
                return;
            }
        }
    });
    replies
}

#[track_caller]
fn next(replies: &mpsc::Receiver<Value>) -> Value {
    replies.recv_timeout(Duration::from_secs(20)).expect("no reply")
}

#[test]
#[ignore = "needs bank_store, vani_process, drafting, draft_settings, contacts"]
fn no_keychain_starts_vani_without_the_launcher() {
    let (store, bin) = (Dir::new(), Dir::new());
    let config = anthropic_config(&bin, "config.json");
    let (vani, launcher) = (fake_vani(&bin), fake_launcher(&bin));
    let args = [&origin(), "--store-dir", store.str(), "--vani", &vani, "--anthropic-account", &launcher, "--no-keychain"];
    // With no settings saved, and with an account chosen that this run may not use.
    let first = run(&args, &frames(&[draft("Why us?")]));
    assert_eq!(first.status, Some(0), "{}", first.err);
    assert_eq!(first.replies()[0]["draft"], "key=unset cfg=none state=none ws=none inherited=none");
    store.write("draft-settings.json", &json!({ "vaniConfig": config, "anthropicAccount": "org500" }).to_string());
    let second = run(&args, &frames(&[draft("Why us?")]));
    let want = format!("key=unset cfg={config} state=none ws=none inherited=none");
    assert_eq!(second.replies()[0]["draft"], want);
    assert_eq!(recorded(&bin), None);
}

#[test]
#[ignore = "needs bank_store, vani_process, drafting, draft_settings, contacts"]
fn draft_settings_edited_between_requests_apply_without_restarting_the_host() {
    let (store, bin) = (Dir::new(), Dir::new());
    let (one, two) = (anthropic_config(&bin, "one.json"), anthropic_config(&bin, "two.json"));
    let state = Dir::new();
    let (vani, launcher) = (fake_vani(&bin), fake_launcher(&bin));
    let mut host = Host::start(&[&origin(), "--store-dir", store.str(), "--vani", &vani, "--anthropic-account", &launcher]);
    let mut stdin = host.0.stdin.take().unwrap();
    let replies = replies_of(&mut host);
    for (settings, account, cfg, dir) in [
        (json!({ "vaniConfig": one, "anthropicAccount": "org200" }), "org200", &one, "none"),
        (
            json!({ "vaniConfig": two, "vaniStateDir": state.str(), "anthropicAccount": "org500" }),
            "org500",
            &two,
            state.str(),
        ),
    ] {
        store.write("draft-settings.json", &settings.to_string());
        stdin.write_all(&frames(&[draft("Why us?")])).unwrap();
        let reply = next(&replies);
        assert_eq!(reply["draft"], format!("key=match cfg={cfg} state={dir} ws=none inherited=none"), "{reply}");
        let want = ["key=unset ws=unset", "exec", "--account", account, "--", &vani, "draft"];
        assert_eq!(recorded(&bin).unwrap(), want, "the launcher was handed no key");
    }
    drop(stdin);
    assert_eq!(host.exit_code(), Some(0));
}

#[test]
#[ignore = "needs bank_store, vani_process, drafting, draft_settings, contacts"]
fn truncated_input_fails_without_a_reply_and_an_oversized_one_is_refused() {
    let store = Dir::new();
    let r = run(&[&origin(), "--store-dir", store.str()], &[9, 0, 0, 0, 0x7B]);
    assert_eq!((r.status, r.out.len()), (Some(1), 0));
    assert!(r.err.contains("input ended mid-message"), "{}", r.err);

    let mut input = u32::try_from(MAX_REQUEST_BYTES + 1).unwrap().to_ne_bytes().to_vec();
    input.resize(4 + MAX_REQUEST_BYTES + 1, b' ');
    input.extend(frames(&[json!({ "op": "ping" })]));
    let r = run(&[&origin(), "--store-dir", store.str()], &input);
    assert_eq!(r.status, Some(0), "{}", r.err);
    let error = format!("request of {} bytes is over the limit", MAX_REQUEST_BYTES + 1);
    assert_eq!(r.replies(), [json!({ "error": error }), json!({ "ok": true, "protocol": 1, "rev": 0 })]);
}

#[test]
#[ignore = "needs bank_store, vani_process, drafting, draft_settings, contacts"]
fn an_unconfigured_contacts_frame_is_unsupported() {
    let store = Dir::new();
    let ask = |op: Value| json!({ "op": "contacts", "request": op });
    let input = frames(&[ask(json!({ "op": "get", "key": "email" })), ask(json!({ "op": "list" }))]);
    let r = run(&[&origin(), "--store-dir", store.str()], &input);
    assert_eq!(r.status, Some(0), "{}", r.err);
    let got = r.replies();
    assert_eq!(got.len(), 2);
    for reply in got {
        assert_eq!((&reply["status"], &reply["code"]), (&json!("not_run"), &json!("unsupported")), "{reply}");
        assert_eq!(reply[JARVIS_OWNS_CONTACTS_KEY], false, "{reply}");
    }
}
