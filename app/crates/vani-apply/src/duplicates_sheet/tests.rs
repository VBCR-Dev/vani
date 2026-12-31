//! Which answers are duplicates, and what a merge makes, are the kit's (`dedup`).

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use vani_kit::bank::{Answer, FieldKind};

use super::*;
use crate::jobs_fixture::{eventually, script};
use crate::responsive_layout::open_sheet;
use crate::settings_view::fixture::{answer, click, said, until_said};
use crate::test_app::{TestApp, act, shows};

struct Page;
impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

async fn open(
    answers: &[Answer],
    cx: &mut TestAppContext,
) -> (TestApp, AnyWindowHandle, Entity<DuplicatesSheet>) {
    let app = TestApp::new(cx).await;
    script(
        &app.path("vani"),
        "#!/bin/sh\necho '{\"error\":\"no embeddings here\"}'\nexit 1\n",
    );
    let store = app
        .models
        .app
        .read_with(cx, |m, _| m.store().unwrap().clone());
    let answers: Vec<_> = answers.iter().map(|a| (a.key.clone(), a.clone())).collect();
    store
        .update(|bank| {
            bank.answers.extend(answers);
            Ok(())
        })
        .unwrap();
    app.models.app.update(cx, |m, cx| m.reload(cx)).await;
    let (window, _) = app.window((820., 700.), cx, |_, cx| cx.new(|_| Page)).await;
    let sheet = act(window, cx, |window, cx| {
        let sheet = cx.new(|cx| DuplicatesSheet::new(window, cx));
        open_sheet(&sheet, window, cx);
        sheet
    });
    act(window, cx, |_, _| {});
    (app, window, sheet)
}

fn links() -> [Answer; 2] {
    let mut old = answer(
        "linkedin",
        FieldKind::Url,
        &["https://old.example"],
        Sensitivity::Standard,
    );
    old.updated_at = "2026-01-01T00:00:00.000Z".into();
    [
        old,
        answer(
            "linkedin profile url",
            FieldKind::Url,
            &["https://new.example"],
            Sensitivity::Standard,
        ),
    ]
}

#[gpui_kit::test]
async fn no_duplicates_is_said_and_there_is_nothing_to_merge(cx: &mut TestAppContext) {
    let (app, window, _) = open(
        &[answer(
            "city",
            FieldKind::Text,
            &["Exampleton"],
            Sensitivity::Standard,
        )],
        cx,
    )
    .await;
    let text = said(window, cx);
    assert!(text.contains("No duplicates found"), "{text}");
    // One answer has none to be like, so the embedding pass has nothing to ask.
    until_said(window, "Similar-wording grouping: available", cx).await;
    act(window, cx, |window, cx| window.press("enter", cx));
    assert!(
        app.models
            .feedback
            .read_with(cx, |f, _| f.pending_confirmation().is_none())
    );
}

#[gpui_kit::test]
async fn a_group_is_merged_as_chosen_after_the_owner_says_so(cx: &mut TestAppContext) {
    let (app, window, sheet) = open(&links(), cx).await;
    let text = said(window, cx);
    assert!(
        text.contains("linkedin  ·  linkedin profile url") && text.contains("Result: “"),
        "{text}"
    );
    // Choices made before the embedding pass ends are kept when it does.
    act(window, cx, |_, cx| {
        sheet.update(cx, |s, cx| {
            let id = s.clusters[0].id();
            s.change(
                &id,
                |c| {
                    (c.is_selected, c.survivor, c.value_from) =
                        (true, "linkedin".into(), "linkedin".into())
                },
                cx,
            );
        });
    });
    until_said(window, "Similar-wording grouping unavailable: ", cx).await;
    assert!(said(window, cx).contains("Result: “linkedin”"));
    act(window, cx, |window, cx| window.press("enter", cx));
    let (model, feedback) = (app.models.app.clone(), app.models.feedback.clone());
    let asked = feedback.read_with(cx, |f, _| {
        f.pending_confirmation()
            .map(|p| (p.title.clone(), p.message.clone()))
    });
    let (title, message) = asked.unwrap();
    assert_eq!(title, "Merge 1 group?");
    assert!(
        message.starts_with("1 row will be folded into the rows you picked and removed."),
        "{message}"
    );
    model.read_with(cx, |m, _| assert_eq!(m.answers().count(), 2));
    feedback
        .update(cx, |f, cx| f.confirm_pending(cx))
        .unwrap()
        .await;
    model.read_with(cx, |m, _| {
        let left: Vec<_> = m.answers().collect();
        assert!(
            left.len() == 1
                && left[0].key == "linkedin"
                && left[0].value == ["https://old.example"],
            "{:?}",
            left[0].key
        );
    });
    assert!(said(window, cx).contains("No duplicates found"));
}

#[gpui_kit::test]
async fn an_unticked_group_is_not_merged_and_a_failed_merge_is_said_in_the_sheet(
    cx: &mut TestAppContext,
) {
    let (app, window, sheet) = open(&links(), cx).await;
    let is_selected =
        |cx: &TestAppContext| sheet.read_with(cx, |s, _| s.choice(&s.clusters[0]).is_selected);
    let before = is_selected(cx);
    click(window, "answers.duplicates.select.0", cx);
    assert_ne!(is_selected(cx), before);
    if is_selected(cx) {
        click(window, "answers.duplicates.select.0", cx);
    }
    click(window, "answers.duplicates.merge", cx);
    let feedback = app.models.feedback.clone();
    assert!(feedback.read_with(cx, |f, _| f.pending_confirmation().is_none()));
    click(window, "answers.duplicates.select.0", cx);
    click(window, "answers.duplicates.merge", cx);
    // One of the rows goes while the question is up.
    let store = app
        .models
        .app
        .read_with(cx, |m, _| m.store().unwrap().clone());
    store
        .update(|bank| {
            bank.answers.remove("linkedin");
            Ok(())
        })
        .unwrap();
    feedback
        .update(cx, |f, cx| f.confirm_pending(cx))
        .unwrap()
        .await;
    act(window, cx, |_, _| {});
    eventually(cx, "the error", |cx| sheet.read(cx).error.is_some()).await;
    assert!(shows(window, "answers.duplicates.sheet.error", cx));
}

#[gpui_kit::test]
async fn a_self_identification_answer_stays_hidden_in_the_choices(cx: &mut TestAppContext) {
    let hidden = answer(
        "gender",
        FieldKind::Text,
        &["Private word"],
        Sensitivity::SelfID,
    );
    let (_app, _window, sheet) = open(
        &[
            hidden,
            answer(
                "city",
                FieldKind::Text,
                &[&"é".repeat(80)],
                Sensitivity::Standard,
            ),
        ],
        cx,
    )
    .await;
    sheet.read_with(cx, |s, cx| {
        let label = |key: &str, value: &str| {
            s.value_label(
                &DedupValueChoice {
                    from_key: key.into(),
                    value: vec![value.into()],
                    preselected: true,
                },
                cx,
            )
        };
        assert_eq!(
            label("gender", "Private word"),
            format!("Newest: {HIDDEN_ANSWER}  (from gender)")
        );
        assert_eq!(
            label("city", &"é".repeat(80)),
            format!("Newest: {}…  (from city)", "é".repeat(60))
        );
    });
}
