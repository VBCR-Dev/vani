use std::path::Path;

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;

use super::*;
use crate::jobs_fixture::{A, JobsFixture, eventually, script};
use crate::test_app::{TestApp, act, shows, until_shown};

/// The main window over a store folder that `fill` wrote.
async fn main_window(
    fill: impl FnOnce(&Path),
    cx: &mut TestAppContext,
) -> (TestApp, AnyWindowHandle) {
    let app = TestApp::over(fill, cx).await;
    let models = app.models.clone();
    let opening = cx.update(|cx| set_up(&models, cx));
    opening.await.unwrap();
    cx.run_until_parked();
    let window = cx.update(|cx| cx.default_global::<Windows>().main).unwrap();
    act(window, cx, |_, _| {});
    (app, window)
}

#[gpui_kit::test]
async fn the_sidebar_opens_each_pane(cx: &mut TestAppContext) {
    let (app, window) = main_window(|_| {}, cx).await;
    assert!(shows(window, "home.content", cx));
    act(window, cx, |window, _| {
        assert_eq!(
            window.find("home.content").bounds().size.width,
            px(1180. - SIDEBAR_WIDTH)
        );
    });
    for (pane, content) in Pane::ALL_CASES.into_iter().zip([
        "home.content",
        "jobs.content",
        "audit.content",
        "pipeline.content",
        "answers.content",
        "activity.content",
        "browsers.content",
        "settings.content",
    ]) {
        act(window, cx, |window, cx| {
            let row = window.find_all("sidebar-item")[pane as usize]
                .bounds()
                .center();
            window.drag(row, row, cx);
        });
        assert_eq!(app.models.app.read_with(cx, |app, _| app.pane()), pane);
        assert!(shows(window, content, cx), "{content}");
    }
    // Another part of the app opens a pane the same way.
    act(window, cx, |_, cx| show_pane(Pane::Audit, cx));
    assert!(shows(window, "audit.content", cx));
}

#[gpui_kit::test]
async fn a_store_that_cannot_be_read_is_told_and_can_be_moved_aside(cx: &mut TestAppContext) {
    let (app, window) = main_window(
        |folder| std::fs::write(folder.join("bank.json"), "{broken").unwrap(),
        cx,
    )
    .await;
    assert!(shows(window, "store.errorBanner", cx));
    act(window, cx, |window, cx| window.click("store.retry", cx));
    until_shown(window, "store.errorBanner", cx).await;

    act(window, cx, |window, cx| window.click("store.moveAside", cx));
    act(window, cx, |window, cx| {
        window.click("feedback.confirmCancel", cx)
    });
    assert!(app.path("bank.json").exists(), "asked first");
    act(window, cx, |window, cx| window.click("store.moveAside", cx));
    act(window, cx, |window, cx| {
        window.click("feedback.confirm", cx)
    });
    let model = app.models.app.clone();
    eventually(cx, "the store", |cx| model.read(cx).store_error().is_none()).await;
    act(window, cx, |_, _| {});
    assert!(!shows(window, "store.errorBanner", cx));
    until_shown(window, "feedback.alertDismiss", cx).await;
}

#[gpui_kit::test]
async fn the_setup_sheet_follows_the_model_and_takes_escape(cx: &mut TestAppContext) {
    let (app, window) = main_window(|_| {}, cx).await;
    let model = app.models.app.clone();
    model.update(cx, |app, cx| app.open_onboarding_wizard(Some(2), cx));
    act(window, cx, |_, _| {});
    let dialogs = |window, cx: &mut TestAppContext| {
        act(
            window,
            cx,
            gpui_kit::component::WindowExt::has_active_dialog,
        )
    };
    assert!(dialogs(window, cx));
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(!model.read_with(cx, |app, _| app.show_onboarding_wizard()));
    assert!(!dialogs(window, cx));
    assert_eq!(
        model.read_with(cx, |app, _| app.onboarding_step()),
        2,
        "resumed where it was left"
    );
}

