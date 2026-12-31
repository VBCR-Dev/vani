//! Swift has no test of this view beyond the source guardrails, which read Swift text; its words and ranking are
//! tested in `vani_kit::home_overview`.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use serde_json::{Value, json};
use vani_kit::jobs::JobFilter;

use super::*;
use crate::jobs_fixture::{JobsFixture, eventually, write_json};
use crate::test_app::{TestApp, act, screen_text, shows, until_shown};

fn status(change: impl FnOnce(&mut Value)) -> Value {
    let mut status = json!({"version": 1, "generated_at": "2026-10-20T00:00:00Z", "state_dir": "/s",
        "config": {"ok": true, "boards": 2},
        "ledger": {"ok": true, "exists": true, "path": "/l", "total": 51, "by_status": {}},
        "last_run": {"ok": true, "state": "ok", "started_at": "2026-10-20T00:00:00Z",
            "finished_at": "2026-10-20T00:10:00Z"},
        "schedule": {"ok": true, "daily_at": "08:30", "timezone": "UTC", "next_run": "2026-10-21T08:30:00Z"},
        "backends": {"ok": true, "day": "2026-10-20", "items": []},
        "decide": {"ok": true, "local_configured": false, "lappi_configured": false}});
    change(&mut status);
    status
}

async fn home(app: &TestApp, cx: &mut TestAppContext) -> AnyWindowHandle {
    // Tall enough for every card to be on the screen.
    let (window, _) = app
        .window((1000., 1600.), cx, |window, cx| {
            cx.new(|cx| HomeView::new(window, cx))
        })
        .await;
    app.models
        .pipeline
        .update(cx, |p, cx| p.refresh(false, cx))
        .await;
    let jobs = app.models.jobs.clone();
    eventually(cx, "the roles", |cx| {
        let jobs = jobs.read(cx);
        !jobs.loading() && (jobs.page().is_some() || jobs.error().is_some())
    })
    .await;
    window
}

fn pane(app: &TestApp, cx: &mut TestAppContext) -> Pane {
    app.models.app.read_with(cx, |app, _| app.pane())
}

#[track_caller]
fn assert_says(text: &str, wanted: &[&str]) {
    for want in wanted {
        assert!(
            text.lines().any(|line| line.contains(want)),
            "{want:?} is not in\n{text}"
        );
    }
}

#[gpui_kit::test]
async fn it_shows_what_is_new_and_opens_each_pane(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let activity = r#"{"at":"not a time","counts":{"filled":3,"missed":0},"event":"fill","host":"jobs.example.com","source":"chrome"}"#;
    let app = TestApp::over(
        |d| std::fs::write(d.join("activity.jsonl"), format!("{activity}\n")).unwrap(),
        cx,
    )
    .await;
    std::fs::write(app.path(vani_kit::agent::HELPER_NAME), "").unwrap();
    app.answer_from(&f);
    write_json(&app.path("status.json"), &status(|_| {}));
    let window = home(&app, cx).await;
    let text = screen_text(window, cx);
    assert_says(
        &text,
        &[
            "4 new roles · ",
            "New roles, 4",
            "Saved, 0",
            "Answers, 0, Nothing saved yet",
            "Platform Engineer",
            "Alpha Labs · ",
            "Relevance 85 out of 100",
            "Next run Oct 21, 2026 at",
            "Checked ",
            "Filled a form on jobs.example.com",
            "Chrome · filled 3",
            "time unknown",
        ],
    );
    // The browser host starts it there, so it is nothing to do. Where nothing can, Home says what is missing.
    assert_eq!(text.contains("Drafting agent"), !cfg!(target_os = "linux"));
    std::fs::remove_file(app.path(vani_kit::agent::HELPER_NAME)).unwrap();
    app.models.app.update(cx, |_, cx| cx.notify());
    assert_says(&screen_text(window, cx), &["Drafting agent"]);
    assert!(!shows(window, "home.guided_setup", cx));

    let rows: Vec<_> = act(window, cx, |window, _| {
        (0..4)
            .map(|i| {
                window
                    .within(SharedString::from(format!("home.top_roles.{i}")))
                    .find("title")
            })
            .collect()
    });
    let titles: Vec<_> = rows.iter().filter_map(|r| r.value()).collect();
    assert_eq!(
        titles,
        [
            "Platform Engineer",
            "Site Reliability Engineer",
            "Data Engineer",
            "Backend Engineer"
        ]
    );

    for (id, wanted) in [
        ("home.tiles.answers", Pane::Answers),
        ("home.tiles.applied", Pane::Jobs),
        ("home.pipeline.open", Pane::Pipeline),
        ("home.activity.all", Pane::Activity),
        ("home.top_roles.all", Pane::Jobs),
        ("home.setup.bank", Pane::Answers),
        ("home.setup.browsers", Pane::Browsers),
    ] {
        act(window, cx, |window, cx| window.click(id, cx));
        assert_eq!(pane(&app, cx), wanted, "{id}");
    }
    // The Applied tile left Jobs on that view: Home says so and offers the way back.
    until_shown(window, "home.top_roles.show_new", cx).await;
    assert_says(
        &screen_text(window, cx),
        &["Jobs is showing “Applied”, so the new roles are not loaded."],
    );
    act(window, cx, |window, cx| {
        window.click("home.top_roles.show_new", cx)
    });
    assert_eq!(app.models.jobs.read_with(cx, |j, _| j.view()), JobView::New);
    until_shown(window, "home.top_roles.0", cx).await;

    act(window, cx, |window, cx| {
        window.within("home.top_roles.0").click("open", cx)
    });
    assert_eq!(pane(&app, cx), Pane::Jobs);
    assert_eq!(
        app.models
            .jobs
            .read_with(cx, |j, _| j.selection().map(str::to_owned))
            .as_deref(),
        Some("fx:alpha:1")
    );
}

