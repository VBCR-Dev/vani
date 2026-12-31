//! The Studio window's model against a fake `vani jobs resume` that records its argument lists and its stdin
//! and replies from files. No window, no real vani, no Keychain, no owner state.

use std::cell::RefCell;
use std::path::Path;

use ResumeStudioEditorPending as Pending;
use ResumeStudioEditorStep as Step;
use gpui_kit::{AppContext as _, TestAppContext};
use serde_json::{Value, json};
use vani_kit::resume_studio::ResumeSaved;
use vani_kit::resume_studio_words::{KNOWN_CODES, ResumeCheckLevel};

use super::fixture::*;
use super::*;
use crate::jobs_fixture::{A, eventually};

fn summary() -> ResumeDraftPlace {
    ResumeDraftPlace::Summary("Summary".into())
}

fn ids(rows: &[resume_edit::ResumeDraftBulletRow]) -> Vec<&str> {
    rows.iter().map(|b| b.id.as_str()).collect()
}

fn set_override(r: &mut Rig, field: ResumeOverrideField, value: &str) {
    r.update(|e, cx| e.set_override(field, value, "projA", cx));
}

// MARK: Loading

#[gpui_kit::test]
async fn open_shows_with_the_check_and_seeds_the_draft_from_the_shown_version(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.read(|e| assert_eq!(*e.loading(), ResumeStudioEditorLoading::Loading));
    r.open().await;
    assert_eq!(
        r.calls(),
        ["jobs resume show --json fx:alpha:1"],
        "the fresh check, and the current version"
    );
    r.ask(|e, cx| {
        assert_eq!(*e.loading(), ResumeStudioEditorLoading::Loaded);
        assert_eq!(e.shown_version(), Some(3));
        assert_eq!(e.title(cx), "Resume — Alpha Labs, Platform Engineer");
        assert_eq!(e.draft(), e.seed());
        assert!(!e.is_dirty());
        assert_eq!(ids(&e.draft().unwrap().sections[0].bullets), ["s1", "s2"]);
        assert!(e.pool().is_some());
        assert!(e.can_edit());
        let pdf3 = ResumeStudioEditorPDFPreview {
            version: 3,
            data: Arc::new(pdf(b'A')),
        };
        assert_eq!(e.pdf(), Some(&pdf3), "a version with a PDF shows it");
        assert_eq!(e.html(), None);
        assert_eq!(
            e.versions().iter().map(|v| v.version).collect::<Vec<_>>(),
            [3, 2]
        );
        assert_eq!(e.keyword_terms(), ["Kubernetes", "CUDA"]);
        assert_eq!(e.source_word().as_deref(), Some("tailored"));
        assert_eq!(e.pages_word().as_deref(), Some("2 pages"));
        assert_eq!(e.fit_word().unwrap().short, "Fits");
        assert_eq!(
            e.eligibility_word().unwrap().short,
            "Vouched for",
            "a fresh check, not 'when built'"
        );
        assert_eq!(
            e.cost_word().as_deref(),
            Some("at least $0.031"),
            "a turn's cost was unknown: a lower bound"
        );
        assert_eq!(e.suggested_file_name(cx), "Resume_Alpha_Labs.pdf");
        assert_eq!(e.warnings(), Vec::<String>::new());
    });
}

#[gpui_kit::test]
async fn a_job_with_no_version_starts_from_the_base_and_fits_without_from(cx: &mut TestAppContext) {
    let mut r = Rig::with(
        Setup {
            versions: false,
            ..Default::default()
        },
        cx,
    );
    r.open().await;
    r.ask(|e, cx| {
        assert_eq!(e.shown_version(), None);
        assert_eq!(e.version(), None);
        let draft = e.draft().unwrap();
        assert_eq!(draft.section("Experience").unwrap().entries[0].id, "job1");
        assert_eq!(draft.keywords, ["CUDA"], "the base's own keywords");
        assert_eq!(e.pdf(), None);
        assert_eq!(e.eligibility_word(), None, "no version, no verdict");
        assert!(!e.is_dirty());
        assert_eq!(
            e.fit_blocked_reason(cx),
            None,
            "a job with nothing saved can fit its first version"
        );
    });
    r.f.write("fit.json", &r.saved4(&json!({})));
    r.show_after_fit();
    r.update(|e, cx| e.fit(cx)).await;
    assert_eq!(
        r.calls_with("render"),
        ["jobs resume render --json --fit fx:alpha:1"],
        "no --from without a version"
    );
}

#[gpui_kit::test]
async fn without_the_pool_nothing_is_editable_and_nothing_is_guessed(cx: &mut TestAppContext) {
    let setup = Setup {
        pool: false,
        check_error: Some("rkb could not be run"),
        ..Default::default()
    };
    let mut r = Rig::with(setup, cx);
    r.open().await;
    r.read(|e| {
        assert_eq!(*e.loading(), ResumeStudioEditorLoading::Loaded);
        assert!(e.pool().is_none());
        assert!(
            e.edit_blocked_reason()
                .unwrap()
                .contains("could not be checked")
        );
        assert!(e.draft().is_some(), "the version can still be read");
        assert!(
            e.warnings()
                .iter()
                .any(|w| w.contains("rkb could not be run")),
            "{:?}",
            e.warnings()
        );
    });
    r.update(|e, cx| e.set_included("s1", false, &summary(), cx));
    r.read(|e| {
        assert_eq!(e.draft(), e.seed(), "an edit with no pool changes nothing");
        assert!(e.edit_note().is_some());
    });
    r.update(|e, cx| e.request_reset(cx));
    r.ask(|e, cx| {
        assert!(e.edit_note().is_some(), "no base without a pool");
        assert!(e.preview_blocked_reason(cx).is_some());
    });
    r.update(|e, cx| e.preview(cx)).await;
    assert!(r.calls_with("render").is_empty());
    // A check that could not run is never a pass, whatever the version carries: not "vouched for", no Use.
    r.ask(|e, cx| {
        let word = e.eligibility_word().unwrap();
        assert_eq!(
            (word.short.as_str(), word.level),
            ("Not checked", ResumeCheckLevel::NotRun)
        );
        assert!(e.use_blocked_reason(cx).is_some());
        assert_ne!(e.use_action(), ResumeUseAction::Available { version: 3 });
        assert!(e.can_revalidate(cx), "the offer is to check it again");
    });
}

