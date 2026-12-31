use gpui_kit::TestAppContext;

use super::*;
use crate::test_app::TestApp;

#[gpui_kit::test]
async fn a_notice_from_another_thread_is_posted_once_under_its_run(cx: &mut TestAppContext) {
    let _app = TestApp::new(cx).await;
    let poster = cx.update(|cx| {
        cx.set_app_identity("test.vani.apply", "Vani Apply");
        SystemNotificationPoster::new(cx)
    });
    let notice = RunNotice {
        title: "Vani found 2 roles".into(),
        body: "<b>R&D</b>".into(),
        thread_id: "2026-12-27".into(),
        key: "run-1".into(),
        finished_at: time::OffsetDateTime::UNIX_EPOCH,
    };
    std::thread::spawn(move || poster.post(&notice))
        .join()
        .unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    let plain = if cfg!(any(target_os = "macos", windows)) {
        "<b>R&D</b>"
    } else {
        "&lt;b&gt;R&amp;D&lt;/b&gt;"
    };
    assert_eq!(
        (shown[0].tag.as_ref(), shown[0].body.as_ref()),
        ("run-1", plain)
    );
}

#[gpui_kit::test]
async fn a_click_on_a_notice_shows_jobs(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    cx.update(show_jobs);
    cx.run_until_parked();
    assert_eq!(
        app.models.app.read_with(cx, |app, _| app.pane()),
        Pane::Jobs
    );
    assert_eq!(cx.windows().len(), 1, "a closed window is opened again");
}
