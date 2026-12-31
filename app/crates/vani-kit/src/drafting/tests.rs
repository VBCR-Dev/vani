//! Ports `DraftingTests`, `AdzunaKeyTests`, the key cases of `ModelSwitchTests` and
//! `ModelSettingsTests`, and the `vani data` cases of `DataLifecycleTests`, with the stand-ins the
//! modules beside this one share.
//!
//! Left to other modules: `testProtocolDraftOp` and the protocol case of the corrupt settings file
//! (`native_protocol`), `testBackendKindLabels` (`pipeline`). The saved-settings cases are in
//! `draft_settings`, the Jarvis location's in `contacts`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::model_switch::ModelSwitchClient;

// MARK: the stand-ins

pub(crate) fn temp_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("vani-apply-tests-")
        .tempdir()
        .unwrap()
}

/// `body` as an executable at `path`. It is put there by a child, so no thread of this process that
/// forks at that moment holds it open for writing, which would refuse its first run ("text file busy").
pub(crate) fn script(path: &Path, body: &str) {
    let source = path.with_extension("source");
    std::fs::write(&source, body).unwrap();
    let made = std::process::Command::new("install")
        .args(["-m", "700"])
        .arg(&source)
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

/// A stand-in `vani` in a folder of its own, beside what it records.
pub(crate) struct Fake {
    pub(crate) dir: TempDir,
    pub(crate) vani: PathBuf,
}

impl Fake {
    /// What the stand-in left in `name`; "" when it wrote nothing.
    pub(crate) fn recorded(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    pub(crate) fn write(&self, name: &str, body: &str) {
        std::fs::write(self.dir.path().join(name), body).unwrap();
    }

    pub(crate) fn remove(&self, name: &str) {
        std::fs::remove_file(self.dir.path().join(name)).unwrap();
    }
}

pub(crate) fn fake(body: &str) -> Fake {
    let dir = temp_dir();
    let vani = dir.path().join("vani");
    script(&vani, body);
    Fake { dir, vani }
}

/// A stand-in for a `vani config` command: records its arguments, config path
/// and stdin beside itself, then replies with `reply` and exits `status`.
pub(crate) fn recording(reply: &str, status: i32) -> Fake {
    fake(&format!(
        r#"#!/bin/sh
d=$(dirname "$0")
printf '%s\n' "$*" > "$d/args"
printf '%s' "${{VANI_CONFIG:-none}}" > "$d/config"
cat > "$d/stdin"
cat <<'EOF'
{reply}
EOF
exit {status}
"#
    ))
}

/// The start of a stand-in `vani` whose `config models` replies with the provider routing table
/// matching `$VANI_CONFIG` (or exits 1 when that is missing, oversized or malformed).
pub(crate) const FAKE_CONFIG_MODELS: &str = r#"
if [ "$1" = "config" ] && [ "$2" = "models" ]; then
  [ -n "$VANI_CONFIG" ] && [ -f "$VANI_CONFIG" ] || exit 1
  [ "$(wc -c < "$VANI_CONFIG")" -le 1048576 ] || exit 1
  if [ -x /usr/bin/plutil ]; then
    /usr/bin/plutil -convert json -o /dev/null "$VANI_CONFIG" >/dev/null 2>&1 || exit 1
    get() { /usr/bin/plutil -extract "$1" raw -o - "$VANI_CONFIG" 2>/dev/null; }
  else
    jq -e . "$VANI_CONFIG" >/dev/null || exit 1
    get() { jq -er ".$1 | values" "$VANI_CONFIG"; }
  fi
  dp=$(get decide.provider); [ -n "$dp" ] || dp=openrouter
  lp=$(get llm.provider)
  lm=$(get llm.model)
  printf '{"decision":{"provider":"%s","model":"liquid/d1.2-ultra","choices":[{"id":"openrouter","label":"Liquid (OpenRouter)","model":"liquid/d1.2-ultra","host":"openrouter.ai","keychain_service":"openrouter-api-key","key_envs":["OPENROUTER_API_KEY"]},{"id":"subq","label":"SubQ Snap","model":"subq-snap-1.2","host":"api.subq.ai","keychain_service":"subq-api-key","key_envs":["SUBQ_API_KEY"]},{"id":"gemini","label":"Gemini Decision (AI Studio)","model":"gemini-decision-1","host":"generativelanguage.googleapis.com","keychain_service":"gemini-api-key","key_envs":["GEMINI_API_KEY","GOOGLE_API_KEY"]}]},"llm":{"provider":"%s","model":"%s","triage_model":"%s","choices":[{"id":"anthropic","label":"Claude (Manvi)","models":[{"id":"claude-opus-5-5","label":"Claude Opus 5.5"},{"id":"claude-sonnet-5-5","label":"Claude Sonnet 5.5"}]},{"id":"gemini","label":"Google AI Studio","keychain_service":"gemini-api-key","key_envs":["GEMINI_API_KEY","GOOGLE_API_KEY"],"models":[{"id":"gemini-4-hydrogen","label":"Gemini 4 Hydrogen"}]}]}}\n' "$dp" "$lp" "$lm" "$lm"
  exit 0
fi
"#;

/// A `vani` that answers `config models` from `$VANI_CONFIG`, and then does `body`.
pub(crate) fn fake_with_models(body: &str) -> Fake {
    fake(&format!("#!/bin/sh\n{FAKE_CONFIG_MODELS}\n{body}\n"))
}

/// A stand-in for `vani draft`: reports what it was given without echoing the key. Cargo sets
/// `CARGO_PKG_NAME` for a test, so it is what a child that inherits this process's environment sees.
pub(crate) fn fake_vani() -> Fake {
    fake_with_models(
        r#"[ "$1" = "draft" ] || { echo '{"error":"wrong subcommand","code":"bad_request"}'; exit 1; }
input=$(cat)
case "$input" in *slow*) sleep 5 ;; esac
case "$input" in *fail*) echo '{"error":"today is spent","code":"budget_exhausted"}'; exit 1 ;; esac
k=unset
[ -n "$ANTHROPIC_API_KEY" ] && k=set
[ "$ANTHROPIC_API_KEY" = "launcher-key" ] && k=match
printf '{"draft":"key=%s cfg=%s state=%s ws=%s inherited=%s","model":"claude-opus-5-5","evidence_items":2}\n' \
  "$k" "${VANI_CONFIG:-none}" "${VANI_STATE_DIR:-none}" "${ANTHROPIC_WORKSPACE_ID:-none}" "${CARGO_PKG_NAME:-none}""#,
    )
}

const ACCOUNTS: &str = r#"[{"name":"org200"},{"name":"org500","workspace":"wrkspc_01Test"}]"#;

/// A stand-in for Manvi's `anthropic-account`. It records its argv and what key
/// environment it was handed (one line each, in `args`), answers `list --json`,
/// and for `exec` adds its own key and replaces itself with the command after
/// `--`, as the real one does.
struct FakeLauncher(Fake);

impl FakeLauncher {
    fn new() -> Self {
        Self::listing(ACCOUNTS)
    }

    fn listing(list: &str) -> Self {
        Self::build("", list)
    }

    /// Fails the way the real one does on a machine with no ~/.anthropic-accounts.
    fn refusing() -> Self {
        Self::build(
            "echo 'anthropic-account: no account registry at /home/.anthropic-accounts.' >&2; echo 'For each Console organisation, store its key under a name' >&2; exit 1",
            ACCOUNTS,
        )
    }

