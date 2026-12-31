//! The pane and its two sheets. The rules of an answer are tested in the kit (`editing`), the writes in `app_model`.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, MouseButton, TestAppContext};
use vani_kit::bank::FieldKind;

use super::*;
use crate::jobs_fixture::eventually;
use crate::settings_view::fixture::*;
use crate::test_app::{TestApp, act, shows, until_shown};

async fn open(
    answers: &[Answer],
    cx: &mut TestAppContext,
) -> (TestApp, AnyWindowHandle, Entity<AnswersView>) {
    let app = TestApp::new(cx).await;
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
    let (window, view) = app
        .window((1000., 700.), cx, |window, cx| {
            cx.new(|cx| AnswersView::new(window, cx))
        })
        .await;
    // The columns take the width the first draw measured.
    act(window, cx, |_, _| {});
    (app, window, view)
}

fn sample() -> Vec<Answer> {
    let mut city = answer(
        "city",
        FieldKind::Text,
        &["Exampleton"],
        Sensitivity::Standard,
    );
    city.labels.push("current town".into());
    let mut essay = answer(
        "why us",
        FieldKind::Textarea,
        &["Long words"],
        Sensitivity::Standard,
    );
    essay.review = true;
    let gender = answer(
        "gender",
        FieldKind::Select,
        &["Private word"],
        Sensitivity::SelfID,
    );
    vec![city, essay, gender]
}

fn shown(view: &Entity<AnswersView>, cx: &TestAppContext) -> Vec<String> {
    view.read_with(cx, |v, cx| {
        v.table
            .read(cx)
            .delegate()
            .rows
            .iter()
            .map(|a| a.key.clone())
            .collect()
    })
}

fn select(
    view: &Entity<AnswersView>,
    rows: &[usize],
    window: AnyWindowHandle,
    cx: &mut TestAppContext,
) {
    let (table, rows) = (view.read_with(cx, |v, _| v.table.clone()), rows.to_vec());
    act(window, cx, |_, cx| {
        table.update(cx, |t, cx| t.set_selected_rows(rows, cx))
    });
}

#[gpui_kit::test]
async fn an_empty_bank_says_how_to_fill_it(cx: &mut TestAppContext) {
    let (_app, window, _) = open(&[], cx).await;
    let text = said(window, cx);
    assert!(
        text.contains("No answers yet") && text.contains("or add an answer here."),
        "{text}"
    );
    assert!(text.contains("0 answers · 0 KB"));
    click(window, "answers.duplicates", cx);
    click(window, "answers.delete", cx);
    assert!(
        !shows(window, "answers.duplicates.sheet", cx),
        "one needs two answers for that"
    );
}

#[gpui_kit::test]
async fn the_table_masks_self_identification_and_the_search_does_not_find_it(
    cx: &mut TestAppContext,
) {
    let (_app, window, view) = open(&sample(), cx).await;
    let text = said(window, cx);
    for words in [
        "city",
        "2 wordings",
        "Exampleton",
        "draft",
        HIDDEN_ANSWER,
        "2026-10-18",
        "3 answers",
    ] {
        assert!(text.contains(words), "{words} is not in\n{text}");
    }
    assert!(!text.contains("Private word"), "{text}");
    for (query, found) in [
        ("EXAMPLE", vec!["city"]),
        ("Current town?", vec!["city"]),
        ("gender", vec!["gender"]),
    ] {
        type_in(window, "answers.search", query, cx);
        assert_eq!(shown(&view, cx), found, "{query}");
    }
    type_in(window, "answers.search", "private word", cx);
    let text = said(window, cx);
    assert!(
        text.contains("No matching answers")
            && text.contains("No questions or answers match “private word”.")
    );
    click(window, "answers.clearSearch", cx);
    assert_eq!(shown(&view, cx).len(), 3);
}

