//! Settings over a fake `vani` and a key store in memory. The rules of the settings, notes and lists are tested in the
//! kit, and the models section in `model_settings_view`.

use std::fs;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};
use vani_kit::bank::{FieldKind, Sensitivity};

#[cfg(unix)]
use super::fixture::*;
use super::*;
use crate::jobs_fixture::eventually;
#[cfg(unix)]
use crate::test_app::{TestApp, act, shows, until_shown};

#[test]
fn the_privacy_link_and_version_are_the_manifests() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/privacy-data-flows.json");
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(manifest["canonicalPrivacyUrl"], PRIVACY_POLICY_URL);
    assert_eq!(manifest["manifestVersion"], DISCLOSURE_VERSION);
}

#[test]
fn the_import_question_counts_what_is_replaced_and_dropped() {
    let mut pending = PendingImport {
        file_name: "b.json".into(),
        current_answer_count: 1,
        incoming_answer_count: 2,
        dropped_secret_count: 0,
        base_rev: 1,
        bank: vani_kit::bank::Bank::empty(),
    };
    let backup = "A backup of your current bank will be saved automatically so you can restore it.";
    assert_eq!(
        import_message(&pending),
        format!("“b.json” has 2 answers and will replace your 1 current answer. {backup}")
    );
    (
        pending.current_answer_count,
        pending.incoming_answer_count,
        pending.dropped_secret_count,
    ) = (0, 1, 1);
    let text = import_message(&pending);
    assert!(
        text.contains(
            "has 1 answer and will replace your 0 current answers. 1 secret-looking entry will"
        ),
        "{text}"
    );
    pending.dropped_secret_count = 2;
    assert!(import_message(&pending).contains("2 secret-looking entries will be dropped."));
}

#[cfg(unix)]
async fn open(app: &TestApp, cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<SettingsView>) {
    let opened = app
        .window((900., 900.), cx, |window, cx| {
            cx.new(|cx| SettingsView::with_keys(Arc::new(FakeKeys::default()), window, cx))
        })
        .await;
    unroll(opened.0, 5000., cx);
    opened
}

#[cfg(unix)]
#[gpui_kit::test]
async fn every_section_is_there_and_says_what_is_saved(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    let (window, view) = open(&app, cx).await;
    until_shown(window, "settings.exclusions.saved", cx).await;
    until_shown(window, "settings.models.save", cx).await;
    eventually(cx, "the notes", |cx| view.read(cx).saved_notes.is_some()).await;
    let text = said(window, cx);
    for words in [
        "Off by default; shown masked in the list.",
        "Vani's default is 10.",
        "Boards, your target summary",
        "19 of 40 bytes",
        "1 of 3",
        "“intern” does not match “Internal”",
        "0 · 0 KB",
        "Save Diagnostic Bundle runs “vani support bundle” locally",
        DISCLOSURE_VERSION,
    ] {
        assert!(text.contains(words), "{words} is not in\n{text}");
    }
    for id in [
        "settings.self_id.capture",
        "settings.sites.add",
        "settings.vani.config",
        "settings.guided.open",
        "settings.models.save",
        "settings.motivation.save",
        "settings.exclusions.titles.add",
        "settings.agent.summary",
        "settings.bank.export",
        "settings.bank.import",
        "settings.bank.show",
        "settings.bank.clear",
        "settings.support.guide",
        "settings.support.bug",
        "settings.support.security",
        "settings.support.bundle",
        "settings.privacy.version",
    ] {
        assert!(shows(window, id, cx), "{id}");
    }
    assert!(
        !shows(window, "settings.bank.backup", cx),
        "nothing was imported"
    );
}