    fn build(first: &str, list: &str) -> Self {
        Self(fake(&format!(
            r#"#!/bin/sh
args=$(dirname "$0")/args
printf 'key=%s ws=%s\n' "${{ANTHROPIC_API_KEY:-unset}}" "${{ANTHROPIC_WORKSPACE_ID:-unset}}" > "$args"
for a in "$@"; do printf '%s\n' "$a" >> "$args"; done
{first}
if [ "$1" = "list" ]; then echo '{list}'; exit 0; fi
[ "$1" = "exec" ] || exit 2
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
ANTHROPIC_API_KEY=launcher-key exec "$@"
"#
        )))
    }

    fn path(&self) -> &Path {
        &self.0.vani
    }

    fn keys(&self) -> DraftRunnerKeySource {
        DraftRunnerKeySource::AnthropicAccount(Some(self.0.vani.clone()))
    }

    /// Its argv, or `None` when it never ran.
    fn recorded_arguments(&self) -> Option<Vec<String>> {
        let text = self.0.recorded("args");
        (!text.is_empty()).then(|| text.lines().skip(1).map(str::to_owned).collect())
    }

    /// What key environment the launcher itself was started with.
    fn handed_key(&self) -> String {
        self.0
            .recorded("args")
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned()
    }
}

/// A JSON file `name` in `dir`; its path.
fn json_file(dir: &TempDir, name: &str, body: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, body).unwrap();
    path.display().to_string()
}

/// A Vani config naming `provider` for the llm (`None` writes an llm block without one).
fn vani_config(dir: &TempDir, provider: Option<&str>) -> String {
    let llm = provider.map_or(
        json!({ "model": "m" }),
        |p| json!({ "provider": p, "model": "m" }),
    );
    let config = json!({ "version": 1, "watchlist": [], "llm": llm, "future_key": { "x": 1 } });
    json_file(
        dir,
        &format!("{}.json", provider.unwrap_or("none")),
        &config.to_string(),
    )
}

fn key(value: Option<&'static str>) -> KeyLookup {
    Arc::new(move || Ok(value.map(str::to_owned)))
}

/// A lookup that counts its reads, so a test can say there were none.
fn counted(value: Option<&'static str>) -> (KeyLookup, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let reads = count.clone();
    let lookup = move || {
        reads.fetch_add(1, Ordering::SeqCst);
        Ok(value.map(str::to_owned))
    };
    (Arc::new(lookup), count)
}

fn no_launcher() -> DraftRunnerKeySource {
    DraftRunnerKeySource::AnthropicAccount(None)
}

/// No lookup reads the real key store unless a test puts one here.
pub(crate) fn options(config: Option<&str>, keys: DraftRunnerKeySource) -> DraftRunnerOptions {
    DraftRunnerOptions {
        config_path: config.map(str::to_owned),
        keys,
        key: key(None),
        decision_key: Some(key(None)),
        ai_studio_key: key(None),
        adzuna_key: key(None),
        workflow_key: Arc::new(|_| Ok(None)),
        ..Default::default()
    }
}

fn question(text: &str) -> DraftRequest {
    DraftRequest {
        question: text.into(),
        ..Default::default()
    }
}

fn draft_with(vani: &Path, options: DraftRunnerOptions, text: &str) -> DraftReply {
    DraftRunner::new(vani, options).run(&question(text))
}

fn job(runner: &DraftRunner, kind: JobKind, payload: &str) -> Value {
    serde_json::from_slice(&runner.run_job(kind, payload.as_bytes())).unwrap()
}

fn launched(prepared: DraftRunnerPrepared) -> DraftRunnerLaunch {
    match prepared {
        DraftRunnerPrepared::Launch(launch) => launch,
        DraftRunnerPrepared::Refused(reply) => panic!("refused: {reply:?}"),
    }
}

fn arguments(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| (*a).to_owned()).collect()
}

/// The Go vani to hold the contracts against: `$VANI_TEST_BINARY`, else the repository's build.
pub(crate) fn real_vani() -> Option<PathBuf> {
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../build/vani");
    let vani = std::env::var_os("VANI_TEST_BINARY").map_or(built, PathBuf::from);
    if is_executable_file(&vani) {
        return Some(vani);
    }
    eprintln!(
        "SKIPPED: no Go vani at {}; build it to run the contract test",
        vani.display()
    );
    None
}

// MARK: the launch

#[test]
fn runs_vani_with_a_minimal_environment_and_no_key_of_its_own() {
    assert!(
        std::env::var_os("CARGO_PKG_NAME").is_some(),
        "there is something to inherit"
    );
    let mut o = options(Some("/cfg.json"), DraftRunnerKeySource::NoKey);
    o.state_dir = Some("/state".into());
    let reply = draft_with(&fake_vani().vani, o, "Why us?");
    assert_eq!(reply.error, None);
    assert_eq!(
        reply.draft.unwrap(),
        "key=unset cfg=/cfg.json state=/state ws=none inherited=none"
    );
    assert_eq!(reply.model.unwrap(), "claude-opus-5-5");
    assert_eq!(reply.evidence_items, Some(2));
}

#[test]
fn no_key_and_default_paths() {
    let reply = draft_with(
        &fake_vani().vani,
        options(None, DraftRunnerKeySource::NoKey),
        "Why us?",
    );
    assert_eq!(
        reply.draft.unwrap(),
        "key=unset cfg=none state=none ws=none inherited=none"
    );
}

#[test]
fn an_anthropic_config_starts_vani_through_anthropic_account() {
    let (dir, vani) = (temp_dir(), fake_vani());
    let cfg = vani_config(&dir, Some("anthropic"));
    let matched = format!("key=match cfg={cfg} state=none ws=none inherited=none");
    let program = vani.vani.display().to_string();

    let chosen = FakeLauncher::new();
    let o = DraftRunnerOptions {
        account: Some("org500".into()),
        ..options(Some(&cfg), chosen.keys())
    };
    let reply = draft_with(&vani.vani, o, "Why us?");
    assert_eq!(reply.error, None);
    assert_eq!(reply.draft.unwrap(), matched, "the key is the launcher's");
    assert_eq!(
        chosen.recorded_arguments().unwrap(),
        ["exec", "--account", "org500", "--", &program, "draft"]
    );
    assert_eq!(
        chosen.handed_key(),
        "key=unset ws=unset",
        "the launcher is handed no key and no workspace"
    );

    let by_default = FakeLauncher::new();
    assert_eq!(
        draft_with(&vani.vani, options(Some(&cfg), by_default.keys()), "q")
            .draft
            .unwrap(),
        matched
    );
    assert_eq!(
        by_default.recorded_arguments().unwrap(),
        ["exec", "--", &program, "draft"],
        "no account: the launcher picks"
    );
}