#[gpui_kit::test]
async fn a_failed_show_is_worded_and_an_unreadable_choice_is_said(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.fails("show", "ledger", "the ledger is locked");
    r.open().await;
    r.read(|e| {
        let ResumeStudioEditorLoading::Failed(f) = e.loading() else {
            panic!("{:?}", e.loading())
        };
        assert_eq!(f.code, "ledger");
        assert!(words::failure(f, None).is_some());
        assert_eq!(e.draft(), None);
        assert!(e.edit_blocked_reason().is_some());
    });

    r.f.remove("show.fail");
    let odd = version(
        3,
        &json!({"selection": {"sections": "nonsense"}, "current": true}),
    );
    r.f.write("show.json", &shown(3, &[odd], &json!({})));
    r.open().await;
    r.read(|e| {
        assert_eq!(*e.loading(), ResumeStudioEditorLoading::Loaded);
        assert_eq!(e.draft(), None);
        assert!(
            e.warnings().iter().any(|w| w.contains("could not be read")),
            "{:?}",
            e.warnings()
        );
    });
}

#[gpui_kit::test]
async fn a_version_whose_pdf_does_not_match_its_hash_shows_no_pdf_and_says_why(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    std::fs::write(r.f.path("v3.pdf"), pdf(b'C')).unwrap();
    r.open().await;
    r.read(|e| {
        assert_eq!(e.pdf(), None);
        assert!(
            e.preview_error().unwrap().contains("checksum"),
            "{:?}",
            e.preview_error()
        );
        assert_eq!(*e.loading(), ResumeStudioEditorLoading::Loaded);
    });
}

#[gpui_kit::test]
async fn a_window_without_a_way_to_run_vani_says_so(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    let resume =
        r.cx.new(|_| ResumeStudioModel::new(None, Rc::new(|_| None)));
    r.e = r.cx.new(|_| ResumeStudioEditor::new(A, resume, None));
    r.open().await;
    r.ask(|e, cx| {
        assert!(matches!(e.loading(), ResumeStudioEditorLoading::Failed(f) if f.code == "config"));
        assert_eq!(
            e.title(cx),
            "Resume Studio",
            "a job nobody knows has no name to give"
        );
    });
    assert!(r.calls().is_empty());
}

// MARK: Local rules

#[gpui_kit::test]
async fn edits_mark_the_offending_row_and_block_preview_and_fit_until_they_are_fixed(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    set_override(&mut r, ResumeOverrideField::Lead, "Doubled it 2x");
    let target = ResumeDraftIssueTarget::Override {
        entry: "projA".into(),
        field: ResumeOverrideField::Lead,
    };
    r.ask(|e, cx| {
        assert_eq!(
            e.blocking_issues()
                .iter()
                .map(|i| &i.target)
                .collect::<Vec<_>>(),
            [&target]
        );
        assert_eq!(e.issues_for(&target).len(), 1);
        assert!(e.preview_blocked_reason(cx).is_some());
        assert!(e.fit_blocked_reason(cx).is_some());
    });
    r.update(|e, cx| e.preview(cx)).await;
    r.update(|e, cx| e.fit(cx)).await;
    assert!(
        r.calls_with("render").is_empty(),
        "nothing is sent while a row is marked"
    );
    set_override(&mut r, ResumeOverrideField::Lead, "Doubled it");
    r.ask(|e, cx| {
        assert_eq!(e.step(), None);
        assert!(e.blocking_issues().is_empty());
        assert_eq!(e.preview_blocked_reason(cx), None);
    });
}

#[gpui_kit::test]
async fn continuations_move_and_switch_with_their_lead_and_a_refusal_is_said(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    let job1 = place("job1");
    r.update(|e, cx| {
        e.add_bullet("j4", &job1, cx);
        e.move_group(&job1, 1, 0, cx);
        assert_eq!(
            ids(e.draft().unwrap().rows(&job1).unwrap()),
            ["j4", "j1", "j2", "j3"]
        );
        e.set_included("j1", false, &job1, cx);
        let on: Vec<bool> = e
            .draft()
            .unwrap()
            .rows(&job1)
            .unwrap()
            .iter()
            .map(|b| b.included)
            .collect();
        assert_eq!(on, [true, false, false, false]);
        e.set_included("j2", true, &job1, cx);
        assert!(e.edit_note().is_some(), "j2 continues j1, which is off");
        assert!(e.is_dirty());
        assert_eq!(e.blocking_issues(), []);
    });
}

#[gpui_kit::test]
async fn swap_candidates_are_the_pool_bullets_not_on_the_page_with_keyword_holders_first(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    let found = |e: &ResumeStudioEditor, place: &ResumeDraftPlace| -> Vec<(String, Vec<String>)> {
        e.candidates(place)
            .into_iter()
            .map(|(b, hits)| (b.id, hits))
            .collect()
    };
    let addable = |e: &ResumeStudioEditor, section: &str| -> Vec<String> {
        e.addable_entries(section)
            .into_iter()
            .map(|e| e.id)
            .collect()
    };
    r.read(|e| {
        assert_eq!(
            found(e, &place("job1")),
            [("j4".into(), vec!["CUDA".into()])],
            "j1 to j3 are on the page"
        );
        assert_eq!(
            found(e, &summary()),
            [("s3".into(), vec!["Kubernetes".into()])]
        );
        assert_eq!(
            addable(e, "Open Source"),
            ["projB"],
            "projA is on the page already: an entry is on it once"
        );
        assert_eq!(addable(e, "Projects"), ["projB"]);
        assert_eq!(
            addable(e, "Experience"),
            Vec::<String>::new(),
            "a project does not go in the work history"
        );
    });
}

