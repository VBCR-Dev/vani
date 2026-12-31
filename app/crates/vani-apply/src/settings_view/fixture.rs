//! What the tests of Settings and of the answers share: a `vani` that keeps what it is told in files, a key store in
//! memory, and what a window says.

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext, px, size};
use vani_kit::bank::{Answer, Bank, FieldKind, Sensitivity, Settings};
use vani_kit::bank_validator::BankError;
use vani_kit::editing;
use vani_kit::model_switch::ModelKeyStore;

use crate::jobs_fixture::{eventually, exclusions, script};
use crate::test_app::{TestApp, act};

/// `vani config models` on a config with a provider of its own and one route per workflow.
pub(crate) const MODELS: &str = r#"{"decision":{"provider":"openrouter","model":"google/gemini-decision-9","choices":[{"id":"openrouter","label":"OpenRouter","model":"google/gemini-decision-9","host":"openrouter.ai","keychain_service":"openrouter-api-key","key_envs":["OPENROUTER_API_KEY"]},{"id":"subq","label":"SubQ Snap","model":"subq-snap-1.2","host":"api.subq.ai","keychain_service":"subq-api-key","key_envs":["SUBQ_API_KEY"]}]},"llm":{"provider":"my-gw","model":"m-new","triage_model":"m-small","choices":[{"id":"anthropic","label":"Claude (Manvi)","type":"anthropic","default_model":"claude-opus-99-1","default_triage_model":"claude-sonnet-99-1","models":[{"id":"claude-opus-99-1","label":"Claude Opus 99.1","input_nano_usd_per_token":4000,"output_nano_usd_per_token":20000}]},{"id":"my-gw","label":"My Gateway","type":"openai_compat","base_url":"https://gw.example.com/v1","keychain_service":"my-gw-api-key","key_envs":["MY_GW_API_KEY"],"input_nano_usd_per_token":1000,"output_nano_usd_per_token":2000,"custom":true,"models":[{"id":"m-new"},{"id":"m-small"}]}]},"workflows":[{"workflow":"resume","label":"Resume","class":"llm","primary":true,"provider":"my-gw","model":"m-new","overridden":true,"choices":[{"provider":"anthropic","label":"Claude","default_model":"claude-opus-99-1","models":["claude-opus-99-1"]},{"provider":"my-gw","label":"My Gateway","default_model":"m-new"}]},{"workflow":"cover","label":"Cover letters","class":"llm","provider":"my-gw","model":"m-new","choices":[{"provider":"my-gw","label":"My Gateway","default_model":"m-new"}]}],"keys":[{"service":"my-gw-api-key","env":"MY_GW_API_KEY"},{"service":"openrouter-api-key","env":"OPENROUTER_API_KEY"}]}"#;

const CATALOG: &str = r#"{"provider":"my-gw","models":[{"id":"a/alpha","label":"Alpha","input_nano_usd_per_token":4000,"output_nano_usd_per_token":20000},{"id":"b/beta"},{"id":"c/gamma"}],"truncated":false}"#;

/// Writes the fake `vani`. It keeps the exclusions and the notes it is sent, notes each call's arguments in `calls`,
/// and refuses the command named in `refuse`.
pub(crate) fn fake_vani(app: &TestApp) {
    write(app, "models.json", MODELS);
    write(app, "catalog.json", CATALOG);
    let mut lists = exclusions(&[]);
    lists["titles"] = serde_json::json!(["intern"]);
    write(app, "excluded.json", &lists.to_string());
    write(app, "notes.json", r#""I like small teams.""#);
    script(
        &app.path("vani"),
        r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls"
if [ -f "$d/refuse" ] && [ "$(cat "$d/refuse")" = "$2" ]; then echo '{"error":"refused by the fake"}'; exit 1; fi
case "$1 $2 $3" in
"config models --catalog") exec cat "$d/catalog.json" ;;
"config models "*) exec cat "$d/models.json" ;;
"config motivation --set") printf '"%s"' "$(cat)" > "$d/notes.json" ;;
"config exclude --set") cat > "$d/excluded.json" ;;
esac
case "$1 $2" in
"config motivation") printf '{"motivation_notes":%s,"max_bytes":40}\n' "$(cat "$d/notes.json")" ;;
"config exclude") printf '{"exclude":%s,"max_entries":3,"max_descriptions":32,"max_entry_bytes":20}\n' "$(cat "$d/excluded.json")" ;;
*) echo '{"error":"not in the fake"}'; exit 1 ;;
esac
"#,
    );
}

