//! The Studio window drawn over the editor's fake `vani`, and its main controls pressed. Nothing here spends.
//!
//! Of ResumeStudioViewsTests, the tests of the preview web view, its block rule and AppKit accessibility metadata have
//! no meaning here: there is no web view (what the page's own drawing does with hostile markup is in `resume_page`'s
//! tests, and the labels are in `resume_studio_web`'s). The close guard's AppKit delegate is GPUI's own hook here.

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;

use super::*;
use crate::jobs_fixture::{A, eventually};
use crate::resume_studio_editor::fixture::{Rig, Setup, Shown, place};
use crate::resume_studio_editor::redraft_tests::arm_redraft;
use crate::test_app::TestApp;

const WIDE: (f32, f32) = (1320., 840.);

async fn studio(setup: Setup, size: (f32, f32), cx: &mut TestAppContext) -> (TestApp, Rig, Shown) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::with(setup, cx);
    r.open().await;
    let shown = r.studio(&app, size).await;
    (app, r, shown)
}

async fn opened(cx: &mut TestAppContext) -> (TestApp, Rig, Shown) {
    studio(Setup::default(), WIDE, cx).await
}

fn has(r: &Rig, bullet: &str) -> bool {
    r.read(|e| {
        let rows = |p: &Place| {
            e.draft()
                .and_then(|d| d.rows(p))
                .unwrap_or_default()
                .to_vec()
        };
        let mut all = rows(&place("job1"));
        all.extend(rows(&place("projA")));
        all.extend(rows(&Place::Summary("Summary".into())));
        all.iter().any(|b| b.id == bullet && b.included)
    })
}

// MARK: What the main states say

#[gpui_kit::test]
async fn a_fitted_version_is_shown_with_its_checks_and_its_outline(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    s.says(&[
        "Summary",
        "Experience",
        "Projects",
        "ML Engineer",
        "Acme · 2022 – 2024",
        "Compiler",
        "Trained models.",
        "2 lines",
        "v3 as fitted",
    ]);
    assert!(
        s.label("studio.versions")
            .starts_with("Resume version: v3 · "),
        "{}",
        s.label("studio.versions")
    );
    assert!(s.enabled("studio.preview") && s.enabled("studio.use") && s.enabled("studio.redraft"));
    assert!(
        !s.enabled("studio.fit"),
        "nothing changed since the version was fitted"
    );
    assert!(s.find("studio.stop").is_none() && s.find("studio.status").is_none());
    // The override this version has is open, and its field holds it.
    assert!(s.find("studio.override.projA.title").is_some());
    assert!(s.find("studio.override.job1.title").is_none());
    s.click("studio.overrides.job1");
    assert!(s.find("studio.override.job1.title").is_some());
    s.click("studio.overrides.job1");
    assert!(s.find("studio.override.job1.title").is_none());
    r.edit();
    s.says(&[
        "Unsaved edits",
        "Your edits are not drawn here. Preview shows them; Fit saves them.",
    ]);
    assert!(s.enabled("studio.fit"));
}

#[gpui_kit::test]
async fn a_job_with_no_version_starts_from_the_base_selection(cx: &mut TestAppContext) {
    let (_app, _r, mut s) = studio(
        Setup {
            versions: false,
            ..Setup::default()
        },
        WIDE,
        cx,
    )
    .await;
    s.says(&[
        "No version yet",
        "Nothing to show yet.",
        "Trained models.",
        "not on the page",
    ]);
    assert!(s.find("studio.versions").is_none());
    assert!(
        !s.enabled("studio.saveAs")
            && !s.enabled("studio.reveal")
            && !s.enabled("studio.openPreview")
    );
    assert!(!s.enabled("studio.use") && !s.enabled("studio.redraft"));
}

#[gpui_kit::test]
async fn without_the_knowledge_base_editing_is_paused_and_says_so(cx: &mut TestAppContext) {
    let setup = Setup {
        pool: false,
        check_error: Some("rkb could not be run"),
        ..Setup::default()
    };
    let (_app, _r, mut s) = studio(setup, WIDE, cx).await;
    s.says(&["rkb could not be run", "editing is paused", "v3 as fitted"]);
    assert!(!s.enabled("studio.preview") && !s.enabled("studio.reset"));
    assert!(
        s.enabled("studio.saveAs"),
        "the version's own PDF is still there"
    );
}