#[gpui_kit::test]
async fn a_studio_has_one_window_for_each_job(cx: &mut TestAppContext) {
    let (_app, _window) = main_window(|_| {}, cx).await;
    for key in ["fx:1", "fx:1", "fx:2"] {
        cx.update(|cx| open_studio(key, cx));
        cx.run_until_parked();
    }
    assert_eq!(cx.windows().len(), 3);
    let first = cx.update(|cx| cx.default_global::<Windows>().studios[0].1);
    act_close(first, cx);
    assert_eq!(
        cx.update(|cx| cx.default_global::<Windows>().studios.len()),
        1
    );
    cx.update(|cx| open_studio("fx:1", cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 3, "a closed one opens again");
}

fn act_close(window: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn the_main_window_opens_again_after_it_was_closed(cx: &mut TestAppContext) {
    let (_app, window) = main_window(|_| {}, cx).await;
    cx.update(reveal_main_window);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    act_close(window, cx);
    assert!(cx.windows().is_empty());
    cx.update(reveal_main_window);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
}

#[gpui_kit::test]
async fn quitting_asks_before_it_drops_resume_edits(cx: &mut TestAppContext) {
    let (_app, _window) = main_window(|_| {}, cx).await;
    cx.update(|cx| StudioWindows::register("fx:1", |_| Some("Alpha Labs".into()), cx));
    let asks = cx.spawn(async move |mut cx| may_quit(&mut cx).await);
    cx.run_until_parked();
    let (title, detail) = cx.pending_prompt().unwrap();
    assert_eq!(title, "Quit and discard your unsaved resume edits?");
    assert!(detail.contains("Alpha Labs"));
    cx.simulate_prompt_answer("Keep Editing");
    assert!(!asks.await);

    let asks = cx.spawn(async move |mut cx| may_quit(&mut cx).await);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Quit and Discard");
    assert!(asks.await);
    // Nothing unsaved: no question.
    cx.update(|cx| StudioWindows::forget("fx:1", cx));
    assert!(cx.spawn(async move |mut cx| may_quit(&mut cx).await).await);
    assert!(!cx.has_pending_prompt());
}

/// A note typed for a role whose save works, or fails.
async fn typed_note(app: &TestApp, jobs: &JobsFixture, saves: bool, cx: &mut TestAppContext) {
    app.answer_from(jobs);
    if saves {
        jobs.set_write_reply(A, &serde_json::json!({ "note": "call Tuesday" }));
    }
    let model = app.models.jobs.clone();
    model.update(cx, |m, cx| m.refresh(false, cx)).await;
    model.update(cx, |m, cx| m.edit_note(A, "call Tuesday", cx));
}

/// The Dock's Quit, a logout and a restart ask AppKit's way, never through `quit`.
#[gpui_kit::test]
async fn a_quit_from_the_system_waits_for_the_question_and_the_notes(cx: &mut TestAppContext) {
    let (app, _window) = main_window(|_| {}, cx).await;
    let waits =
        |cx: &mut TestAppContext| cx.update(|cx| cx.default_global::<Windows>().system_waits);
    let may_end = |cx: &mut TestAppContext| cx.update(|cx| cx.default_global::<Windows>().may_end);
    assert_eq!(
        cx.update(should_terminate),
        TerminateReply::Now,
        "nothing unsaved"
    );

    cx.update(|cx| StudioWindows::register("fx:1", |_| Some("Alpha Labs".into()), cx));
    assert_eq!(cx.update(should_terminate), TerminateReply::Later);
    cx.run_until_parked();
    assert!(waits(cx));
    assert_eq!(
        cx.update(should_terminate),
        TerminateReply::Later,
        "asked twice, one question"
    );
    cx.simulate_prompt_answer("Keep Editing");
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt() && !waits(cx) && !may_end(cx));

    let jobs = JobsFixture::new();
    typed_note(&app, &jobs, true, cx).await;
    assert_eq!(cx.update(should_terminate), TerminateReply::Later);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Quit and Discard");
    eventually(cx, "the quit", |cx| cx.default_global::<Windows>().may_end).await;
    assert_eq!(
        jobs.calls_to("jobs note").len(),
        1,
        "the note was saved first"
    );
    assert!(!waits(cx));
    assert_eq!(
        cx.update(should_terminate),
        TerminateReply::Now,
        "asked once"
    );
}

#[gpui_kit::test]
async fn a_quit_from_the_host_saves_the_notes_and_asks_nothing(cx: &mut TestAppContext) {
    for saves in [true, false] {
        let (app, _window) = main_window(|_| {}, cx).await;
        cx.update(|cx| cx.default_global::<Windows>().may_end = false);
        let jobs = JobsFixture::new();
        typed_note(&app, &jobs, saves, cx).await;
        cx.update(|cx| StudioWindows::register("fx:1", |_| Some("Alpha Labs".into()), cx));
        let bridge = Bridge::new();
        cx.update(|cx| quit_with_host(Arc::clone(&bridge), cx));
        cx.run_until_parked();
        assert!(jobs.calls_to("jobs note").is_empty(), "not asked yet");
        bridge.request_quit();
        eventually(cx, "the quit", |cx| cx.default_global::<Windows>().may_end).await;
        assert_eq!(jobs.calls_to("jobs note").len(), 1);
        assert_eq!(
            app.models.jobs.read_with(cx, |m, _| m.has_note_drafts()),
            !saves
        );
        assert!(!cx.has_pending_prompt());
    }
}

/// GPUI's delegate has no answer of its own, or ours would not be asked.
#[cfg(target_os = "macos")]
#[test]
fn the_delegate_takes_the_question() {
    assert!(app_kit::prepare());
}

#[test]
fn every_menu_command_has_one_place() {
    let names: Vec<String> = menus().iter().map(|m| m.name.to_string()).collect();
    if cfg!(target_os = "macos") {
        assert_eq!(names, [APP_TITLE, "Edit", "Window", "Help"]);
    } else {
        assert_eq!(names, ["File", "Edit", "Help"]);
    }
}

#[cfg(unix)]
#[gpui_kit::test]
async fn a_diagnostic_bundle_goes_where_the_owner_chose_or_says_why_not(cx: &mut TestAppContext) {
    let (app, _window) = main_window(|_| {}, cx).await;
    let started = Rc::new(std::cell::Cell::new(0));
    let model = app.models.app.clone();
    let save = |chosen: Option<PathBuf>, cx: &mut TestAppContext| {
        let count = Rc::clone(&started);
        let on_start: Rc<dyn Fn(&mut App)> = Rc::new(move |_| count.set(count.get() + 1));
        let done = cx.update(|cx| save_diagnostic_bundle(Some(on_start), cx));
        cx.simulate_new_path_selection(move |_| chosen);
        done
    };
    save(None, cx).await;
    assert_eq!(started.get(), 0, "cancelled");
    script(
        &app.path("vani"),
        "#!/bin/sh\necho 'the disk is full' >&2\nexit 1\n",
    );
    save(Some(app.path("bundle.json")), cx).await;
    assert_eq!(started.get(), 1);
    let error = model
        .read_with(cx, |app, _| app.action_error().map(str::to_owned))
        .unwrap();
    assert!(
        error.starts_with("Could not save diagnostic bundle: "),
        "{error}"
    );
}
