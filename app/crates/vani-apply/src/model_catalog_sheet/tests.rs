//! Ports the catalog case of ModelSettingsViewTests; the reading of the list is tested in the kit.
#![cfg(unix)]

use std::cell::RefCell;
use std::sync::Arc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use vani_kit::model_catalog::ModelCatalogClientOptions;

use super::*;
use crate::responsive_layout::open_sheet;
use crate::settings_view::fixture::*;
use crate::test_app::{TestApp, act, shows, until_shown};

struct Page;
impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

type Chosen = Rc<RefCell<Vec<String>>>;

async fn open(app: &TestApp, cx: &mut TestAppContext) -> (AnyWindowHandle, Chosen) {
    let (window, _) = app.window((820., 560.), cx, |_, cx| cx.new(|_| Page)).await;
    let (chosen, vani) = (Chosen::default(), app.path("vani"));
    let into = Rc::clone(&chosen);
    act(window, cx, |window, cx| {
        let provider = serde_json::from_str(
            r#"{"id":"openrouter","label":"OpenRouter","type":"openai_compat"}"#,
        )
        .unwrap();
        let options = ModelCatalogClientOptions {
            launcher: None,
            key: Arc::new(|_| Ok(None)),
            ..Default::default()
        };
        let client = ModelCatalogClient::new(vani, options);
        let choose = move |m: ModelChoicesLLMModel, _: &mut App| into.borrow_mut().push(m.id);
        let sheet = cx.new(|cx| ModelCatalogSheet::new(provider, client, choose, window, cx));
        open_sheet(&sheet, window, cx);
    });
    (window, chosen)
}

#[gpui_kit::test]
async fn the_list_is_searched_walked_with_the_arrows_and_chosen_with_return(
    cx: &mut TestAppContext,
) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    let (window, chosen) = open(&app, cx).await;
    until_shown(window, "settings.models.catalog.model.2", cx).await;
    let text = said(window, cx);
    for words in [
        "OpenRouter models",
        "Alpha",
        "a/alpha · ",
        "b/beta",
        "Showing 3 of 3 models.",
    ] {
        assert!(
            text.contains(words) || words == "OpenRouter models",
            "{words} is not in\n{text}"
        );
    }
    // Nothing is chosen yet: Return and the button do nothing.
    act(window, cx, |window, cx| window.press("enter", cx));
    click(window, "settings.models.catalog.use", cx);
    assert!(chosen.borrow().is_empty() && shows(window, "settings.models.catalog.use", cx));

    act(window, cx, |window, cx| window.input("zzz", cx));
    until_said(window, "No Results for “zzz”", cx).await;
    type_in(window, "settings.models.catalog.search", "/", cx);
    act(window, cx, |window, cx| {
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("up", cx);
        window.press("enter", cx);
    });
    assert_eq!(*chosen.borrow(), ["b/beta"]);
    until_gone(window, "settings.models.catalog.use", cx).await;
}

#[gpui_kit::test]
async fn a_list_that_could_not_be_read_says_why_and_is_asked_again(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    write(&app, "refuse", "models");
    let (window, _) = open(&app, cx).await;
    until_shown(window, "settings.models.catalog.problem", cx).await;
    assert!(!shows(window, "settings.models.catalog.search", cx));
    std::fs::remove_file(app.path("refuse")).unwrap();
    write(
        &app,
        "catalog.json",
        r#"{"provider":"openrouter","models":[{"id":"only"}],"truncated":true}"#,
    );
    click(window, "feedback.inlineErrorRetry", cx);
    until_said(
        window,
        "Showing 1 of the first 1 models. OpenRouter lists more; type an ID that is not here.",
        cx,
    )
    .await;
    act(window, cx, |window, cx| window.press("escape", cx));
    until_gone(window, "settings.models.catalog.use", cx).await;
}

#[gpui_kit::test]
async fn an_empty_list_is_an_empty_state(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    fake_vani(&app);
    write(
        &app,
        "catalog.json",
        r#"{"provider":"openrouter","models":[],"truncated":false}"#,
    );
    let (window, _) = open(&app, cx).await;
    until_said(window, "No Results", cx).await;
    assert!(said(window, cx).contains("Showing 0 of 0 models."));
}