#[gpui_kit::test]
async fn a_show_that_failed_is_said_and_can_be_tried_again(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::new(cx);
    r.fails("show", "ledger", "the ledger is locked");
    r.open().await;
    let mut s = r.studio(&app, WIDE).await;
    s.says(&["the ledger is locked"]);
    r.f.remove("show.fail");
    let good = Rig::new(cx);
    std::fs::copy(good.f.path("show.json"), r.f.path("show.json")).unwrap();
    s.click("studio.error.retry");
    r.until("the version", |e, _| e.shown_version() == Some(3))
        .await;
    s.does_not_say(&["the ledger is locked"]);
    s.says(&["Trained models."]);
}

// MARK: Editing

#[gpui_kit::test]
async fn bullets_are_switched_moved_and_dragged_from_their_rows(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    s.click("studio.bullet.include.p1");
    assert!(!has(&r, "p1"));
    s.click("studio.bullet.include.p1");
    assert!(has(&r, "p1") && !r.read(ResumeStudioEditor::is_dirty));

    r.update(|e, cx| e.add_bullet("j4", &place("job1"), cx));
    let order = |r: &Rig| -> Vec<String> {
        r.read(|e| {
            e.draft()
                .unwrap()
                .rows(&place("job1"))
                .unwrap()
                .iter()
                .map(|b| b.id.clone())
                .collect()
        })
    };
    assert_eq!(order(&r), ["j1", "j2", "j3", "j4"]);
    assert!(
        !s.enabled("studio.group.job1.0.move.up") && !s.enabled("studio.group.job1.1.move.down")
    );
    s.click("studio.group.job1.1.move.up");
    assert_eq!(
        order(&r),
        ["j4", "j1", "j2", "j3"],
        "the bullets that continue one move with it"
    );
    s.act(|window, cx| window.drag_to("studio.group.job1.0", "studio.group.job1.1", cx));
    assert_eq!(order(&r), ["j1", "j2", "j3", "j4"]);
    // A drop on another entry is no move.
    s.act(|window, cx| window.drag_to("studio.group.job1.1", "studio.group.projA.0", cx));
    assert_eq!(order(&r), ["j1", "j2", "j3", "j4"]);
}

#[gpui_kit::test]
async fn entries_and_sections_move_and_leave(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.update(|e, cx| e.add_entry("projB", "Projects", cx));
    let entries = |r: &Rig| -> Vec<String> {
        r.read(|e| {
            e.draft()
                .unwrap()
                .sections
                .iter()
                .flat_map(|s| &s.entries)
                .map(|e| e.id.clone())
                .collect()
        })
    };
    assert_eq!(entries(&r), ["job1", "projA", "projB", "edu"]);
    s.click("studio.entry.move.projB.up");
    assert_eq!(entries(&r), ["job1", "projB", "projA", "edu"]);
    s.click("studio.entry.remove.projB");
    assert_eq!(entries(&r), ["job1", "projA", "edu"]);
    let titles = |r: &Rig| -> Vec<String> {
        r.read(|e| {
            e.draft()
                .unwrap()
                .sections
                .iter()
                .map(|s| s.title.clone())
                .collect()
        })
    };
    let before = titles(&r);
    assert!(
        s.find("studio.section.move.Summary.up").is_none(),
        "only project sections move"
    );
    let moved = [
        "studio.section.move.Projects.down",
        "studio.section.move.Projects.up",
    ]
    .into_iter()
    .find(|id| s.enabled(*id));
    s.click(moved.expect("the project section can move"));
    assert_ne!(titles(&r), before);
}

#[gpui_kit::test]
async fn an_override_is_typed_checked_on_its_field_and_follows_the_draft(cx: &mut TestAppContext) {
    let (_app, r, mut s) = opened(cx).await;
    s.act(|window, cx| {
        window.click("studio.override.projA.lead", cx);
        window.input("Doubled it 2x", cx);
    });
    let lead = |r: &Rig| {
        r.read(|e| {
            e.draft()
                .unwrap()
                .entry("projA")
                .unwrap()
                .overrides
                .lead
                .clone()
        })
    };
    assert_eq!(lead(&r), "Doubled it 2x");
    let target = IssueTarget::Override {
        entry: "projA".into(),
        field: ResumeOverrideField::Lead,
    };
    let issue = r
        .read(|e| e.issues_for(&target).first().map(|i| i.message.clone()))
        .expect("a figure is refused");
    s.says(&[&issue]);
    assert!(!s.enabled("studio.fit"));
    // Back to the base: the field empties with the draft.
    s.click("studio.reset");
    s.click("studio.discard.confirm");
    assert_eq!(lead(&r), "");
    s.does_not_say(&["Doubled it 2x"]);
}