#[gpui_kit::test]
async fn line_counts_show_only_while_the_draft_is_the_fitted_version(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.update(|e, cx| {
        assert_eq!(e.lines("j1"), Some(2));
        assert_eq!(
            e.lines("j2"),
            None,
            "no count for a bullet the fit report did not give"
        );
        e.move_entry("projA", 1, cx);
        assert!(!e.is_dirty(), "a single entry cannot move");
    });
    r.edit();
    r.read(|e| {
        assert!(e.is_dirty());
        assert_eq!(
            e.lines("j1"),
            None,
            "an edited page's counts would be a guess"
        );
    });
}

// MARK: Preview

#[gpui_kit::test]
async fn preview_sends_the_exact_edit_and_the_html_is_read_and_deleted_at_once(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    set_override(&mut r, ResumeOverrideField::Stack, "Swift, Go");
    r.edit();
    let file = r.preview_file("<html><body>made-up page</body></html>");
    r.rendered(&file);

    r.update(|e, cx| e.preview(cx)).await;

    assert_eq!(r.failure(), None);
    assert!(
        !file.exists(),
        "the page holds the header: gone as soon as it was read"
    );
    r.read(|e| {
        assert_eq!(e.step(), None);
        let html = e.html().unwrap();
        assert_eq!(&*html.page, "<html><body>made-up page</body></html>");
        assert_eq!(
            html.checks.fit, "not_run",
            "an unfitted render never reads as fitted"
        );
    });
    assert_eq!(r.last_call(), "jobs resume render --json fx:alpha:1");
    assert!(!r.is_busy(), "the slot is given back");
    let sent = r.stdin("preview");
    let mut keys: Vec<&String> = sent.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["jd_keywords", "sections"]);
    let first = |title: &str| -> Value {
        let sections = sent["sections"].as_array().unwrap();
        sections.iter().find(|s| s["title"] == title).unwrap()["entries"][0].clone()
    };
    assert_eq!(
        first("Experience")["bullets"],
        json!(["j1", "j2"]),
        "j3 is switched off, so it is not sent"
    );
    assert_eq!(first("Projects")["stack"], "Swift, Go");
    assert_eq!(sent["jd_keywords"], json!(["Kubernetes", "CUDA"]));
    r.read(|e| assert!(e.is_dirty(), "a preview saves nothing"));
    assert!(r.calls_with("--fit").is_empty());

    r.update(|e, cx| e.show_saved(cx));
    r.read(|e| assert!(e.html().is_none() && e.pdf().is_some()));
}

#[cfg(unix)] // it makes a symbolic link
#[gpui_kit::test]
async fn a_preview_path_of_another_shape_is_neither_read_nor_deleted(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    let kept = ["secret.html", "preview-1.html", "target.html"].map(|name| r.f.path(name));
    for path in &kept {
        std::fs::write(path, "<html>header</html>").unwrap();
    }
    let link = r.f.path("resumes/.tmp/preview-7.html");
    std::os::unix::fs::symlink(&kept[2], &link).unwrap();
    let missing = r.f.path("resumes/.tmp/preview-x.html");
    for path in [
        &kept[0],
        &kept[1],
        &link,
        &missing,
        Path::new("relative/preview-1.html"),
    ] {
        r.rendered(path);
        r.update(|e, cx| e.preview(cx)).await;
        assert_eq!(r.failure().unwrap().code, "render", "{path:?}");
        r.read(|e| assert!(e.html().is_none() && e.step().is_none(), "{path:?}"));
    }
    assert!(
        kept.iter().all(|p| p.exists()),
        "a link is refused, never followed"
    );
}

#[gpui_kit::test]
async fn an_oversized_preview_is_refused_and_still_deleted(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    let file = r.preview_file(&"x".repeat(resume_preview_file::MAX_BYTES + 10));
    r.rendered(&file);
    r.update(|e, cx| e.preview(cx)).await;
    assert_eq!(r.failure().unwrap().code, "render");
    r.read(|e| assert!(e.html().is_none()));
    assert!(
        !file.exists(),
        "it holds the header, so it goes even when it is not shown"
    );
}

#[gpui_kit::test]
async fn an_unfitted_reply_that_claims_a_fit_is_refused(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.rendered(&r.preview_file("<html></html>"));
    let mut reply = crate::jobs_fixture::read_json(&r.f.path("preview.json"));
    reply["checks"]["fit"] = json!("passed");
    r.f.write("preview.json", &reply);
    r.update(|e, cx| e.preview(cx)).await;
    assert_eq!(r.failure().unwrap().code, "unreadable_reply");
    r.read(|e| assert!(e.html().is_none()));
}

#[gpui_kit::test]
async fn stopping_a_preview_ends_the_child_gives_the_slot_back_and_keeps_the_draft(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    let before = r.read(|e| e.draft().cloned());
    r.f.put("slow", "");
    let running = r.update(|e, cx| e.preview(cx));
    r.until_file("pid").await;
    assert_eq!(r.read(ResumeStudioEditor::step), Some(Step::Previewing));
    assert!(
        r.is_busy(),
        "a Studio render holds the one slot: the card's steps wait"
    );
    assert!(
        r.resume
            .read_with(&r.cx, |m, _| m.blocked_reason(&job()).is_some())
    );
    assert!(r.ask(|e, cx| e.preview_blocked_reason(cx).is_some()));
    r.update(|e, cx| e.preview(cx)).await;
    assert_eq!(
        r.calls_with("render").len(),
        1,
        "a second render does not start while one runs"
    );
    r.update(|e, cx| e.stop(cx));
    running.await;
    assert!(!r.is_busy());
    r.read(|e| {
        assert_eq!(e.step(), None);
        assert_eq!(e.failure(), None, "the owner's own stop is not an error");
        assert_eq!(e.draft(), before.as_ref());
        assert!(e.html().is_none());
    });
}