#[cfg(unix)]
#[gpui_kit::test]
async fn a_site_is_added_by_return_and_its_removal_can_be_undone(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, view) = open(&app, cx).await;
    let hosts = |cx: &App| {
        cx.global::<AppModels>()
            .app
            .read(cx)
            .settings()
            .disabled_hosts
            .clone()
    };
    // Nothing typed adds nothing; what is not a hostname is refused and kept to be corrected.
    click(window, "settings.sites.add", cx);
    type_in(window, "settings.sites.host", "not a host", cx);
    act(window, cx, |window, cx| window.press("enter", cx));
    eventually(cx, "the refusal", |cx| {
        cx.global::<AppModels>()
            .app
            .read(cx)
            .action_error()
            .is_some()
    })
    .await;
    assert_eq!(
        view.read_with(cx, |v, cx| v.host.read(cx).value().to_string()),
        "not a host"
    );
    type_in(
        window,
        "settings.sites.host",
        "https://jobs.example.com/apply",
        cx,
    );
    act(window, cx, |window, cx| window.press("enter", cx));
    eventually(cx, "the host", |cx| hosts(cx) == ["jobs.example.com"]).await;
    eventually(cx, "an empty field", |cx| {
        view.read(cx).host.read(cx).value().is_empty()
    })
    .await;

    click(window, "settings.sites.remove.0", cx);
    eventually(cx, "its removal", |cx| hosts(cx).is_empty()).await;
    let feedback = app.models.feedback.clone();
    eventually(cx, "the undo", |cx| {
        feedback.read(cx).current_toast().is_some()
    })
    .await;
    let undone = feedback.update(cx, |f, cx| f.perform_undo(cx));
    undone.unwrap().await;
    assert_eq!(cx.update(|cx| hosts(cx)), ["jobs.example.com"]);
}

#[cfg(unix)]
#[gpui_kit::test]
async fn the_vani_settings_are_saved_only_when_they_changed(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, view) = open(&app, cx).await;
    let model = app.models.app.clone();
    click(window, "settings.vani.save", cx);
    assert!(!app.path("draft-settings.json").exists(), "nothing to save");
    type_in(window, "settings.vani.config", "relative.json", cx);
    click(window, "settings.vani.save", cx);
    let error = model
        .read_with(cx, |m, _| m.action_error().map(str::to_owned))
        .unwrap();
    assert!(error.contains("must be an absolute path"), "{error}");
    let config = app.path("config.json").to_string_lossy().into_owned();
    type_in(window, "settings.vani.config", &config, cx);
    view.update(cx, |v, _| v.half_life = 7.5);
    click(window, "settings.vani.save", cx);
    let saved = model.read_with(cx, |m, _| m.draft_settings().clone());
    assert_eq!(
        (saved.vani_config.as_str(), saved.jobs_half_life_days),
        (config.as_str(), Some(7.5))
    );
    view.read_with(cx, |v, _| assert_eq!(v.edited_settings(), saved));
}

#[cfg(unix)]
#[gpui_kit::test]
async fn the_half_life_steps_by_a_day_and_drops_what_is_not_a_number(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, view) = open(&app, cx).await;
    let field = view.read_with(cx, |v, _| v.half_life_field.clone());
    act(window, cx, |window, cx| {
        field.update(cx, |f, cx| f.focus(window, cx));
        window.press("up", cx);
    });
    assert_eq!(view.read_with(cx, |v, _| v.half_life), 11.);
    act(window, cx, |window, cx| {
        window.press("secondary-a", cx);
        window.press("backspace", cx);
        window.press("enter", cx);
    });
    assert_eq!(
        view.read_with(cx, |v, cx| (
            v.half_life,
            v.half_life_field.read(cx).value().to_string()
        )),
        (11., "11".into())
    );
}

#[cfg(unix)]
#[gpui_kit::test]
async fn a_chosen_path_fills_its_field_and_a_cancelled_one_does_not(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, view) = open(&app, cx).await;
    let folder = app.path("state");
    for answer in [None, Some(vec![folder.clone()])] {
        let expected = answer
            .as_ref()
            .map(|_| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        click(window, "settings.vani.state_dir.choose", cx);
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && !options.files && !options.multiple);
            answer
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |v, _| v.state_dir.path.clone()),
            expected
        );
        assert_eq!(
            view.read_with(cx, |v, cx| v.state_dir.field.read(cx).value().to_string()),
            expected
        );
    }
}

