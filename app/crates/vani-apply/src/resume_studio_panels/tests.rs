//! The right pane's Coverage and Versions, and the Redraft sheet, drawn over the editor's fake `vani`.

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use serde_json::json;

use super::*;
use crate::resume_studio_editor::fixture::{Rig, Setup, Shown, job};
use crate::resume_studio_editor::redraft_tests::{
    arm_coverage, arm_redraft, arm_versions, diff, gaps, side,
};
use crate::resume_studio_model::ResumeStudioModelConfirmationHost as Host;
use crate::test_app::TestApp;

async fn pane(
    r: &mut Rig,
    shown: RightPane,
    width: f32,
    cx: &mut TestAppContext,
) -> (TestApp, Shown) {
    let app = TestApp::new(cx).await;
    r.open().await;
    let e = r.e.clone();
    let window = Shown::new(&app, (width, 900.), cx, |window, cx| {
        cx.new(|cx| ResumeRightPane::new(e, window, cx))
    })
    .await;
    r.update(|e, cx| e.set_right_pane(shown, cx));
    (app, window)
}

// MARK: Coverage

#[gpui_kit::test]
async fn coverage_is_measured_when_its_pane_is_shown_and_a_hit_opens_to_its_bullets(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    arm_coverage(&r);
    let (_app, mut s) = pane(&mut r, RightPane::Coverage, 560., cx).await;
    r.until("the coverage", |e, _| e.coverage_view().is_some())
        .await;
    s.says(&[
        "v3 covers 1 of 3 judged keywords.",
        "Covered",
        "Kubernetes · 2 bullets",
        "Missed, and a swap could fix it",
        "Rust",
        "Missed, and no eligible bullet says it",
        "Triton",
    ]);
    s.does_not_say(&["Shipped them.", "Could not be matched"]);
    s.click("studio.coverage.hit.Kubernetes");
    s.says(&["Shipped them."]);
    s.click("studio.coverage.bullet.Kubernetes.j2");
    r.read(|e| assert_eq!(e.selected_bullet(), Some("j2")));
    s.click("studio.coverage.hit.Kubernetes");
    s.does_not_say(&["Shipped them."]);
    let asked = |r: &Rig| r.calls_with(" coverage ").len();
    assert_eq!(asked(&r), 1, "drawing it again asks nothing");
    s.click("studio.coverage.refresh");
    r.until("the coverage again", |e, _| e.coverage_view().is_some())
        .await;
    assert_eq!(asked(&r), 2);
    r.edit();
    let scope = r
        .read(ResumeStudioEditor::coverage_view)
        .unwrap()
        .scope_line;
    s.says(&[&scope]);
}

#[gpui_kit::test]
async fn a_measurement_that_failed_is_no_pass_and_is_not_asked_again_by_itself(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.fails("coverage", "ledger", "the ledger is locked");
    let (_app, mut s) = pane(&mut r, RightPane::Coverage, 560., cx).await;
    r.until("the failure", |e, _| {
        matches!(e.coverage(), Coverage::Failed(_))
    })
    .await;
    s.says(&[
        "the ledger is locked",
        "No coverage is shown: a measurement that did not run is not a pass.",
    ]);
    s.words();
    assert_eq!(r.calls_with(" coverage ").len(), 1);
    r.f.remove("coverage.fail");
    arm_coverage(&r);
    s.click("studio.coverage.retry");
    r.until("the coverage", |e, _| e.coverage_view().is_some())
        .await;
    s.says(&["v3 covers 1 of 3 judged keywords."]);
}

#[gpui_kit::test]
async fn the_hand_off_lists_the_terms_and_writes_on_send(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    arm_coverage(&r);
    r.f.write("gaps-dry.json", &gaps(&["Triton", "Rust"], &json!({})));
    r.f.write(
        "gaps.json",
        &gaps(
            &["Triton", "Rust"],
            &json!({"written": true, "dry_run": null}),
        ),
    );
    let (_app, mut s) = pane(&mut r, RightPane::Coverage, 560., cx).await;
    r.until("the coverage", |e, _| e.coverage_view().is_some())
        .await;
    s.click("studio.handoff");
    r.until("the terms", |e, _| {
        matches!(e.hand_off(), HandOff::Confirming(_))
    })
    .await;
    s.says(&[
        "These 2 terms would be written for your career session to read:",
        "Nothing has been written yet.",
    ]);
    assert_eq!(s.label("studio.handoff.confirm"), "Send 2 terms");
    s.click("studio.handoff.cancel");
    r.read(|e| assert_eq!(*e.hand_off(), HandOff::Idle));
    s.click("studio.handoff");
    r.until("the terms", |e, _| {
        matches!(e.hand_off(), HandOff::Confirming(_))
    })
    .await;
    assert_eq!(
        r.calls_with(" gaps ")
            .iter()
            .filter(|c| !c.contains("--dry-run"))
            .count(),
        0
    );
    s.click("studio.handoff.confirm");
    r.until("the hand-off", |e, _| {
        matches!(e.hand_off(), HandOff::Done(_))
    })
    .await;
    s.says(&["Sent 2 terms"]);
    s.click("studio.handoff.dismiss");
    r.fails("gaps-dry", "ledger", "the ledger is locked");
    r.f.put("gaps.fail", "");
    s.click("studio.handoff");
    r.until("the failure", |e, _| {
        matches!(e.hand_off(), HandOff::Failed(_))
    })
    .await;
    s.says(&["the ledger is locked", "Nothing was written."]);
}

