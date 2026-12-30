//! Ports `ResumeViewsTests.swift`, and opens the Tailored resume card and its confirmation in the detail pane over a
//! fake `vani jobs resume` and `vani jobs cover`.

use gpui_kit::{Keystroke, TestAppContext};
use serde_json::{Value, json};

use super::*;
use crate::job_detail::fixture::{Detail, in_own_process, posted};
use crate::jobs_fixture::A;
use crate::retriage_views::RETRIAGE_SHORTCUT;
use crate::window_key_monitor::shortcut_text;

#[gpui_kit::test]
async fn the_shortcut_does_not_collide_with_retriage_nor_the_known_jobs_shortcuts(
    cx: &mut TestAppContext,
) {
    let key = |keys: &str| Keystroke::parse(keys.replace("secondary", "ctrl").leak()).unwrap();
    let mine = key(RESUME_SHORTCUT);
    // Every other shortcut of the Jobs pane.
    let taken = [
        "secondary-i",
        "secondary-r",
        "secondary-o",
        "secondary-s",
        "secondary-shift-a",
        "secondary-backspace",
        "secondary-shift-c",
        "secondary-shift-r",
        RETRIAGE_SHORTCUT,
    ];
    assert!(taken.into_iter().all(|other| key(other) != mine));
    let label = cx.update(|cx| shortcut_text(RESUME_SHORTCUT, cx));
    assert!(label.ends_with('B'), "{label}");
}

fn dry(usable: bool) -> Value {
    json!({"key": A, "dry_run": true, "model": "claude-opus-5-5", "opus_usable": usable, "current": 0,
        "budget": {"daily_cap_usd": 20, "spent_usd": 1.25, "remaining_usd": 18.75},
        "estimate": {"turns": 2, "input_tokens": 18400, "max_output_tokens": 24000, "max_usd": 0.42,
            "price_source": "rates", "cap_reached": false}})
}

fn built(fields: &Value) -> Value {
    let mut summary = json!({"current": 3, "used": 0, "versions": 3, "pages": 2, "fit": "passed",
        "eligibility": "current", "source": "tailored"});
    for (key, value) in fields.as_object().unwrap() {
        summary[key] = value.clone();
    }
    json!({"resume": summary})
}

fn paid_calls(d: &Detail) -> usize {
    d.other
        .calls_to("jobs resume build")
        .iter()
        .filter(|c| !c.contains("--dry-run"))
        .count()
}

#[gpui_kit::test]
async fn a_job_without_a_resume_offers_a_build_and_no_use(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.says(
        &[
            "Tailored resume",
            "Build tailored resume…",
            "Build letter",
            "Use letter",
            "Export letter",
        ],
        cx,
    );
    assert!(d.shows("resume.none", cx) || !d.texts(cx).iter().any(|t| t.starts_with("Use v")));
    assert!(!d.shows("resume.use", cx) && !d.shows("resume.preview", cx));
}

#[gpui_kit::test]
async fn a_build_shows_its_cost_and_closing_it_spends_nothing(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.other.write("resume-build-dry.json", &dry(true));
    d.press(RESUME_SHORTCUT, cx);
    let model = d.app.models.jobs.read_with(cx, |m, _| m.resume.clone());
    d.until("the confirmation", cx, |cx| {
        model.read(cx).confirming_in_jobs()
    })
    .await;
    assert!(d.shows("resume.sheet", cx));
    let texts = d.texts(cx).join("\n");
    assert!(
        texts.contains("0.42") && texts.contains("Platform Engineer"),
        "{texts}"
    );
    d.says(
        &["This spends from the same daily cap as drafts, re-triage and the daily run."],
        cx,
    );
    d.click("resume.sheetCancel", cx);
    d.until_gone("resume.sheet", cx).await;
    assert!(!model.read_with(cx, |m, _| m.confirming_in_jobs()));
    assert_eq!(paid_calls(&d), 0);
}

#[gpui_kit::test]
async fn without_the_model_only_the_base_selection_is_offered(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    let mut reply = dry(false);
    reply["opus_reason"] = json!("no key");
    d.other.write("resume-build-dry.json", &reply);
    d.click("resume.start", cx);
    let model = d.app.models.jobs.read_with(cx, |m, _| m.resume.clone());
    d.until("the confirmation", cx, |cx| {
        model.read(cx).confirming_in_jobs()
    })
    .await;
    assert!(d.is_disabled("resume.confirm", cx));
    d.press("enter", cx);
    assert!(
        model.read_with(cx, |m, _| m.confirming_in_jobs()),
        "Enter does not build what the button does not"
    );
    assert_eq!(paid_calls(&d), 0);
}

#[gpui_kit::test]
async fn a_version_that_passed_can_be_used_and_opened(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&built(&json!({})))], cx).await;
    d.says(&["Build again…", "Use v3 for this job"], cx);
    assert!(d.shows("resume.use", cx) && d.shows("resume.preview", cx));
    d.other.write(
        "resume-use.json",
        &json!({"error": "the version changed", "code": "stale"}),
    );
    d.other.put("resume-use.fail", "");
    d.click("resume.use", cx);
    d.until("the use", cx, |_| {
        !d.other.calls_to("jobs resume use").is_empty()
    })
    .await;
    let model = d.app.models.jobs.read_with(cx, |m, _| m.resume.clone());
    d.until("the use to fail", cx, |cx| {
        matches!(
            model.read(cx).phase(),
            ResumeStudioModelPhase::Failed { .. }
        )
    })
    .await;
    let kept: Vec<_> = std::fs::read_dir(d.app.path("resumes"))
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert!(
        kept.iter()
            .all(|f| f.path().extension().is_none_or(|e| e != "pdf")),
        "nothing was saved: {kept:?}"
    );
}

#[gpui_kit::test]
async fn a_summary_this_app_cannot_read_refuses_a_build(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(
        &[posted(&built(
            &json!({"error": "a version record is damaged"}),
        ))],
        cx,
    )
    .await;
    let card = d
        .app
        .models
        .jobs
        .read_with(cx, |m, _| m.resume_card(m.selected().unwrap()));
    assert!(
        matches!(card.kind, ResumeCardKind::Unreadable(_)),
        "{card:?}"
    );
    assert!(d.is_disabled("resume.start", cx));
    d.press(RESUME_SHORTCUT, cx);
    assert!(
        d.other.calls_to("jobs resume build").is_empty(),
        "nor by its keys"
    );
}

#[gpui_kit::test]
async fn a_letter_that_failed_says_so_and_a_delete_is_asked_first(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.click("cover.build", cx);
    let cover = d.app.models.jobs.read_with(cx, |m, _| m.cover.clone());
    d.until("the letter to fail", cx, |cx| {
        let cover = cover.read(cx);
        !cover.busy() && !cover.status().is_empty()
    })
    .await;
    let status = cover.read_with(cx, |m, _| m.status().to_owned());
    d.says(&[&status], cx);
    d.click("cover.delete", cx);
    d.until_says("Delete stored cover letter?", cx).await;
    d.click("feedback.confirmCancel", cx);
    assert_eq!(
        cover.read_with(cx, |m, _| m.status().to_owned()),
        status,
        "nothing was done"
    );
}