#[gpui_kit::test]
async fn closing_the_window_mid_render_stops_the_child_and_shows_nothing_afterwards(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.f.put("slow", "");
    let running = r.update(|e, cx| e.preview(cx));
    r.until_file("pid").await;
    assert!(
        !r.update(|e, cx| e.request_close(cx)),
        "unsaved edits: asks first"
    );
    assert_eq!(r.read(ResumeStudioEditor::pending), Some(Pending::Close));
    r.update(|e, cx| e.keep_editing(cx));
    assert!(!r.update(|e, cx| e.request_close(cx)));
    r.update(|e, cx| e.confirm_pending(cx)).await;
    assert!(r.read(ResumeStudioEditor::close_approved));
    assert!(
        r.update(|e, cx| e.request_close(cx)),
        "Discard was chosen: it closes, and stops what was running"
    );
    running.await;
    r.read(|e| assert!(e.html().is_none() && e.step().is_none()));
    assert!(!r.is_busy());
}

// MARK: Fit

#[gpui_kit::test]
async fn fit_saves_a_new_version_from_the_shown_one_and_shows_it(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.f.write("fit.json", &r.saved4(&json!({})));
    r.show_after_fit();
    let changed = Rc::new(RefCell::new(Vec::new()));
    let heard = Rc::clone(&changed);
    r.resume.update(&mut r.cx, |m, _| {
        m.on_change = Rc::new(move |key, _| {
            heard.borrow_mut().push(key.to_owned());
            Completion::ready(())
        });
    });
    assert_eq!(r.ask(|e, cx| e.fit_blocked_reason(cx)), None);

    r.update(|e, cx| e.fit(cx)).await;

    assert_eq!(
        r.calls_with("render"),
        ["jobs resume render --json --fit --from v3 fx:alpha:1"]
    );
    r.ask(|e, cx| {
        assert_eq!(e.failure(), None);
        assert!(e.notice().unwrap().contains("v4 saved"), "{:?}", e.notice());
        assert_eq!(
            e.shown_version(),
            Some(4),
            "the new version is the one shown"
        );
        assert!(!e.is_dirty(), "the draft is now the saved version");
        assert_eq!(
            e.pdf().map(|p| (p.version, p.data.to_vec())),
            Some((4, pdf(b'B')))
        );
        assert!(e.html().is_none() && e.step().is_none());
        let again = "Nothing changed since v4 was fitted.";
        assert_eq!(
            e.fit_blocked_reason(cx).as_deref(),
            Some(again),
            "it would only add a version"
        );
    });
    assert!(!r.is_busy());
    r.resume.read_with(&r.cx, |m, _| {
        assert_eq!(m.known_pdf()[A].version, 4, "the card can open it")
    });
    assert_eq!(*changed.borrow(), [A], "the Jobs tab re-shows the posting");
    assert!(r.stdin("fit").is_object());
}

#[gpui_kit::test]
async fn a_fitted_version_the_window_cannot_reload_is_still_said_to_be_saved(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    let draft = r.read(|e| e.draft().cloned());
    r.f.write("fit.json", &r.saved4(&json!({})));
    r.fails("show", "timeout", "vani took too long");
    r.update(|e, cx| e.fit(cx)).await;
    r.read(|e| {
        let notice = e.notice().unwrap();
        assert!(
            notice.contains("v4 saved") && notice.contains("could not reload it"),
            "{notice}"
        );
        assert_eq!(e.draft(), draft.as_ref(), "the draft stays as it is");
        assert_eq!(e.failure().unwrap().code, "timeout");
    });
}

#[gpui_kit::test]
async fn a_failed_preview_or_fit_keeps_the_draft_and_every_code_is_worded(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    let draft = r.read(|e| e.draft().cloned());
    for step in ["preview", "fit"] {
        for code in KNOWN_CODES {
            r.fails(step, code, &format!("vani said no ({code})"));
            if step == "fit" {
                r.update(|e, cx| e.fit(cx))
            } else {
                r.update(|e, cx| e.preview(cx))
            }
            .await;
            assert!(!r.is_busy(), "{code}");
            r.read(|e| {
                assert_eq!(e.step(), None, "{code}");
                assert_eq!(
                    e.draft(),
                    draft.as_ref(),
                    "{code}: a failed step never touches the draft"
                );
                if *code == "cancelled" {
                    assert_eq!(
                        e.failure_text(),
                        None,
                        "the owner's own stop has no message"
                    );
                } else {
                    assert_eq!(e.failure().unwrap().code, *code);
                    assert!(!e.failure_text().unwrap().message.is_empty(), "{code}");
                }
            });
            r.update(|e, cx| e.dismiss_failure(cx));
        }
    }
}

#[gpui_kit::test]
async fn a_refusal_that_names_a_bullet_is_marked_on_its_row_and_clears_when_the_draft_changes(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.fails(
        "fit",
        "ineligible",
        "jobs resume: bullet \"j2\" is not available for this page",
    );
    r.update(|e, cx| e.fit(cx)).await;
    let j2 = ResumeDraftIssueTarget::Bullet("j2".into());
    r.read(|e| {
        assert_eq!(
            e.remote_issues()
                .iter()
                .map(|i| &i.target)
                .collect::<Vec<_>>(),
            [&j2]
        );
        let said = &e.remote_issues()[0].message;
        assert!(
            said.contains("knowledge base does not offer"),
            "Go's refusal in the app's words: {said}"
        );
        assert!(!e.issues_for(&j2).is_empty());
        assert!(
            !e.blocking_issues().is_empty(),
            "the same page is not sent again"
        );
    });
    r.update(|e, cx| e.set_included("j2", false, &place("job1"), cx));
    r.read(|e| {
        assert!(
            e.remote_issues().is_empty(),
            "the refusal was about a page that no longer is"
        )
    });

    r.fails("fit", "pages", "jobs resume: the page is three pages long");
    r.update(|e, cx| e.fit(cx)).await;
    r.read(|e| {
        assert_eq!(
            e.remote_issues()[0].target,
            ResumeDraftIssueTarget::Page,
            "about the whole page"
        )
    });
}

