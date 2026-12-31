//! From Swift: `DemoActionTests.testSetupAuditDoctorAndRefreshRunWhenAvailable`, its part on this sheet (the rest is
//! of other panes), and what `AccessibilitySourceGuardrailTests` reads in the sheet's source: the words of a summary
//! that is too long, its disabled Save, and the run error, which is shown and not said twice.

use std::sync::Mutex;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};
use serde_json::{Value, json};
use vani_kit::bank_validator::BankError;

use super::*;
use crate::jobs_fixture::{eventually, script, write_json};
use crate::test_app::{TestApp, act, screen_text, shows};

/// Logs each call, and answers from the files beside it. A call with no file to answer from fails.
const VANI: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls.log"
say() { [ -f "$d/$1.json" ] && exec cat "$d/$1.json"; echo "vani: $1: no reply" >&2; exit 1; }
case "$1 $2 $3" in
"watchlist list "*) say boards ;;
"watchlist add "*)
  case "$*" in *refused*) echo '{"error":"no board refused on greenhouse"}'; exit 1 ;; esac
  cp "$d/boards-after.json" "$d/boards.json"; echo '{"board":{"ats":"gh","token":"stripe","company":"Stripe"}}' ;;
"watchlist remove "*) echo '[]' > "$d/boards.json"; echo '{"removed":{"ats":"gh","token":"stripe"}}' ;;
"config target-summary --set") cat > "$d/summary.sent"; say saved ;;
"config target-summary --set-words") cat > "$d/words.sent"; say words ;;
"config target-summary "*) say summary ;;
"config models "*) say models ;;
"status --json "*) say status ;;
"run-request "*) echo '{"requested_at":"2026-10-20T00:00:00Z","options":{},"daemon_pid":4242}' ;;
*) echo "vani: unknown command" >&2; exit 2 ;;
esac
"#;