#[gpui_kit::test]
async fn a_double_click_edits_and_an_answer_cannot_be_saved_empty(cx: &mut TestAppContext) {
    let (app, window, _view) = open(&sample(), cx).await;
    act(window, cx, |window, cx| {
        let row = gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|t| t.text() == "Exampleton")
            .unwrap()
            .bounds();
        press_at(window, MouseButton::Left, row.center(), 2, cx);
    });
    until_shown(window, "answers.edit.save", cx).await;
    let text = said(window, cx);
    assert!(
        text.contains(
            "Kind: text · saved 3× · filled 4× · Over 280 characters fills as a yellow draft."
        ),
        "{text}"
    );
    click(window, "answers.edit.wordings", cx);
    assert!(said(window, cx).contains("current town"));
    act(window, cx, |window, cx| {
        window.click("answers.edit.text", cx);
        window.press("secondary-a", cx);
        window.press("backspace", cx);
    });
    click(window, "answers.edit.save", cx);
    until_shown(window, "answers.edit.error", cx).await;
    act(window, cx, |window, cx| {
        window.click("answers.edit.text", cx);
        window.input("Sampleton", cx);
    });
    click(window, "answers.edit.save", cx);
    let model = app.models.app.clone();
    eventually(cx, "the edit", |cx| {
        model.read(cx).answers().any(|a| a.value == ["Sampleton"])
    })
    .await;
    until_gone(window, "answers.edit.save", cx).await;
}

fn press_at(
    window: &mut Window,
    button: MouseButton,
    position: gpui_kit::Point<Pixels>,
    times: usize,
    cx: &mut App,
) {
    use gpui_kit::{MouseDownEvent, MouseUpEvent, PlatformInput};
    for click_count in 1..=times {
        let modifiers = Default::default();
        let down = MouseDownEvent {
            button,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        let up = MouseUpEvent {
            button,
            position,
            modifiers,
            click_count,
        };
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    }
}

#[gpui_kit::test]
async fn return_edits_the_selected_row_and_a_hidden_answer_waits_for_show(cx: &mut TestAppContext) {
    let (_app, window, view) = open(&sample(), cx).await;
    let row = shown(&view, cx).iter().position(|k| k == "gender").unwrap();
    select(&view, &[row], window, cx);
    act(window, cx, |window, cx| {
        view.update(cx, |v, cx| v.edit_selected(window, cx))
    });
    until_shown(window, "answers.edit.hidden", cx).await;
    assert!(!shows(window, "answers.edit.text", cx));
    assert!(!said(window, cx).contains("Private word"));
    click(window, "answers.edit.save", cx);
    assert!(
        shows(window, "answers.edit.show", cx),
        "a hidden answer is not saved"
    );
    click(window, "answers.edit.show", cx);
    assert!(shows(window, "answers.edit.text", cx));
}

#[gpui_kit::test]
async fn the_selection_is_deleted_once_the_owner_says_so(cx: &mut TestAppContext) {
    let (app, window, view) = open(&sample(), cx).await;
    select(&view, &[0, 1], window, cx);
    click(window, "answers.delete", cx);
    let feedback = app.models.feedback.clone();
    let asked = feedback.read_with(cx, |f, _| {
        f.pending_confirmation()
            .map(|p| (p.title.clone(), p.message.clone()))
    });
    let (title, message) = asked.unwrap();
    assert_eq!(title, "Delete 2 answers?");
    assert_eq!(
        message,
        "The next form will leave these questions blank until you answer them again."
    );
    assert_eq!(shown(&view, cx).len(), 3);
    feedback
        .update(cx, |f, cx| f.confirm_pending(cx))
        .unwrap()
        .await;
    assert_eq!(shown(&view, cx).len(), 1);
    view.read_with(cx, |v, cx| assert!(v.selection(cx).is_empty()));
}

#[gpui_kit::test]
async fn a_menu_deletes_the_answer_it_was_opened_on_when_the_rows_move(cx: &mut TestAppContext) {
    let (app, window, view) = open(&sample(), cx).await;
    let at = |words: &'static str, cx: &mut TestAppContext| {
        act(window, cx, |window, _| {
            gpui_kit::base::test_support::texts(window)
                .iter()
                .find(|t| t.text() == words)
                .unwrap()
                .bounds()
                .center()
        })
    };
    let row = at("gender", cx);
    act(window, cx, |window, cx| {
        press_at(window, MouseButton::Right, row, 1, cx)
    });
    // A browser saves an answer that sorts first.
    let store = app
        .models
        .app
        .read_with(cx, |m, _| m.store().unwrap().clone());
    let new = answer("age", FieldKind::Text, &["x"], Sensitivity::Standard);
    store
        .update(|bank| {
            bank.answers.insert(new.key.clone(), new.clone());
            Ok(())
        })
        .unwrap();
    app.models.app.update(cx, |m, cx| m.reload(cx)).await;
    assert_eq!(shown(&view, cx), ["age", "city", "gender", "why us"]);

    // The menu's "Delete" is the last: the toolbar has one too.
    let delete = act(window, cx, |window, _| {
        use gpui_kit::test::TestQueryExt as _;
        let elements = window.elements();
        elements
            .iter()
            .rfind(|e| e.label() == Some("Delete"))
            .unwrap()
            .bounds()
            .center()
    });
    act(window, cx, |window, cx| {
        press_at(window, MouseButton::Left, delete, 1, cx)
    });
    let feedback = app.models.feedback.clone();
    feedback
        .update(cx, |f, cx| f.confirm_pending(cx))
        .unwrap()
        .await;
    assert_eq!(shown(&view, cx), ["age", "city", "why us"]);
}