#[gpui_kit::test]
async fn stopping_a_fit_is_not_an_error_and_a_version_saved_just_before_the_stop_is_listed(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    let draft = r.read(|e| e.draft().cloned());
    r.f.put("slow", "");
    let running = r.update(|e, cx| e.fit(cx));
    r.until_file("pid").await;
    assert_eq!(
        r.read(ResumeStudioEditor::step),
        Some(Step::Fitting { cancelling: false })
    );
    assert!(
        r.read(|e| e.edit_blocked_reason().is_some()),
        "the outline is locked while a fit runs"
    );
    r.update(|e, cx| e.set_included("j1", false, &place("job1"), cx));
    assert_eq!(
        r.read(|e| e.draft().cloned()),
        draft,
        "the reload would lose an edit made now, so it is refused"
    );
    r.update(|e, cx| e.request_switch(2, cx)).await;
    assert_eq!(
        r.read(ResumeStudioEditor::pending),
        None,
        "no version switch under a running fit"
    );
    let v3 = r.v3(&json!({"current": false}));
    r.f.write(
        "show.json",
        &shown(
            3,
            &[version(4, &json!({"current": true})), v3],
            &json!({"current": 4}),
        ),
    );
    r.update(|e, cx| e.stop(cx));
    assert_eq!(
        r.read(ResumeStudioEditor::step),
        Some(Step::Fitting { cancelling: true })
    );
    running.await;
    assert!(!r.is_busy());
    r.read(|e| {
        assert_eq!((e.step(), e.failure()), (None, None));
        assert_eq!(e.draft(), draft.as_ref(), "the draft is kept");
        assert_eq!(
            e.versions().iter().map(|v| v.version).collect::<Vec<_>>(),
            [4, 3],
            "the list was read again"
        );
    });
}

// MARK: Versions, reset, close

#[gpui_kit::test]
async fn switching_versions_asks_before_discarding_edits_and_keeps_the_pool_and_verdicts(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    let verdict = |e: &ResumeStudioEditor| {
        e.versions()
            .iter()
            .find(|v| v.version == 2)
            .and_then(|v| v.eligibility.clone())
            .map(|v| v.state)
    };
    assert_eq!(r.read(verdict).as_deref(), Some("stale"));
    r.edit();
    let edited = r.read(|e| e.draft().cloned());

    r.update(|e, cx| e.request_switch(2, cx)).await;
    assert_eq!(
        r.read(ResumeStudioEditor::pending),
        Some(Pending::SwitchTo(2))
    );
    assert_eq!(
        r.read(ResumeStudioEditor::shown_version),
        Some(3),
        "nothing changed yet"
    );
    assert_eq!(r.calls().len(), 1, "no call until the owner decides");
    r.update(|e, cx| e.keep_editing(cx));
    assert_eq!(r.read(ResumeStudioEditor::pending), None);
    assert_eq!(r.read(|e| e.draft().cloned()), edited);

    r.update(|e, cx| e.request_switch(2, cx)).await;
    r.update(|e, cx| e.confirm_pending(cx)).await;
    assert_eq!(
        r.last_call(),
        "jobs resume show --json --no-check fx:alpha:1 v2",
        "no rkb run to switch"
    );
    r.ask(|e, cx| {
        assert_eq!((e.pending(), e.shown_version()), (None, Some(2)));
        assert_eq!(
            ids(&e.draft().unwrap().section("Summary").unwrap().bullets),
            ["s3"],
            "v2's own choice"
        );
        assert!(!e.is_dirty());
        assert!(e.pool().is_some(), "the pool of the last full show is kept");
        assert!(e.can_edit());
        assert_eq!(
            verdict(e).as_deref(),
            Some("stale"),
            "not lost to the stored-only read"
        );
        assert_eq!(e.eligibility_word().unwrap().short, "Out of date");
        assert_eq!(e.pdf(), None, "v2 has no PDF: nothing is drawn as its page");
        assert!(e.shown().unwrap().eligibility_checked);
        assert_eq!(e.fit_blocked_reason(cx), None);
    });
}

#[gpui_kit::test]
async fn switching_with_no_edits_goes_straight_there(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.update(|e, cx| e.request_switch(2, cx)).await;
    r.read(|e| assert_eq!((e.pending(), e.shown_version()), (None, Some(2))));
    r.update(|e, cx| e.request_switch(2, cx)).await;
    assert_eq!(
        r.calls().len(),
        2,
        "asking for the version already shown asks nothing"
    );
}

#[gpui_kit::test]
async fn reset_to_base_asks_when_there_are_edits_and_starts_from_the_pools_base(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.update(|e, cx| e.request_reset(cx));
    assert_eq!(r.read(ResumeStudioEditor::pending), Some(Pending::Reset));
    r.update(|e, cx| e.confirm_pending(cx)).await;
    r.read(|e| {
        let pool = e.pool().unwrap();
        assert_eq!(
            e.draft().cloned(),
            ResumeDraft::parse(pool.base.as_ref(), Some(pool))
        );
        assert_eq!(
            ids(&e.draft().unwrap().section("Summary").unwrap().bullets),
            ["s1"]
        );
        assert!(
            e.is_dirty(),
            "the base is not what v3 is, so there is something to fit"
        );
        assert_eq!(
            e.shown_version(),
            Some(3),
            "a fit still builds on the version shown"
        );
    });
    r.update(|e, cx| e.request_switch(2, cx)).await;
    assert_eq!(
        r.read(ResumeStudioEditor::pending),
        Some(Pending::SwitchTo(2)),
        "a reset draft is unsaved work too"
    );
}

#[gpui_kit::test]
async fn close_asks_when_there_are_edits_and_never_when_there_are_none(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    assert!(r.update(|e, cx| e.request_close(cx)), "no edits: closes");
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    assert!(!r.update(|e, cx| e.request_close(cx)));
    assert_eq!(r.read(ResumeStudioEditor::pending), Some(Pending::Close));
    r.update(|e, cx| e.keep_editing(cx));
    assert!(!r.update(|e, cx| e.request_close(cx)));
    r.update(|e, cx| e.confirm_pending(cx)).await;
    assert!(r.read(ResumeStudioEditor::close_approved));
    assert!(r.update(|e, cx| e.request_close(cx)));
}

// MARK: The draft file

const BACK: &str = "Your unsaved edits from last time are back. Fit saves them as a version.";