#[test]
fn other_providers_and_unreadable_configs_skip_the_launcher() {
    let (dir, vani) = (temp_dir(), fake_vani());
    let pad = "a".repeat(MAX_BYTES);
    let configs = [
        vani_config(&dir, Some("gemini")),
        vani_config(&dir, None),
        vani_config(&dir, Some("Anthropic")),
        "/nonexistent/config.json".into(),
        json_file(
            &dir,
            "big.json",
            &format!(r#"{{"llm":{{"provider":"anthropic"}},"pad":"{pad}"}}"#),
        ),
        json_file(&dir, "bad.json", r#"{"llm":{"provider":"anthropic""#),
        json_file(&dir, "type.json", r#"{"llm":{"provider":7}}"#),
        dir.path().display().to_string(),
    ];
    for cfg in configs {
        let launcher = FakeLauncher::new();
        // A gemini config's launch carries the AI Studio key; the other configs never ask for it.
        let o = DraftRunnerOptions {
            account: Some("org500".into()),
            ai_studio_key: key(Some("test-ai-studio-key")),
            ..options(Some(&cfg), launcher.keys())
        };
        let reply = draft_with(&vani.vani, o, "q");
        assert_eq!(
            reply.draft,
            Some(format!(
                "key=unset cfg={cfg} state=none ws=none inherited=none"
            )),
            "{reply:?}"
        );
        assert_eq!(
            launcher.recorded_arguments(),
            None,
            "{cfg}: the launcher must not run"
        );
    }
}

#[test]
fn no_key_never_uses_the_launcher_even_for_anthropic() {
    let dir = temp_dir();
    let cfg = vani_config(&dir, Some("anthropic"));
    let o = DraftRunnerOptions {
        account: Some("org500".into()),
        ..options(Some(&cfg), DraftRunnerKeySource::NoKey)
    };
    let reply = draft_with(&fake_vani().vani, o, "q");
    assert_eq!(
        reply.draft.unwrap(),
        format!("key=unset cfg={cfg} state=none ws=none inherited=none")
    );
}

#[test]
fn an_anthropic_run_without_the_launcher_fails_instead_of_going_keyless() {
    let (dir, vani) = (temp_dir(), fake_vani());
    let cfg = vani_config(&dir, Some("anthropic"));
    let not_installed = draft_with(&vani.vani, options(Some(&cfg), no_launcher()), "q");
    assert_eq!(not_installed.code.unwrap(), "account");
    let error = not_installed.error.unwrap();
    for looked in candidates() {
        assert!(error.contains(&looked.display().to_string()), "{error}");
    }
    let gone =
        DraftRunnerKeySource::AnthropicAccount(Some("/nonexistent/anthropic-account".into()));
    assert_eq!(
        draft_with(&vani.vani, options(Some(&cfg), gone), "q")
            .code
            .unwrap(),
        "account"
    );
    // A gemini config needs no launcher, installed or not: it needs the AI Studio key instead.
    let gemini = vani_config(&dir, Some("gemini"));
    let o = DraftRunnerOptions {
        ai_studio_key: key(Some("test-key")),
        ..options(Some(&gemini), no_launcher())
    };
    assert_eq!(draft_with(&vani.vani, o, "q").error, None);
}

/// `vani resume` asks the model which bullets fit the job, so it starts like a draft:
/// through anthropic-account, which adds the key. With no key it runs vani itself and vani builds
/// the owner's base resume; with the launcher missing it is refused like a draft rather than
/// quietly going untailored.
#[test]
fn a_resume_job_gets_the_model_key_like_a_draft() {
    let dir = temp_dir();
    let vani = fake_with_models(
        r#"[ "$1" = "resume" ] || { echo '{"error":"wrong subcommand","code":"bad_request"}'; exit 1; }
cat > /dev/null
printf '{"pdf":"JVBERi0=","name":"Resume_Acme.pdf","bytes":5,"key":"%s"}\n' "${ANTHROPIC_API_KEY:-unset}""#,
    );
    let cfg = vani_config(&dir, Some("anthropic"));
    let input = r#"{"job":{"description":"d"}}"#;
    let run = |o: DraftRunnerOptions| job(&DraftRunner::new(&vani.vani, o), JobKind::Resume, input);

    let launcher = FakeLauncher::new();
    let (read, reads) = counted(Some("should-not-be-read"));
    let reply = run(DraftRunnerOptions {
        key: read,
        ..options(Some(&cfg), launcher.keys())
    });
    assert_eq!(reply["name"], "Resume_Acme.pdf", "{reply}");
    assert_eq!(
        reply["key"], "launcher-key",
        "the model key reaches vani resume through the launcher"
    );
    assert!(
        launcher
            .recorded_arguments()
            .unwrap()
            .contains(&"resume".to_owned())
    );
    assert_eq!(reads.load(Ordering::SeqCst), 0, "the key store is not read");

    let reply = run(options(Some(&cfg), DraftRunnerKeySource::NoKey));
    assert_eq!(
        reply["key"], "unset",
        "with no key, vani builds the base resume"
    );

    let gone =
        DraftRunnerKeySource::AnthropicAccount(Some("/nonexistent/anthropic-account".into()));
    assert_eq!(
        run(options(Some(&cfg), gone))["code"],
        "account",
        "a missing launcher is refused, as for a draft"
    );
}

#[test]
fn a_bad_saved_account_never_reaches_the_launcher() {
    let (dir, vani) = (temp_dir(), fake_vani());
    let cfg = vani_config(&dir, Some("anthropic"));
    for bad in ["--repo", "a b", "../org", "org\n500", &"a".repeat(65)] {
        let launcher = FakeLauncher::new();
        let o = DraftRunnerOptions {
            account: Some(bad.into()),
            ..options(Some(&cfg), launcher.keys())
        };
        assert_eq!(
            draft_with(&vani.vani, o, "q").code.unwrap(),
            "account",
            "{bad}"
        );
        assert_eq!(launcher.recorded_arguments(), None, "{bad}");
    }
}

#[test]
fn the_launchers_refusal_becomes_an_account_reply() {
    let (dir, vani) = (temp_dir(), fake_vani());
    let cfg = vani_config(&dir, Some("anthropic"));
    let reply = draft_with(
        &vani.vani,
        options(Some(&cfg), FakeLauncher::refusing().keys()),
        "q",
    );
    assert_eq!(reply.code.unwrap(), "account");
    assert!(
        reply
            .error
            .unwrap()
            .starts_with("anthropic-account: no account registry")
    );
    assert_eq!(reply.draft, None);

    // vani's own failure after the launcher handed over stays vani's.
    let crashing = fake_with_models("cat >/dev/null\necho 'panic: boom' >&2\nexit 2");
    let launcher = FakeLauncher::new();
    let run = |vani: &Fake, text: &str| {
        draft_with(&vani.vani, options(Some(&cfg), launcher.keys()), text)
            .code
            .unwrap()
    };
    assert_eq!(run(&crashing, "q"), "provider");
    // So is the coded reply vani writes after the launcher handed over.
    assert_eq!(run(&vani, "fail"), "budget_exhausted");
}

#[test]
fn only_the_launchers_own_words_are_its_refusal() {
    assert_eq!(
        refusal(b"anthropic-account: warning: no fallback key\npanic\n"),
        None
    );
    assert_eq!(refusal(b""), None);
    assert_eq!(refusal(b"\n\n"), None);
    assert_eq!(refusal(b"panic: boom\nanthropic-account: no\n"), None);
    assert_eq!(
        refusal(b"\nanthropic-account: no registry\nsecond\n").unwrap(),
        "anthropic-account: no registry\nsecond"
    );
    let long = format!("anthropic-account: {}", "é".repeat(20_000));
    assert_eq!(refusal(long.as_bytes()).unwrap().chars().count(), 1500);
}

#[test]
fn failures_become_coded_replies() {
    let (dir, vani) = (temp_dir(), fake_vani());
    let no_key = |config: Option<&str>| options(config, DraftRunnerKeySource::NoKey);
    let code =
        |vani: &Path, o: DraftRunnerOptions, text: &str| draft_with(vani, o, text).code.unwrap();
    assert_eq!(
        code(Path::new("/nonexistent/vani"), no_key(None), "q"),
        "config"
    );
    assert_eq!(code(&vani.vani, no_key(None), "fail"), "budget_exhausted");

    let second = Duration::from_secs(1);
    let started = Instant::now();
    assert_eq!(
        code(
            &vani.vani,
            DraftRunnerOptions {
                timeout: second,
                ..no_key(None)
            },
            "slow"
        ),
        "timeout"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the timeout must stop the child"
    );

    // Through the launcher the timeout still stops vani, which it became.
    let cfg = vani_config(&dir, Some("anthropic"));
    let launcher = FakeLauncher::new();
    let started = Instant::now();
    let through = DraftRunnerOptions {
        timeout: second,
        ..options(Some(&cfg), launcher.keys())
    };
    assert_eq!(code(&vani.vani, through, "slow"), "timeout");
    assert!(started.elapsed() < Duration::from_secs(4));

    let garbage = fake("#!/bin/sh\ncat >/dev/null\necho not-json\n");
    assert_eq!(code(&garbage.vani, no_key(None), "q"), "provider");
}

// MARK: the reply

/// A code the app has never heard of (vani's `ungrounded`, a draft refused for a
/// figure nobody showed the model) is the host's own reply, passed on whole, with
/// what the draft held unbacked (`kind`).
#[test]
fn a_host_code_the_app_does_not_know_reaches_the_caller_whole() {
    let vani = fake(
        r#"#!/bin/sh
cat >/dev/null
echo '{"error":"draft: the draft says \"PhD\"","code":"ungrounded","kind":"credential"}'
exit 1
"#,
    );
    let runner = DraftRunner::new(&vani.vani, options(None, DraftRunnerKeySource::NoKey));
    let reply = runner.run(&question("q"));
    assert_eq!(reply.code.as_deref(), Some("ungrounded"));
    assert_eq!(reply.draft, None);
    assert_eq!(
        reply.error.as_deref(),
        Some(r#"draft: the draft says "PhD""#)
    );
    assert_eq!(reply.kind.as_deref(), Some("credential"));
    assert_eq!(reply.as_json_object()["kind"], "credential");
    assert!(reply.ungrounded_text().unwrap().contains("a credential"));
    let job = job(&runner, JobKind::Draft, r#"{"question":"q"}"#);
    assert_eq!(
        (&job["code"], &job["kind"]),
        (&json!("ungrounded"), &json!("credential"))
    );
}

#[test]
fn each_kind_is_worded_and_none_says_it_cited_a_figure_when_it_did_not() {
    let text = |code: &str, kind: Option<&str>| {
        let reply = DraftReply {
            kind: kind.map(str::to_owned),
            ..DraftReply::failure(code, "e")
        };
        reply.ungrounded_text()
    };
    for (kind, words) in [
        ("figure", "a figure"),
        ("years", "years of experience"),
        ("credential", "a credential"),
        ("acronym", "an acronym"),
    ] {
        let said = text("ungrounded", Some(kind)).unwrap();
        assert!(said.contains(words), "{kind}");
        assert!(
            said.ends_with("Try again, or write this answer yourself."),
            "{kind}"
        );
    }
    assert!(
        !text("ungrounded", Some("credential"))
            .unwrap()
            .contains("figure")
    );
    for kind in [None, Some(""), Some("mystery"), Some("Figure")] {
        assert!(
            text("ungrounded", kind)
                .unwrap()
                .contains("a credential or an acronym"),
            "{kind:?}"
        );
    }
    assert_eq!(text("timeout", Some("figure")), None);
    assert_eq!(
        DraftReply {
            draft: Some("d".into()),
            ..Default::default()
        }
        .ungrounded_text(),
        None
    );
    assert!(
        !DraftReply::failure("ungrounded", "e")
            .as_json_object()
            .contains_key("kind")
    );
}

#[test]
fn a_reply_reads_whole_numbers_and_refuses_the_wrong_type() {
    let read = |json: &str| serde_json::from_str::<DraftReply>(json);
    assert_eq!(
        read(r#"{"draft":"d","evidence_items":2.0}"#)
            .unwrap()
            .evidence_items,
        Some(2)
    );
    assert_eq!(read(r#"{"draft":null}"#).unwrap(), DraftReply::default());
    for bad in [r#"{"evidence_items":1.9}"#, r#"{"draft":3}"#, "[]", "null"] {
        assert!(read(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_request_from_a_browser_is_strict() {
    let mut want = question("Why?");
    want.job.company = Some("Modal".into());
    want.max_words = Some(100);
    let read = |raw: Value| DraftRunner::request(Some(&raw));
    assert_eq!(
        read(json!({"question": "Why?", "job": {"company": "Modal"}, "max_words": 100})).unwrap(),
        want
    );
    want.attempt = Some(2);
    let again =
        json!({"question": "Why?", "job": {"company": "Modal"}, "max_words": 100, "attempt": 2});
    assert_eq!(read(again).unwrap(), want);
    for bad in [
        json!(null),
        json!("Why?"),
        json!({"question": 3}),
        json!({"question": "Why?", "answers": ["x"]}),
        json!({"job": {}}),
        json!({"question": "Why?", "attempt": "2"}),
        json!({"question": "Why?", "attempt": 9}),
        json!({"question": "Why?", "attempt": -1}),
        json!({"question": "Why?", "max_words": 1.5}),
    ] {
        assert!(read(bad.clone()).is_err(), "{bad}");
    }
    assert!(DraftRunner::request(None).is_err());
    let named = read(json!({"question": "q", "x".repeat(500): 1}))
        .unwrap_err()
        .to_string();
    assert!(named.len() < 100, "a field's name is cut: {named}");

    let encoded = |attempt| {
        serde_json::to_string(&DraftRequest {
            attempt: Some(attempt),
            ..question("Why?")
        })
        .unwrap()
    };
    assert!(!encoded(0).contains("attempt"));
    assert!(encoded(2).contains(r#""attempt":2"#));
}

// MARK: the accounts

#[test]
fn lists_the_launchers_accounts() {
    let seconds = Duration::from_secs(10);
    let listed = FakeLauncher::new();
    assert_eq!(list(listed.path(), seconds).unwrap(), ["org200", "org500"]);
    assert_eq!(listed.recorded_arguments().unwrap(), ["list", "--json"]);
    let names = |json: &str| list(FakeLauncher::listing(json).path(), seconds);
    assert!(names("[]").unwrap().is_empty());
    assert_eq!(
        names(r#"[{"name":"ok"},{"name":"not ok"}]"#).unwrap(),
        ["ok"]
    );
    assert!(names("not json").is_err());
    let refused = list(FakeLauncher::refusing().path(), seconds)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("no account registry"), "{refused}");
    assert!(list(Path::new("/nonexistent/anthropic-account"), seconds).is_err());
}

#[test]
fn locates_the_first_installed_launcher() {
    let (a, b) = (FakeLauncher::new(), FakeLauncher::new());
    let missing = PathBuf::from("/nonexistent/anthropic-account");
    let not_executable = PathBuf::from(json_file(&a.0.dir, "plain", ""));
    let folder = a.0.dir.path().to_path_buf();
    let installed = [
        missing.clone(),
        not_executable,
        folder,
        b.path().into(),
        a.path().into(),
    ];
    assert_eq!(locate(&installed).as_deref(), Some(b.path()));
    assert_eq!(locate(&[missing]), None);
}

#[test]
fn the_launcher_is_looked_for_in_the_home_folder_first() {
    let looked = candidates();
    assert!(looked[0].starts_with(home_directory()), "{looked:?}");
    assert!(looked[0].parent().unwrap().ends_with(".local/bin"));
    if cfg!(target_os = "macos") {
        assert_eq!(looked[1], Path::new("/opt/homebrew/bin/anthropic-account"));
    }
}

#[test]
fn account_names() {
    for ok in ["org200", "Org.500", "a_b-c", &"a".repeat(64)] {
        assert!(is_valid_name(ok), "{ok}");
    }
    for bad in [
        "",
        "a b",
        "a/b",
        "-",
        "--account",
        "é",
        "a\0b",
        &"a".repeat(65),
    ] {
        assert!(!is_valid_name(bad), "{bad}");
    }
}

// MARK: Jarvis

/// Every kind of job whose prompt leaves this machine, with a request of its own.
const MODEL_JOBS: [(JobKind, &str); 4] = [
    (JobKind::Autofill, r#"{"provider":"claude-code"}"#),
    (JobKind::Draft, r#"{"question":"Why?"}"#),
    (JobKind::Suggest, r#"{"fields":[]}"#),
    (JobKind::Resume, r#"{"job":{"description":"Build"}}"#),
];

#[test]
fn every_model_job_forwards_the_jarvis_environment() {
    let vani = fake(
        r#"#!/bin/sh
printf '{"draft":"%s|%s|%s"}\n' "$VANI_JARVIS_BINARY" "$VANI_JARVIS_ROOT" "$VANI_JARVIS_BANK"
"#,
    );
    let jarvis = JarvisLocation::new(
        "/opt/jarvis/bin/jarvis",
        "/opt/jarvis",
        "/opt/jarvis/build/jarvis-bank",
    );
    let want = format!("{}|{}|{}", jarvis.binary, jarvis.root, jarvis.bank);
    let with = |jarvis: JarvisLocationState| {
        DraftRunner::new(
            &vani.vani,
            DraftRunnerOptions {
                jarvis,
                ..options(None, DraftRunnerKeySource::NoKey)
            },
        )
    };
    let runner = with(JarvisLocationState::Configured(jarvis));
    for (kind, payload) in MODEL_JOBS {
        assert_eq!(job(&runner, kind, payload)["draft"], want, "{kind:?}");
    }
    assert_eq!(runner.run(&question("Why Acme?")).draft.unwrap(), want);
    assert_eq!(
        with(JarvisLocationState::Absent)
            .run(&question("Why Acme?"))
            .draft
            .unwrap(),
        "||"
    );
}

#[test]
fn a_broken_jarvis_refuses_all_model_launches_without_spawning_vani() {
    let vani = fake(
        "#!/bin/sh\necho ran > \"$(dirname \"$0\")/ran\"\necho '{\"draft\":\"should not run\"}'\n",
    );
    let jarvis = JarvisLocationState::Broken("missing".into());
    let runner = DraftRunner::new(
        &vani.vani,
        DraftRunnerOptions {
            jarvis,
            ..options(None, DraftRunnerKeySource::NoKey)
        },
    );
    let reply = runner.run(&question("Why Acme?"));
    assert_eq!(reply.code.as_deref(), Some("unavailable"));
    assert_eq!(reply.draft, None);
    for (kind, payload) in MODEL_JOBS {
        let reply = job(&runner, kind, payload);
        assert_eq!(reply["code"], "unavailable", "{kind:?}");
        assert!(reply["error"].is_string(), "{kind:?}");
    }
    assert_eq!(
        vani.recorded("ran"),
        "",
        "a broken Jarvis must refuse before spawning vani"
    );

    // Commands that call no model still prepare cleanly.
    let command = arguments(&["jobs", "resume", "use", "--json", "gh:acme:1", "v1"]);
    let launch = launched(runner.prepare(&command, false, false));
    assert!(!launch.environment.contains_key("VANI_JARVIS_BINARY"));
}

// MARK: the config

#[test]
fn the_autofill_provider_and_its_fallbacks() {
    let dir = temp_dir();
    let pad = "a".repeat(MAX_BYTES);
    for (config, want) in [
        (r#"{"autofill":{"provider":"claude-code"}}"#, "claude-code"),
        (r#"{"autofill":{"provider":"antigravity"}}"#, "antigravity"),
        (r#"{"autofill":{"provider":"manvi"}}"#, "manvi"),
        (r#"{"autofill":{"provider":""}}"#, "claude-code"),
        (r#"{"autofill":{}}"#, "claude-code"),
        (r#"{"llm":{"provider":"anthropic"}}"#, "claude-code"),
        (r#"{"autofill":{"provider":"manvi""#, "claude-code"),
        (r#"{"autofill":{"provider":7}}"#, "claude-code"),
        (
            &format!(r#"{{"autofill":{{"provider":"manvi"}},"pad":"{pad}"}}"#),
            "claude-code",
        ),
    ] {
        let path = json_file(&dir, "config.json", config);
        assert_eq!(autofill_provider(Some(&path)), want, "{:.60}", config);
    }
    assert_eq!(
        autofill_provider(Some("/nonexistent/vani/config.json")),
        "claude-code"
    );
    assert_eq!(autofill_provider(dir.path().to_str()), "claude-code");
}

#[test]
fn autofill_resolves_its_default_provider_before_any_credential_check() {
    let dir = temp_dir();
    let vani = fake_with_models(
        r#"[ "$1" = "autofill" ] || { echo '{"error":"wrong subcommand","code":"bad_request"}'; exit 1; }
cat >/dev/null
printf '{"ok":true,"anthropic":"%s","gemini":"%s"}\n' "${ANTHROPIC_API_KEY:-unset}" "${GEMINI_API_KEY:-unset}""#,
    );
    let config = |llm: &str, autofill: Option<&str>| {
        let mut config = json!({ "llm": { "provider": llm, "model": "m" } });
        if let Some(provider) = autofill {
            config["autofill"] = json!({ "provider": provider });
        }
        json_file(
            &dir,
            &format!("{llm}-{}.json", autofill.unwrap_or("default")),
            &config.to_string(),
        )
    };
    let run = |o: DraftRunnerOptions, payload: &str| {
        job(&DraftRunner::new(&vani.vani, o), JobKind::Autofill, payload)
    };
    let unnamed = [r#"{"v":1}"#, r#"{"v":1,"provider":""}"#];

    // 1. anthropic with no launcher: the CLI providers launch vani directly when none is named.
    let malformed = json_file(&dir, "malformed.json", r#"{"llm":{"provider":"anthropic""#);
    let clis = [
        config("anthropic", None),
        config("anthropic", Some("claude-code")),
        config("anthropic", Some("antigravity")),
        malformed,
        "/nonexistent/vani/config.json".into(),
    ];
    for cfg in &clis {
        for payload in unnamed {
            let reply = run(options(Some(cfg), no_launcher()), payload);
            assert_eq!(
                (&reply["ok"], &reply["anthropic"]),
                (&json!(true), &json!("unset")),
                "{cfg} {payload}: {reply}"
            );
        }
    }

    // 2. autofill.provider manvi needs the account when none is named; a named CLI still does not.
    let manvi = config("anthropic", Some("manvi"));
    for payload in unnamed {
        assert_eq!(
            run(options(Some(&manvi), no_launcher()), payload)["code"],
            "account",
            "{payload}"
        );
    }
    let named = run(
        options(Some(&manvi), no_launcher()),
        r#"{"v":1,"provider":"claude-code"}"#,
    );
    assert_eq!(named["ok"], true, "{named}");
    let launcher = FakeLauncher::new();
    assert_eq!(
        run(options(Some(&manvi), launcher.keys()), unnamed[0])["anthropic"],
        "launcher-key"
    );
    let program = vani.vani.display().to_string();
    assert_eq!(
        launcher.recorded_arguments().unwrap(),
        ["exec", "--", &program, "autofill"]
    );

    // 3. gemini with no key: the CLI providers never read the key store.
    for cfg in [
        config("gemini", None),
        config("gemini", Some("antigravity")),
    ] {
        for payload in unnamed {
            let (read, reads) = counted(None);
            let reply = run(
                DraftRunnerOptions {
                    ai_studio_key: read,
                    ..options(Some(&cfg), no_launcher())
                },
                payload,
            );
            assert_eq!(
                (&reply["ok"], &reply["gemini"]),
                (&json!(true), &json!("unset")),
                "{cfg} {payload}: {reply}"
            );
            assert_eq!(reads.load(Ordering::SeqCst), 0);
        }
    }

    // 4. gemini with autofill.provider manvi: refused without a key, and the key reaches vani.
    let manvi = config("gemini", Some("manvi"));
    let with_key = |value| DraftRunnerOptions {
        ai_studio_key: key(value),
        ..options(Some(&manvi), no_launcher())
    };
    for payload in unnamed {
        assert_eq!(
            run(with_key(None), payload)["code"],
            "keychain",
            "{payload}"
        );
    }
    assert_eq!(
        run(with_key(Some("test-gemini-key")), unnamed[0])["gemini"],
        "test-gemini-key"
    );

    // 5. The PII guard holds although the job takes no key.
    let jarvis = JarvisLocationState::Broken("missing".into());
    let guarded = DraftRunnerOptions {
        jarvis,
        ..options(Some(&clis[0]), no_launcher())
    };
    assert_eq!(run(guarded, unnamed[0])["code"], "unavailable");
}

// MARK: Adzuna

fn adzuna_config(dir: &TempDir, watchlist: &str) -> String {
    json_file(
        dir,
        "config.json",
        &format!(
            r#"{{"version":1,"watchlist":{watchlist},"llm":{{"provider":"openrouter","model":"m"}}}}"#
        ),
    )
}

fn adzuna_environment(
    config: &str,
    adzuna_key: KeyLookup,
    keys: DraftRunnerKeySource,
    command: &[&str],
    with_decision_key: bool,
) -> BTreeMap<String, String> {
    let vani = fake_vani();
    let runner = DraftRunner::new(
        &vani.vani,
        DraftRunnerOptions {
            adzuna_key,
            ..options(Some(config), keys)
        },
    );
    launched(runner.prepare(&arguments(command), with_decision_key, true)).environment
}

#[test]
fn an_adzuna_board_carries_the_key_pair() {
    let dir = temp_dir();
    let cfg = adzuna_config(
        &dir,
        r#"[{"ats":"gh","token":"acme"},{"ats":"ad","token":"us"}]"#,
    );
    assert!(has_adzuna_board(Some(&cfg)));
    let env = adzuna_environment(
        &cfg,
        key(Some("  app123:key/with+chars=  ")),
        no_launcher(),
        &["daemon"],
        true,
    );
    assert_eq!(env["VANI_ADZUNA_APP_ID"], "app123");
    assert_eq!(env["VANI_ADZUNA_APP_KEY"], "key/with+chars=");
    assert_eq!(env["VANI_NO_KEYCHAIN"], "1");
}

/// Only the commands that read boards get the pair, with or without the decision key; the item is
/// not read without an Adzuna board, nor under the host's --no-keychain.
#[test]
fn only_board_reading_runs_get_the_pair() {
    let dir = temp_dir();
    let cfg = adzuna_config(&dir, r#"[{"ats":"ad","token":"us"}]"#);
    for command in [&["run-once", "--list-only"][..], &["daemon"]] {
        let env = adzuna_environment(&cfg, key(Some("i:k")), no_launcher(), command, false);
        assert_eq!(env["VANI_ADZUNA_APP_KEY"], "k", "{command:?}");
    }
    let never = |cfg: &str, keys: DraftRunnerKeySource, command: &str| {
        let (read, reads) = counted(Some("a:b"));
        let env = adzuna_environment(cfg, read, keys, &[command], true);
        assert!(
            !env.contains_key("VANI_ADZUNA_APP_KEY") && !env.contains_key("VANI_ADZUNA_APP_ID"),
            "{command}"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 0, "{command}");
    };
    never(&cfg, no_launcher(), "suggest");
    never(&cfg, no_launcher(), "run-request");
    never(&cfg, DraftRunnerKeySource::NoKey, "daemon");
    let without = adzuna_config(&dir, r#"[{"ats":"gh","token":"acme"}]"#);
    assert!(!has_adzuna_board(Some(&without)));
    never(&without, no_launcher(), "daemon");
}

/// A missing, refused or malformed item never refuses the launch: the run goes ahead and
/// the Adzuna board fails with its own message.
#[test]
fn a_bad_adzuna_item_launches_without_the_key() {
    let dir = temp_dir();
    let cfg = adzuna_config(&dir, r#"[{"ats":"ad","token":"us"}]"#);
    let denied: KeyLookup = Arc::new(|| Err(BankError::new("denied", None)));
    for lookup in [key(None), key(Some("no-colon")), denied] {
        let env = adzuna_environment(&cfg, lookup, no_launcher(), &["daemon"], true);
        assert!(
            !env.contains_key("VANI_ADZUNA_APP_ID") && !env.contains_key("VANI_ADZUNA_APP_KEY")
        );
    }
}

#[test]
fn an_adzuna_item_is_an_id_and_a_key() {
    let long = format!("id:{}", "k".repeat(129));
    for bad in [
        None,
        Some(""),
        Some("no-colon"),
        Some(":key"),
        Some("id:"),
        Some("id:has space"),
        Some(&long),
        Some("id:k\u{7}"),
    ] {
        assert_eq!(DraftRunner::adzuna_pair(bad), None, "{bad:?}");
    }
    assert_eq!(
        DraftRunner::adzuna_pair(Some("id:a:b")),
        Some(("id".into(), "a:b".into())),
        "only the first colon splits"
    );
}

#[test]
fn unreadable_configs_have_no_adzuna_board() {
    let dir = temp_dir();
    for path in [
        "/nonexistent/config.json".to_owned(),
        json_file(&dir, "bad.json", r#"{"watchlist":[{"ats":"ad""#),
        json_file(&dir, "type.json", r#"{"watchlist":{"ats":"ad"}}"#),
        json_file(&dir, "mixed.json", r#"{"watchlist":[{"ats":"ad"},7]}"#),
        dir.path().display().to_string(),
    ] {
        assert!(!has_adzuna_board(Some(&path)), "{path}");
    }
}

// MARK: pasted keys

#[test]
fn a_pasted_key_is_checked_and_never_repeated() {
    assert_eq!(
        validated_model_key("  sk-or-v1-abc\n").unwrap(),
        "sk-or-v1-abc"
    );
    let long = "k".repeat(MAX_MODEL_KEY_BYTES + 1);
    for bad in ["", "   ", "sk a", "sk\nsecond", "sk\u{A0}x", "ключ", &long] {
        let error = validated_model_key(bad).unwrap_err().to_string();
        assert!(
            bad.chars().count() <= 3 || !error.contains(bad),
            "an error repeats the key"
        );
    }
}

#[test]
fn a_key_is_saved_and_removed_under_its_service_only() {
    let max = MAX_MODEL_SERVICE_BYTES - "-api-key".len();
    let (longest, oversized) = (
        format!("{}-api-key", "a".repeat(max)),
        format!("{}-api-key", "a".repeat(max + 1)),
    );
    for good in [
        OPEN_ROUTER_SERVICE,
        SUBQ_SERVICE,
        GEMINI_SERVICE,
        ANTHROPIC_SERVICE,
        "custom-provider-api-key",
        "my-provider-2-api-key",
        &longest,
    ] {
        assert!(is_valid_model_service(good), "{good}");
        let mut saved = None;
        set_model_key_with(
            "sk-x",
            good,
            "owner",
            |_, _, _| Err(KeychainFailure::NotFound),
            |service, account, key| {
                saved = Some([service, account, key].map(str::to_owned));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(saved.unwrap(), [good, "owner", "sk-x"]);
        let mut removed = None;
        remove_model_key_with(good, "owner", |service, _| {
            removed = Some(service.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(removed.unwrap(), good);
        let never = |_: &str, _: &str, _: &str| -> Result<(), KeychainFailure> {
            panic!("an empty key was saved")
        };
        let empty = set_model_key_with("", good, "owner", never, never)
            .unwrap_err()
            .to_string();
        assert!(empty.contains("empty"), "{good}: {empty}");
    }
    // A bad service name is refused before the store is asked.
    for bad in [
        "",
        "anything-else",
        "-api-key",
        "-leading-api-key",
        "trailing--api-key",
        "empty--segment-api-key",
        "Gemini-api-key",
        "subq-api-key ",
        " subq-api-key",
        "foo/bar-api-key",
        "foo\\bar-api-key",
        "café-api-key",
        &oversized,
    ] {
        assert!(!is_valid_model_service(bad), "{bad}");
        let never = |_: &str, _: &str, _: &str| -> Result<(), KeychainFailure> { panic!("{bad}") };
        assert!(set_model_key_with("sk-x", bad, "owner", never, never).is_err());
        assert!(remove_model_key_with(bad, "owner", |_, _| panic!("{bad}")).is_err());
    }
}

#[test]
fn what_the_key_store_refuses_is_said_without_the_key() {
    let refused = |_: &str, _: &str, _: &str| Err(KeychainFailure::Status("status -25308".into()));
    let error = set_model_key_with("sk-secret", SUBQ_SERVICE, "o", refused, |_, _, _| {
        panic!("added")
    })
    .unwrap_err()
    .to_string();
    assert_eq!(
        error,
        format!("The {KEY_STORE} refused to save subq-api-key (status -25308)")
    );
    let error = remove_model_key_with(SUBQ_SERVICE, "o", |_, _| {
        Err(KeychainFailure::Status("status -1".into()))
    });
    assert_eq!(
        error.unwrap_err().to_string(),
        format!("The {KEY_STORE} refused to remove subq-api-key (status -1)")
    );
    assert!(
        remove_model_key_with(SUBQ_SERVICE, "o", |_, _| Err(KeychainFailure::NotFound)).is_ok()
    );
}

#[test]
fn a_launch_may_read_only_model_key_items() {
    for ok in ["my-gateway-api-key", OPEN_ROUTER_SERVICE, GEMINI_SERVICE] {
        assert!(is_allowed_model_key_service(ok), "{ok}");
    }
    for bad in [
        ANTHROPIC_SERVICE,
        "anything-else",
        "",
        "-api-key",
        "login password",
        "-x-api-key",
    ] {
        assert!(!is_allowed_model_key_service(bad), "{bad}");
    }
}

#[test]
fn a_key_read_is_bounded() {
    let short = Duration::from_millis(50);
    let slow: KeyLookup = Arc::new(|| {
        std::thread::sleep(Duration::from_secs(2));
        Ok(Some("late".into()))
    });
    let started = Instant::now();
    let error = DraftRunner::bounded(slow, short).unwrap_err().to_string();
    assert!(error.contains("was not answered within"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(1));
    let broken: KeyLookup = Arc::new(|| panic!("a lookup that dies"));
    assert!(
        DraftRunner::bounded(broken, Duration::from_secs(5)).is_err(),
        "a lookup that dies is no answer"
    );
    assert_eq!(
        DraftRunner::bounded(key(Some("k")), Duration::from_secs(5))
            .unwrap()
            .as_deref(),
        Some("k")
    );
}

// MARK: the keys a launch carries

const SENTINEL: &str = "MODEL-KEY-SENTINEL-not-a-real-key";

#[test]
fn a_failing_config_models_falls_back_to_the_openrouter_key() {
    let bad_json = fake("#!/bin/sh\necho 'not-json'\nexit 0\n");
    let failing = fake("#!/bin/sh\necho 'boom' >&2\nexit 2\n");
    for vani in [
        &bad_json.vani,
        &failing.vani,
        Path::new("/nonexistent/vani"),
    ] {
        let o = DraftRunnerOptions {
            decision_key: Some(key(Some(SENTINEL))),
            ..options(None, DraftRunnerKeySource::NoKey)
        };
        let launch =
            launched(DraftRunner::new(vani, o).prepare(&arguments(&["run-once"]), true, true));
        assert_eq!(launch.environment["OPENROUTER_API_KEY"], SENTINEL);
        assert_eq!(launch.decision_key, DraftRunnerKeyOutcome::Present);
    }
}

#[test]
fn a_subq_launch_carries_the_subq_key_only() {
    let (dir, vani) = (temp_dir(), fake_with_models("exit 1"));
    let cfg = json_file(
        &dir,
        "c.json",
        r#"{"decide":{"provider":"subq"},"llm":{"provider":"anthropic","model":"claude-opus-5-5"}}"#,
    );
    let o = DraftRunnerOptions {
        decision_key: Some(key(Some(SENTINEL))),
        ..options(Some(&cfg), DraftRunnerKeySource::NoKey)
    };
    let launch =
        launched(DraftRunner::new(&vani.vani, o).prepare(&arguments(&["run-once"]), true, true));
    assert_eq!(launch.environment["SUBQ_API_KEY"], SENTINEL);
    assert!(!launch.environment.contains_key("OPENROUTER_API_KEY"));
    assert_eq!(launch.environment["VANI_NO_KEYCHAIN"], "1");
    assert_eq!(launch.decision_key, DraftRunnerKeyOutcome::Present);
}

#[test]
fn a_decision_key_that_was_not_read_says_which_way() {
    let vani = fake_with_models("exit 1");
    let outcome = |lookup: KeyLookup| {
        let o = DraftRunnerOptions {
            decision_key: Some(lookup),
            ..options(None, DraftRunnerKeySource::NoKey)
        };
        let launch =
            launched(DraftRunner::new(&vani.vani, o).prepare(&arguments(&["suggest"]), true, true));
        assert_eq!(
            launch.environment["VANI_NO_KEYCHAIN"], "1",
            "vani never asks behind the app"
        );
        launch.decision_key
    };
    assert_eq!(outcome(key(None)), DraftRunnerKeyOutcome::NotFound);
    assert_eq!(outcome(key(Some(" "))), DraftRunnerKeyOutcome::NotFound);
    let denied: KeyLookup = Arc::new(|| Err(BankError::new("denied", None)));
    assert_eq!(
        outcome(denied),
        DraftRunnerKeyOutcome::Failed("denied".into())
    );
}

#[test]
fn a_gemini_llm_launch_carries_the_ai_studio_key() {
    let (dir, vani) = (temp_dir(), fake_with_models("exit 1"));
    let cfg = json_file(
        &dir,
        "c.json",
        r#"{"llm":{"provider":"gemini","model":"gemini-4-hydrogen"},"decide":{"provider":"gemini"}}"#,
    );
    let (studio, studio_reads) = counted(Some(SENTINEL));
    let (decision, decision_reads) = counted(None);
    let o = DraftRunnerOptions {
        ai_studio_key: studio,
        decision_key: Some(decision),
        ..options(Some(&cfg), no_launcher())
    };
    let launch =
        launched(DraftRunner::new(&vani.vani, o).prepare(&arguments(&["run-once"]), true, true));
    assert_eq!(
        launch.program, vani.vani,
        "a gemini config starts vani itself, not anthropic-account"
    );
    assert_eq!(launch.environment["GEMINI_API_KEY"], SENTINEL);
    assert_eq!(launch.environment["VANI_NO_KEYCHAIN"], "1");
    assert_eq!(launch.decision_key, DraftRunnerKeyOutcome::Present);
    assert_eq!(studio_reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        decision_reads.load(Ordering::SeqCst),
        0,
        "the decision model shares the key just read"
    );
}

#[test]
fn a_gemini_llm_launch_without_a_key_is_refused_with_the_fix() {
    let (dir, vani) = (temp_dir(), fake_with_models("exit 1"));
    let cfg = json_file(
        &dir,
        "c.json",
        r#"{"llm":{"provider":"gemini","model":"gemini-4-hydrogen"}}"#,
    );
    let draft = arguments(&["draft"]);
    for value in [None, Some("  ")] {
        let o = DraftRunnerOptions {
            ai_studio_key: key(value),
            ..options(Some(&cfg), no_launcher())
        };
        let DraftRunnerPrepared::Refused(reply) =
            DraftRunner::new(&vani.vani, o).prepare(&draft, false, true)
        else {
            panic!("launched keyless")
        };
        assert_eq!(reply.code.unwrap(), "keychain");
        let error = reply.error.unwrap();
        assert!(
            error.contains(GEMINI_SERVICE) && error.contains("Settings"),
            "{error}"
        );
    }
    // A job that calls no model never reads it, nor does the host's --no-keychain.
    for (keys, command, uses_model) in [
        (no_launcher(), "jobs", false),
        (DraftRunnerKeySource::NoKey, "draft", true),
    ] {
        let (read, reads) = counted(None);
        let o = DraftRunnerOptions {
            ai_studio_key: read,
            ..options(Some(&cfg), keys)
        };
        launched(DraftRunner::new(&vani.vani, o).prepare(
            &arguments(&[command]),
            false,
            uses_model,
        ));
        assert_eq!(reads.load(Ordering::SeqCst), 0, "{command}");
    }
}

// MARK: the keys only a workflow needs

/// `vani config models` replies `json`.
fn vani_replying(json: &str) -> Fake {
    let vani = fake("#!/bin/sh\ncat \"$(dirname \"$0\")/reply\"\n");
    vani.write("reply", json);
    vani
}

/// The launch of a board run whose workflow keys come from `key`, and which items it asked for.
fn workflow_launch(
    json: &str,
    keys: DraftRunnerKeySource,
    key_for: ServiceKeyLookup,
) -> (DraftRunnerLaunch, Vec<String>, Fake) {
    let vani = vani_replying(json);
    let reads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = reads.clone();
    let o = DraftRunnerOptions {
        keychain_timeout: Duration::from_secs(1),
        decision_key: Some(key(Some("or-test"))),
        workflow_key: Arc::new(move |service: &str| {
            seen.lock().unwrap().push(service.to_owned());
            key_for(service)
        }),
        ..options(None, keys)
    };
    let launch =
        launched(DraftRunner::new(&vani.vani, o).prepare(&arguments(&["run-once"]), true, true));
    let reads = reads.lock().unwrap().clone();
    (launch, reads, vani)
}

fn sentinel_key() -> ServiceKeyLookup {
    Arc::new(|_| Ok(Some(SENTINEL.to_owned())))
}

#[test]
fn a_workflow_providers_key_reaches_the_launch() {
    let reply = crate::model_settings_draft::tests::reply();
    let (launch, reads, _vani) =
        workflow_launch(&reply, FakeLauncher::new().keys(), sentinel_key());
    // The launcher was removed with its folder; what was prepared is what is looked at.
    assert_eq!(launch.environment["MY_GW_API_KEY"], SENTINEL);
    assert_eq!(launch.environment["OPENROUTER_API_KEY"], "or-test");
    assert_eq!(
        reads,
        ["my-gw-api-key"],
        "each key is read once, the decision key by its own lookup"
    );
    assert!(!launch.arguments.iter().any(|a| a.contains(SENTINEL)));
}

#[test]
fn a_missing_workflow_key_does_not_stop_the_run() {
    let lookups: [ServiceKeyLookup; 4] = [
        Arc::new(|_| Ok(None)),
        Arc::new(|_| Ok(Some("  ".into()))),
        Arc::new(|_| Err(BankError::new("denied", None))),
        Arc::new(|_| {
            std::thread::sleep(Duration::from_secs(3));
            Ok(Some("late".into()))
        }),
    ];
    let launcher = FakeLauncher::new();
    for (i, lookup) in lookups.into_iter().enumerate() {
        let reply = crate::model_settings_draft::tests::reply();
        let (launch, ..) = workflow_launch(&reply, launcher.keys(), lookup);
        assert!(
            !launch.environment.contains_key("MY_GW_API_KEY"),
            "lookup {i}"
        );
    }
}

#[test]
fn a_run_without_the_key_store_reads_no_workflow_key() {
    let reply = crate::model_settings_draft::tests::reply();
    let (launch, reads, _vani) =
        workflow_launch(&reply, DraftRunnerKeySource::NoKey, sentinel_key());
    assert!(!launch.environment.contains_key("MY_GW_API_KEY"));
    assert!(reads.is_empty());
}

#[test]
fn a_key_route_cannot_read_another_item() {
    let reply = crate::model_settings_draft::tests::reply_with(
        r#"[{"service":"my-gw-api-key","env":"MY_GW_API_KEY"},{"service":"openrouter-api-key","env":"OPENROUTER_API_KEY"}]"#,
        r#"[{"service":"anthropic-api-key","env":"X"},{"service":"login password","env":"Y"},{"service":"","env":"Z"}]"#,
    );
    let launcher = FakeLauncher::new();
    let (launch, reads, _vani) = workflow_launch(&reply, launcher.keys(), sentinel_key());
    assert!(reads.is_empty(), "{reads:?}");
    assert!(!launch.environment.values().any(|v| v == SENTINEL));
}

#[test]
fn claude_on_one_workflow_still_gets_its_account() {
    use crate::model_settings_draft::tests::reply;
    let json = reply()
        .replace(
            r#""llm":{"provider":"anthropic","model":"claude-opus-5-5","triage_model":"claude-sonnet-5-5""#,
            r#""llm":{"provider":"","model":"","triage_model":"""#,
        )
        .replace(
            r#""provider":"my-gw","model":"m-new","overridden":true"#,
            r#""provider":"anthropic","model":"claude-opus-5-5","overridden":true"#,
        );
    let none: ServiceKeyLookup = Arc::new(|_| Ok(None));
    let launcher = FakeLauncher::new();
    let (launch, ..) = workflow_launch(&json, launcher.keys(), none.clone());
    assert_eq!(launch.program, launcher.path());
    // Without anthropic-account the rest of the run still goes ahead.
    let (launch, _, vani) = workflow_launch(&json, no_launcher(), none);
    assert_eq!(launch.program, vani.vani);
}

// MARK: vani data

#[test]
fn a_data_command_checks_the_exit_status() {
    let run = |body: &str| {
        let vani = fake(&format!("#!/bin/sh\n{body}\n"));
        let runner = DraftRunner::new(&vani.vani, options(None, DraftRunnerKeySource::NoKey));
        let wipe = arguments(&["wipe", "--scope", "keychain", "--yes", "--json"]);
        runner.run_data_command(&wipe, DraftRunner::DATA_COMMAND_TIMEOUT)
    };
    let (ok, why) = run("echo '{\"scope\":\"keychain\"}'\nexit 1");
    assert!(
        !ok && why.contains("status 1"),
        "a partial wipe used to count as success: {why}"
    );
    assert!(!run("exit 1").0);
    assert_eq!(
        run("echo '{\"error\":\"nope\"}'\nexit 0"),
        (false, "nope".into())
    );
    assert_eq!(
        run("echo '{\"scope\":\"keychain\"}'\nexit 0"),
        (true, String::new())
    );
}

#[test]
fn the_config_the_fake_reads_names_its_provider() {
    let dir = temp_dir();
    let vani = fake_vani();
    let cfg = vani_config(&dir, Some("anthropic"));
    let client = ModelSwitchClient::new(&vani.vani, Some(cfg), None, ModelSwitchClient::TIMEOUT);
    assert_eq!(client.load().unwrap().llm.provider, "anthropic");
}
