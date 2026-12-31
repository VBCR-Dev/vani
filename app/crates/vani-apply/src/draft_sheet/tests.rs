//! The Draft sheet over a fake `vani draft`: from the Answers pane (empty) and from a job (prefilled).

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use serde_json::{Value, json};

use super::*;
use crate::job_detail::fixture::{Detail, in_own_process, posted};
use crate::jobs_fixture::read_json;

async fn opened(cx: &mut TestAppContext) -> Detail {
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.click("applykit.draft", cx);
    d.act(cx, |_, _| {});
    assert!(d.shows("jobs.draft.sheet", cx));
    d
}

fn type_into(d: &Detail, text: &str, cx: &mut TestAppContext) {
    d.act(cx, |window, cx| window.input(text, cx));
}

fn field(d: &Detail, id: &'static str, cx: &mut TestAppContext) -> String {
    d.act(cx, |window, _| {
        window.find(id).value().unwrap_or_default().to_owned()
    })
}

#[gpui_kit::test]
async fn a_draft_from_a_job_sends_its_posting_and_is_saved_as_an_answer(cx: &mut TestAppContext) {
    in_own_process!();
    let d = opened(cx).await;
    d.other.write("draft.json", &json!({"draft": "Because the work is close to mine.", "model": "test-model", "evidence_items": 2}));
    d.says(
        &[
            "Draft an answer",
            "How long the draft may be. From 40 to 400 words.",
        ],
        cx,
    );
    assert!(
        d.is_disabled("jobs.draft.run", cx),
        "there is no question yet"
    );
    assert!(d.is_disabled("jobs.draft.save", cx));
    type_into(&d, "Why here?", cx);
    d.click("jobs.draft.run", cx);
    d.until_says("Drafted with test-model from 2 knowledge-base entries.", cx)
        .await;
    let sent: Value = read_json(&d.other.path("draft.in"));
    let text = sent.to_string();
    for part in [
        "Why here?",
        "Alpha Labs",
        "Platform Engineer",
        "A made-up posting.",
        "180",
    ] {
        assert!(text.contains(part), "{part:?} is not in {text}");
    }
    d.click("jobs.draft.save", cx);
    d.until("the sheet to close", cx, |cx| {
        cx.global::<AppModels>()
            .app
            .read(cx)
            .answers()
            .any(|a| a.value == ["Because the work is close to mine."])
    })
    .await;
    d.until_gone("jobs.draft.sheet", cx).await;
}

#[gpui_kit::test]
async fn a_refused_draft_says_why_in_the_sheet_and_keeps_the_question(cx: &mut TestAppContext) {
    in_own_process!();
    let d = opened(cx).await;
    d.other.write(
        "draft.json",
        &json!({"error": "cap", "code": "budget_exhausted"}),
    );
    d.other.put("draft.fail", "");
    type_into(&d, "Why here?", cx);
    d.click("jobs.draft.run", cx);
    d.until_says("Today's drafting budget is spent", cx).await;
    assert!(d.is_disabled("jobs.draft.save", cx));
    assert!(
        !d.is_disabled("jobs.draft.run", cx),
        "it can be asked again"
    );
    d.click("jobs.draft.close", cx);
    d.until_gone("jobs.draft.sheet", cx).await;
}

#[gpui_kit::test]
async fn from_the_answers_pane_it_opens_empty_and_a_blank_question_drafts_nothing(
    cx: &mut TestAppContext,
) {
    in_own_process!();
    let d = Detail::unselected((820., 520.), &[posted(&json!({}))], cx).await;
    let sheet = d.act(cx, |window, cx| cx.new(|cx| DraftSheet::new(window, cx)));
    d.act(cx, |window, cx| {
        crate::responsive_layout::open_sheet(&sheet, window, cx)
    });
    d.act(cx, |_, _| {});
    assert!(d.shows("answers.draft.sheet", cx));
    assert!(
        d.shows("answers.draft.close", cx),
        "its buttons are on the screen in the smallest window"
    );
    type_into(&d, "   ", cx);
    assert!(d.is_disabled("answers.draft.run", cx));
    d.press("enter", cx);
    assert!(d.shows("answers.draft.sheet", cx), "nothing to save");
    assert_eq!(field(&d, "answers.draft.company", cx), "");
    assert!(d.other.calls().is_empty());
}

#[test]
fn every_failure_has_words_of_its_own() {
    let said = |code: &str| {
        message(&DraftReply {
            error: Some("why".into()),
            code: Some(code.into()),
            ..DraftReply::default()
        })
    };
    assert!(said("account").contains("why") && said("config").contains("why"));
    assert!(said("timeout").contains("did not answer in time"));
    assert_eq!(said("something new"), "why");
    assert_eq!(message(&DraftReply::default()), "Drafting failed.");
}