#[gpui_kit::test]
async fn edits_outlive_a_window_that_goes_without_a_word(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    assert!(
        r.read(ResumeStudioEditor::is_kept) && !r.drafts().path(A).exists(),
        "nothing to keep"
    );
    r.edit();
    // As it is typed: the last word is in the file, whatever was being written when it came.
    for lead in ["B", "Bu", "Built"] {
        set_override(&mut r, ResumeOverrideField::Lead, lead);
    }
    r.kept().await;
    let edited = r.read(|e| e.draft().cloned());
    assert_eq!(
        r.drafts().load(A).unwrap().map(|d| (d.from, Some(d.draft))),
        Some((Some(3), edited.clone()))
    );

    r.reopen();
    r.open().await;
    assert_eq!(
        r.read(|e| e.draft().cloned()),
        edited,
        "a bullet that is off keeps its place too"
    );
    assert!(r.read(ResumeStudioEditor::is_dirty) && r.read(ResumeStudioEditor::is_kept));
    assert_eq!(
        r.read(|e| e.notice().map(str::to_owned)).as_deref(),
        Some(BACK)
    );
    assert_eq!(
        r.ask(ResumeStudioEditor::unsaved_job),
        None,
        "quitting loses nothing"
    );

    // Discarded edits do not come back.
    assert!(!r.update(|e, cx| e.request_close(cx)));
    r.update(|e, cx| e.confirm_pending(cx)).await;
    assert!(!r.drafts().path(A).exists());
    r.reopen();
    r.open().await;
    assert!(!r.read(ResumeStudioEditor::is_dirty) && r.read(|e| e.notice().is_none()));
}

#[gpui_kit::test]
async fn edits_come_back_over_the_version_they_were_made_from(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.update(|e, cx| e.request_switch(2, cx)).await;
    r.update(|e, cx| e.set_included("s3", false, &summary(), cx));
    r.kept().await;
    let edited = r.read(|e| e.draft().cloned());
    r.reopen();
    r.open().await;
    assert_eq!(
        (
            r.read(ResumeStudioEditor::shown_version),
            r.read(|e| e.draft().cloned())
        ),
        (Some(2), edited.clone())
    );

    // That version cannot be shown any more: the edits are kept, over the current one.
    let kept = r.drafts().load(A).unwrap().unwrap();
    r.f.put("show-v2.fail", "");
    for code in ["not_found", "damaged", "unsupported"] {
        r.drafts().save(A, &kept).unwrap();
        r.f.write(
            "show-v2.json",
            &json!({"error": "jobs resume: no v2", "code": code}),
        );
        r.reopen();
        r.open().await;
        assert_eq!(r.read(ResumeStudioEditor::shown_version), Some(3), "{code}");
        assert_eq!(r.read(|e| e.draft().cloned()), edited);
        let notice = r.read(|e| e.notice().map(str::to_owned)).unwrap();
        assert!(
            notice.contains("v2, which they were made from, cannot be shown."),
            "{notice}"
        );
        r.kept().await;
        assert_eq!(r.drafts().load(A).unwrap().unwrap().from, Some(3));
    }

    // Made from the base, before there was a version.
    r.drafts()
        .save(A, &ResumeSavedDraft { from: None, ..kept })
        .unwrap();
    r.reopen();
    r.open().await;
    let notice = r.read(|e| e.notice().map(str::to_owned)).unwrap();
    assert!(
        notice.contains("made from your base selection, not from the version shown."),
        "{notice}"
    );
}

#[gpui_kit::test]
async fn a_version_asked_for_before_the_edits_were_read_does_not_get_them(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.kept().await;
    r.reopen();
    // As a build of the job that ends while the window opens does.
    r.update(|e, cx| e.reload(Some(2), true, false, cx)).await;
    assert_eq!(r.read(ResumeStudioEditor::shown_version), Some(3));
    assert_eq!(
        r.read(|e| e.notice().map(str::to_owned)).as_deref(),
        Some(BACK)
    );
}

#[gpui_kit::test]
async fn fitted_edits_do_not_come_back_when_the_window_could_not_reload(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.kept().await;
    r.f.write("fit.json", &r.saved4(&json!({})));
    let show = std::fs::read_to_string(r.f.path("show.json")).unwrap();
    r.fails("show", "timeout", "vani took too long");
    r.update(|e, cx| e.fit(cx)).await;
    assert!(r.read(ResumeStudioEditor::is_dirty) && !r.read(ResumeStudioEditor::is_unsaved));
    assert!(!r.drafts().path(A).exists());
    assert_eq!(r.ask(ResumeStudioEditor::unsaved_job), None);
    // An edit after it is unsaved again.
    r.update(|e, cx| e.set_included("j2", false, &place("job1"), cx));
    r.kept().await;
    assert!(r.read(ResumeStudioEditor::is_unsaved) && r.drafts().path(A).exists());
    r.update(|e, cx| e.set_included("j2", true, &place("job1"), cx));
    r.kept().await;
    assert!(r.update(|e, cx| e.request_close(cx)), "nothing to ask");
    r.f.put("show.json", &show);
    std::fs::remove_file(r.f.path("show.fail")).unwrap();
    r.reopen();
    r.open().await;
    assert!(!r.read(ResumeStudioEditor::is_dirty));
}

#[gpui_kit::test]
async fn edits_fitted_after_their_window_is_gone_do_not_come_back(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.kept().await;
    r.f.write("fit.json", &r.saved4(&json!({})));
    let fit = r.update(|e, cx| e.fit(cx));
    r.reopen();
    fit.await;
    assert!(!r.drafts().path(A).exists());
}

#[gpui_kit::test]
async fn an_edit_undone_as_the_window_closes_does_not_come_back(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.update(|e, cx| e.set_included("j3", true, &place("job1"), cx));
    assert!(
        !r.update(|e, cx| e.request_close(cx)),
        "the first write still runs"
    );
    assert_eq!(
        r.read(ResumeStudioEditor::pending),
        None,
        "and there is nothing to ask"
    );
    r.until("the close", |e, _| e.close_approved()).await;
    assert!(!r.drafts().path(A).exists());
}

