//! The detail pane over a fake `vani jobs`: what it says of a job with everything and with nothing, its keys, its
//! note, and what it says when vani fails. The detail case of `JobsBackToTopTests.swift` is here too.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ScrollDelta, TestAppContext, point};
use serde_json::{Value, json};

use super::fixture::{Detail, in_own_process, page, posted};
use super::*;
use crate::jobs_fixture::{A, B, ROLES, STRONG_FIT_LABEL, job};

/// A posting with something in every part of the detail.
fn full() -> Value {
    posted(&json!({
        "location": "Remote, United States", "department": "Storage", "rank": 96, "coverage": 86, "priority": 41.4,
        "explanation": "", "missing": "Raft", "lca": "sponsored 34 roles, FY2024 to FY2026", "unsure": "role_fit",
        "employer": "on the preferred list", "closed": true, "posted_at": "2026-10-10T12:00:00Z",
        "first_seen": "2026-10-11T12:00:00Z", "apply_form_note": "Application form: 9 of 14 questions required.",
        "description": "First line.\n\nSecond line.",
        "triage": {"role_fit": "strong_fit", "seniority": "senior", "work_mode": "remote"},
        "score_factors": [
            {"name": "fit", "value": 0.9, "weight": 0.3, "known": true, "conf": 0.94},
            {"name": "semantic", "value": 0.4, "weight": 0.34, "known": false},
            {"name": "gate", "value": 1, "weight": 0, "known": true},
            {"name": "fresh", "value": 0.7, "weight": 0, "known": true}],
        "keywords": [{"term": "Rust", "cat": "lang", "n": 3, "target": true}, {"term": "Go", "cat": "lang", "n": 1},
            {"term": "Raft", "cat": "infra", "n": 1, "gap": true}],
        "reasons": [{"kind": "fits", "text": "Close to your storage work", "pct": 94},
            {"kind": "gap", "text": "No Raft", "pct": 140}, {"kind": "check", "text": "Which team"}],
        "pay": [{"currency": "USD", "period": "year", "min": 217000, "max": 281000, "annual_min": 217000,
            "annual_max": 281000, "text": "$217,000 - $281,000 per year"}],
        "repeat_apply": {"count": 1, "window_days": 60, "latest_key": "fx:x", "latest_title": "Old role",
            "latest_at": "2026-10-01T00:00:00Z", "text": "You applied to 1 other role at Alpha Labs."}
    }))
}

#[gpui_kit::test]
async fn with_nothing_selected_it_says_what_a_selection_is_for(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::unselected((820., 520.), &[posted(&json!({}))], cx).await;
    assert!(d.shows("jobs.detail.empty", cx));
    d.says(
        &["Save it, mark it applied, hide it, or keep a private note."],
        cx,
    );
    d.press("secondary-s", cx);
    d.press("secondary-backspace", cx);
    assert!(
        d.list.calls_to("jobs mark").is_empty(),
        "no key does anything"
    );
}

#[gpui_kit::test]
async fn it_says_everything_about_a_job(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[full(), job(&ROLES[1])], cx).await;
    d.says(
        &[
            "Platform Engineer",
            "You applied to 1 other role at Alpha Labs.",
            "Relevance",
            "85",
            "from triage fit and target keywords",
            "Priority",
            "41",
            "relevance, at most halved by age",
            "Age",
            "9 days",
            "since the board posted it",
            "Would you apply?",
            "Why this role",
            "% = how sure the model is of each pick",
            "Fits",
            "94%",
            "Gap",
            "100%",
            "Check",
            "Which team",
            "Why it ranks here",
            "display only: orders roles, never drops one",
            "not known",
            "no effect",
            "lowers the score",
            "×1.00",
            "Keywords",
            "Key",
            "86% of must-haves",
            "sponsored 34 roles, FY2024 to FY2026",
            "on the preferred list",
            "Application form: 9 of 14 questions required.",
            "Add a private note",
            "First line.",
            "Second line.",
            "· 4 words",
        ],
        cx,
    );
    let job = d
        .app
        .models
        .jobs
        .read_with(cx, |m, _| m.selected().unwrap().clone());
    let chips: Vec<_> = chips(&job)
        .into_iter()
        .map(|c| c.text.to_string())
        .collect();
    assert_eq!(
        chips,
        [
            STRONG_FIT_LABEL,
            "Senior",
            "Remote",
            "Rank 96",
            "Closed: no longer listed"
        ]
    );
    assert!(
        !d.shows("jobs.detail.postings", cx),
        "no other posting of the same role"
    );
}