/// A key store that has a key for one service. It must never be asked to write.
struct Keys(&'static str, Mutex<Vec<String>>);

impl ModelKeyStore for Keys {
    fn exists(&self, service: &str) -> Option<bool> {
        self.1.lock().unwrap().push(service.to_owned());
        Some(service == self.0)
    }

    fn save(&self, _: &str, _: &str) -> Result<(), BankError> {
        unreachable!("this sheet takes no key")
    }

    fn remove(&self, _: &str) -> Result<(), BankError> {
        unreachable!("this sheet removes no key")
    }
}

fn summary(text: &str, change: impl FnOnce(&mut Value)) -> Value {
    let mut reply = json!({"target_summary": text, "max_bytes": 40, "identifying_words_path": "/s/words.txt",
        "identifying_words_ok": false});
    change(&mut reply);
    reply
}

fn models() -> Value {
    json!({
        "decision": {"provider": "openrouter", "model": "liquid/d1.3-ultra", "choices": [{"id": "openrouter",
            "label": "Liquid (OpenRouter)", "model": "liquid/d1.3-ultra", "host": "openrouter.ai",
            "keychain_service": "openrouter-api-key", "key_envs": ["OPENROUTER_API_KEY"]}]},
        "llm": {"provider": "anthropic", "model": "claude-opus-5-5", "triage_model": "", "choices": [{"id": "anthropic",
            "label": "Claude (Manvi)", "models": []}]},
        "autofill": {"configured": true, "ready": true, "status": "ready", "provider": "claude-code",
            "model": "claude-sonnet-5-5", "source": "cli", "detail": "uses your local CLI login"}})
}

fn status() -> Value {
    json!({"version": 1, "generated_at": "2026-10-20T00:00:00Z", "state_dir": "/s",
        "config": {"ok": true, "boards": 1},
        "ledger": {"ok": true, "exists": true, "path": "/l", "total": 1234, "by_status": {}},
        "last_run": {"ok": true, "state": "ok", "started_at": "2026-10-20T00:00:00Z",
            "finished_at": "2026-10-20T00:10:00Z"},
        "daemon": {"ok": true, "running": true, "pid": 4242},
        "schedule": {"ok": true, "daily_at": "08:30", "timezone": "UTC"},
        "backends": {"ok": true, "day": "2026-10-20", "items": []},
        "decide": {"ok": true, "local_configured": false, "lappi_configured": false}})
}

struct Setup {
    app: TestApp,
    window: AnyWindowHandle,
    sheet: Entity<OnboardingWizardSheet>,
    keys: Arc<Keys>,
}

/// The sheet over a vani that answers, on this step, once everything it reads was read.
async fn setup(step: i64, change: impl FnOnce(&TestApp), cx: &mut TestAppContext) -> Setup {
    let app = TestApp::new(cx).await;
    script(&app.path("vani"), VANI);
    let stripe = json!([{"ats": "gh", "token": "stripe", "company": "Stripe"}]);
    write_json(&app.path("boards.json"), &json!([]));
    write_json(&app.path("boards-after.json"), &stripe);
    write_json(&app.path("summary.json"), &summary("Systems roles", |_| {}));
    write_json(&app.path("models.json"), &models());
    write_json(&app.path("status.json"), &status());
    change(&app);
    app.models
        .app
        .update(cx, |app, cx| app.open_onboarding_wizard(Some(step), cx));
    let keys = Arc::new(Keys("openrouter-api-key", Mutex::default()));
    let store = Arc::clone(&keys);
    let (window, sheet) = app
        .window((680., 900.), cx, move |window, cx| {
            cx.new(|cx| OnboardingWizardSheet::with_key_store(store, window, cx))
        })
        .await;
    let s = Setup {
        app,
        window,
        sheet,
        keys,
    };
    s.settled(cx).await;
    s
}

impl Setup {
    async fn settled(&self, cx: &mut TestAppContext) {
        eventually(cx, "the reads", |cx| {
            let s = self.sheet.read(cx);
            !s.boards_loading && !s.board_busy && !s.summary_busy && !s.models_loading
        })
        .await;
        let read = self
            .app
            .models
            .pipeline
            .update(cx, |p, cx| p.refresh(false, cx));
        read.await;
        cx.run_until_parked();
    }

    async fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| window.click(id, cx));
        self.settled(cx).await;
    }

    async fn write(&self, id: &'static str, text: &str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| {
            window.click(id, cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-a"
                } else {
                    "ctrl-a"
                },
                cx,
            );
            window.input(text, cx);
        });
    }

    fn text(&self, cx: &mut TestAppContext) -> String {
        screen_text(self.window, cx)
    }

    #[track_caller]
    fn assert_says(&self, wanted: &[&str], cx: &mut TestAppContext) {
        let text = self.text(cx);
        for want in wanted {
            assert!(text.contains(want), "{want:?} is not in\n{text}");
        }
    }

    fn off(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        act(self.window, cx, |window, _| {
            window.find(id).disabled() == Some(true)
        })
    }

    fn step(&self, cx: &mut TestAppContext) -> i64 {
        self.app
            .models
            .app
            .read_with(cx, |app, _| app.onboarding_step())
    }

    fn is_open(&self, cx: &mut TestAppContext) -> bool {
        self.app
            .models
            .app
            .read_with(cx, |app, _| app.show_onboarding_wizard())
    }

    fn calls(&self, verb: &str) -> Vec<String> {
        let log = std::fs::read_to_string(self.app.path("calls.log")).unwrap_or_default();
        log.lines()
            .filter(|c| c.starts_with(verb))
            .map(str::to_owned)
            .collect()
    }
}

#[gpui_kit::test]
async fn the_steps_go_forward_and_back(cx: &mut TestAppContext) {
    let s = setup(0, |_| {}, cx).await;
    s.assert_says(
        &[
            "Set up Vani",
            "1. Boards",
            "2. Target summary",
            "3. Model",
            "4. Verify",
        ],
        cx,
    );
    assert!(
        !shows(s.window, "setup.back", cx),
        "nothing before the first"
    );
    s.click("setup.next", cx).await;
    assert_eq!(s.step(cx), 1);
    s.click("setup.back", cx).await;
    assert_eq!(s.step(cx), 0);
    // Enter is Next while the step itself has the focus.
    act(s.window, cx, |window, cx| window.press("enter", cx));
    assert_eq!(s.step(cx), 1);
    s.click("setup.steps.4", cx).await;
    assert_eq!(s.step(cx), 3);
    assert!(!shows(s.window, "setup.next", cx), "nothing after the last");
    s.click("setup.finish", cx).await;
    assert!(!s.is_open(cx));
    assert_eq!(s.step(cx), 3, "resumed where it was left");
}

#[gpui_kit::test]
async fn a_step_that_is_not_one_is_the_first(cx: &mut TestAppContext) {
    for step in [-1, 4, i64::MAX, i64::MIN] {
        assert_eq!(Step::at(step), Step::Watchlist, "{step}");
    }
    // A step said by the model, and not by this sheet, is followed.
    let s = setup(0, |_| {}, cx).await;
    s.app
        .models
        .app
        .update(cx, |app, cx| app.set_onboarding_step(2, cx));
    s.settled(cx).await;
    s.assert_says(&["Decision model"], cx);
}