#[gpui_kit::test]
async fn edits_that_came_back_without_the_pool_can_be_undone_once_it_is_known(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.kept().await;
    let show = std::fs::read_to_string(r.f.path("show.json")).unwrap();
    let mut without: serde_json::Value = serde_json::from_str(&show).unwrap();
    without["pool"] = json!(null);
    r.f.write("show.json", &without);
    r.f.write("show-v3.json", &without);
    r.reopen();
    r.open().await;
    assert!(r.read(ResumeStudioEditor::is_dirty) && r.read(|e| e.pool().is_none()));
    r.f.put("show.json", &show);
    r.f.put("show-v3.json", &show);
    r.update(|e, cx| e.reload(Some(3), true, true, cx)).await;
    r.update(|e, cx| e.set_included("j3", true, &place("job1"), cx));
    assert!(!r.read(ResumeStudioEditor::is_dirty));
    r.kept().await;
    assert!(!r.drafts().path(A).exists());
}

#[gpui_kit::test]
async fn the_draft_file_goes_with_the_edits(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.kept().await;
    assert!(r.drafts().path(A).exists());
    r.update(|e, cx| e.set_included("j3", true, &place("job1"), cx));
    r.kept().await;
    assert!(!r.drafts().path(A).exists(), "edited back to the version");

    r.edit();
    r.kept().await;
    r.f.write("fit.json", &r.saved4(&json!({})));
    r.show_after_fit();
    r.update(|e, cx| e.fit(cx)).await;
    r.kept().await;
    assert_eq!(r.read(ResumeStudioEditor::shown_version), Some(4));
    assert!(
        !r.drafts().path(A).exists(),
        "fitted: they are a version now"
    );
}

#[gpui_kit::test]
async fn a_window_that_could_not_load_leaves_the_edits_for_the_next_try(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.kept().await;
    let show = std::fs::read_to_string(r.f.path("show.json")).unwrap();
    r.reopen();
    r.fails("show", "config", "no config");
    r.open().await;
    assert!(r.read(|e| e.draft().is_none()) && r.drafts().path(A).exists());
    r.f.put("show.json", &show);
    std::fs::remove_file(r.f.path("show.fail")).unwrap();
    r.update(|e, cx| e.reload(None, true, false, cx)).await;
    assert!(r.read(ResumeStudioEditor::is_dirty));
}

#[gpui_kit::test]
async fn a_draft_file_that_could_not_be_opened_is_not_replaced(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    r.kept().await;
    let (path, aside) = (r.drafts().path(A), r.f.path("aside.json"));
    let earlier = r.drafts().load(A).unwrap().unwrap();
    // A folder in its place cannot be read, as a file cannot when the app is out of descriptors.
    std::fs::rename(&path, &aside).unwrap();
    std::fs::create_dir(&path).unwrap();
    r.reopen();
    r.open().await;
    let warning = r.read(ResumeStudioEditor::warnings).join("\n");
    assert!(warning.contains("left where it is"), "{warning}");
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&aside, &path).unwrap();

    // Neither an edit nor a refresh with edits in the window touches it.
    set_override(&mut r, ResumeOverrideField::Lead, "Newer");
    let newer = r.read(|e| e.draft().cloned());
    assert!(!r.read(ResumeStudioEditor::is_kept), "quitting asks");
    r.update(|e, cx| e.reload(Some(3), true, true, cx)).await;
    assert_eq!(r.read(|e| e.draft().cloned()), newer);
    assert_eq!(r.drafts().load(A).unwrap(), Some(earlier.clone()));
    let warning = r.read(ResumeStudioEditor::warnings).join("\n");
    assert!(warning.contains("still on disk"), "{warning}");

    // With them gone it comes back.
    r.update(|e, cx| e.reload(Some(3), true, false, cx)).await;
    assert_eq!(r.read(|e| e.draft().cloned()), Some(earlier.draft));
    assert!(r.read(ResumeStudioEditor::is_kept));
}

#[gpui_kit::test]
async fn a_draft_file_that_cannot_be_read_is_said_and_editing_goes_on(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    std::fs::create_dir_all(r.drafts().path(A).parent().unwrap()).unwrap();
    std::fs::write(r.drafts().path(A), "{").unwrap();
    r.open().await;
    let warning = r.read(ResumeStudioEditor::warnings).join("\n");
    assert!(
        warning.contains("Your unsaved edits from last time could not be read (it is damaged"),
        "{warning}"
    );
    r.edit();
    r.kept().await;
    r.reopen();
    r.open().await;
    assert!(r.read(ResumeStudioEditor::is_dirty) && r.read(|e| e.warnings().is_empty()));
}

#[gpui_kit::test]
async fn edits_that_cannot_be_kept_are_said_and_asked_about(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    let folder = r.block_drafts();
    r.edit();
    r.until("the refusal", |e, _| {
        e.warnings().iter().any(|w| w.contains("could not be kept"))
    })
    .await;
    assert_eq!(
        r.ask(ResumeStudioEditor::unsaved_job).as_deref(),
        Some("Alpha Labs, Platform Engineer")
    );
    r.update(|e, cx| e.close_and_keep(cx)).await;
    assert!(
        !r.read(ResumeStudioEditor::close_approved),
        "the window stays, with the edits"
    );
    std::fs::remove_file(&folder).unwrap();
    r.update(|e, cx| e.close_and_keep(cx)).await;
    assert!(r.read(ResumeStudioEditor::close_approved) && r.read(|e| e.warnings().is_empty()));
    assert!(r.drafts().path(A).exists());
}

// MARK: Use and revalidate (the card's own steps)

async fn until_phase(r: &mut Rig, what: &str, done: impl Fn(&Phase) -> bool) -> Phase {
    let m = r.resume.clone();
    eventually(&mut r.cx, what, |cx| done(m.read(cx).phase())).await;
    r.resume.read_with(&r.cx, |m, _| m.phase().clone())
}

