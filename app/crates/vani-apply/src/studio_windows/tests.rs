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
