//! Ports `ResumeStudioTests.swift` (its words and card tests are in those modules). Decoding is tested on what vani
//! wrote, without starting one; a test that starts a fake `vani` needs `drafting` and `vani_process`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::drafting::DraftRunnerOptions;
use crate::resume_edit::{ResumeDraft, ResumePool};
use crate::resume_studio_words as words;

pub(crate) const KEY: &str = "gh:acme:1";
pub(crate) const CHECKS: &str =
    r#"{"eligibility":"current","lint":"passed","fit":"passed","figures":"verified"}"#;

pub(crate) const SAVED: &str = r#"{"schema":1,"key":"gh:acme:1","version":3,"parent":2,"source":"tailored","model":"claude-opus-5-5",
 "cost":{"usd":0.31,"complete":true,"turns":2},"checks":{"eligibility":"current","lint":"passed","fit":"passed","figures":"verified"},"pages":2,"notes":["one orphan line"],
 "jd_keywords":["go","kubernetes"],"bullets":[{"id":"b1","text_hash":"abc123def456"},{"id":"b2","text_hash":"0123456789ab"}],
 "fit_lines":{"b1":2},"fingerprints":{"bank":"x"},"pdf_sha256":"aabbcc","created":"2026-10-25T12:00:00.123456789Z",
 "current_moved":true,"pdf_path":"/s/resumes/h/v3.pdf","future":{"x":1}}"#;

const DRY: &str = r#"{"key":"gh:acme:1","dry_run":true,"model":"claude-opus-5-5","opus_usable":true,"current":2,
 "budget":{"daily_cap_usd":20,"spent_usd":1.25,"remaining_usd":18.75},
 "estimate":{"turns":2,"input_tokens":18400,"max_output_tokens":24000,"max_usd":0.42,"price_source":"Anthropic's published rates","cap_reached":false}}"#;

const USED: &str = r#"{"key":"gh:acme:1","version":3,"pdf_path":"/s/resumes/h/v3.pdf","name":"Acme_Resume.pdf","pdf_sha256":"aabbcc"}"#;

const SHOWN: &str = r#"{"key":"gh:acme:1","eligibility_checked":true,"current":3,"used":2,"version":3,
 "versions":[
  {"schema":1,"key":"gh:acme:1","version":3,"parent":2,"source":"tailored","cost":{"usd":0.31,"complete":false,"turns":2},
   "checks":{"eligibility":"current","lint":"passed","fit":"passed","figures":"verified"},
   "pages":2,"bullets":[{"id":"b1","text_hash":"abc123def456"}],"pdf_sha256":"aabbcc","pdf_path":"/s/resumes/h/v3.pdf","fit_lines":{"b1":2,"b2":0,"b3":51},"created":"2026-10-25T12:00:00Z",
   "selection":{"sections":[{"title":"Experience","entries":[{"id":"e1","bullets":["b1"]}]}]},
   "current":true,"eligibility":{"state":"stale","reworded":["b1"],"gone":[],"ineligible":["b9"],"inputs_changed":["bank"],"why":"changed"}},
  {"schema":1,"key":"gh:acme:1","version":2,"source":"base","reason":"no model","cost":{"usd":0,"complete":true,"turns":0},
   "checks":{"eligibility":"unknown","lint":"not_run","fit":"could_not_run","figures":"not_run"},"created":"2026-10-24T09:00:00Z","used":true}],
 "pool":{"summary":[],"entries":[],"reorderable_sections":[],"headings":[]},"keywords":[{"term":"Kubernetes","cat":"infra","n":3,"target":true,"gap":true}]}"#;

const RENDERED: &str = r#"{"key":"gh:acme:1","saved":false,"html_path":"/s/resumes/.tmp/preview-1.html","checks":{"eligibility":"current","lint":"passed","fit":"not_run","figures":"verified"},"notes":["x"],"keywords":["go"],"bullets":[{"id":"b1","text_hash":"abc123def456"}]}"#;

// MARK: Helpers the other résumé modules' tests share

impl<T> ResumeOutcome<T> {
    pub(crate) fn success(self) -> Option<T> {
        match self {
            Self::Success(v) => Some(v),
            _ => None,
        }
    }

    pub(crate) fn fail(self) -> Option<ResumeFailure> {
        match self {
            Self::Failure(f) => Some(f),
            _ => None,
        }
    }

    pub(crate) fn failure_code(self) -> Option<String> {
        self.fail().map(|f| f.code)
    }
}

pub(crate) fn decode<T: DeserializeOwned>(json: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(json)
}