/// A row with nothing but what vani always sends draws without the parts it has nothing for.
#[gpui_kit::test]
async fn a_bare_job_has_no_empty_cards(cx: &mut TestAppContext) {
    in_own_process!();
    let bare = json!({"key": A, "company": "Alpha Labs", "title": "Platform Engineer", "status": "listed",
        "untriaged": true});
    let d = Detail::new(&[bare], cx).await;
    let missing = [
        "scores",
        "reasons",
        "ranking",
        "keywords",
        "postings",
        "facts",
        "open",
        "apply_form",
    ];
    for part in missing.map(|p| SharedString::from(format!("jobs.detail.{p}"))) {
        d.act(cx, |window, _| {
            assert!(window.try_find(part.clone()).is_none(), "{part}")
        });
    }
    assert!(d.shows("jobs.detail.save", cx));
    d.says(&[Job::UNTRIAGED_NOTE, "The board gave no description."], cx);
    assert!(!d.shows("jobs.detail.description.copy", cx));
}

#[gpui_kit::test]
async fn details_that_could_not_be_read_are_said_and_the_header_stays(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::unselected((1000., 3200.), &[posted(&json!({"description": null}))], cx).await;
    d.list.write(
        &format!("show-{A}.json"),
        &json!({"error": "the ledger is locked"}),
    );
    d.select(Some(A), cx).await;
    d.says(&["Platform Engineer"], cx);
    d.until_says("the ledger is locked", cx).await;
    d.never_says(&["The board gave no description."], cx);
}

#[gpui_kit::test]
async fn hostile_posting_text_is_shown_as_text(cx: &mut TestAppContext) {
    in_own_process!();
    let long = "word ".repeat(20_000);
    let text = format!(
        "<script>alert(1)</script> [link](https://evil.example)\n\n{long}\n\n\u{202e}reversed"
    );
    let d = Detail::new(
        &[posted(
            &json!({"description": text, "title": "x".repeat(400)}),
        )],
        cx,
    )
    .await;
    d.says(
        &["<script>alert(1)</script> [link](https://evil.example)"],
        cx,
    );
    assert!(
        d.shows("jobs.detail.save", cx),
        "a title without a space leaves the buttons on the screen"
    );
    let (title, card) = d.act(cx, |window, _| {
        (
            window.find("jobs.detail.title").bounds(),
            window.find("jobs.detail.header").bounds(),
        )
    });
    assert!(
        title.right() <= card.right(),
        "{title:?} runs out of {card:?}"
    );
}

#[gpui_kit::test]
async fn the_buttons_mark_the_job_and_say_so_only_once_it_is_written(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    let model = d.app.models.jobs.clone();
    d.click("jobs.detail.save", cx);
    d.until("the failure", cx, |cx| {
        model.read(cx).action_error().is_some()
    })
    .await;
    d.says(&["Save"], cx);
    d.click("feedback.alertDismiss", cx);

    d.until_gone("feedback.alertDismiss", cx).await;
    d.list.set_write_reply(A, &json!({"mark": "saved"}));
    d.list
        .write("list.json", &page(&[posted(&json!({"mark": "saved"}))]));
    d.list.write(
        &format!("show-{A}.json"),
        &posted(&json!({"mark": "saved"})),
    );
    d.click("jobs.detail.save", cx);
    d.until("the write", cx, |_| d.list.calls_to("jobs mark").len() == 2)
        .await;
    d.until("the list to follow", cx, |cx| {
        model.read(cx).jobs().first().and_then(Job::mark) == Some(JobMark::Saved)
    })
    .await;
    d.select(None, cx).await;
    d.select(Some(A), cx).await;
    d.says(&["Saved"], cx);
    assert_eq!(
        d.act(cx, |window, _| window.find("jobs.detail.save").selected()),
        Some(true)
    );
}

