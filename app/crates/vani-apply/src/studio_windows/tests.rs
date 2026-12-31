use std::cell::Cell;

use gpui_kit::TestAppContext;

use super::*;

#[gpui_kit::test]
fn quitting_asks_once_for_the_windows_with_unsaved_edits(cx: &mut TestAppContext) {
    cx.update(|cx| {
        assert!(StudioWindows::quit_prompt(cx).is_none());
        let dirty = Rc::new(Cell::new(false));
        for (key, name) in [("fx:2", "Beta"), ("fx:1", "Alpha")] {
            let dirty = Rc::clone(&dirty);
            StudioWindows::register(key, move |_| dirty.get().then(|| name.to_owned()), cx);
        }
        assert!(
            StudioWindows::quit_prompt(cx).is_none(),
            "nothing is unsaved"
        );
        dirty.set(true);
        assert_eq!(StudioWindows::dirty_jobs(cx), ["Alpha", "Beta"]);
        let prompt = StudioWindows::quit_prompt(cx).unwrap();
        assert!(prompt.message.contains("Alpha\nBeta"), "{}", prompt.message);
        StudioWindows::forget("fx:1", cx);
        StudioWindows::forget("not there", cx);
        assert_eq!(StudioWindows::dirty_jobs(cx), ["Beta"]);
        StudioWindows::register("fx:2", |_| None, cx);
        assert!(
            StudioWindows::quit_prompt(cx).is_none(),
            "a window opened again takes the place of the old one"
        );
    });
}

#[gpui_kit::test]
async fn quitting_waits_for_every_window_to_keep_its_edits_and_not_for_ever(
    cx: &mut TestAppContext,
) {
    let calls = Rc::new(Cell::new(0));
    for key in ["fx:1", "fx:2"] {
        let calls = Rc::clone(&calls);
        let keep = move |cx: &mut App| {
            calls.update(|n| n + 1);
            run_app(cx, async |cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await
            })
        };
        cx.update(|cx| StudioWindows::keep(key, keep, cx));
    }
    let started = cx.executor().now();
    let took = |cx: &TestAppContext| cx.executor().now() - started;
    cx.update(|cx| StudioWindows::keep_all(Duration::from_secs(5), cx))
        .await;
    assert_eq!(calls.get(), 2);
    assert!(
        (1..2).contains(&took(cx).as_secs()),
        "{:?}: at once, not one after the other",
        took(cx)
    );
    // One that never ends.
    cx.update(|cx| StudioWindows::keep("fx:1", |_| Completion::pending().0, cx));
    cx.update(|cx| StudioWindows::keep_all(Duration::from_secs(5), cx))
        .await;
    assert!((6..7).contains(&took(cx).as_secs()), "{:?}", took(cx));
    for key in ["fx:1", "fx:2"] {
        cx.update(|cx| StudioWindows::forget(key, cx));
    }
    cx.update(|cx| StudioWindows::keep_all(Duration::from_secs(5), cx))
        .await;
    assert!(took(cx).as_secs() < 7, "nothing to wait for");
}
