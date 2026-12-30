//! Each step of the card, drawn against the fake `vani` of the Studio's fixture. Nothing here spends.

use gpui_kit::{AppContext as _, Context, Subscription, TestAppContext};
use serde_json::json;

use super::*;
use crate::jobs_fixture::{A, eventually};
use crate::resume_studio_editor::fixture::{Rig, Shown, job};
use crate::resume_studio_editor::redraft_tests::dry;
use crate::resume_studio_model::ResumeStudioModelConfirmationHost as Host;
use crate::test_app::TestApp;

/// The card as a pane shows it: the pane observes the model.
struct Card {
    job: Job,
    resume: Entity<ResumeStudioModel>,
    _observed: Subscription,
}

impl gpui_kit::Render for Card {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(ResumePhaseView::new(self.job.clone(), self.resume.clone()))
    }
}

async fn card(app: &TestApp, r: &Rig, job: Job, cx: &mut TestAppContext) -> Shown {
    let resume = r.resume.clone();
    Shown::new(app, (560., 420.), cx, move |_, cx| {
        cx.new(|cx| Card {
            _observed: cx.observe(&resume, |_, _, cx| cx.notify()),
            job,
            resume,
        })
    })
    .await
}

async fn until(r: &mut Rig, what: &str, done: impl Fn(&Phase) -> bool) {
    let m = r.resume.clone();
    eventually(&mut r.cx, what, |cx| done(m.read(cx).phase())).await;
}

fn start(r: &mut Rig) {
    r.resume
        .update(&mut r.cx, |m, cx| m.start(&job(), None, Host::Jobs, cx));
}

async fn confirming(r: &mut Rig) {
    r.f.write(
        "dry.json",
        &dry(&json!({"from": null, "scope": null, "lock": null, "instruction_runes": null})),
    );
    start(r);
    until(r, "the cost", |p| matches!(p, Phase::Confirming { .. })).await;
}

#[gpui_kit::test]
async fn a_build_is_shown_from_the_cost_to_the_version_in_use(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::new(cx);
    let mut s = card(&app, &r, job(), cx).await;
    assert_eq!(s.words(), "", "nothing is shown when nothing runs");

    confirming(&mut r).await;
    s.says(&[
        "Waiting for your confirmation…",
        "Nothing is spent until you confirm.",
    ]);
    assert!(s.find("resume.cancel").is_none());

    r.f.put("slowbuild", "");
    r.resume.update(&mut r.cx, |m, cx| m.confirm(cx));
    s.says(&["Asking ", "Stop keeps nothing half-made."]);
    r.until_file("pid").await;
    s.click("resume.cancel");
    until(&mut r, "the stop", |p| !matches!(p, Phase::Building { .. })).await;
    r.f.remove("slowbuild");

    let notes = json!({"notes": ["The base has a newer choice."], "unverified_dropped": ["j9"], "source": "tailored"});
    r.f.write("build.json", &r.saved4(&notes));
    r.resume.update(&mut r.cx, |m, cx| m.dismiss(cx));
    confirming(&mut r).await;
    r.resume.update(&mut r.cx, |m, cx| m.confirm(cx));
    until(&mut r, "the version", |p| matches!(p, Phase::Built { .. })).await;
    s.says(&[
        "v4",
        "The base has a newer choice.",
        "Left off: a figure the validator does not back (j9).",
    ]);
    assert_eq!(s.label("resume.useBuilt"), "Use v4 for this job");
    s.click("resume.done");
    assert_eq!(s.words(), "", "Done puts it away");
}

#[gpui_kit::test]
async fn a_version_that_could_not_be_checked_says_why_it_cannot_be_used(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::new(cx);
    let mut s = card(&app, &r, job(), cx).await;
    let checks =
        json!({"eligibility": "stale", "lint": "passed", "fit": "passed", "figures": "verified"});
    r.f.write(
        "build.json",
        &r.saved4(&json!({"checks": checks, "source": "tailored"})),
    );
    confirming(&mut r).await;
    r.resume.update(&mut r.cx, |m, cx| m.confirm(cx));
    until(&mut r, "the version", |p| matches!(p, Phase::Built { .. })).await;
    assert!(s.find("resume.built").is_some());
    assert!(s.find("resume.useBuilt").is_none());
}

#[gpui_kit::test]
async fn a_failure_says_what_went_wrong_and_offers_the_step_that_mends_it(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::new(cx);
    let mut s = card(&app, &r, job(), cx).await;
    r.fails("dry", "busy", "locked");
    start(&mut r);
    until(&mut r, "the failure", |p| matches!(p, Phase::Failed { .. })).await;
    s.says(&["Another resume build or render is already running"]);
    let before = r.calls().len();
    s.click("resume.retry");
    let f = r.f.path("calls.log");
    let again = move || {
        std::fs::read_to_string(&f)
            .unwrap_or_default()
            .lines()
            .count()
    };
    until(&mut r, "the retry", |p| {
        again() > before && matches!(p, Phase::Failed { .. })
    })
    .await;
    s.click("resume.dismiss");
    assert_eq!(s.words(), "");
}

#[gpui_kit::test]
async fn a_stale_version_offers_revalidate(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::new(cx);
    let mut s = card(&app, &r, job(), cx).await;
    r.f.write(
        "use.json",
        &json!({"error": "v2 is out of date", "code": "stale"}),
    );
    r.f.put("use.fail", "");
    r.resume.update(&mut r.cx, |m, cx| m.r#use(&job(), 2, cx));
    until(&mut r, "the refusal", |p| matches!(p, Phase::Failed { .. })).await;
    assert!(s.find("resume.revalidate").is_some(), "{}", s.words());
    r.f.write(
        "revalidate.json",
        &json!({"error": "nothing is left", "code": "ineligible"}),
    );
    s.click("resume.revalidate");
    until(&mut r, "the revalidation", |p| {
        matches!(p, Phase::Failed { .. })
    })
    .await;
    assert_eq!(r.calls_with(" revalidate ").len(), 1);
}

#[gpui_kit::test]
async fn another_postings_step_is_not_shown_here(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::new(cx);
    let other: Job = serde_json::from_value(
        json!({"key": "fx:beta:2", "company": "Beta", "title": "Engineer",
        "status": "digested"}),
    )
    .unwrap();
    let mut s = card(&app, &r, other, cx).await;
    confirming(&mut r).await;
    assert_eq!(s.words(), "");
    r.cx.update(|cx| {
        assert!(ResumePhaseView::is_shown(A, &r.resume, cx));
        assert!(!ResumePhaseView::is_shown("fx:beta:2", &r.resume, cx));
    });
}