pub(crate) fn write(app: &TestApp, name: &str, text: &str) {
    fs::write(app.path(name), text).unwrap();
}

/// Every call the fake got that starts with `prefix`.
pub(crate) fn calls(app: &TestApp, prefix: &str) -> Vec<String> {
    let all = fs::read_to_string(app.path("calls")).unwrap_or_default();
    all.lines()
        .filter(|l| l.starts_with(prefix))
        .map(str::to_owned)
        .collect()
}

/// A key store that is only this map.
#[derive(Default)]
pub(crate) struct FakeKeys {
    kept: Mutex<BTreeMap<String, String>>,
    pub refuses: std::sync::atomic::AtomicBool,
}

impl FakeKeys {
    pub fn with(services: &[&str]) -> Self {
        let kept = services
            .iter()
            .map(|s| ((*s).to_owned(), "k-test".to_owned()))
            .collect();
        Self {
            kept: Mutex::new(kept),
            refuses: false.into(),
        }
    }

    pub fn kept(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, String>)) -> Result<(), BankError> {
        if self.refuses.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(BankError::new("the key store is locked", None));
        }
        change(&mut self.kept());
        Ok(())
    }
}

impl ModelKeyStore for FakeKeys {
    fn exists(&self, service: &str) -> Option<bool> {
        // One that it cannot say anything about.
        (service != "subq-api-key").then(|| self.kept().contains_key(service))
    }

    fn save(&self, key: &str, service: &str) -> Result<(), BankError> {
        self.change(|kept| {
            kept.insert(service.to_owned(), key.to_owned());
        })
    }

    fn remove(&self, service: &str) -> Result<(), BankError> {
        self.change(|kept| {
            kept.remove(service);
        })
    }
}

pub(crate) fn answer(
    key: &str,
    kind: FieldKind,
    value: &[&str],
    sensitivity: Sensitivity,
) -> Answer {
    Answer {
        key: key.into(),
        labels: vec![key.into()],
        kind,
        value: value.iter().map(|v| (*v).to_owned()).collect(),
        sensitivity,
        signatures: Vec::new(),
        uses: 3,
        fills: 4,
        updated_at: "2026-10-18T00:00:00.000Z".into(),
        review: false,
        posting_key: None,
    }
}

/// A bank file of these answers.
pub(crate) fn bank_file(answers: &[Answer]) -> Vec<u8> {
    let bank = Bank::new(
        answers.iter().map(|a| (a.key.clone(), a.clone())).collect(),
        Settings::default(),
    );
    editing::export_data(&bank).unwrap()
}

/// All the text the window painted, one piece to a line.
pub(crate) fn said(window: AnyWindowHandle, cx: &mut TestAppContext) -> String {
    act(window, cx, |window, _| {
        let texts = gpui_kit::base::test_support::texts(window);
        texts
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

pub(crate) async fn until_said(window: AnyWindowHandle, text: &str, cx: &mut TestAppContext) {
    eventually(cx, text, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|t| t.text().contains(text))
        })
        .unwrap()
    })
    .await;
}

pub(crate) async fn until_gone(window: AnyWindowHandle, id: &'static str, cx: &mut TestAppContext) {
    eventually(cx, id, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_none()
        })
        .unwrap()
    })
    .await;
}

/// Makes the window taller than a screen, which one cannot be opened at, so a whole form is in view.
pub(crate) fn unroll(window: AnyWindowHandle, height: f32, cx: &mut TestAppContext) {
    cx.simulate_window_resize(window, size(px(900.), px(height)));
    act(window, cx, |_, _| {});
}

/// Replaces what a field says, as typing does.
pub(crate) fn type_in(
    window: AnyWindowHandle,
    id: &'static str,
    text: &str,
    cx: &mut TestAppContext,
) {
    act(window, cx, |window, cx| {
        window.click(id, cx);
        window.press("secondary-a", cx);
        window.press("backspace", cx);
        window.input(text, cx);
    });
}

pub(crate) fn click(window: AnyWindowHandle, id: &'static str, cx: &mut TestAppContext) {
    act(window, cx, |window, cx| window.click(id, cx));
}