#[gpui_kit::test]
async fn the_keys_do_what_the_buttons_do(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    for (keys, mark) in [
        ("secondary-s", "saved"),
        ("secondary-shift-a", "applied"),
        ("secondary-backspace", "hidden"),
    ] {
        d.list.set_write_reply(A, &json!({"mark": mark}));
        // A job that was marked leaves the view, and the selection with it.
        d.select(None, cx).await;
        d.select(Some(A), cx).await;
        let before = d.list.calls_to("jobs mark").len();
        d.press(keys, cx);
        d.until(keys, cx, |_| d.list.calls_to("jobs mark").len() > before)
            .await;
        let call = d.list.calls_to("jobs mark")[before].clone();
        assert!(call.contains(mark), "{keys}: {call}");
        crate::jobs_fixture::pause(cx, 300).await;
    }
    d.select(Some(A), cx).await;
    d.press("secondary-shift-c", cx);
    let copied = cx
        .update(|cx| cx.read_from_clipboard())
        .and_then(|item| item.text())
        .unwrap();
    assert!(
        copied.contains("Platform Engineer") && copied.contains("A made-up posting."),
        "{copied}"
    );
}

#[test]
fn a_key_is_the_notes_the_sheets_or_the_text_fields_before_it_is_the_jobs() {
    use JobDetailKey as K;
    let of = |keys: &str, sheet: bool, text_editing: bool, note: bool, is_mac: bool| {
        let mut key = Keystroke::parse(keys.replace("secondary-", "ctrl-").leak()).unwrap();
        (key.modifiers.platform, key.modifiers.control) = (is_mac, !is_mac);
        K::of(
            &key,
            WindowKeyFocus {
                sheet,
                text_editing,
            },
            note,
            is_mac,
        )
    };
    let keys = [
        (OPEN_KEYS, K::OpenPosting),
        (SAVE_KEYS, K::Save),
        (APPLIED_KEYS, K::Applied),
        (HIDE_KEYS, K::Hide),
        (COPY_KEYS, K::CopyDetails),
        (crate::resume_views::RESUME_SHORTCUT, K::BuildResume),
        (crate::retriage_views::RETRIAGE_SHORTCUT, K::Retriage),
    ];
    for is_mac in [true, false] {
        for (key, action) in keys {
            assert_eq!(of(key, false, false, false, is_mac), Some(action), "{key}");
            assert_eq!(
                of(key, true, false, false, is_mac),
                None,
                "{key} under a sheet"
            );
            let in_a_field = (action != K::Hide).then_some(action);
            assert_eq!(
                of(key, false, true, false, is_mac),
                in_a_field,
                "{key} in a text field"
            );
            let in_the_note = match action {
                K::Save => Some(K::SaveNote),
                K::OpenPosting | K::CopyDetails => Some(action),
                _ => None,
            };
            assert_eq!(
                of(key, false, true, true, is_mac),
                in_the_note,
                "{key} in the note"
            );
        }
        assert_eq!(of("secondary-shift-s", false, false, false, is_mac), None);
        assert_eq!(of("secondary-x", false, false, false, is_mac), None);
    }
    let plain = Keystroke::parse("s").unwrap();
    assert_eq!(
        K::of(&plain, WindowKeyFocus::default(), false, false),
        None,
        "a letter alone is text"
    );
}