#[gpui_kit::test]
async fn an_answer_is_added_by_return_and_a_secret_is_not(cx: &mut TestAppContext) {
    let (app, window, _view) = open(&[], cx).await;
    click(window, "answers.add", cx);
    act(window, cx, |_, _| {});
    assert!(said(window, cx).contains("the extension also learns other wordings when you submit."));
    // The cursor is in the question.
    act(window, cx, |window, cx| window.input("Password", cx));
    assert!(said(window, cx).contains(&vani_kit::editing::EditError::Secret.to_string()));
    act(window, cx, |window, cx| window.press("enter", cx));
    type_in(window, "answers.add.question", "Gender", cx);
    assert!(
        said(window, cx).contains(
            "Self-identification: saved, but filled only after you turn it on in Settings."
        )
    );
    type_in(window, "answers.add.question", "Notice period", cx);
    act(window, cx, |window, cx| window.press("enter", cx));
    until_shown(window, "answers.add.sheet.error", cx).await;
    act(window, cx, |window, cx| {
        window.click("answers.add.text", cx);
        window.input("Two weeks", cx);
        window.click("answers.add.question", cx);
        window.press("enter", cx);
    });
    let model = app.models.app.clone();
    eventually(cx, "the answer", |cx| {
        model.read(cx).answers().any(|a| a.key == "notice period")
    })
    .await;
    model.read_with(cx, |m, _| assert_eq!(m.answers().count(), 1));
}

#[gpui_kit::test]
async fn a_question_another_row_answers_is_offered_as_its_wording(cx: &mut TestAppContext) {
    let (app, window, _view) = open(
        &[answer(
            "linkedin profile",
            FieldKind::Url,
            &["https://x.example"],
            Sensitivity::Standard,
        )],
        cx,
    )
    .await;
    click(window, "answers.add", cx);
    act(window, cx, |_, _| {});
    act(window, cx, |window, cx| window.input("LinkedIn URL", cx));
    let text = said(window, cx);
    assert!(
        text.contains("“linkedin profile” already answers this question."),
        "{text}"
    );
    click(window, "answers.add.wording", cx);
    let model = app.models.app.clone();
    eventually(cx, "the wording", |cx| {
        model
            .read(cx)
            .answers()
            .next()
            .is_some_and(|a| a.labels.len() == 2)
    })
    .await;
}

#[gpui_kit::test]
async fn a_store_that_cannot_be_read_disables_the_changes(cx: &mut TestAppContext) {
    let app = TestApp::over(
        |dir| std::fs::write(dir.join("bank.json"), "{").unwrap(),
        cx,
    )
    .await;
    assert!(
        app.models
            .app
            .read_with(cx, |m, _| m.store_error().is_some())
    );
    let (window, _) = app
        .window((1000., 700.), cx, |window, cx| {
            cx.new(|cx| AnswersView::new(window, cx))
        })
        .await;
    assert!(
        !said(window, cx).contains("No answers yet"),
        "an unread bank is not an empty one"
    );
    click(window, "answers.add", cx);
    click(window, "answers.draft", cx);
    act(window, cx, |_, _| {});
    assert!(!shows(window, "answers.add.save", cx));
}

#[gpui_kit::test]
async fn every_dialog_and_control_the_demo_drives_has_its_name(cx: &mut TestAppContext) {
    use vani_kit::demo_catalog::DemoCatalog;
    let catalog = DemoCatalog::current();
    let (_app, window, _view) = open(&sample(), cx).await;
    for id in [
        "answers.delete",
        "answers.add",
        "answers.draft",
        "answers.duplicates",
    ] {
        assert!(
            catalog.surface(id).is_some() || catalog.control(id).is_some(),
            "{id}"
        );
        assert!(shows(window, id, cx), "{id}");
    }
}