#[cfg(unix)]
#[gpui_kit::test]
async fn notes_over_the_limit_cannot_be_saved_and_a_failed_read_can_be_tried_again(
    cx: &mut TestAppContext,
) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    write(&app, "refuse", "motivation");
    let (window, view) = open(&app, cx).await;
    until_shown(window, "settings.motivation.problem", cx).await;
    assert!(
        !shows(window, "settings.motivation.bytes", cx),
        "nothing was read, so nothing is counted"
    );
    fs::remove_file(app.path("refuse")).unwrap();
    click(window, "settings.motivation.reload", cx);
    until_said(window, "19 of 40 bytes", cx).await;

    let type_notes = |text: String, cx: &mut TestAppContext| {
        act(window, cx, |window, cx| {
            view.read(cx)
                .notes_field
                .clone()
                .update(cx, |f, cx| f.focus(window, cx));
            window.press("secondary-a", cx);
            window.press("backspace", cx);
            window.input(&text, cx);
        });
    };
    type_notes("é".repeat(21), cx);
    until_said(
        window,
        "42 of 40 bytes — over limit by 2 bytes. Shorten to save.",
        cx,
    )
    .await;
    click(window, "settings.motivation.save", cx);
    assert!(calls(&app, "config motivation --set").is_empty());
    type_notes("Plain words.".into(), cx);
    click(window, "settings.motivation.save", cx);
    eventually(cx, "the save", |cx| {
        view.read(cx)
            .saved_notes
            .as_ref()
            .is_some_and(|n| n.text == "Plain words.")
    })
    .await;
}

#[cfg(unix)]
#[gpui_kit::test]
async fn an_exclusion_is_added_refused_removed_and_brought_back_in_its_place(
    cx: &mut TestAppContext,
) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    let (window, _view) = open(&app, cx).await;
    until_shown(window, "settings.exclusions.saved", cx).await;
    let titles = |cx: &App| cx.global::<AppModels>().exclusions.read(cx).lists().titles;
    type_in(
        window,
        "settings.exclusions.titles.field",
        "account executive",
        cx,
    );
    act(window, cx, |window, cx| window.press("enter", cx));
    assert_eq!(cx.update(|cx| titles(cx)), ["intern", "account executive"]);
    let model = app.models.exclusions.clone();
    eventually(cx, "the save", |cx| {
        !model.read(cx).unsaved() && !model.read(cx).busy()
    })
    .await;

    type_in(window, "settings.exclusions.titles.field", " Intern ", cx);
    click(window, "settings.exclusions.titles.add", cx);
    assert!(
        shows(window, "settings.exclusions.titles.refused", cx),
        "a repeat"
    );
    assert_eq!(cx.update(|cx| titles(cx)).len(), 2);
    type_in(window, "settings.exclusions.titles.field", "x", cx);
    assert!(
        !shows(window, "settings.exclusions.titles.refused", cx),
        "typing again clears it"
    );

    click(window, "settings.exclusions.titles.remove.0", cx);
    assert_eq!(cx.update(|cx| titles(cx)), ["account executive"]);
    let feedback = app.models.feedback.clone();
    feedback
        .update(cx, |f, cx| f.perform_undo(cx))
        .unwrap()
        .await;
    assert_eq!(cx.update(|cx| titles(cx)), ["intern", "account executive"]);
}

#[cfg(unix)]
#[gpui_kit::test]
async fn pasted_lines_are_an_exclusion_each(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    let (window, view) = open(&app, cx).await;
    until_shown(window, "settings.exclusions.saved", cx).await;
    let titles = |cx: &App| cx.global::<AppModels>().exclusions.read(cx).lists().titles;
    let paste = |text: &str, cx: &mut TestAppContext| {
        cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.to_owned())));
        act(window, cx, |window, cx| {
            window.click("settings.exclusions.titles.field", cx);
            window.press("secondary-v", cx);
        });
    };
    paste("Intern\r\n\n  co-op \n", cx);
    assert_eq!(cx.update(|cx| titles(cx)), ["intern", "co-op"]);
    assert!(
        shows(window, "settings.exclusions.titles.refused", cx),
        "one was listed already"
    );
    // One line is text like any other, also with the line break it was copied with.
    paste("night shift\n", cx);
    assert_eq!(cx.update(|cx| titles(cx)).len(), 2);
    let typed = view.read_with(cx, |v, cx| {
        v.exclusion_fields[0].field.read(cx).value().to_string()
    });
    assert_eq!(typed.trim(), "night shift");
    act(window, cx, |window, cx| window.press("enter", cx));
    assert_eq!(
        cx.update(|cx| titles(cx)),
        ["intern", "co-op", "night shift"]
    );
}

