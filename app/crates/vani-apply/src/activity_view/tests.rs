//! Swift has no test of this view beyond the demo's list of ids; the log itself is tested in `vani_kit::bank_store`.

use std::path::PathBuf;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};

use super::*;
use crate::feedback_coordinator::FeedbackHost;
use crate::jobs_fixture::eventually;
use crate::model_work::Completion;
use crate::test_app::{TestApp, act, screen_text, shows, until_shown};

struct Page(Entity<ActivityView>, Entity<FeedbackHost>);

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(self.0.clone())
            .child(self.1.clone())
    }
}

const LINES: &str = concat!(
    r#"{"at":"2026-10-14T05:46:00.123Z","counts":{"filled":3,"missed":0},"event":"fill","host":"jobs.example.com","source":"chrome"}"#,
    "\n",
    r#"{"at":"yesterday","event":"cover","source":"app"}"#,
    "\n"
);

async fn page(app: &TestApp, cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ActivityView>) {
    let feedback = app.models.feedback.clone();
    let (window, page) = app
        .window((640., 520.), cx, move |window, cx| {
            let host = cx.new(|cx| FeedbackHost::new(feedback, window, cx));
            let view = cx.new(|cx| ActivityView::new(window, cx));
            cx.new(|_| Page(view, host))
        })
        .await;
    let view = page.read_with(cx, |page, _| page.0.clone());
    (window, view)
}

fn with_log(lines: &'static str) -> impl FnOnce(&std::path::Path) {
    move |d| std::fs::write(d.join("activity.jsonl"), lines).unwrap()
}

#[gpui_kit::test]
async fn it_lists_the_log_and_clears_it_once_asked(cx: &mut TestAppContext) {
    let app = TestApp::over(with_log(LINES), cx).await;
    let (window, _) = page(&app, cx).await;
    let text = screen_text(window, cx);
    for want in [
        "Filled a form on jobs.example.com",
        "Chrome · filled 3 · missed 0",
        "Chose a cover letter for a job",
        // Not a time: the log's own word.
        "yesterday",
    ] {
        assert!(
            text.lines().any(|l| l == want),
            "{want:?} is not in\n{text}"
        );
    }
    assert!(text.contains(", 2026 at "), "{text}");

    act(window, cx, |window, cx| window.click("activity.clear", cx));
    act(window, cx, |window, cx| {
        window.click("feedback.confirmCancel", cx)
    });
    assert!(app.path("activity.jsonl").exists());
    act(window, cx, |window, cx| window.click("activity.clear", cx));
    act(window, cx, |window, cx| {
        window.click("feedback.confirm", cx)
    });
    until_shown(window, "activity.empty", cx).await;
    assert!(!app.path("activity.jsonl").exists());
}

#[gpui_kit::test]
async fn an_empty_log_has_nothing_to_export_or_clear(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, _) = page(&app, cx).await;
    let text = screen_text(window, cx);
    assert!(
        text.contains("No activity yet") && text.contains("Answer text is never logged."),
        "{text}"
    );
    act(window, cx, |window, cx| {
        assert!(
            window.find("activity.export").disabled() == Some(true)
                && window.find("activity.clear").disabled() == Some(true)
        );
        window.click("activity.clear", cx);
    });
    assert!(!shows(window, "feedback.confirm", cx));
}

#[gpui_kit::test]
async fn a_store_that_cannot_be_read_is_not_an_empty_log(cx: &mut TestAppContext) {
    let app = TestApp::over(
        |d| std::fs::write(d.join("bank.json"), "not a bank").unwrap(),
        cx,
    )
    .await;
    let (window, _) = page(&app, cx).await;
    let text = screen_text(window, cx);
    assert!(
        text.contains("the answer bank could not be read") && !text.contains("No activity yet"),
        "{text}"
    );
    act(window, cx, |window, _| {
        assert!(window.find("activity.export").disabled() == Some(true))
    });
}

#[gpui_kit::test]
async fn the_export_is_private_and_a_folder_that_refuses_is_told(cx: &mut TestAppContext) {
    let app = TestApp::over(with_log(LINES), cx).await;
    let (window, view) = page(&app, cx).await;
    let model = app.models.app.clone();
    let choose = |to: Option<PathBuf>, cx: &mut TestAppContext| {
        view.update(cx, |view, _| {
            view.save_panel = Rc::new(move |name, _| {
                assert_eq!(name, "vani-activity.jsonl");
                Completion::ready(to.clone())
            });
        });
        act(window, cx, |window, cx| window.click("activity.export", cx));
    };
    let to = app.path("out.jsonl");
    choose(Some(to.clone()), cx);
    eventually(cx, "the notice", |cx| {
        model.read(cx).notice() == Some("Exported activity log to out.jsonl.")
    })
    .await;
    assert_eq!(std::fs::read_to_string(&to).unwrap(), LINES);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&to).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    until_shown(window, "feedback.alertDismiss", cx).await;
    act(window, cx, |window, cx| {
        window.click("feedback.alertDismiss", cx)
    });
    choose(Some(app.path("missing/out.jsonl")), cx);
    eventually(cx, "the refusal", |cx| {
        model
            .read(cx)
            .action_error()
            .is_some_and(|e| e.starts_with("Could not save activity log: "))
    })
    .await;
}

/// Only the rows on the screen are made, however long the log is, and a host of any length keeps to its line.
#[gpui_kit::test]
async fn a_long_log_is_scrolled(cx: &mut TestAppContext) {
    let fill = |d: &std::path::Path| {
        let host = "a".repeat(1000);
        let line = format!(
            r#"{{"at":"2026-10-14T05:46:00Z","event":"fill","host":"{host}","source":"chrome"}}"#
        );
        std::fs::write(d.join("activity.jsonl"), format!("{line}\n").repeat(400)).unwrap();
    };
    let app = TestApp::over(fill, cx).await;
    let (window, _) = page(&app, cx).await;
    assert!(shows(window, "activity.0", cx) && !shows(window, "activity.399", cx));
    act(window, cx, |window, _| {
        let row = window.find("activity.0").bounds();
        assert!(
            row.right() <= px(640.) && row.size.height < px(80.),
            "{row:?}"
        );
        assert!(window.try_find("activity.399").is_none());
        assert!(window.within("activity.0").find("when").bounds().right() <= px(640.));
    });
}