#[gpui_kit::test]
async fn boards_are_added_and_removed(cx: &mut TestAppContext) {
    let s = setup(0, |_| {}, cx).await;
    s.assert_says(
        &[
            "Configured boards (0)",
            "No boards configured yet.",
            "Add Stripe",
        ],
        cx,
    );
    assert!(s.off("setup.add_board", cx), "no token");
    s.click("setup.starter.stripe", cx).await;
    let added = s.calls("watchlist add");
    assert!(
        added[0].contains("--ats gh --token stripe --company Stripe --allow-host"),
        "{added:?}"
    );
    s.assert_says(&["Configured boards (1)", "Stripe, added"], cx);
    assert!(s.off("setup.starter.stripe", cx));

    act(s.window, cx, |window, cx| {
        window.within("setup.board.0").click("remove", cx)
    });
    s.settled(cx).await;
    assert!(s.calls("watchlist remove")[0].contains("--ats gh --token stripe"));
    s.assert_says(&["No boards configured yet."], cx);

    // A custom board, by Enter; its token is also its name when none was given, and the field is then empty.
    s.write("setup.token", "  acme  ", cx).await;
    act(s.window, cx, |window, cx| window.press("enter", cx));
    s.settled(cx).await;
    let added = s.calls("watchlist add");
    assert!(
        added[1].contains("--ats gh --token acme --company acme"),
        "{added:?}"
    );
    assert_eq!(
        s.sheet
            .read_with(cx, |s, cx| s.token.read(cx).value().to_string()),
        ""
    );
    assert_eq!(s.step(cx), 0, "Enter in a field is not Next");
}

#[gpui_kit::test]
async fn a_refused_board_keeps_what_was_typed(cx: &mut TestAppContext) {
    let s = setup(0, |_| {}, cx).await;
    s.write("setup.token", "refused; rm -rf $(x)", cx).await;
    s.click("setup.add_board", cx).await;
    assert!(shows(s.window, "setup.error", cx));
    s.assert_says(&["no board refused on greenhouse"], cx);
    assert_eq!(
        s.sheet
            .read_with(cx, |s, cx| s.token.read(cx).value().to_string()),
        "refused; rm -rf $(x)"
    );
    s.click("setup.next", cx).await;
    assert!(
        !shows(s.window, "setup.error", cx),
        "an error is its step's"
    );
}

#[gpui_kit::test]
async fn boards_that_cannot_be_read_are_not_none(cx: &mut TestAppContext) {
    let s = setup(
        0,
        |app| std::fs::write(app.path("boards.json"), "{not json").unwrap(),
        cx,
    )
    .await;
    let text = s.text(cx);
    assert!(
        text.contains("The configured boards could not be read."),
        "{text}"
    );
    assert!(
        !text.contains("No boards configured yet.") && shows(s.window, "setup.error", cx),
        "{text}"
    );
    s.click("setup.steps.4", cx).await;
    s.assert_says(
        &["could not be read, so there is nothing to fetch yet."],
        cx,
    );
    assert!(s.off("setup.fetch", cx));
}

#[gpui_kit::test]
async fn the_identifying_words_leave_the_sheet_once_saved(cx: &mut TestAppContext) {
    let words = summary("Systems roles", |w| w["identifying_words_ok"] = json!(true));
    let s = setup(1, |app| write_json(&app.path("words.json"), &words), cx).await;
    s.assert_says(&["Needs terms", "/s/words.txt", "13 of 40 bytes"], cx);
    assert!(s.off("setup.save_words", cx), "nothing to add");
    s.write("setup.identifying_words", "example-handle", cx)
        .await;
    s.click("setup.save_words", cx).await;
    assert_eq!(
        std::fs::read_to_string(s.app.path("words.sent")).unwrap(),
        "example-handle"
    );
    let calls = s.calls("");
    assert!(
        !calls.iter().any(|c| c.contains("example-handle")),
        "never an argument: {calls:?}"
    );
    s.assert_says(&["Added to identifying-words.txt.", "Ready"], cx);
    assert!(!s.text(cx).contains("example-handle"));
    assert!(
        s.sheet
            .read_with(cx, |s, cx| s.identifying_words.read(cx).value().is_empty())
    );
}