pub(crate) fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// An executable script. A child writes it: a file this process holds open for writing while another test forks
/// cannot be run ("text file busy").
#[cfg(unix)]
pub(crate) fn install_script(path: &Path, text: &str) {
    use std::io::Write;
    use std::process::Stdio;
    let mut sh = Command::new("/bin/sh")
        .args(["-c", r#"umask 077; cat > "$1"; chmod 700 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

/// A shell fragment answering `vani config models` from `$VANI_CONFIG`, as far as its llm provider goes.
#[cfg(unix)]
pub(crate) const FAKE_CONFIG_MODELS: &str = r#"
if [ "$1" = "config" ] && [ "$2" = "models" ]; then
  [ -n "$VANI_CONFIG" ] && [ -f "$VANI_CONFIG" ] || exit 1
  lp=""; grep -q '"provider":"anthropic"' "$VANI_CONFIG" && lp=anthropic
  printf '{"decision":{"provider":"openrouter","model":"liquid/d1.2-ultra","choices":[{"id":"openrouter","label":"Liquid (OpenRouter)","model":"liquid/d1.2-ultra","host":"openrouter.ai","keychain_service":"openrouter-api-key","key_envs":["OPENROUTER_API_KEY"]}]},"llm":{"provider":"%s","model":"m","triage_model":"m","choices":[{"id":"anthropic","label":"Claude (Manvi)","models":[{"id":"claude-opus-5-5","label":"Claude Opus 5.5"}]}]}}\n' "$lp"
  exit 0
fi
"#;

/// A config naming the anthropic provider.
#[cfg(unix)]
pub(crate) fn anthropic_config(dir: &Path) -> String {
    let path = dir.join("config.json");
    std::fs::write(
        &path,
        r#"{"version":1,"watchlist":[],"llm":{"provider":"anthropic","model":"m"},"future_key":{"x":1}}"#,
    )
    .unwrap();
    path.to_str().unwrap().to_owned()
}

/// A stand-in for `anthropic-account`: records its argv and the key it was handed, then becomes the command.
#[cfg(unix)]
pub(crate) struct FakeLauncher {
    dir: TempDir,
}

#[cfg(unix)]
impl FakeLauncher {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let args = dir.path().join("args");
        let args = args.display();
        let script = format!(
            r#"#!/bin/sh
printf 'key=%s ws=%s\n' "${{ANTHROPIC_API_KEY:-unset}}" "${{ANTHROPIC_WORKSPACE_ID:-unset}}" > '{args}'
for a in "$@"; do printf '%s\n' "$a" >> '{args}'; done
[ "$1" = "exec" ] || exit 2
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
ANTHROPIC_API_KEY=launcher-key exec "$@"
"#
        );
        install_script(&dir.path().join("anthropic-account"), &script);
        Self { dir }
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.dir.path().join("anthropic-account")
    }

    /// What the launcher was handed as its key, then its arguments; none when it never ran.
    pub(crate) fn recorded(&self) -> Option<(String, Vec<String>)> {
        let text = std::fs::read_to_string(self.dir.path().join("args")).ok()?;
        let mut lines = text.lines().map(str::to_owned);
        Some((lines.next()?, lines.collect()))
    }
}

/// A stand-in for `vani jobs resume`: records its argv, stdin and the environment that matters, then
/// prints the reply and exit status a test chose (or sleeps first). Never reads the Keychain or the
/// owner's state.
#[cfg(unix)]
pub(crate) struct Fake {
    dir: TempDir,
}

#[cfg(unix)]
impl Fake {
    pub(crate) fn new(reply: &str, status: i32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            r#"#!/bin/sh
{FAKE_CONFIG_MODELS}
d='{}'
: > "$d/argv"
for a in "$@"; do printf '%s\n' "$a" >> "$d/argv"; done
cat > "$d/stdin"
printf 'key=%s nokeychain=%s decision=%s cfg=%s state=%s' "${{ANTHROPIC_API_KEY:+set}}" "${{VANI_NO_KEYCHAIN:-unset}}" "${{OPENROUTER_API_KEY:+set}}" "${{VANI_CONFIG:-none}}" "${{VANI_STATE_DIR:-none}}" > "$d/env"
s="$(cat "$d/sleep")"
[ "$s" -gt 0 ] && exec sleep "$s"
cat "$d/reply.json"
exit "$(cat "$d/status")"
"#,
            dir.path().display()
        );
        install_script(&dir.path().join("vani"), &script);
        let fake = Self { dir };
        fake.reply(reply, status);
        fake
    }

    pub(crate) fn vani(&self) -> PathBuf {
        self.dir.path().join("vani")
    }

    pub(crate) fn reply(&self, json: &str, status: i32) {
        for (name, text) in [
            ("reply.json", json),
            ("status", &status.to_string()),
            ("sleep", "0"),
        ] {
            std::fs::write(self.dir.path().join(name), text).unwrap();
        }
    }

    fn sleep(&self, seconds: u32) {
        std::fs::write(self.dir.path().join("sleep"), seconds.to_string()).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(name)).ok()
    }

    pub(crate) fn argv(&self) -> Option<Vec<String>> {
        self.read("argv")
            .map(|t| t.lines().map(str::to_owned).collect())
    }

    pub(crate) fn client(&self) -> ResumeStudioClient {
        client(&self.vani(), DraftRunnerOptions::default())
    }
}

pub(crate) fn client(vani: &Path, options: DraftRunnerOptions) -> ResumeStudioClient {
    ResumeStudioClient::new(
        DraftRunner::new(vani, options),
        ResumeStudioClientTimeouts::STANDARD,
    )
}

/// What the client makes of what vani wrote, for a call about `KEY` that may spend.
fn read<T: DeserializeOwned>(json: &str, status: i32) -> ResumeOutcome<T> {
    let out = VaniProcessOutcome {
        status: Some(status),
        stdout: json.into(),
        ..Default::default()
    };
    ResumeStudioClient::decode(&out, KEY, &any_call())
}

fn any_call() -> ResumeStudioClientCall {
    ResumeStudioClientCall::new(
        "build",
        &[],
        vec![],
        KEY,
        None,
        Duration::from_secs(1),
        true,
    )
}

// MARK: argv and timeouts

#[test]
fn every_calls_arguments_and_timeout_are_exact() {
    let c = client(
        Path::new("/nonexistent/vani"),
        DraftRunnerOptions::default(),
    );
    let calls: Vec<(ResumeStudioClientCall, Vec<&str>, u64, bool)> = vec![
        (
            c.estimate_call(KEY, None),
            vec!["build", "--json", "--dry-run", KEY],
            60,
            true,
        ),
        (
            c.build_call(KEY, false, None),
            vec!["build", "--json", KEY],
            375,
            true,
        ),
        (
            c.build_call(KEY, true, None),
            vec!["build", "--json", "--allow-base", KEY],
            375,
            true,
        ),
        (
            c.render_preview_call(KEY, b"{}"),
            vec!["render", "--json", KEY],
            115,
            false,
        ),
        (
            c.render_fit_call(KEY, b"{}", None),
            vec!["render", "--json", "--fit", KEY],
            275,
            false,
        ),
        (
            c.render_fit_call(KEY, b"{}", Some(2)),
            vec!["render", "--json", "--fit", "--from", "v2", KEY],
            275,
            false,
        ),
        (
            c.show_call(KEY, None, true),
            vec!["show", "--json", KEY],
            60,
            false,
        ),
        (
            c.show_call(KEY, Some(3), true),
            vec!["show", "--json", KEY, "v3"],
            60,
            false,
        ),
        (
            c.show_call(KEY, None, false),
            vec!["show", "--json", "--no-check", KEY],
            20,
            false,
        ),
        (
            c.use_call(KEY, 3),
            vec!["use", "--json", KEY, "v3"],
            25,
            false,
        ),
        (
            c.revalidate_call(KEY, 3),
            vec!["revalidate", "--json", KEY, "v3"],
            275,
            false,
        ),
    ];
    assert_eq!(
        calls.iter().filter(|c| c.0.input.is_some()).count(),
        3,
        "only the edits carry stdin"
    );
    for (call, argv, timeout, uses_model) in calls {
        assert_eq!(
            call.arguments,
            [&["jobs", "resume"], argv.as_slice()].concat()
        );
        // Go's deadlines (docs/RUNTIME.md) plus 15 s: none of them is DraftRunner's 150 s default.
        assert!([60, 375, 115, 275, 20, 25].contains(&timeout));
        assert_eq!(call.timeout, Duration::from_secs(timeout), "{argv:?}");
        assert_eq!(call.uses_model, uses_model, "{argv:?}");
        let cap = if argv[0] == "show" {
            4 << 20
        } else {
            512 * 1024
        };
        assert_eq!(call.max_bytes, cap, "{argv:?}");
    }
}

