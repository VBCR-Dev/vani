use std::cell::Cell;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, div,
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

/// The main window's own arrangement, with nothing focused: the key going up is still heard.
#[gpui_kit::test]
async fn a_key_pressed_again_at_once_acts_again_with_nothing_focused(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    cx.update(install);
    let (window, _) = app
        .window((320., 200.), cx, |window, cx| {
            let field = cx.new(|cx| InputState::new(window, cx));
            cx.new(|_| Page(field))
        })
        .await;
    let taken = Rc::<Cell<usize>>::default();
    let count = Rc::clone(&taken);
    let _monitor = act(window, cx, |window, cx| {
        let matches = |key: &Keystroke, _| (key.key == "u").then_some(());
        WindowKeyDownMonitor::new(window, cx, matches, move |(), _, _| {
            count.set(count.get() + 1)
        })
    });
    act(window, cx, |window, cx| window.blur(cx));
    for presses in 1..=3 {
        // Down, then up.
        act(window, cx, |window, cx| window.press("u", cx));
        assert_eq!(taken.get(), presses);
    }
    // Held.
    for _ in 0..3 {
        act(window, cx, |window, cx| window.key_down("u", true, cx));
    }
    assert_eq!(taken.get(), 4);
}

/// The key's own action may take away what had the focus, as hiding a role does its Hide button.
#[gpui_kit::test]
async fn a_key_that_removed_the_focused_element_is_heard_going_up(cx: &mut TestAppContext) {
    struct Rows(gpui_kit::FocusHandle, usize);
    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .children((self.1 == 0).then(|| div().size(gpui_kit::px(20.)).track_focus(&self.0)))
        }
    }
    let app = TestApp::new(cx).await;
    cx.update(install);
    let (window, rows) = app
        .window((320., 200.), cx, |_, cx| {
            cx.new(|cx| Rows(cx.focus_handle(), 0))
        })
        .await;
    let taken = rows.clone();
    let _monitor = act(window, cx, |window, cx| {
        let focus = rows.read(cx).0.clone();
        window.focus(&focus, cx);
        let matches = |key: &Keystroke, _| (key.key == "u").then_some(());
        WindowKeyDownMonitor::new(window, cx, matches, move |(), _, cx| {
            taken.update(cx, |rows, cx| {
                rows.1 += 1;
                cx.notify();
            })
        })
    });
    for presses in 1..=3 {
        act(window, cx, |window, cx| window.key_down("u", false, cx));
        act(window, cx, |window, cx| window.key_up("u", cx));
        assert_eq!(rows.read_with(cx, |rows, _| rows.1), presses);
    }
}

/// A Mac does not tell that a key went up while Cmd is down, but tells a held key from one pressed again.
#[gpui_kit::test]
fn what_the_system_says_of_a_repeat_is_believed(cx: &mut TestAppContext) {
    let key = Keystroke::parse("cmd-backspace").unwrap();
    cx.update(|cx| {
        for told in [false, false, true, false] {
            assert_eq!(is_repeat(&key, Some(told), cx), told);
        }
    });
}