// MARK: Versions

#[gpui_kit::test]
async fn versions_show_what_they_were_asked_and_what_changed(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    let at = |entry: &str, section: &str, index: i64| json!({"section": section, "entry": entry, "index": index});
    let bullets = json!({
        "added": [{"id": "p1", "section": "Projects", "entry": "projA", "index": 0}],
        "removed": [{"id": "gone9", "section": "Experience", "entry": "job1", "index": 1}],
        "moved": [{"id": "j2", "from": at("job1", "Experience", 1), "to": at("job1", "Experience", 0)}]});
    let changes = json!({"bullets": bullets,
        "overrides": [{"entry": "job1", "field": "title", "from": "", "to": "Principal Engineer"}],
        "section_order": {"from": ["Summary", "Projects"], "to": ["Projects", "Summary"]},
        "keywords": {"added": ["tracing"], "removed": ["etl"]}});
    r.f.write(
        "diff.json",
        &diff(
            side(3, &json!({"parent": 2})),
            side(4, &json!({"parent": 3})),
            &changes,
        ),
    );
    let (_app, mut s) = pane(&mut r, RightPane::Versions, 560., cx).await;
    s.says(&[
        "v4",
        "current",
        "in use",
        "shown",
        "made from v3",
        "prefer tracing",
    ]);
    assert!(s.enabled("studio.compareParent.4") && !s.enabled("studio.compareParent.1"));
    assert!(!s.enabled("studio.makeCurrent.4"), "it is current already");
    assert!(s.find("studio.version.show.3").is_none() && s.enabled("studio.version.show.4"));
    s.click("studio.compareParent.4");
    r.until("the comparison", |e, _| e.comparison_view().is_some())
        .await;
    s.says(&[
        "Added",
        "Built a compiler.",
        "Removed",
        "gone9 (not offered by your knowledge base now)",
        "Moved",
        "Overrides",
        "Principal Engineer",
        "Section order",
        "+ tracing",
        "− etl",
    ]);
    s.click("studio.compare.close");
    s.does_not_say(&["+ tracing"]);

    r.fails("diff", "ledger", "the ledger is locked");
    s.click("studio.compareParent.4");
    r.until("the failure", |e, _| {
        matches!(e.comparison(), Some(Comparison::Failed { .. }))
    })
    .await;
    s.says(&["v3 and v4 could not be compared: "]);
    s.click("studio.compare.close");
    s.does_not_say(&["could not be compared"]);
}

#[gpui_kit::test]
async fn a_version_is_made_current_and_a_refusal_is_said(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    let (_app, mut s) = pane(&mut r, RightPane::Versions, 560., cx).await;
    r.fails("current", "ledger", "the ledger is locked");
    s.click("studio.makeCurrent.3");
    r.until("the refusal", |e, _| e.versions_failure().is_some())
        .await;
    s.says(&["the ledger is locked"]);
    s.click("studio.versions.dismiss");
    s.does_not_say(&["the ledger is locked"]);
    r.f.remove("current.fail");
    r.f.write(
        "current.json",
        &json!({"key": "fx:alpha:1", "version": 3, "previous": 4, "changed": true}),
    );
    s.click("studio.makeCurrent.3");
    r.until("the answer", |e, _| e.versions_note().is_some())
        .await;
    s.click("studio.versions.ok");
    r.read(|e| assert_eq!(e.versions_note(), None));
}

#[gpui_kit::test]
async fn no_versions_says_how_to_get_one_and_a_narrow_pane_wraps(cx: &mut TestAppContext) {
    let mut r = Rig::with(
        Setup {
            versions: false,
            ..Setup::default()
        },
        cx,
    );
    let (_app, mut s) = pane(&mut r, RightPane::Versions, 560., cx).await;
    s.says(&["No saved version yet. Fit a draft, or build one from the Jobs tab."]);

    let mut heights = Vec::new();
    for width in [380., 800.] {
        let mut r = Rig::new(cx);
        arm_versions(&r);
        let (_app, mut s) = pane(&mut r, RightPane::Versions, width, cx).await;
        let card = s.find("studio.version.4").unwrap().bounds();
        for id in [
            "studio.compareParent.4",
            "studio.compareWith.4",
            "studio.makeCurrent.4",
        ] {
            assert!(
                s.find(id).unwrap().bounds().right() <= card.right(),
                "{id} at {width}"
            );
        }
        heights.push(card.size.height);
    }
    assert!(
        heights[0] > heights[1],
        "the buttons wrap at 380: {heights:?}"
    );
}