#[cfg(unix)]
#[test]
fn the_commands_run_with_those_arguments_and_the_edit_on_stdin() {
    let fake = Fake::new(SHOWN, 0);
    let c = fake.client();
    assert!(c.show(KEY, Some(3), false, None).success().is_some());
    assert_eq!(
        fake.argv().unwrap(),
        ["jobs", "resume", "show", "--json", "--no-check", KEY, "v3"]
    );
    fake.reply(USED, 0);
    assert!(c.r#use(KEY, 3, None).success().is_some());
    assert_eq!(
        fake.argv().unwrap(),
        ["jobs", "resume", "use", "--json", KEY, "v3"]
    );
    fake.reply(SAVED, 0);
    assert!(
        c.render_fit(KEY, br#"{"sections":[]}"#, Some(2), None)
            .success()
            .is_some()
    );
    assert_eq!(
        fake.argv().unwrap(),
        [
            "jobs", "resume", "render", "--json", "--fit", "--from", "v2", KEY
        ]
    );
    assert_eq!(
        fake.read("stdin").unwrap(),
        r#"{"sections":[]}"#,
        "the edit reaches vani on stdin"
    );
}

#[cfg(unix)]
#[test]
fn an_explicit_timeout_is_passed_and_said() {
    let fake = Fake::new("{}", 0);
    fake.sleep(6);
    let mut c = fake.client();
    c.timeouts.build = Duration::from_secs(1);
    let f = c.build(KEY, false, None, None).fail().unwrap();
    assert_eq!(f.code, "timeout");
    assert!(f.message.contains("within 1 s"), "{}", f.message);
}

// MARK: keys

#[cfg(unix)]
#[test]
fn only_the_estimate_and_the_build_take_the_key_and_never_the_keychain() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let fake = Fake::new(DRY, 0);
    let (key, decision) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let lookup = |n: &Arc<AtomicUsize>, value: &'static str| -> crate::drafting::KeyLookup {
        let n = n.clone();
        Arc::new(move || {
            n.fetch_add(1, SeqCst);
            Ok(Some(value.into()))
        })
    };
    let c = client(
        &fake.vani(),
        DraftRunnerOptions {
            config_path: Some("/cfg.json".into()),
            state_dir: Some("/state".into()),
            key: lookup(&key, "sk-test-anthropic"),
            decision_key: Some(lookup(&decision, "sk-test-openrouter")),
            ..Default::default()
        },
    );
    assert!(c.estimate(KEY, None, None).success().is_some());
    assert_eq!(
        key.load(SeqCst),
        1,
        "a dry run needs the credential to tell whether Opus is usable; it sends nothing"
    );
    assert_eq!(
        fake.read("env").unwrap(),
        "key=set nokeychain=1 decision= cfg=/cfg.json state=/state"
    );
    fake.reply(SAVED, 0);
    assert!(c.build(KEY, false, None, None).success().is_some());
    assert_eq!(key.load(SeqCst), 2);
    let keyless: [(&str, &dyn Fn()); 4] = [
        (SHOWN, &|| {
            drop(c.show(KEY, None, true, None).success().unwrap())
        }),
        (USED, &|| drop(c.r#use(KEY, 3, None).success().unwrap())),
        (SAVED, &|| {
            drop(c.revalidate(KEY, 3, None).success().unwrap())
        }),
        (SAVED, &|| {
            drop(c.render_fit(KEY, b"{}", None, None).success().unwrap())
        }),
    ];
    for (reply, call) in keyless {
        fake.reply(reply, 0);
        call();
        assert_eq!(
            fake.read("env").unwrap(),
            "key= nokeychain=1 decision= cfg=/cfg.json state=/state",
            "show, use, render and revalidate get no key"
        );
    }
    assert_eq!(key.load(SeqCst), 2, "none of them read it");
    assert_eq!(
        decision.load(SeqCst),
        0,
        "the OpenRouter key is never read for a resume"
    );
}

#[cfg(unix)]
#[test]
fn the_key_comes_from_anthropic_account_for_the_estimate_and_build_only() {
    use crate::drafting::DraftRunnerKeySource::AnthropicAccount;
    let fake = Fake::new(DRY, 0);
    let dir = tempfile::tempdir().unwrap();
    let cfg = anthropic_config(dir.path());
    let launcher = FakeLauncher::new();
    let unread: crate::drafting::KeyLookup = Arc::new(|| panic!("must not be read"));
    let options = |launcher: &FakeLauncher| DraftRunnerOptions {
        config_path: Some(cfg.clone()),
        keys: AnthropicAccount(Some(launcher.path())),
        account: Some("org500".into()),
        key: unread.clone(),
        decision_key: Some(unread.clone()),
        ..Default::default()
    };
    assert!(
        client(&fake.vani(), options(&launcher))
            .estimate(KEY, None, None)
            .success()
            .is_some()
    );
    let (handed, arguments) = launcher.recorded().unwrap();
    let vani = fake.vani();
    assert_eq!(
        arguments,
        [
            "exec",
            "--account",
            "org500",
            "--",
            vani.to_str().unwrap(),
            "jobs",
            "resume",
            "build",
            "--json",
            "--dry-run",
            KEY
        ]
    );
    assert_eq!(
        handed, "key=unset ws=unset",
        "the app hands the launcher no key"
    );
    assert_eq!(
        fake.read("env").unwrap(),
        format!("key=set nokeychain=1 decision= cfg={cfg} state=none"),
        "the launcher's key reached vani, with VANI_NO_KEYCHAIN"
    );

    let idle = FakeLauncher::new();
    fake.reply(USED, 0);
    assert!(
        client(&fake.vani(), options(&idle))
            .r#use(KEY, 3, None)
            .success()
            .is_some()
    );
    assert!(idle.recorded().is_none(), "a use never starts the launcher");
    assert_eq!(
        fake.read("env").unwrap(),
        format!("key= nokeychain=1 decision= cfg={cfg} state=none")
    );
}

#[cfg(unix)]
#[test]
fn a_refusing_runner_refuses_before_starting_vani() {
    let fake = Fake::new(DRY, 0);
    let refusal =
        crate::drafting::DraftReply::failure("settings", "draft-settings.json is unreadable");
    let c = client(
        &fake.vani(),
        DraftRunnerOptions {
            refusal: Some(refusal),
            ..Default::default()
        },
    );
    assert_eq!(
        c.estimate(KEY, None, None).failure_code().unwrap(),
        "settings"
    );
    assert_eq!(
        c.build(KEY, false, None, None).failure_code().unwrap(),
        "settings"
    );
    assert_eq!(c.r#use(KEY, 1, None).failure_code().unwrap(), "settings");
    assert!(fake.argv().is_none(), "vani never started");
}

#[test]
fn a_key_or_version_vani_could_not_have_issued_is_refused() {
    let long = "k".repeat(600);
    for bad in [
        "",
        "--allow-base",
        "-x",
        "a\nb",
        "a\0b",
        "a\u{202e}b",
        &long,
    ] {
        assert_eq!(
            ResumeStudioClient::refuse_key(bad, None).unwrap().code,
            "bad_request",
            "{bad:?}"
        );
    }
    for v in [0, -1, 10_000, i64::MIN] {
        assert_eq!(
            ResumeStudioClient::refuse_key(KEY, Some(v)).unwrap().code,
            "bad_request",
            "v{v}"
        );
    }
    for v in [None, Some(1), Some(9999)] {
        assert_eq!(ResumeStudioClient::refuse_key(KEY, v), None);
    }
    assert_eq!(
        ResumeStudioClient::refuse_edit(b"").unwrap().message,
        "the edit is empty"
    );
    assert_eq!(
        ResumeStudioClient::refuse_edit(&[b' '; 64 * 1024 + 1])
            .unwrap()
            .message,
        "the edit is over 64 KiB"
    );
    assert_eq!(ResumeStudioClient::refuse_edit(&[b' '; 64 * 1024]), None);
}

#[cfg(unix)]
#[test]
fn what_is_refused_is_never_passed() {
    let fake = Fake::new(DRY, 0);
    let c = fake.client();
    for bad in ["", "--allow-base", "a\nb"] {
        assert_eq!(
            c.estimate(bad, None, None).failure_code().unwrap(),
            "bad_request"
        );
        assert_eq!(
            c.build(bad, false, None, None).failure_code().unwrap(),
            "bad_request"
        );
        assert_eq!(
            c.show(bad, None, true, None).failure_code().unwrap(),
            "bad_request"
        );
        assert_eq!(
            c.gaps(bad, false, None).failure_code().unwrap(),
            "bad_request"
        );
    }
    for v in [0, 10_000] {
        assert_eq!(c.r#use(KEY, v, None).failure_code().unwrap(), "bad_request");
        assert_eq!(
            c.revalidate(KEY, v, None).failure_code().unwrap(),
            "bad_request"
        );
        assert_eq!(
            c.diff(KEY, 1, v, None).failure_code().unwrap(),
            "bad_request"
        );
        assert_eq!(
            c.make_current(KEY, v, None).failure_code().unwrap(),
            "bad_request"
        );
        assert_eq!(
            c.coverage(KEY, Some(v), None).failure_code().unwrap(),
            "bad_request"
        );
        assert_eq!(
            c.render_fit(KEY, b"{}", Some(v), None)
                .failure_code()
                .unwrap(),
            "bad_request"
        );
    }
    assert_eq!(
        c.render_fit(KEY, b"", None, None).failure_code().unwrap(),
        "bad_edit"
    );
    assert_eq!(
        c.render_preview(KEY, &[b' '; 64 * 1024 + 1], None)
            .failure_code()
            .unwrap(),
        "bad_edit"
    );
    assert!(fake.argv().is_none());
}

#[test]
fn a_missing_binary_is_a_config_failure() {
    let c = client(
        Path::new("/nonexistent/vani"),
        DraftRunnerOptions::default(),
    );
    assert_eq!(
        c.estimate(KEY, None, None).failure_code().unwrap(),
        "config"
    );
}

// MARK: decoding

#[test]
fn a_build_reply_decodes_everything_and_tolerates_unknown_fields() {
    let saved: ResumeSaved = read(SAVED, 0).success().unwrap();
    let v = &saved.version;
    assert_eq!(
        (v.version, v.parent, v.source.as_str(), v.pages),
        (3, 2, "tailored", 2)
    );
    assert_eq!(v.cost, Some(ResumeCost::new(Some(0.31), true, 2)));
    assert_eq!(
        v.checks,
        ResumeChecks::new("current", "passed", "passed", "verified")
    );
    assert_eq!(
        v.bullets,
        [
            ResumeBulletRef::new("b1", "abc123def456"),
            ResumeBulletRef::new("b2", "0123456789ab")
        ]
    );
    assert_eq!(v.keywords, ["go", "kubernetes"]);
    assert!(v.has_pdf());
    assert_eq!(
        v.created,
        time::macros::datetime!(2026-10-25 12:00:00.123456789 UTC)
    );
    assert!(saved.current_moved);
    assert_eq!(saved.pdf_path.as_deref(), Some("/s/resumes/h/v3.pdf"));
    assert_eq!(v.pdf_path.as_deref(), Some("/s/resumes/h/v3.pdf"));
    assert_eq!(v.fit_lines, HashMap::from([("b1".to_owned(), 2)]));
    assert!(saved.dropped_stale.is_empty());
    assert_eq!(v.selection, None, "build's reply carries no choice");
}

#[test]
fn a_revalidation_names_what_it_dropped() {
    let json = SAVED.replace(
        r#""current_moved":true"#,
        r#""current_moved":false,"current_note":"v2 stays current: made from v1","dropped_stale":["b7","b8"]"#,
    );
    let saved: ResumeSaved = read(&json, 0).success().unwrap();
    assert!(!saved.current_moved);
    assert_eq!(saved.dropped_stale, ["b7", "b8"]);
    let line = words::saved_line(&saved);
    assert!(line.contains("v2 stays current"), "{line}");
    assert!(line.contains("Dropped: b7, b8"), "{line}");
    assert!(
        !line.contains("now the current"),
        "a version that did not take the pointer is not called current: {line}"
    );
}

#[test]
fn a_version_missing_a_required_field_is_an_error_not_a_pass() {
    let checks = format!(r#""checks":{CHECKS},"#);
    for (what, from, to) in [
        ("no version", r#""version":3,"#, ""),
        ("no checks", checks.as_str(), ""),
        ("an empty fit state", r#""fit":"passed""#, r#""fit":"""#),
        ("no fit state", r#""fit":"passed","#, ""),
        (
            "no created",
            r#""created":"2026-10-25T12:00:00.123456789Z","#,
            "",
        ),
        ("no current_moved", r#""current_moved":true,"#, ""),
        ("version 0", r#""version":3,"#, r#""version":0,"#),
        (
            "a fractional version",
            r#""version":3,"#,
            r#""version":3.5,"#,
        ),
        ("a numeric fit state", r#""fit":"passed""#, r#""fit":1"#),
    ] {
        assert!(SAVED.contains(from), "{what}");
        assert_eq!(
            read::<ResumeSaved>(&SAVED.replace(from, to), 0)
                .failure_code()
                .as_deref(),
            Some("unreadable_reply"),
            "{what}"
        );
    }
}

#[test]
fn an_unreadable_success_keeps_the_cost_of_the_paid_call() {
    let f = read::<ResumeSaved>(
        r#"{"key":"gh:acme:1","cost":{"usd":0.31,"complete":true,"turns":2}}"#,
        0,
    )
    .fail()
    .unwrap();
    assert_eq!(f.code, "unreadable_reply");
    assert_eq!(
        f.cost.unwrap().usd,
        Some(0.31),
        "money spent is never hidden by a reply this app cannot read"
    );
    for junk in ["not json", "", "[]", "null", "{\"key\":"] {
        assert_eq!(
            read::<ResumeSaved>(junk, 0).failure_code().as_deref(),
            Some("unreadable_reply"),
            "{junk}"
        );
    }
}

#[test]
fn a_dry_run_decodes_and_a_usable_model_needs_its_estimate() {
    let dry: ResumeDryRun = read(DRY, 0).success().unwrap();
    assert!(dry.opus_usable);
    assert_eq!(dry.current, 2);
    assert_eq!(
        dry.estimate,
        Some(ResumeEstimate::new(
            2,
            18400,
            24000,
            0.42,
            Some("Anthropic's published rates".into()),
            false
        ))
    );
    assert_eq!(
        dry.budget,
        ResumeBudget::new(Some(20.0), Some(1.25), Some(18.75))
    );

    let none = r#"{"key":"gh:acme:1","dry_run":true,"model":"claude-opus-5-5","opus_usable":false,"no_model":"the model provider is not available","budget":{"daily_cap_usd":20}}"#;
    let none: ResumeDryRun = read(none, 0)
        .success()
        .expect("a model that cannot run is a reply, not a failure");
    assert!(!none.opus_usable);
    assert_eq!(none.estimate, None);
    assert_eq!(
        none.no_model.as_deref(),
        Some("the model provider is not available")
    );
    assert_eq!(
        (none.budget.spent_usd, none.budget.remaining_usd),
        (None, None),
        "a spend that could not be read is never 0"
    );

    for (json, why) in [
        (
            r#"{"key":"gh:acme:1","opus_usable":true,"budget":{"daily_cap_usd":20}}"#,
            "a usable model with no estimate has no cost to confirm",
        ),
        (
            r#"{"key":"gh:acme:1","budget":{}}"#,
            "opus_usable is required",
        ),
        (
            r#"{"key":"gh:acme:1","opus_usable":true,"estimate":{"turns":2,"input_tokens":1,"max_output_tokens":1,"max_usd":-1}}"#,
            "a negative cost is not a cost",
        ),
        (
            r#"{"key":"gh:acme:1","opus_usable":false,"estimate":null}"#,
            "an estimate that is null is not one that is absent",
        ),
    ] {
        assert_eq!(
            read::<ResumeDryRun>(json, 0).failure_code().as_deref(),
            Some("unreadable_reply"),
            "{why}"
        );
    }
}

#[test]
fn an_unfitted_render_is_never_a_fitted_page() {
    let r: ResumeRendered = read(RENDERED, 0).success().unwrap();
    assert_eq!(r.html_path, "/s/resumes/.tmp/preview-1.html");
    assert_eq!(r.checks.fit, "not_run");
    for lie in [
        RENDERED.replace(r#""saved":false"#, r#""saved":true"#),
        RENDERED.replace(r#""saved":false,"#, ""),
        RENDERED.replace(r#""fit":"not_run""#, r#""fit":"passed""#),
    ] {
        assert_eq!(
            read::<ResumeRendered>(&lie, 0).failure_code().as_deref(),
            Some("unreadable_reply")
        );
    }
}

#[test]
fn show_decodes_every_version_their_verdicts_and_the_pool_without_calling_anything_a_pass() {
    let shown: ResumeShown = read(SHOWN, 0).success().unwrap();
    assert!(shown.eligibility_checked);
    assert_eq!([shown.current, shown.used, shown.version], [3, 2, 3]);
    let [v3, v2] = shown.versions.as_slice() else {
        panic!("two versions")
    };
    assert_eq!((v3.version, v2.version), (3, 2));
    assert!(v3.current && !v3.used);
    let e = v3.eligibility.as_ref().unwrap();
    assert_eq!(e.state, "stale");
    assert_eq!(
        e.summary().as_deref(),
        Some("1 reworded, 1 no longer eligible")
    );
    assert_eq!(e.stale_ids(), ["b1", "b9"]);
    assert_eq!(v3.cost, Some(ResumeCost::new(Some(0.31), false, 2)));
    assert!(
        v3.selection.is_some(),
        "the chosen version carries its selection"
    );
    assert!(shown.pool.is_some());
    assert_eq!(
        v3.pdf_path.as_deref(),
        Some("/s/resumes/h/v3.pdf"),
        "show names the PDF of any version that has one"
    );
    assert_eq!(
        v3.fit_lines,
        HashMap::from([("b1".to_owned(), 2)]),
        "a line count rkb cannot have reported (0, 51) is dropped, never clamped"
    );
    assert_eq!(v2.pdf_path, None);
    assert!(v2.fit_lines.is_empty());
    assert!(v2.used);
    assert_eq!(v2.selection, None);
    assert_eq!(v2.checks.fit, "could_not_run");
    assert!(!v2.has_pdf());
    let keyword = ResumeKeyword {
        term: "Kubernetes".into(),
        category: Some("infra".into()),
        count: 3,
        target: true,
        gap: true,
    };
    assert_eq!(shown.keywords, [keyword]);
    for state in [
        &v2.checks.fit,
        &v2.checks.lint,
        &v2.checks.figures,
        &v2.checks.eligibility,
    ] {
        assert_ne!(
            words::fit(Some(state)).level,
            words::ResumeCheckLevel::Ok,
            "{state}"
        );
    }
}

#[test]
fn a_verdict_this_app_cannot_read_is_unknown_never_absent() {
    let of = |verdict: &str| {
        let json = SHOWN.replace(
            r#""eligibility":{"state":"stale""#,
            &format!(r#""eligibility":{verdict},"x":{{"state":"stale""#),
        );
        let shown: ResumeShown = read(&json, 0).success().unwrap();
        shown.versions[0].eligibility.clone()
    };
    for odd in ["7", r#""current""#, "{}", "[]"] {
        assert_eq!(of(odd).unwrap().state, "unknown", "{odd}");
    }
    assert_eq!(of("null"), None);
}

#[test]
fn a_use_reply_needs_all_five_fields_and_is_about_the_posting_asked_for() {
    let used: ResumeUsed = read(USED, 0).success().unwrap();
    assert_eq!(
        used,
        ResumeUsed::new(KEY, 3, "/s/resumes/h/v3.pdf", "Acme_Resume.pdf", "aabbcc")
    );
    for field in ["key", "version", "pdf_path", "name", "pdf_sha256"] {
        let mut reply: Value = serde_json::from_str(USED).unwrap();
        reply.as_object_mut().unwrap().remove(field);
        assert_eq!(
            read::<ResumeUsed>(&reply.to_string(), 0)
                .failure_code()
                .as_deref(),
            Some("unreadable_reply"),
            "without {field}"
        );
    }
    let other = USED.replace(KEY, "gh:other:9");
    let f = read::<ResumeUsed>(&other, 0).fail().unwrap();
    assert_eq!(
        (f.code.as_str(), f.message.as_str()),
        ("unreadable_reply", "vani answered for a different posting")
    );
}

#[test]
fn any_json_reads_and_writes_back() {
    let text = r#"{"a":[1,2.5,null,true,"x"],"b":{}}"#;
    let v: ResumeJSON = decode(text).unwrap();
    assert_eq!(
        v.get("a").and_then(ResumeJSON::array_value).unwrap().len(),
        5
    );
    assert_eq!(serde_json::to_string(&v).unwrap(), text);
}

// MARK: errors

#[test]
fn every_code_comes_back_with_its_code_whatever_the_exit_status() {
    for code in words::KNOWN_CODES.iter().filter(|c| **c != "cancelled") {
        // A failure exits 1; one that arrives with exit 0 is still a failure.
        for status in [1, 0] {
            let f = read::<ResumeSaved>(
                &json!({"error": "plain words", "code": code}).to_string(),
                status,
            )
            .fail()
            .unwrap();
            assert_eq!(
                (f.code.as_str(), f.message.as_str()),
                (*code, "plain words"),
                "exit {status}"
            );
        }
    }
}

#[test]
fn a_stale_refusal_carries_the_verdict() {
    let json = r#"{"error":"v3 is stale","code":"stale","eligibility":{"state":"stale","reworded":["b1"],"gone":["b2"],"why":"x"}}"#;
    let f = read::<ResumeUsed>(json, 1).fail().unwrap();
    assert_eq!(f.code, "stale");
    let e = f.eligibility.unwrap();
    assert_eq!(e.gone, ["b2"]);
    assert_eq!(e.summary().as_deref(), Some("1 reworded, 1 gone"));
}

#[test]
fn a_paid_failure_carries_its_cost_and_whether_the_attempt_was_recorded() {
    let json = r#"{"error":"the page does not fit","code":"fit","cost":{"usd":0.31,"complete":false,"turns":2},"attempt_recorded":true}"#;
    let f = read::<ResumeSaved>(json, 1).fail().unwrap();
    assert_eq!(f.cost, Some(ResumeCost::new(Some(0.31), false, 2)));
    assert!(f.attempt_recorded);
}

#[test]
fn a_cancel_is_the_owners_stop_unless_money_was_spent() {
    for stopped in [
        r#"{"error":"stopped","code":"cancelled"}"#,
        // RetriageStopAttackTests: a zero-cost stop is a plain cancel.
        r#"{"error":"stopped","code":"cancelled","cost":{"usd":0,"complete":false,"turns":0},"attempt_recorded":false}"#,
    ] {
        assert_eq!(read::<ResumeSaved>(stopped, 1), ResumeOutcome::Cancelled);
    }
    let paid = r#"{"error":"stopped","code":"cancelled","cost":{"usd":0.12,"complete":true,"turns":1},"attempt_recorded":true}"#;
    let f = read::<ResumeSaved>(paid, 1)
        .fail()
        .expect("a stop that came after the model was paid is shown");
    assert_eq!(f.code, "cancelled");
    assert!(f.cost.unwrap().was_charged());
    // A turn whose cost is not known was still asked for.
    let unknown = r#"{"error":"stopped","code":"cancelled","cost":{"complete":false,"turns":1}}"#;
    assert_eq!(
        read::<ResumeSaved>(unknown, 1).failure_code().as_deref(),
        Some("cancelled")
    );
}

#[test]
fn an_error_without_a_code_is_unknown() {
    for json in [
        r#"{"error":"something new"}"#,
        r#"{"error":"something new","code":""}"#,
        r#"{"error":"something new","code":7}"#,
    ] {
        assert_eq!(
            read::<ResumeSaved>(json, 1).fail().unwrap(),
            failure("unknown", "something new")
        );
    }
}

#[test]
fn no_reply_names_the_exit_status() {
    let of = |text: &str, status| {
        let out = VaniProcessOutcome {
            status: Some(status),
            stdout: text.into(),
            ..Default::default()
        };
        let mut call = any_call();
        call.uses_model = false;
        ResumeStudioClient::decode::<ResumeUsed>(&out, KEY, &call)
            .fail()
            .unwrap()
    };
    let f = of("panic: boom", 1);
    assert_eq!(f.code, "no_reply");
    assert!(
        f.message.contains("exited 1 without a reply"),
        "{}",
        f.message
    );
    assert!(
        of("usage: vani jobs", 2)
            .message
            .contains("rebuild the app")
    );
}

#[test]
fn an_oversize_reply_is_too_large_not_a_cut_off_decode() {
    let out = VaniProcessOutcome {
        status: Some(0),
        stdout: SAVED.into(),
        truncated: true,
        ..Default::default()
    };
    let f = ResumeStudioClient::decode::<ResumeSaved>(&out, KEY, &any_call())
        .fail()
        .unwrap();
    assert_eq!(
        (f.code.as_str(), f.message.as_str()),
        ("too_large", "vani's reply was larger than 512 KB")
    );
}

#[cfg(unix)]
#[test]
fn build_and_use_replies_are_small_and_show_has_room_for_the_pool() {
    let fake = Fake::new(
        &json!({"key": KEY, "pad": "x".repeat(600 * 1024)}).to_string(),
        0,
    );
    let c = fake.client();
    assert_eq!(
        c.build(KEY, false, None, None).failure_code().unwrap(),
        "too_large"
    );
    assert_eq!(
        c.show(KEY, None, true, None).failure_code().unwrap(),
        "unreadable_reply",
        "this is just not a show reply"
    );
}

#[cfg(unix)]
#[test]
fn a_stop_ends_vani_and_a_paid_one_still_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let vani = dir.path().join("vani");
    let of = |reply: &str| {
        let ready = dir.path().join("ready");
        let _ = std::fs::remove_file(&ready);
        std::fs::write(dir.path().join("reply.json"), reply).unwrap();
        let d = dir.path().display();
        install_script(
            &vani,
            &format!(
                "#!/bin/sh\ntrap 'cat \"{d}/reply.json\"; exit 1' TERM\necho up > '{d}/ready'\nwhile true; do sleep 0.1; done\n"
            ),
        );
        let flag = Arc::new(CancelFlag::new());
        let c = client(&vani, DraftRunnerOptions::default());
        std::thread::scope(|s| {
            let run = s.spawn(|| c.build(KEY, false, None, Some(&flag)));
            for _ in 0..500 {
                if ready.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(ready.exists(), "the fake vani never started");
            flag.set();
            run.join().unwrap()
        })
    };
    let free = r#"{"error":"stopped","code":"cancelled","cost":{"usd":0,"complete":false,"turns":0},"attempt_recorded":false}"#;
    assert_eq!(of(free), ResumeOutcome::Cancelled);
    let paid = r#"{"error":"stopped","code":"cancelled","cost":{"usd":0.12,"complete":true,"turns":1},"attempt_recorded":true}"#;
    assert_eq!(of(paid).fail().unwrap().cost.unwrap().usd, Some(0.12));
}

#[cfg(unix)]
#[test]
fn a_build_forwards_jarvis_and_fails_closed_when_it_is_broken_while_show_still_runs() {
    use crate::contacts::{JarvisLocation, JarvisLocationState};
    let dir = tempfile::tempdir().unwrap();
    let (vani, log, reply) = (
        dir.path().join("vani"),
        dir.path().join("jarvis.log"),
        dir.path().join("reply.json"),
    );
    install_script(
        &vani,
        &format!(
            "#!/bin/sh\nprintf '%s|%s|%s|%s\\n' \"$3\" \"$VANI_JARVIS_BINARY\" \"$VANI_JARVIS_ROOT\" \"$VANI_JARVIS_BANK\" >> '{}'\ncat '{}'\n",
            log.display(),
            reply.display()
        ),
    );
    std::fs::write(&reply, SAVED).unwrap();
    let with = |jarvis| {
        client(
            &vani,
            DraftRunnerOptions {
                jarvis,
                ..Default::default()
            },
        )
    };
    let jarvis = JarvisLocation {
        socket: String::new(),
        binary: "/opt/jarvis/bin/jarvis".into(),
        root: "/opt/jarvis".into(),
        bank: "/opt/jarvis/build/jarvis-bank".into(),
    };
    assert!(
        with(JarvisLocationState::Configured(jarvis))
            .build(KEY, false, None, None)
            .success()
            .is_some()
    );
    let logged = || std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        logged(),
        "build|/opt/jarvis/bin/jarvis|/opt/jarvis|/opt/jarvis/build/jarvis-bank\n"
    );

    std::fs::write(&log, "").unwrap();
    let broken = with(JarvisLocationState::Broken(
        "jarvis executable is missing".into(),
    ));
    assert_eq!(
        broken.build(KEY, false, None, None).failure_code().unwrap(),
        "unavailable"
    );
    assert_eq!(
        logged(),
        "",
        "broken Jarvis must refuse before spawning vani"
    );
    // A call that uses no model still runs.
    std::fs::write(&reply, SHOWN).unwrap();
    assert!(broken.show(KEY, None, true, None).success().is_some());
    assert_eq!(logged(), "show|||\n");
}

// MARK: a real vani

/// The real `vani` (`VANI_TEST_BINARY`, else the repository's build/vani) on a copy of a seeded demo state
/// (`VANI_TEST_DEMO`: config.json and state/), with the repository's sample bank as its knowledge base.
struct RealVani {
    dir: TempDir,
    vani: PathBuf,
    key: String,
}

impl RealVani {
    /// None, said on stderr, when either is absent: this is then no check at all.
    fn new() -> Option<Self> {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let vani = std::env::var_os("VANI_TEST_BINARY")
            .map_or_else(|| repo.join("build/vani"), PathBuf::from);
        let rkb = vani.with_file_name("rkb");
        let Some(demo) = std::env::var_os("VANI_TEST_DEMO")
            .map(PathBuf::from)
            .filter(|d| d.join("state").is_dir())
        else {
            eprintln!(
                "SKIPPED, NOT CHECKED: set VANI_TEST_DEMO to a seeded demo folder (config.json, state/)"
            );
            return None;
        };
        if !vani.is_file() || !rkb.is_file() {
            eprintln!(
                "SKIPPED, NOT CHECKED: no vani and rkb at {} (set VANI_TEST_BINARY)",
                vani.display()
            );
            return None;
        }
        let dir = tempfile::tempdir().unwrap(); // 0700
        copy_tree(&demo.join("state"), &dir.path().join("state"));
        copy_tree(
            &repo.join("rkb/examples/career"),
            &dir.path().join("career"),
        );
        let bank = dir.path().join("career/CurriculumVitae/resume/bank.json");
        let selection = dir
            .path()
            .join("career/CurriculumVitae/resume/resumes/sample.json");
        // The sample selection leaves its bullets to the bank and has no header; vani's base selection needs both.
        let entries = read_json(&bank)["entries"].take();
        let mut base = read_json(&selection);
        base["header"] = json!({"name": "Test Applicant"});
        for e in base["sections"][0]["entries"].as_array_mut().unwrap() {
            e["bullets"] = entries[e["entry"].as_str().unwrap()]["bullets"].clone();
        }
        std::fs::write(&selection, base.to_string()).unwrap();
        let mut config = read_json(&demo.join("config.json"));
        config["kb"] = json!({"bank": bank, "rkb": rkb.canonicalize().unwrap(), "selections": [selection], "base_selection": selection, "code_root": dir.path()});
        std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
        // The posting with the most versions.
        let versions = |d: &Path| {
            (1..)
                .take_while(|n| d.join(format!("v{n}.json")).is_file())
                .count()
        };
        let stores = std::fs::read_dir(dir.path().join("state/resumes"))
            .unwrap()
            .map(|e| e.unwrap().path());
        let store = stores.max_by_key(|d| versions(d)).unwrap();
        assert!(
            versions(&store) >= 2,
            "the demo state has no posting with two resume versions"
        );
        let key = std::fs::read_to_string(store.join("key"))
            .unwrap()
            .trim()
            .to_owned();
        Some(Self { dir, vani, key })
    }

    fn run<T: DeserializeOwned>(
        &self,
        verb: &str,
        flags: &[&str],
        version: Option<i64>,
        more: &[&str],
    ) -> ResumeOutcome<T> {
        let mut call = ResumeStudioClientCall::new(
            verb,
            flags,
            vec![],
            &self.key,
            version,
            Duration::from_secs(60),
            false,
        );
        call.arguments.extend(strings(more));
        let out = Command::new(&self.vani)
            .args(&call.arguments)
            .env_clear()
            .envs([
                ("PATH", "/usr/bin:/bin"),
                ("VANI_NO_KEYCHAIN", "1"),
                ("ANTHROPIC_API_KEY", "not-a-key"),
            ])
            .env("HOME", self.dir.path())
            .env("VANI_CONFIG", self.dir.path().join("config.json"))
            .env("VANI_STATE_DIR", self.dir.path().join("state"))
            .output()
            .unwrap();
        let out = VaniProcessOutcome {
            status: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
            ..Default::default()
        };
        ResumeStudioClient::decode(&out, &self.key, &call)
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

#[test]
fn a_real_vanis_replies_decode() {
    let Some(real) = RealVani::new() else { return };

    let stored: ResumeShown = real
        .run("show", &["--no-check"], None, &[])
        .success()
        .unwrap();
    assert!(!stored.eligibility_checked && stored.versions.len() >= 2 && stored.pool.is_none());

    let shown: ResumeShown = real.run("show", &[], Some(1), &[]).success().unwrap();
    assert!(shown.eligibility_checked, "{:?}", shown.check_error);
    let pool = ResumePool::new(shown.pool.as_ref()).expect("the pool has the whole shape");
    assert_eq!(pool.section_titles(), ["Projects"]);
    assert!(pool.enforces_figure_shares());
    // The demo's versions were made from another bank, so none of their bullets is in the sample's.
    let v1 = shown.versions.iter().find(|v| v.version == 1).unwrap();
    let e = v1.eligibility.as_ref().unwrap();
    assert_eq!(
        (e.state.as_str(), e.gone.len()),
        ("stale", v1.bullets.len())
    );
    let draft = ResumeDraft::parse(v1.selection.as_ref(), Some(&pool))
        .expect("a version's selection is a draft");
    assert_eq!(
        draft.included_bullet_ids(),
        v1.bullets.iter().map(|b| b.id.clone()).collect::<Vec<_>>()
    );
    let base = ResumeDraft::parse(pool.base.as_ref(), Some(&pool)).unwrap();
    assert_eq!(
        base.issues(Some(&pool)),
        [],
        "the base selection is a page vani can build"
    );

    let diff: ResumeDiff = real.run("diff", &[], Some(1), &["v2"]).success().unwrap();
    assert_eq!((diff.from.version, diff.to.version), (1, 2));
    assert_eq!(diff.same, diff.lists_are_empty());

    let set: ResumeCurrentSet = real.run("current", &[], Some(1), &[]).success().unwrap();
    assert_eq!(
        (set.version, set.changed, set.previous),
        (1, true, Some(stored.current))
    );

    let coverage: ResumeCoverage = real.run("coverage", &[], Some(1), &[]).success().unwrap();
    assert_eq!(coverage.version, Some(1));
    assert_eq!(coverage.unresolved.len(), v1.bullets.len());

    let gaps: ResumeGaps = real
        .run("gaps", &["--dry-run"], None, &[])
        .success()
        .unwrap();
    assert!(gaps.dry_run && !gaps.written);

    let plain: ResumeDryRun = real
        .run("build", &["--dry-run"], None, &[])
        .success()
        .unwrap();
    assert!(plain.opus_usable && plain.estimate.is_some() && plain.from.is_none());
    let flags = ResumeRedraft::new(
        1,
        Some("Projects".into()),
        vec!["Summary".into()],
        Some(" prefer Go ".into()),
    )
    .arguments();
    let flags: Vec<&str> = std::iter::once("--dry-run")
        .chain(flags.iter().map(String::as_str))
        .collect();
    let dry: ResumeDryRun = real.run("build", &flags, None, &[]).success().unwrap();
    assert_eq!(
        (dry.from, dry.scope.as_deref(), dry.instruction_runes),
        (Some(1), Some("Projects"), Some(9))
    );
    assert_eq!(dry.lock, ["Summary"]);

    let f = real
        .run::<ResumeUsed>("use", &[], Some(1), &[])
        .fail()
        .unwrap();
    assert_eq!(
        (f.code.as_str(), f.eligibility.unwrap().state.as_str()),
        ("stale", "stale")
    );
}