#[gpui_kit::test]
async fn save_marks_the_role_and_a_refused_save_frees_the_button(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.set_write_reply("fx:alpha:1", &json!({"mark": "saved"}));
    let app = TestApp::new(cx).await;
    app.answer_from(&f);
    write_json(&app.path("status.json"), &status(|_| {}));
    let window = home(&app, cx).await;
    act(window, cx, |window, cx| {
        window.within("home.top_roles.0").click("save", cx)
    });
    act(window, cx, |window, _| {
        assert!(
            window.within("home.top_roles.1").find("save").disabled() == Some(true),
            "one save at a time"
        );
    });
    eventually(cx, "the save", |_| !f.calls_to("jobs mark").is_empty()).await;
    assert!(
        f.calls_to("jobs mark")[0].contains("saved"),
        "{:?}",
        f.calls_to("jobs mark")
    );
    until_shown(window, "home.top_roles.0", cx).await;
    let free = |window: AnyWindowHandle, cx: &mut TestAppContext| {
        act(window, cx, |window, _| {
            window.within("home.top_roles.0").find("save").disabled() != Some(true)
        })
    };
    for _ in 0..500 {
        if free(window, cx) {
            break;
        }
        crate::jobs_fixture::pause(cx, 10).await;
    }
    assert!(free(window, cx));
    // The next role has no reply: vani refuses, and Save is offered again.
    act(window, cx, |window, cx| {
        window.within("home.top_roles.0").click("save", cx)
    });
    let feedback = app.models.jobs.clone();
    eventually(cx, "the refusal", |cx| {
        feedback.read(cx).action_error().is_some()
    })
    .await;
    cx.run_until_parked();
    assert!(free(window, cx));
}

#[gpui_kit::test]
async fn nothing_read_is_never_shown_as_zero(cx: &mut TestAppContext) {
    let app = TestApp::over(
        |d| std::fs::write(d.join("bank.json"), "not a bank").unwrap(),
        cx,
    )
    .await;
    // No vani at all.
    let window = home(&app, cx).await;
    let text = screen_text(window, cx);
    assert_says(
        &text,
        &[
            "Roles unavailable · pipeline status unavailable",
            "New roles, Could not read",
            "Applied, Could not read",
            "Answers, Bank unreadable",
            "Could not load roles: ",
            "vani could not report its status: ",
            "The activity log is unavailable: the answer bank could not be read.",
            "Answer bank, Could not be read: ",
            "Vani config, vani did not answer: ",
        ],
    );
    assert!(!text.contains(", 0"), "{text}");
    assert!(
        !shows(window, "home.guided_setup", cx),
        "no boards is a thing read, not a failure"
    );

    // Try again reads them once vani is there.
    app.answer_from(&JobsFixture::new());
    let f = JobsFixture::new();
    app.answer_from(&f);
    write_json(&app.path("status.json"), &status(|_| {}));
    act(window, cx, |window, cx| {
        window.click("home.pipeline.retry", cx)
    });
    act(window, cx, |window, cx| {
        window.click("home.top_roles.retry", cx)
    });
    until_shown(window, "home.pipeline.health", cx).await;
    until_shown(window, "home.top_roles.0", cx).await;
}

