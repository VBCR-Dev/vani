//! Ports the provider case of ModelSettingsViewTests; what a draft becomes is tested in the kit (`provider_draft`).

use std::cell::RefCell;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};

use super::*;
use crate::model_work::Ending;
use crate::responsive_layout::open_sheet;
use crate::settings_view::fixture::{click, said, type_in, until_gone};
use crate::test_app::{TestApp, act, shows};

struct Page;
impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// What the sheet asked to save, each with the end that answers it.
type Asked = Rc<RefCell<Vec<(ProviderDraft, String, Ending<Option<UserFacingError>>)>>>;

async fn open(
    app: &TestApp,
    draft: ProviderDraft,
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<ProviderEditorSheet>, Asked) {
    let (window, _) = app.window((820., 900.), cx, |_, cx| cx.new(|_| Page)).await;
    let asked = Asked::default();
    let into = Rc::clone(&asked);
    let sheet = act(window, cx, |window, cx| {
        let save = move |draft: ProviderDraft, key: String, _: &mut App| {
            let (saving, end) = Completion::pending();
            into.borrow_mut().push((draft, key, end));
            saving
        };
        let sheet =
            cx.new(|cx| ProviderEditorSheet::new(draft, vec!["taken".into()], save, window, cx));
        open_sheet(&sheet, window, cx);
        sheet
    });
    act(window, cx, |_, _| {});
    (window, sheet, asked)
}

#[gpui_kit::test]
async fn a_provider_is_checked_as_it_is_typed_and_saved_by_return(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, sheet, asked) = open(&app, ProviderDraft::new(), cx).await;
    assert!(said(window, cx).contains("Give the provider a name."));
    // The cursor is in the name.
    act(window, cx, |window, cx| window.input("Taken", cx));
    assert!(said(window, cx).contains("A provider with the ID “taken” already exists."));
    act(window, cx, |window, cx| window.press("enter", cx));
    assert!(
        asked.borrow().is_empty(),
        "Return does not save what has a problem"
    );
    type_in(window, "settings.models.provider.name", "My Gateway", cx);
    type_in(
        window,
        "settings.models.provider.address",
        "https://gw.example.com/v1",
        cx,
    );
    type_in(window, "settings.models.provider.key", "sk-hidden", cx);
    assert!(!said(window, cx).contains("sk-hidden"));
    click(window, "settings.models.provider.advanced", cx);
    let derived = sheet.read_with(cx, |s, cx| {
        s.custom_id
            .read(cx)
            .presentation()
            .placeholder()
            .to_string()
    });
    assert_eq!(derived, "my-gateway");
    act(window, cx, |window, cx| {
        window.click("settings.models.provider.name", cx);
        window.press("enter", cx);
        // A second time while it is being saved.
        window.press("enter", cx);
    });
    assert_eq!(asked.borrow().len(), 1);
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(
        shows(window, "settings.models.provider.name", cx),
        "it stays while it saves"
    );

    let (draft, key, end) = asked.borrow_mut().pop().unwrap();
    assert_eq!(
        (draft.id().as_str(), key.as_str()),
        ("my-gateway", "sk-hidden")
    );
    end.finish(Some(UserFacingError::new(
        "The address was refused.",
        None,
        false,
        None,
    )));
    act(window, cx, |_, _| {});
    assert!(shows(window, "settings.models.provider.problem", cx));
    click(window, "settings.models.provider.save", cx);
    let (_, _, end) = asked.borrow_mut().pop().unwrap();
    end.finish(None);
    act(window, cx, |_, _| {});
    until_gone(window, "settings.models.provider.name", cx).await;
    assert!(
        sheet.read_with(cx, |s, cx| s.key.read(cx).value().is_empty()),
        "no copy of the key stays"
    );
}

#[gpui_kit::test]
async fn a_template_fills_the_form_and_a_server_without_a_key_asks_for_none(
    cx: &mut TestAppContext,
) {
    let app = TestApp::new(cx).await;
    let (window, sheet, _) = open(&app, ProviderDraft::new(), cx).await;
    assert!(shows(window, "settings.models.provider.key", cx));
    act(window, cx, |window, cx| {
        sheet.update(cx, |sheet, cx| {
            sheet.apply(ProviderDraftTemplate::Ollama, window, cx)
        });
    });
    sheet.read_with(cx, |s, cx| {
        assert_eq!(s.address.read(cx).value(), s.draft.base_url.as_str());
        assert!(!s.draft.base_url.is_empty() && !s.draft.needs_key);
    });
    assert!(!shows(window, "settings.models.provider.key", cx));
    click(window, "settings.models.provider.needs_key", cx);
    assert!(shows(window, "settings.models.provider.key", cx));
}