#[gpui_kit::test]
async fn a_summary_over_the_limit_cannot_be_saved(cx: &mut TestAppContext) {
    let s = setup(
        1,
        |app| {
            write_json(
                &app.path("saved.json"),
                &summary("Distributed systems", |_| {}),
            )
        },
        cx,
    )
    .await;
    // Bytes are counted, not letters.
    s.write("setup.target_summary", &"é".repeat(21), cx).await;
    s.assert_says(
        &["42 of 40 bytes: over limit by 2 bytes. Shorten to save."],
        cx,
    );
    assert!(s.off("setup.save_summary", cx));
    s.write("setup.target_summary", "distributed systems", cx)
        .await;
    s.click("setup.save_summary", cx).await;
    assert_eq!(
        std::fs::read_to_string(s.app.path("summary.sent")).unwrap(),
        "distributed systems"
    );
    s.assert_says(&["Saved target_summary."], cx);
    let shown = s
        .sheet
        .read_with(cx, |s, cx| s.summary.read(cx).value().to_string());
    assert_eq!(shown, "Distributed systems", "as vani saved it");
}

#[gpui_kit::test]
async fn a_summary_vani_refuses_stays_in_the_field(cx: &mut TestAppContext) {
    // No reply to a save.
    let s = setup(1, |_| {}, cx).await;
    s.write("setup.target_summary", "mine", cx).await;
    s.click("setup.save_summary", cx).await;
    assert!(shows(s.window, "setup.error", cx) && !shows(s.window, "setup.notice", cx));
    assert_eq!(
        s.sheet
            .read_with(cx, |s, cx| s.summary.read(cx).value().to_string()),
        "mine"
    );
}

#[gpui_kit::test]
async fn the_models_say_whether_their_key_is_there(cx: &mut TestAppContext) {
    let s = setup(2, |_| {}, cx).await;
    let card = |id: &'static str, cx: &mut TestAppContext| {
        act(s.window, cx, |window, _| {
            ["subtitle", "badge"].map(|part| {
                window
                    .within(id)
                    .find(part)
                    .value()
                    .unwrap_or_default()
                    .to_owned()
            })
        })
    };
    assert_eq!(
        card("setup.ready.decision", cx),
        ["Liquid (OpenRouter) · liquid/d1.3-ultra", "Ready"]
    );
    assert_eq!(
        card("setup.ready.language", cx),
        ["Claude (Manvi) · claude-opus-5-5", "Key missing"]
    );
    assert_eq!(
        card("setup.ready.autofill", cx),
        ["Claude CLI · claude-sonnet-5-5", "Ready"]
    );
    s.assert_says(&["Daily at 08:30 · timezone UTC", "never entered here"], cx);
    assert!(
        s.keys
            .1
            .lock()
            .unwrap()
            .iter()
            .any(|k| k == "openrouter-api-key")
    );

    // A read that fails keeps what was read and says so.
    std::fs::remove_file(s.app.path("models.json")).unwrap();
    s.click("setup.refresh_models", cx).await;
    assert!(shows(s.window, "setup.models_error", cx));
    assert_eq!(card("setup.ready.decision", cx)[1], "Ready");

    s.click("setup.open_model_settings", cx).await;
    assert!(!s.is_open(cx));
    assert_eq!(
        s.app.models.app.read_with(cx, |app, _| app.pane()),
        Pane::Settings
    );
}

#[gpui_kit::test]
async fn models_never_read_are_unknown(cx: &mut TestAppContext) {
    let s = setup(
        2,
        |app| std::fs::remove_file(app.path("models.json")).unwrap(),
        cx,
    )
    .await;
    let text = s.text(cx);
    assert_eq!(
        text.lines().filter(|l| *l == "Unknown").count(),
        3,
        "{text}"
    );
    assert!(!text.lines().any(|l| l == "Ready"), "{text}");
}

/// The daemon runs here, so the fetch is asked of it.
#[gpui_kit::test]
async fn the_test_fetch_lists_and_spends_nothing(cx: &mut TestAppContext) {
    let s = setup(3, |_| {}, cx).await;
    s.assert_says(
        &["Add at least one board in step 1 before running a verification fetch."],
        cx,
    );
    assert!(s.off("setup.fetch", cx));
    s.assert_says(&["Latest run", "1,234 postings in the ledger"], cx);

    s.click("setup.steps.1", cx).await;
    s.click("setup.starter.stripe", cx).await;
    s.click("setup.steps.4", cx).await;
    act(s.window, cx, |window, cx| window.click("setup.fetch", cx));
    eventually(cx, "the request", |_| !s.calls("run-request").is_empty()).await;
    let asked = s.calls("run-request");
    assert!(
        asked[0].contains("--list-only") && asked[0].contains("--no-digest"),
        "{asked:?}"
    );
}