// MARK: Redraft

async fn sheet(r: &mut Rig, cx: &mut TestAppContext) -> (TestApp, Shown) {
    let app = TestApp::new(cx).await;
    arm_redraft(r);
    r.open().await;
    let mut s = r.studio(&app, (1320., 840.)).await;
    s.click("studio.redraft");
    (app, s)
}

#[gpui_kit::test]
async fn the_form_takes_a_scope_locks_and_an_instruction_and_holds_back_a_bad_one(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    let (_app, mut s) = sheet(&mut r, cx).await;
    s.says(&[
        "Redraft v3",
        "What to re-pick",
        "Keep as it is",
        "0 / 500",
        "Alpha Labs",
    ]);
    assert_eq!(s.label("redraft.scope"), "What to re-pick: The whole page");
    s.click("redraft.lock.Summary");
    r.read(|e| assert!(e.redraft_form().locked.contains("Summary")));
    r.update(|e, cx| e.set_redraft_form(|f| f.scope = Scope::Section("Projects".into()), cx));
    assert_eq!(
        s.label("redraft.scope"),
        "What to re-pick: Only the section “Projects”"
    );
    assert!(
        !s.enabled("redraft.lock.Projects"),
        "what is re-picked cannot be kept"
    );
    s.act(|window, cx| {
        window.click("redraft.instruction", cx);
        window.input("prefer tracing", cx);
    });
    r.read(|e| assert_eq!(e.redraft_form().instruction, "prefer tracing"));
    s.says(&["14 / 500"]);
    assert!(s.enabled("redraft.estimate"));
    let long = "x".repeat(512);
    s.act(|window, cx| window.input(&long, cx));
    s.says(&["526 / 500", "The instruction is 526 characters, over 500."]);
    assert!(!s.enabled("redraft.estimate"));
    s.click("redraft.cancel");
    assert!(!r.read(ResumeStudioEditor::is_redraft_open));
    s.does_not_say(&["Redraft v3"]);
    assert!(r.calls_with(" build ").is_empty());
}

#[gpui_kit::test]
async fn a_refusal_comes_back_to_the_form(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    let (_app, mut s) = sheet(&mut r, cx).await;
    r.fails(
        "dry",
        "bad_instruction",
        "the instruction looks like it holds a phone number; leave contact details out",
    );
    s.click("redraft.estimate");
    let is_failed = |m: &ResumeStudioModel| matches!(m.phase(), Phase::Failed { .. });
    r.until("the refusal", |e, cx| is_failed(e.resume().read(cx)))
        .await;
    assert!(s.find("redraft.refusal").is_some());
    s.says(&["phone number"]);
    s.click("redraft.refusal.dismiss");
    assert!(s.find("redraft.refusal").is_none() && s.find("redraft.estimate").is_some());
}

#[gpui_kit::test]
async fn the_confirmation_says_the_cost_and_cancel_spends_nothing(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    let (_app, mut s) = sheet(&mut r, cx).await;
    s.click("redraft.estimate");
    r.until("the cost", |e, cx| {
        e.resume().read(cx).confirming_in_studio(e.key()).is_some()
    })
    .await;
    s.says(&[
        "Redraft this resume",
        "Platform Engineer · Alpha Labs",
        "$0.42",
        "This spends from the same daily cap as drafts, re-triage and the daily run.",
    ]);
    assert!(
        s.label("resume.confirm").starts_with("Redraft with "),
        "{}",
        s.label("resume.confirm")
    );
    s.click("resume.sheetCancel");
    assert!(
        r.calls_with(" build ")
            .iter()
            .all(|c| c.contains("--dry-run"))
    );
    // Without the model there is only the base selection, and its button is not there for a redraft.
    let no_model = json!({"key": "fx:alpha:1", "dry_run": true, "opus_usable": false, "current": 3,
        "opus_refusal": "no key", "budget": {"daily_cap_usd": 20, "spent_usd": 1, "remaining_usd": 19}});
    r.f.write("dry.json", &no_model);
    r.resume
        .update(&mut r.cx, |m, cx| m.start(&job(), None, Host::Studio, cx));
    r.until("the refusal to spend", |e, cx| {
        e.resume().read(cx).confirming_in_studio(e.key()).is_some()
    })
    .await;
    assert!(
        s.find("resume.blocked").is_some() || !s.enabled("resume.confirm"),
        "{}",
        s.words()
    );
}