#[gpui_kit::test]
async fn use_goes_through_the_cards_model_and_only_for_a_saved_fitted_vouched_version(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    let v3 = r.f.path("v3.pdf");
    let used = json!({"key": A, "version": 3, "pdf_path": v3, "name": "Alpha_Resume.pdf", "pdf_sha256": SHA3});
    r.f.write("use.json", &used);
    r.ask(|e, cx| {
        assert_eq!(e.use_action(), ResumeUseAction::Available { version: 3 });
        assert_eq!(e.use_blocked_reason(cx), None);
    });

    r.edit();
    let blocked = r.ask(|e, cx| e.use_blocked_reason(cx)).unwrap();
    assert!(
        blocked.contains("Fit your edits"),
        "an unsaved draft cannot be used"
    );
    r.update(|e, cx| e.r#use(cx));
    r.resume
        .read_with(&r.cx, |m, _| assert_eq!(*m.phase(), Phase::Idle));
    assert!(r.calls_with(" use ").is_empty());
    r.update(|e, cx| e.set_included("j3", true, &place("job1"), cx));
    assert!(!r.read(ResumeStudioEditor::is_dirty));

    r.update(|e, cx| e.r#use(cx));
    let phase = until_phase(&mut r, "the use", |p| matches!(p, Phase::Used { .. })).await;
    assert_eq!(
        r.last_call(),
        "jobs resume use --json fx:alpha:1 v3",
        "the card's one use path"
    );
    r.update(|e, cx| e.phase_changed(&phase, cx)).await;
    assert_eq!(
        r.last_call(),
        "jobs resume show --json fx:alpha:1 v3",
        "it looks again, with the check"
    );
    assert_eq!(r.failure(), None);
}

#[gpui_kit::test]
async fn a_stale_version_offers_revalidate_not_use_and_revalidate_is_the_cards_step(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    let stale = r.v3(&json!({"eligibility": {"state": "stale"}}));
    r.f.write("show.json", &shown(3, &[stale], &json!({})));
    r.open().await;
    r.ask(|e, cx| {
        assert_eq!(e.eligibility_word().unwrap().short, "Out of date");
        assert!(e.use_blocked_reason(cx).is_some());
        assert!(e.can_revalidate(cx));
    });
    let saved = r.saved4(&json!({"dropped_stale": ["j3"], "source": "revalidated"}));
    r.f.write("revalidate.json", &saved);
    r.show_after_fit();
    r.update(|e, cx| e.revalidate(cx));
    let phase = until_phase(&mut r, "the revalidation", |p| {
        matches!(p, Phase::Built { .. })
    })
    .await;
    assert_eq!(r.last_call(), "jobs resume revalidate --json fx:alpha:1 v3");
    r.update(|e, cx| e.phase_changed(&phase, cx)).await;
    r.read(|e| {
        assert_eq!(
            e.shown_version(),
            Some(4),
            "a clean window shows the version the revalidation made"
        );
        assert!(
            e.notice().unwrap().contains("Dropped: j3"),
            "{:?}",
            e.notice()
        );
    });
}

#[gpui_kit::test]
async fn a_version_made_by_the_card_while_edits_are_open_leaves_the_draft_alone(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.edit();
    let draft = r.read(|e| e.draft().cloned());
    let saved: ResumeSaved = serde_json::from_value(r.saved4(&json!({}))).unwrap();
    let built = |key: &str| Phase::Built {
        key: key.into(),
        saved: saved.clone(),
    };
    r.update(|e, cx| e.phase_changed(&built(A), cx)).await;
    r.read(|e| {
        assert_eq!(e.draft(), draft.as_ref());
        assert_eq!(e.shown_version(), Some(3));
        assert!(
            e.notice()
                .unwrap()
                .contains("Your edits here are unchanged"),
            "{:?}",
            e.notice()
        );
    });
    r.update(|e, cx| e.phase_changed(&built("another:job"), cx))
        .await;
    assert_eq!(
        r.calls_with(" show ").len(),
        2,
        "another job's step is not this window's business"
    );
}

// MARK: Files

#[gpui_kit::test]
async fn the_pdf_is_read_through_the_hash_check_and_named_for_the_company(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.open().await;
    assert_eq!(r.update(|e, cx| e.pdf_bytes(cx)).await, Ok(pdf(b'A')));
    let copy = r.update(|e, cx| e.preview_copy(cx)).await.unwrap();
    assert_eq!(copy.file_name().unwrap(), "Resume_Alpha_Labs.pdf");
    assert_eq!(std::fs::read(&copy).unwrap(), pdf(b'A'));
    std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    assert_eq!(
        r.read(ResumeStudioEditor::pdf_path),
        Some(r.f.path("v3.pdf"))
    );

    std::fs::write(r.f.path("v3.pdf"), pdf(b'D')).unwrap();
    let changed = r.update(|e, cx| e.pdf_bytes(cx)).await.unwrap_err();
    assert!(changed.text().contains("checksum"), "{}", changed.text());

    r.update(|e, cx| e.request_switch(2, cx)).await;
    assert_eq!(
        r.update(|e, cx| e.pdf_bytes(cx)).await,
        Err(ResumeStudioEditorFileFailure::None)
    );
    r.read(|e| assert!(!e.has_pdf() && e.pdf_path().is_none()));
}

#[gpui_kit::test]
async fn editor_exposes_entry_and_section_reorder_bounds(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    r.read(|e| {
        assert!(
            !e.can_move_entry("job1", 1),
            "before load there is no draft"
        );
        assert!(
            !e.can_move_section("Projects", 1),
            "before load there is no pool"
        );
    });
    r.open().await;
    r.update(|e, cx| {
        let entry = |e: &ResumeStudioEditor, id| [-1, 1].map(|by| e.can_move_entry(id, by));
        let section =
            |e: &ResumeStudioEditor, title| [-1, 1].map(|by| e.can_move_section(title, by));
        assert_eq!(entry(e, "job1"), [false, false]);
        assert_eq!(section(e, "Projects"), [false, true]);
        assert_eq!(section(e, "Open Source"), [true, false]);
        e.add_entry("projB", "Projects", cx);
        assert_eq!(entry(e, "projA"), [false, true]);
        assert_eq!(entry(e, "projB"), [true, false]);
    });
}
