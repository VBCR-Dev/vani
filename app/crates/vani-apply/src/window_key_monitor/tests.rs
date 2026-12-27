use std::cell::Cell;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, div,
};

use super::*;
use crate::test_app::{TestApp, act};

struct Page(Entity<InputState>);

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(Input::new(&self.0).id("field"))
    }
}

#[gpui_kit::test]
async fn a_key_is_taken_once_and_yields_to_text(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, _) = app
        .window((820., 520.), cx, |window, cx| {
            let field = cx.new(|cx| InputState::new(window, cx));
            cx.new(|_| Page(field))
        })
        .await;
    let taken = Rc::<Cell<usize>>::default();
    let count = Rc::clone(&taken);
    let monitor = act(window, cx, |window, cx| {
        WindowKeyDownMonitor::new(
            window,
            cx,
            |key, focus| (key.key == "u" && !focus.text_editing && !focus.sheet).then_some(()),
            move |(), _, _| count.set(count.get() + 1),
        )
    });
    // A held key arrives again and again.
    for _ in 0..3 {
        act(window, cx, |window, cx| window.press("u", cx));
    }
    assert_eq!(taken.get(), 1);
    act(window, cx, |_, cx| key_released(cx));
    act(window, cx, |window, cx| window.press("u", cx));
    assert_eq!(taken.get(), 2);
    cx.executor().advance_clock(REPEAT_GAP);
    act(window, cx, |window, cx| window.press("u", cx));
    assert_eq!(taken.get(), 3);
    act(window, cx, |window, cx| window.press("i", cx));
    assert_eq!(taken.get(), 3);

    act(window, cx, |window, cx| window.click("field", cx));
    act(window, cx, |_, cx| key_released(cx));
    act(window, cx, |window, cx| window.press("u", cx));
    assert_eq!(taken.get(), 3, "the text field keeps its keys");

    act(window, cx, |window, cx| window.blur(cx));
    drop(monitor);
    act(window, cx, |window, cx| window.press("u", cx));
    assert_eq!(taken.get(), 3, "a monitor that is gone takes nothing");
}

#[gpui_kit::test]
fn shortcuts_are_shown_as_the_system_writes_them(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let shown = shortcut_text("secondary-q", cx);
        assert!(["⌘Q", "Ctrl+Q"].contains(&shown.as_str()), "{shown}");
        assert_eq!(shortcut_text("no-such-key-", cx), "no-such-key-");
        // Refused with a line on stderr, never a panic.
        bind_key("secondary-", crate::vani_apply_app::Quit, None, cx);
        bind_key("secondary-q", crate::vani_apply_app::Quit, Some("&&"), cx);
    });
}