#[gpui_kit::test]
async fn the_answer_to_would_you_apply_is_asked_for_its_reason_and_written_once(
    cx: &mut TestAppContext,
) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.click("jobs.detail.would_apply.no", cx);
    d.says(&["No: what kept it from a yes?", "No reason", "Cancel"], cx);
    assert!(d.is_disabled("jobs.detail.would_apply.yes", cx));
    d.click("jobs.detail.would_apply.cancel", cx);
    d.never_says(&["what kept it from a yes?"], cx);
    assert!(
        d.list.calls_to("audit answer").is_empty(),
        "nothing is written until the reason is given"
    );

    d.click("jobs.detail.would_apply.no", cx);
    d.click("jobs.detail.would_apply.reason.none", cx);
    d.until_says("Answered: no", cx).await;
    assert_eq!(d.list.calls_to("audit answer").len(), 1);
    for id in ["yes", "maybe", "no"] {
        let id = SharedString::from(format!("jobs.detail.would_apply.{id}"));
        assert_eq!(
            d.act(cx, |window, _| window.find(id.clone()).disabled()),
            Some(true),
            "{id}"
        );
    }
}

#[gpui_kit::test]
async fn a_note_is_written_on_leaving_it_and_its_text_survives_another_selection(
    cx: &mut TestAppContext,
) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({})), job(&ROLES[1])], cx).await;
    d.list.echo_note_writes(A);
    d.click("jobs.note.add", cx);
    d.act(cx, |_, _| {});
    d.says(&["Private note", "0 / 2000"], cx);
    assert!(d.is_disabled("jobs.note.save", cx));
    d.act(cx, |window, cx| window.input("ask about the rota", cx));
    d.says(&["18 / 2000"], cx);
    d.press("secondary-s", cx);
    d.until("the note", cx, |_| d.list.calls_to("jobs note").len() == 1)
        .await;
    assert!(d.list.calls_to("jobs note")[0].contains("ask about the rota"));
    assert!(
        d.list.calls_to("jobs mark").is_empty(),
        "in the note the key saves the note, not the job"
    );
    d.until_says("Saved", cx).await;

    d.act(cx, |window, cx| window.input(" again", cx));
    d.select(Some(B), cx).await;
    d.until("the second note", cx, |_| {
        d.list.calls_to("jobs note").len() == 2
    })
    .await;
    assert!(d.list.calls_to("jobs note")[1].contains("ask about the rota again"));
    d.never_says(&["ask about the rota"], cx);
}

#[gpui_kit::test]
async fn a_note_that_was_not_written_keeps_its_text(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.click("jobs.note.add", cx);
    d.act(cx, |_, _| {});
    d.act(cx, |window, cx| window.input("keep me", cx));
    d.click("jobs.note.save", cx);
    let model = d.app.models.jobs.clone();
    d.until("the failure", cx, |cx| {
        model.read(cx).action_error().is_some()
    })
    .await;
    assert_eq!(
        model
            .read_with(cx, |m, _| m.note_drafts().get(A).cloned())
            .as_deref(),
        Some("keep me")
    );
    d.says(&["7 / 2000", "Save Note"], cx);
}

#[gpui_kit::test]
async fn a_note_over_the_limit_counts_bytes_and_cannot_be_saved(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.click("jobs.note.add", cx);
    d.act(cx, |_, _| {});
    let text = "é".repeat(1_001);
    d.act(cx, |window, cx| window.input(&text, cx));
    d.says(&["2002 / 2000"], cx);
    assert!(d.is_disabled("jobs.note.save", cx));
    d.press("secondary-s", cx);
    assert!(d.list.calls_to("jobs note").is_empty());
}

#[gpui_kit::test]
async fn another_posting_of_the_role_opens_from_the_detail(cx: &mut TestAppContext) {
    in_own_process!();
    let mut other = job(&ROLES[0]);
    other["key"] = json!("fx:alpha:9");
    let d = Detail::new(&[posted(&json!({})), other], cx).await;
    d.says(&["Also posted", "same company and title"], cx);
    d.click("jobs.detail.posting.fx:alpha:9", cx);
    assert_eq!(
        d.app
            .models
            .jobs
            .read_with(cx, |m, _| m.selection().map(str::to_owned))
            .as_deref(),
        Some("fx:alpha:9")
    );
}