#[gpui_kit::test]
async fn a_fetch_that_cannot_start_is_told_in_its_step(cx: &mut TestAppContext) {
    let stripe = json!([{"ats": "gh", "token": "stripe"}]);
    let refusing = VANI.replace(
        r#""run-request "*) echo '{"requested_at":"2026-10-20T00:00:00Z","options":{},"daemon_pid":4242}' ;;"#,
        r#""run-request "*) echo '{"error":"the daemon is stopping"}'; exit 1 ;;"#,
    );
    assert_ne!(refusing, VANI);
    let s = setup(
        3,
        |app| {
            write_json(&app.path("boards.json"), &stripe);
            script(&app.path("vani"), &refusing);
        },
        cx,
    )
    .await;
    assert!(!s.off("setup.fetch", cx));
    act(s.window, cx, |window, cx| window.click("setup.fetch", cx));
    let pipeline = s.app.models.pipeline.clone();
    eventually(cx, "the refusal", |cx| {
        pipeline.read(cx).run_error().is_some()
    })
    .await;
    s.assert_says(&["the daemon is stopping"], cx);
    assert!(shows(s.window, "setup.run_error", cx));
}

fn choices(change: impl FnOnce(&mut Value)) -> ModelChoices {
    let mut value = models();
    change(&mut value);
    serde_json::from_value(value).unwrap()
}

fn card(
    of: fn(&Readings) -> ReadinessCard,
    choices: &ModelChoices,
    stored: &[&str],
) -> ReadinessCard {
    let stored = stored.iter().map(|s| (*s).to_owned()).collect();
    of(&Readings {
        choices: Some(choices),
        is_loading: false,
        stored: &stored,
    })
}

#[test]
fn the_decision_model_is_ready_by_its_key_or_by_what_vani_says() {
    let with = |c: &ModelChoices, stored: &[&str]| card(readiness::decision, c, stored);
    let plain = choices(|_| {});
    assert_eq!(with(&plain, &["openrouter-api-key"]).badge, Badge::Ready);
    let missing = with(&plain, &["another-key"]);
    assert_eq!(missing.badge, Badge::KeyMissing);
    assert!(
        missing.detail.starts_with("Needs OPENROUTER_API_KEY or "),
        "{}",
        missing.detail
    );
    let said = choices(|v| {
        v["decision"]["readiness"] =
            json!({"configured": true, "ready": true, "detail": "from env"})
    });
    assert_eq!(
        (with(&said, &[]).badge, with(&said, &[]).detail.as_str()),
        (Badge::Ready, "from env")
    );
    let none = choices(|v| v["decision"]["model"] = json!(""));
    assert_eq!(with(&none, &["openrouter-api-key"]).badge, Badge::Optional);
    // No service at all is not a key: an empty name in the store does not make it ready.
    let bare = choices(|v| v["decision"]["choices"] = json!([]));
    assert_eq!(
        with(&bare, &["openrouter-api-key"]).badge,
        Badge::KeyMissing
    );
}

#[test]
fn the_language_model_and_autofill_name_what_is_missing() {
    let unset = choices(|v| v["llm"]["model"] = json!(""));
    assert_eq!(
        card(readiness::language, &unset, &[]).badge,
        Badge::Optional
    );
    let gemini = choices(|v| {
        v["llm"] = json!({"provider": "gemini", "model": "g", "triage_model": "", "choices": [{"id": "gemini",
            "label": "Google AI Studio", "keychain_service": "gemini-api-key", "models": []}]});
    });
    let c = card(readiness::language, &gemini, &[]);
    assert!(
        c.badge == Badge::KeyMissing && c.detail.contains("gemini-api-key"),
        "{c:?}"
    );
    assert_eq!(
        card(readiness::language, &gemini, &["gemini-api-key"]).badge,
        Badge::Ready
    );

    let manvi = choices(|v| {
        v["autofill"] = json!({"configured": true, "ready": false, "provider": "manvi",
            "keychain_service": "gemini-api-key", "detail": "no key"});
    });
    assert_eq!(
        card(readiness::autofill, &manvi, &[]).badge,
        Badge::KeyMissing
    );
    assert_eq!(
        card(readiness::autofill, &manvi, &["gemini-api-key"]).badge,
        Badge::Ready
    );
    let off = choices(|v| v["autofill"] = json!({"configured": false}));
    assert_eq!(card(readiness::autofill, &off, &[]).badge, Badge::Optional);
    let older = choices(|v| v["autofill"] = Value::Null);
    assert_eq!(
        card(readiness::autofill, &older, &[]).detail,
        "Uses your local CLI login."
    );
}