#[gpui_kit::test]
async fn an_empty_config_offers_the_guided_setup(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.set_list_reply(&[], &json!({"new": 0, "all": 0}), &[]);
    let app = TestApp::new(cx).await;
    app.answer_from(&f);
    let empty = status(|s| {
        s["config"]["boards"] = json!(0);
        s["last_run"] = json!({"ok": true, "state": "none"});
        s["schedule"] = json!({"ok": false, "reason": "no"});
    });
    write_json(&app.path("status.json"), &empty);
    let window = home(&app, cx).await;
    assert_says(
        &screen_text(window, cx),
        &[
            "Set up Vani",
            "No new roles · ",
            "No new roles right now.",
            "Vani config, No boards configured yet.",
            "Next run unknown: the schedule could not be read",
            "No activity yet. Saves, fills and edits from your browsers and this app appear here.",
        ],
    );
    act(window, cx, |window, cx| {
        window.click("home.guided_setup.start", cx)
    });
    assert!(
        app.models
            .app
            .read_with(cx, |app, _| app.show_onboarding_wizard())
    );
}

#[gpui_kit::test]
async fn roles_hidden_by_a_filter_are_not_called_none(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.write(
        "list.json",
        &json!({"view": "new", "total": 0, "shown": 0, "jobs": [], "counts": {"new": 4}, "records": 4}),
    );
    let app = TestApp::new(cx).await;
    app.answer_from(&f);
    write_json(&app.path("status.json"), &status(|_| {}));
    let window = home(&app, cx).await;
    assert_says(
        &screen_text(window, cx),
        &["None of the new roles is open and unmarked."],
    );
    app.models
        .jobs
        .update(cx, |jobs, cx| jobs.set_query("nothing like it", cx));
    until_shown(window, "home.top_roles.open_jobs", cx).await;
    assert_says(
        &screen_text(window, cx),
        &["New roles exist, but the search or filters set in Jobs hide them."],
    );
    assert!(
        app.models
            .jobs
            .read_with(cx, |j, _| *j.filter() == JobFilter::default())
    );
}

#[gpui_kit::test]
async fn it_fits_the_smallest_window(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let app = TestApp::new(cx).await;
    app.answer_from(&f);
    write_json(&app.path("status.json"), &status(|_| {}));
    let (window, _) = app
        .window((640., 1600.), cx, |window, cx| {
            cx.new(|cx| HomeView::new(window, cx))
        })
        .await;
    app.models
        .pipeline
        .update(cx, |p, cx| p.refresh(false, cx))
        .await;
    until_shown(window, "home.top_roles.0", cx).await;
    act(window, cx, |window, _| {
        for id in [
            "home.refresh",
            "home.tiles.saved",
            "home.tiles.answers",
            "home.pipeline.open",
            "home.activity.all",
        ] {
            let bounds = window.find(id).bounds();
            assert!(
                bounds.left() >= px(0.) && bounds.right() <= px(640.),
                "{id}: {bounds:?}"
            );
        }
        let (pipeline, activity) = (
            window.find("home.pipeline.open").bounds(),
            window.find("home.activity.all").bounds(),
        );
        assert!(
            activity.top() > pipeline.bottom(),
            "one card over the other"
        );
    });
}

#[test]
fn a_time_of_today_has_no_date() {
    let now = OffsetDateTime::now_utc();
    assert!(!time_text(now, now).contains(" at "));
    assert!(time_text(now - time::Duration::days(2), now).contains(" at "));
}