#[gpui_kit::test]
async fn the_description_folds_and_copies(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.click("jobs.detail.description.copy", cx);
    d.says(&["Copied"], cx);
    let copied = cx
        .update(|cx| cx.read_from_clipboard())
        .and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("A made-up posting."));
    d.click("jobs.detail.description.toggle", cx);
    d.never_says(&["A made-up posting."], cx);
}

/// The button is there only once the header is off the screen, and it brings the header back.
#[gpui_kit::test]
async fn back_to_top_shows_below_the_header_and_returns_to_it(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::sized((820., 520.), &[full()], cx).await;
    assert!(!d.shows("jobs.detail.back_to_top", cx));
    let down = ScrollDelta::Pixels(point(px(0.), px(-1500.)));
    d.act(cx, |window, cx| {
        window.scroll("jobs.detail.content", down, cx)
    });
    d.act(cx, |_, _| {});
    assert!(d.shows("jobs.detail.back_to_top", cx));
    assert!(!d.shows("jobs.detail.title", cx));
    d.click("jobs.detail.back_to_top", cx);
    d.act(cx, |_, _| {});
    assert!(d.shows("jobs.detail.title", cx));
    assert!(!d.shows("jobs.detail.back_to_top", cx));
}

#[gpui_kit::test]
async fn in_a_narrow_pane_the_actions_keep_to_the_card(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::sized((420., 520.), &[full()], cx).await;
    d.act(cx, |_, _| {});
    d.act(cx, |window, _| {
        let card = window.find("jobs.detail.header").bounds();
        for id in [
            "jobs.detail.open",
            "jobs.detail.apply_form",
            "jobs.detail.applied",
            "jobs.detail.more",
        ] {
            let button = window.find(id).bounds();
            assert!(
                button.right() <= card.right(),
                "{id}: {button:?} runs out of {card:?}"
            );
        }
    });
}

#[test]
fn a_factor_says_what_it_did_to_the_score() {
    let factor = |value: Value| -> ScoreFactor {
        let job: Job = serde_json::from_value(posted(&json!({"score_factors": [value]}))).unwrap();
        job.ranking_breakdown().unwrap().factors[0].clone()
    };
    let fresh = |fields: Value| {
        let mut f = json!({"name": "fresh", "value": 0.62, "weight": 0, "known": false});
        f.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        factor(f)
    };
    let flat = "age unknown: ×0.62 held flat; this employer closes postings by application cap, not by age";
    assert_eq!(
        factor_base_note(&fresh(json!({"note": "age_neutral"})), false),
        flat
    );
    assert_eq!(
        factor_base_note(&fresh(json!({"known": true})), false),
        "age unknown: held at the floor"
    );
    let assumed = "age unknown: ×0.62 assumed from when Vani first saw it";
    assert_eq!(factor_base_note(&fresh(json!({})), false), assumed);
    assert_eq!(
        factor_base_note(&fresh(json!({"known": true})), true),
        "lowers the score"
    );
    let gate = factor(json!({"name": "gate", "value": 1, "weight": 0, "known": true}));
    assert_eq!(factor_base_note(&gate, true), "no effect");
}

#[test]
fn a_keyword_says_where_it_was_found() {
    let k: JobKeyword = serde_json::from_value(
        json!({"term": "Go", "cat": "lang", "n": 1, "target": true, "gap": true}),
    )
    .unwrap();
    assert_eq!(
        keyword_help(&k),
        "lang: mentioned 1 time; your target summary names it; DevPrism found it missing or weak in your knowledge base"
    );
    assert_eq!(
        keyword_tone(&k),
        SemanticTone::Warning,
        "a gap is said before a target"
    );
}