#[gpui_kit::test]
async fn swap_offers_what_is_not_on_the_page_with_its_keywords(cx: &mut TestAppContext) {
    let (_app, r, mut s) = opened(cx).await;
    s.click("studio.swap.projA");
    s.says(&["Not on the page", "Wrote docs."]);
    s.click("studio.swap.replace.p2");
    s.says(&["In the place of:"]);
    s.click("studio.swap.replace.p2.p1");
    assert!(has(&r, "p2") && !has(&r, "p1"));
    s.does_not_say(&["Not on the page"]);

    s.click("studio.swap.job1");
    s.says(&["Used CUDA kernels.", "CUDA"]);
    s.click("studio.swap.add.j4");
    assert!(has(&r, "j4"));
    s.click("studio.swap.job1");
    s.says(&["Your knowledge base offers nothing else for this place."]);
}

// MARK: Preview and Fit

#[gpui_kit::test]
async fn a_preview_is_drawn_with_its_checks_and_goes_back_to_the_saved_page(
    cx: &mut TestAppContext,
) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    let page = r.preview_file("<!doctype html><html><body><p>Made up words.</p></body></html>");
    r.rendered(&page);
    s.click("studio.preview");
    r.until("the page", |e, _| e.html().is_some()).await;
    assert!(
        !page.exists(),
        "the page holds the header, so it is read and deleted in one step"
    );
    s.says(&[
        "Layout not fitted — Fit to check pages",
        "layout not measured",
        "Made up words.",
    ]);
    s.click("studio.showSaved");
    s.does_not_say(&["Layout not fitted — Fit to check pages", "Made up words."]);
    assert!(r.read(ResumeStudioEditor::is_dirty), "the draft is kept");
}

#[gpui_kit::test]
async fn a_fit_shows_its_progress_and_stops(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    r.f.put("slow", "");
    s.click("studio.fit");
    r.until_file("pid").await;
    s.says(&[
        "Fitting the page in Chrome…",
        "This can take up to 4 minutes. Your draft is kept if you stop.",
    ]);
    assert!(!s.enabled("studio.versions") && !s.enabled("studio.bullet.include.j1"));
    s.click("studio.stop");
    r.until("the stop", |e, _| e.step().is_none()).await;
    assert!(r.read(ResumeStudioEditor::is_dirty));
    assert!(s.find("studio.stop").is_none());
}

#[gpui_kit::test]
async fn a_refused_fit_is_said_and_marked_on_its_row(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    r.fails(
        "fit",
        "ineligible",
        "jobs resume: bullet \"j2\" is not available for this page",
    );
    s.click("studio.fit");
    r.until("the refusal", |e, _| e.failure().is_some()).await;
    assert!(s.find("studio.error").is_some());
    let issue = r.read(|e| {
        e.issues_for(&IssueTarget::Bullet("j2".into()))
            .first()
            .map(|i| i.message.clone())
    });
    s.says(&[&issue.expect("the bullet is named")]);
    s.click("studio.error.dismiss");
    assert!(s.find("studio.error").is_none());
}

// MARK: Discarding

#[gpui_kit::test]
async fn closing_with_edits_asks_and_keep_editing_keeps_them(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    cx.update(|cx| StudioWindows::keep_all(std::time::Duration::from_secs(5), cx))
        .await;
    assert!(
        r.drafts().path(A).exists() && cx.update(|cx| StudioWindows::quit_prompt(cx)).is_none()
    );
    let close = |s: &mut Shown| {
        s.act(|window, cx| {
            if StudioWindows::may_close(window, cx) {
                window.remove_window();
            }
        })
    };
    close(&mut s);
    s.says(&[
        "Close this window with edits that were not fitted?",
        "Your edits to this page have not been fitted, so they are not saved as a version. Kept, they are here when you \
         open this job's Resume Studio again. Discarding them cannot be undone.",
    ]);
    s.click("studio.discard.keep");
    s.does_not_say(&["edits that were not fitted?"]);
    assert!(s.is_open() && r.read(ResumeStudioEditor::is_dirty));
    close(&mut s);
    s.act(|window, cx| window.press("escape", cx));
    s.does_not_say(&["edits that were not fitted?"]);
    assert!(s.is_open());
    close(&mut s);
    // Enter is Keep editing's: nothing is thrown away by it.
    s.act(|window, cx| window.press("enter", cx));
    assert!(s.is_open() && r.read(ResumeStudioEditor::is_dirty));
    close(&mut s);
    cx.update_window(s.window, |_, window, cx| {
        window.click("studio.discard.confirm", cx)
    })
    .unwrap();
    cx.run_until_parked();
    r.until("the discard", |e, _| e.close_approved()).await;
    assert!(!s.is_open() && !r.drafts().path(A).exists());
}

