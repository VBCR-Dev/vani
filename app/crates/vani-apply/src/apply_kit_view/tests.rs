//! The Apply kit in the detail pane, over a resume store of its own.

use gpui_kit::TestAppContext;
use serde_json::json;
use vani_kit::resume_page_key::posting_key;

use super::*;
use crate::job_detail::fixture::{APPLY, Detail, in_own_process, posted};
use crate::jobs_fixture::A;

const PDF: &[u8] = b"%PDF-1.4\nsynthetic\n";

async fn loaded(d: &Detail, cx: &mut TestAppContext) {
    // The store is read in the background.
    for _ in 0..100 {
        if !d.texts(cx).iter().any(|t| t == "Checking saved resumes…") {
            return;
        }
        crate::jobs_fixture::pause(cx, 20).await;
    }
    panic!("still checking");
}

fn save(address: &str, cx: &mut TestAppContext) {
    let store = cx.update(|cx| ApplyKitView::store(cx)).unwrap();
    resume_store(&store)
        .put(&posting_key(address).unwrap(), "Sample_Resume.pdf", PDF)
        .unwrap();
}

#[gpui_kit::test]
async fn an_empty_store_offers_every_step_and_no_resume(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    loaded(&d, cx).await;
    d.says(
        &[
            "Apply kit",
            "Draft an answer…",
            "No resume is saved yet.",
            "Open application page",
            "Mark applied",
            apply_kit::RESUME_NOTE,
        ],
        cx,
    );
    assert!(!d.shows("applykit.view", cx) && !d.shows("applykit.saved", cx));
}

#[gpui_kit::test]
async fn a_job_without_another_form_says_where_to_fill(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({"apply_url": null}))], cx).await;
    d.says(
        &["Open the posting above, go to its application form, then press Fill in the Vani Apply extension."],
        cx,
    );
    assert!(!d.shows("applykit.open", cx));
}

#[gpui_kit::test]
async fn marking_applied_is_written_once_and_a_failure_leaves_the_step_open(
    cx: &mut TestAppContext,
) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    let jobs = d.app.models.jobs.clone();
    d.click("applykit.mark", cx);
    d.until("the failure", cx, |cx| {
        jobs.read(cx).action_error().is_some()
    })
    .await;
    d.never_says(&["Marked applied"], cx);
    assert!(!d.is_disabled("applykit.mark", cx));
    d.click("feedback.alertDismiss", cx);

    d.list.set_write_reply(A, &json!({"mark": "applied"}));
    let before = d.list.calls_to("jobs mark").len();
    d.click("applykit.mark", cx);
    d.until("the mark", cx, |_| {
        d.list.calls_to("jobs mark").len() > before
    })
    .await;
    assert!(d.list.calls_to("jobs mark")[before].contains("applied"));
}

#[gpui_kit::test]
async fn a_resume_saved_for_the_job_is_shown_and_listed(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::unselected((1000., 3200.), &[posted(&json!({}))], cx).await;
    save(APPLY, cx);
    d.select(Some(A), cx).await;
    loaded(&d, cx).await;
    d.says(&["View resume", "Saved resumes (1)"], cx);
    d.click("applykit.saved", cx);
    d.act(cx, |_, _| {});
    assert!(d.shows("jobs.resumes", cx));
    let texts = d.texts(cx);
    assert!(
        texts.iter().any(|t| t.contains("Sample_Resume.pdf")),
        "{texts:?}"
    );
    d.press("escape", cx);
    assert!(!d.shows("jobs.resumes", cx));
}

#[gpui_kit::test]
async fn a_resume_for_another_posting_is_listed_and_not_offered_as_this_ones(
    cx: &mut TestAppContext,
) {
    in_own_process!();
    let d = Detail::unselected((1000., 3200.), &[posted(&json!({}))], cx).await;
    save("https://boards.greenhouse.io/other/jobs/9", cx);
    d.select(Some(A), cx).await;
    loaded(&d, cx).await;
    d.says(
        &["No resume is saved for this posting.", "Saved resumes (1)"],
        cx,
    );
    assert!(!d.shows("applykit.view", cx));
}
