//! Ports ModelSettingsViewTests, on a recorded reply in place of the built `vani`, and adds what the buttons do. What
//! the edits save is tested in the kit (`model_settings_draft`).
#![cfg(unix)]

use std::fs;
use std::sync::atomic::Ordering;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};
use vani_kit::model_catalog::ModelCatalogClientOptions;

use super::*;
use crate::jobs_fixture::eventually;
use crate::settings_view::fixture::*;
use crate::test_app::{TestApp, act, shows, until_shown};

struct Fixture {
    app: TestApp,
    window: AnyWindowHandle,
    view: Entity<ModelSettingsSection>,
    keys: Arc<FakeKeys>,
}

async fn open(keys: FakeKeys, prepare: impl FnOnce(&TestApp), cx: &mut TestAppContext) -> Fixture {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    prepare(&app);
    let keys = Arc::new(keys);
    let (store, vani) = (Arc::clone(&keys), app.path("vani"));
    let (window, view) = app
        .window((900., 900.), cx, move |window, cx| {
            // The catalog's own key lookup is the real store's; a test never asks that.
            let catalog: CatalogClient = Rc::new(move |_| {
                let options = ModelCatalogClientOptions {
                    launcher: None,
                    key: Arc::new(|_| Ok(Some("k-test".into()))),
                    ..Default::default()
                };
                ModelCatalogClient::new(&vani, options)
            });
            cx.new(|cx| ModelSettingsSection::with_catalog(store, catalog, window, cx))
        })
        .await;
    unroll(window, 2600., cx);
    Fixture {
        app,
        window,
        view,
        keys,
    }
}

fn value(field: &Entity<InputState>, cx: &App) -> String {
    field.read(cx).value().to_string()
}

#[gpui_kit::test]
async fn the_sections_show_the_saved_models(cx: &mut TestAppContext) {
    let f = open(FakeKeys::with(&["openrouter-api-key"]), |_| {}, cx).await;
    until_shown(f.window, "settings.models.save", cx).await;
    until_said(f.window, &format!("Saved in the {KEY_STORE} · used by"), cx).await;
    f.view.read_with(cx, |v, cx| {
        assert_eq!(
            value(&v.fields.decision_model, cx),
            "google/gemini-decision-9"
        );
        assert_eq!(value(&v.fields.draft_model, cx), "m-new");
        assert_eq!(value(&v.fields.triage_model, cx), "m-small");
        assert_eq!(value(&v.fields.workflows["resume"], cx), "m-new");
        assert_eq!(
            v.fields
                .input_price
                .read(cx)
                .presentation()
                .placeholder()
                .to_string(),
            "$1"
        );
    });
    let text = said(f.window, cx);
    for words in [
        "Answers each posting’s triage questions.",
        "Writes drafts, and re-reads postings",
        "A workflow set to Default follows the models above.",
        "https://gw.example.com/v1",
        "Not set · used by My Gateway",
        &format!("The {KEY_STORE} could not say · used by SubQ Snap"),
    ] {
        assert!(text.contains(words), "{words} is not in\n{text}");
    }
    assert!(
        !shows(f.window, "settings.models.workflow_provider.cover", cx),
        "under Other workflows"
    );
    click(f.window, "settings.models.workflows_shown", cx);
    assert!(shows(
        f.window,
        "settings.models.workflow_provider.cover",
        cx
    ));
}

#[gpui_kit::test]
async fn an_edit_is_saved_once_and_a_refusal_keeps_it(cx: &mut TestAppContext) {
    let f = open(FakeKeys::default(), |_| {}, cx).await;
    until_shown(f.window, "settings.models.save", cx).await;
    click(f.window, "settings.models.save", cx);
    assert!(
        calls(&f.app, "config models --").is_empty(),
        "nothing changed"
    );
    type_in(
        f.window,
        "settings.models.decision_model",
        "google/other",
        cx,
    );
    write(&f.app, "refuse", "models");
    click(f.window, "settings.models.save", cx);
    until_shown(f.window, "settings.models.problem", cx).await;
    f.view.read_with(cx, |v, cx| {
        assert_eq!(value(&v.fields.decision_model, cx), "google/other")
    });
    assert!(!shows(f.window, "settings.models.saved", cx));
    fs::remove_file(f.app.path("refuse")).unwrap();
    click(f.window, "settings.models.save", cx);
    until_shown(f.window, "settings.models.saved", cx).await;
    assert!(!shows(f.window, "settings.models.problem", cx));
    let saves = calls(&f.app, "config models --");
    assert!(saves.last().unwrap().contains("google/other"), "{saves:?}");
    // The next edit is not saved yet.
    type_in(
        f.window,
        "settings.models.decision_model",
        "google/third",
        cx,
    );
    assert!(!shows(f.window, "settings.models.saved", cx));
}

#[gpui_kit::test]
async fn models_that_could_not_be_read_say_why_and_can_be_tried_again(cx: &mut TestAppContext) {
    let f = open(
        FakeKeys::default(),
        |app| write(app, "refuse", "models"),
        cx,
    )
    .await;
    until_shown(f.window, "settings.models.problem", cx).await;
    assert!(!shows(f.window, "settings.models.save", cx));
    fs::remove_file(f.app.path("refuse")).unwrap();
    click(f.window, "feedback.inlineErrorRetry", cx);
    until_shown(f.window, "settings.models.save", cx).await;
}