#[cfg(unix)]
#[gpui_kit::test]
async fn exclusions_that_could_not_be_read_are_not_edited_and_say_so(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    write(&app, "refuse", "exclude");
    let (window, _view) = open(&app, cx).await;
    until_shown(window, "settings.exclusions.problem", cx).await;
    assert!(
        !shows(window, "settings.exclusions.saved", cx),
        "a failed read is not \"Saved\""
    );
    assert!(!shows(window, "settings.exclusions.titles.count", cx));
    type_in(window, "settings.exclusions.titles.field", "x", cx);
    act(window, cx, |window, cx| window.press("enter", cx));
    assert!(calls(&app, "config exclude --set").is_empty());
    fs::remove_file(app.path("refuse")).unwrap();
    click(window, "settings.exclusions.again", cx);
    until_shown(window, "settings.exclusions.saved", cx).await;
    assert!(!shows(window, "settings.exclusions.problem", cx));
}

#[cfg(unix)]
#[gpui_kit::test]
async fn the_bank_is_exported_imported_restored_and_cleared(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let app = TestApp::new(cx).await;
    let (model, feedback) = (app.models.app.clone(), app.models.feedback.clone());
    assert!(
        model
            .update(cx, |m, cx| m.add(
                "Notice period",
                FieldKind::Text,
                "Two weeks",
                cx
            ))
            .await
    );
    let (window, _view) = open(&app, cx).await;
    let count = |cx: &App| cx.global::<AppModels>().app.read(cx).answers().count();

    let out = app.path("out.json");
    click(window, "settings.bank.export", cx);
    let chosen = out.clone();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !cx.did_prompt_for_new_path() {
        assert!(std::time::Instant::now() < deadline, "no save panel");
        crate::jobs_fixture::pause(cx, 10).await;
    }
    cx.simulate_new_path_selection(move |_| Some(chosen));
    eventually(cx, "the export", |cx| {
        cx.global::<AppModels>().app.read(cx).notice().is_some()
    })
    .await;
    assert!(fs::read_to_string(&out).unwrap().contains("Two weeks"));
    assert_eq!(
        fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let file = app.path("in.json");
    let two = ["city", "email"].map(|k| answer(k, FieldKind::Text, &["x"], Sensitivity::Standard));
    fs::write(&file, bank_file(&two)).unwrap();
    click(window, "settings.bank.import", cx);
    cx.simulate_path_prompt_response(|_| Some(vec![file]));
    eventually(cx, "the question", |cx| {
        feedback.read(cx).pending_confirmation().is_some()
    })
    .await;
    let title = feedback.read_with(cx, |f, _| f.pending_confirmation().map(|p| p.title.clone()));
    assert_eq!(title.as_deref(), Some("Replace 1 saved answer?"));
    assert_eq!(
        cx.update(|cx| count(cx)),
        1,
        "nothing before the owner says yes"
    );
    feedback
        .update(cx, |f, cx| f.confirm_pending(cx))
        .unwrap()
        .await;
    assert_eq!(cx.update(|cx| count(cx)), 2);
    until_shown(window, "settings.bank.backup", cx).await;
    click(window, "settings.bank.restore", cx);
    eventually(cx, "the old bank", |cx| count(cx) == 1).await;

    click(window, "settings.bank.clear", cx);
    let title = feedback.read_with(cx, |f, _| f.pending_confirmation().map(|p| p.title.clone()));
    assert_eq!(title.as_deref(), Some("Clear all 1 saved answer?"));
    feedback
        .update(cx, |f, cx| f.confirm_pending(cx))
        .unwrap()
        .await;
    assert_eq!(cx.update(|cx| count(cx)), 0);
}

#[cfg(unix)]
#[gpui_kit::test]
async fn an_unreadable_settings_file_is_said_when_settings_opens(cx: &mut TestAppContext) {
    let app = TestApp::over(
        |dir| fs::write(dir.join("draft-settings.json"), "{").unwrap(),
        cx,
    )
    .await;
    let _open = open(&app, cx).await;
    let error = app
        .models
        .app
        .read_with(cx, |m, _| m.action_error().map(str::to_owned));
    assert!(error.is_some());
}