#[gpui_kit::test]
async fn closing_can_keep_the_edits_for_the_next_window(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    assert!(!r.update(|e, cx| e.request_close(cx)));
    cx.run_until_parked();
    cx.update_window(s.window, |_, window, cx| {
        window.click("studio.discard.close", cx)
    })
    .unwrap();
    r.until("the close", |e, _| e.close_approved()).await;
    cx.run_until_parked();
    assert!(!s.is_open());
    r.reopen();
    r.open().await;
    assert!(r.read(ResumeStudioEditor::is_dirty) && !has(&r, "j3"));
    // A switch would replace them, so it has no way to keep them.
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    drop(r.update(|e, cx| e.request_switch(2, cx)));
    s.says(&["Show v2 and discard your edits?"]);
    assert!(s.find("studio.discard.close").is_none());
}

#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
async fn ctrl_w_closes_a_clean_window_and_asks_in_an_edited_one(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    s.act(|window, cx| window.press("ctrl-w", cx));
    s.says(&["Close this window with edits that were not fitted?"]);
    s.click("studio.discard.keep");
    r.update(|e, cx| e.set_included("j3", true, &place("job1"), cx));
    cx.background_executor
        .advance_clock(std::time::Duration::from_secs(1));
    cx.update_window(s.window, |_, window, cx| window.press("ctrl-w", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(!s.is_open());
}

#[gpui_kit::test]
async fn the_version_picker_switches_and_asks_first_with_edits(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    r.edit();
    drop(r.update(|e, cx| e.request_switch(2, cx)));
    s.says(&["Show v2 and discard your edits?"]);
    s.click("studio.discard.confirm");
    r.until("v2", |e, _| e.shown_version() == Some(2)).await;
    s.says(&[
        "v2 was never fitted to pages, so it has no PDF.",
        "Writes Kubernetes operators.",
    ]);
    s.act(|window, cx| {
        window.click("studio.versions", cx);
        window.press("down", cx);
        window.press("enter", cx);
    });
    r.until("the first version of the list", |e, _| {
        e.shown_version() == Some(3)
    })
    .await;
}

// MARK: Coverage hits, files, the redraft and the size

#[gpui_kit::test]
async fn a_coverage_hit_brings_its_row_into_view(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = studio(Setup::default(), (820., 520.), cx).await;
    let outline = s.find("studio.outline.scroll").map(|e| e.bounds());
    let row = |s: &mut Shown| s.find("studio.bullet.p1").unwrap().bounds();
    r.update(|e, cx| e.select_bullet("p1", cx));
    s.words();
    let (row, window) = (row(&mut s), s.act(|window, _| window.viewport_size()));
    assert!(
        row.bottom() < window.height && row.top() > px(0.),
        "{row:?} of {window:?} {outline:?}"
    );
    r.update(|e, cx| e.select_bullet("gone", cx));
    s.says(&["That bullet is not on the page you are editing (it is on v3 as saved)."]);
}

#[gpui_kit::test]
async fn the_pdf_is_saved_where_the_owner_says_and_a_failure_is_shown(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let mut r = Rig::new(cx);
    r.open().await;
    let bar = Rc::new(std::cell::RefCell::new(None));
    let (e, kept) = (r.e.clone(), Rc::clone(&bar));
    let mut s = Shown::new(&app, (380., 200.), cx, move |_, cx| {
        let made = cx.new(|cx| ResumeStudioFileBar::new(e, cx));
        *kept.borrow_mut() = Some(made.clone());
        made
    })
    .await;
    let bar = bar.borrow_mut().take().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let (good, asked) = (
        folder.path().join("mine.pdf"),
        Rc::new(std::cell::RefCell::new(String::new())),
    );
    let answer = Rc::new(std::cell::RefCell::new(Some(good.clone())));
    bar.update(cx, |bar, _| {
        let (asked, answer) = (Rc::clone(&asked), Rc::clone(&answer));
        bar.save_panel = Rc::new(move |name, _| {
            *asked.borrow_mut() = name.to_owned();
            Completion::ready(answer.borrow().clone())
        });
    });
    s.click("studio.saveAs");
    eventually(cx, "the file", |cx| good.exists() && !bar.read(cx).working).await;
    assert_eq!(
        std::fs::read(&good).unwrap(),
        std::fs::read(r.f.path("v3.pdf")).unwrap()
    );
    assert!(asked.borrow().ends_with(".pdf"), "{}", asked.borrow());
    // Cancelled: nothing is said. A folder that is not there: it is.
    *answer.borrow_mut() = None;
    bar.update(cx, |bar, cx| bar.save_as(cx)).await;
    assert_eq!(
        bar.read_with(cx, |bar, _| (bar.message.clone(), bar.working)),
        (None, false)
    );
    *answer.borrow_mut() = Some(folder.path().join("no/such/mine.pdf"));
    bar.update(cx, |bar, cx| bar.save_as(cx)).await;
    s.says(&["The PDF could not be saved: "]);
    // The version's PDF changed on disk: it is not saved.
    std::fs::write(r.f.path("v3.pdf"), "%PDF-1.4 other").unwrap();
    *answer.borrow_mut() = Some(folder.path().join("other.pdf"));
    bar.update(cx, |bar, cx| bar.save_as(cx)).await;
    assert!(!folder.path().join("other.pdf").exists());
    assert!(bar.read_with(cx, |bar, _| bar.message.is_some()));
}

#[gpui_kit::test]
async fn redraft_opens_its_sheet_builds_and_shows_the_new_version(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = opened(cx).await;
    arm_redraft(&r);
    s.click("studio.redraft");
    s.says(&["Redraft v3"]);
    // Enter is the highlighted button's, from the form and from the cost.
    s.act(|window, cx| window.press("enter", cx));
    r.until("the cost", |e, cx| {
        e.resume().read(cx).confirming_in_studio(e.key()).is_some()
    })
    .await;
    s.says(&["Redraft this resume", "$0.42"]);
    // One that is still held down is the press that asked: it does not spend.
    s.act(|window, cx| window.press("enter", cx));
    assert_eq!(r.calls_with(" build ").len(), 1);
    cx.background_executor
        .advance_clock(std::time::Duration::from_secs(1));
    s.act(|window, cx| window.press("enter", cx));
    r.until("v4", |e, _| {
        e.shown_version() == Some(4) && e.notice().is_some()
    })
    .await;
    s.does_not_say(&["Redraft this resume"]);
    assert!(s.find("studio.notice").is_some());
    assert_eq!(
        r.calls_with(" build ").len(),
        2,
        "the estimate and one build"
    );
}

#[gpui_kit::test]
async fn everything_stays_inside_the_smallest_window(cx: &mut TestAppContext) {
    let (_app, mut r, mut s) = studio(Setup::default(), (820., 520.), cx).await;
    r.edit();
    for id in [
        "studio.preview",
        "studio.fit",
        "studio.use",
        "studio.redraft",
        "studio.reset",
        "studio.refresh",
        "studio.saveAs",
        "studio.openPreview",
        "studio.overrides.projA",
        "studio.entry.remove.projA",
        "studio.group.projA.0.move.down",
    ] {
        let at = s
            .find(id)
            .unwrap_or_else(|| panic!("{id} is missing"))
            .bounds();
        assert!(
            at.left() >= px(0.) && at.right() <= px(820.),
            "{id}: {at:?}"
        );
    }
    let of = |s: &mut Shown, id: &'static str| s.find(id).unwrap().bounds();
    let (outline, controls) = (
        of(&mut s, "studio.outline"),
        of(&mut s, "studio.entry.remove.projA"),
    );
    assert!(
        controls.right() <= outline.right(),
        "{controls:?} in {outline:?}"
    );
    let (reveal, bar) = (of(&mut s, "studio.reveal"), of(&mut s, "studio.saveAs"));
    assert!(reveal.bottom() <= px(520.) && bar.bottom() <= px(520.));
}