#[gpui_kit::test]
async fn a_pasted_key_goes_to_the_store_alone(cx: &mut TestAppContext) {
    let f = open(FakeKeys::default(), |_| {}, cx).await;
    until_shown(f.window, "settings.models.key.save.my-gw-api-key", cx).await;
    f.keys.refuses.store(true, Ordering::Relaxed);
    type_in(
        f.window,
        "settings.models.key.field.my-gw-api-key",
        "sk-test-1",
        cx,
    );
    assert!(
        !said(f.window, cx).contains("sk-test-1"),
        "a pasted key is not shown"
    );
    click(f.window, "settings.models.key.save.my-gw-api-key", cx);
    until_shown(f.window, "settings.models.key.problem", cx).await;
    let field = f
        .view
        .read_with(cx, |v, _| v.fields.keys["my-gw-api-key"].clone());
    assert_eq!(
        cx.update(|cx| value(&field, cx)),
        "sk-test-1",
        "kept to try again"
    );
    f.keys.refuses.store(false, Ordering::Relaxed);
    click(f.window, "settings.models.key.save.my-gw-api-key", cx);
    eventually(cx, "an empty field", |cx| value(&field, cx).is_empty()).await;
    assert_eq!(f.keys.kept()["my-gw-api-key"], "sk-test-1");
    assert!(
        !fs::read_to_string(f.app.path("calls"))
            .unwrap()
            .contains("sk-test-1")
    );
    until_said(
        f.window,
        &format!("Saved in the {KEY_STORE} · used by My Gateway"),
        cx,
    )
    .await;

    click(f.window, "settings.models.key.remove.my-gw-api-key", cx);
    let feedback = f.app.models.feedback.clone();
    let message = feedback
        .read_with(cx, |f, _| {
            f.pending_confirmation().map(|p| p.message.clone())
        })
        .unwrap();
    assert!(
        message.contains("My Gateway will stop working until you paste a key again."),
        "{message}"
    );
    assert!(
        f.keys.kept().contains_key("my-gw-api-key"),
        "nothing before the owner says yes"
    );
    feedback
        .update(cx, |f, cx| f.confirm_pending(cx))
        .unwrap()
        .await;
    assert!(f.keys.kept().is_empty());
}

#[gpui_kit::test]
async fn a_provider_is_added_with_its_key_and_keeps_the_other_edits(cx: &mut TestAppContext) {
    let f = open(FakeKeys::default(), |_| {}, cx).await;
    until_shown(f.window, "settings.models.provider.add", cx).await;
    type_in(
        f.window,
        "settings.models.decision_model",
        "google/unsaved",
        cx,
    );
    click(f.window, "settings.models.provider.add", cx);
    until_shown(f.window, "settings.models.provider.name", cx).await;
    type_in(f.window, "settings.models.provider.name", "Second One", cx);
    type_in(
        f.window,
        "settings.models.provider.address",
        "https://two.example.com/v1",
        cx,
    );
    // A key that is none is refused before the provider is saved.
    type_in(f.window, "settings.models.provider.key", "two words", cx);
    click(f.window, "settings.models.provider.save", cx);
    until_shown(f.window, "settings.models.provider.problem", cx).await;
    assert!(calls(&f.app, "config models --").is_empty());
    type_in(f.window, "settings.models.provider.key", "sk-two", cx);
    click(f.window, "settings.models.provider.save", cx);
    eventually(cx, "the key", |_| {
        f.keys.kept().contains_key("second-one-api-key")
    })
    .await;
    until_gone(f.window, "settings.models.provider.name", cx).await;
    let calls = calls(&f.app, "config models --");
    assert!(
        calls.len() == 1
            && calls[0].contains("https://two.example.com/v1")
            && !calls[0].contains("sk-two")
    );
    f.view.read_with(cx, |v, cx| {
        assert_eq!(value(&v.fields.decision_model, cx), "google/unsaved")
    });
}

#[gpui_kit::test]
async fn a_provider_is_removed_only_when_the_owner_says_so(cx: &mut TestAppContext) {
    let f = open(FakeKeys::default(), |_| {}, cx).await;
    until_shown(f.window, "settings.models.provider.remove.my-gw", cx).await;
    click(f.window, "settings.models.provider.remove.my-gw", cx);
    assert!(calls(&f.app, "config models --remove").is_empty());
    let feedback = f.app.models.feedback.clone();
    let title = feedback.read_with(cx, |f, _| f.pending_confirmation().map(|p| p.title.clone()));
    assert_eq!(title.as_deref(), Some("Remove My Gateway?"));
    drop(feedback.update(cx, |f, cx| f.confirm_pending(cx)));
    eventually(cx, "the call", |_| {
        calls(&f.app, "config models --remove-provider my-gw").len() == 1
    })
    .await;
}

#[gpui_kit::test]
async fn a_model_of_the_live_list_goes_in_the_field_it_was_picked_for(cx: &mut TestAppContext) {
    let f = open(FakeKeys::default(), |_| {}, cx).await;
    until_shown(f.window, "settings.models.triage_model.browse", cx).await;
    click(f.window, "settings.models.triage_model.browse", cx);
    until_shown(f.window, "settings.models.catalog.model.1", cx).await;
    act(f.window, cx, |window, cx| {
        window.double_click("settings.models.catalog.model.1", cx)
    });
    f.view.read_with(cx, |v, cx| {
        assert_eq!(value(&v.fields.triage_model, cx), "b/beta");
        assert_eq!(value(&v.fields.draft_model, cx), "m-new");
    });
    until_gone(f.window, "settings.models.catalog.use", cx).await;
    assert!(
        calls(&f.app, "config models --model").is_empty(),
        "nothing is saved until Save models"
    );
}
