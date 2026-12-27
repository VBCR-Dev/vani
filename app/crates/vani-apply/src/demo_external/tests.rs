use gpui_kit::TestAppContext;

use super::*;

#[gpui_kit::test]
fn the_newest_events_are_kept_and_cut(cx: &mut TestAppContext) {
    cx.update(|cx| {
        assert!(DemoEvents::events(cx).is_empty());
        for n in 0..DemoEvents::LIMIT + 5 {
            DemoEvents::note("open", &format!("{n} {}", "é".repeat(1000)), cx);
        }
        let events = DemoEvents::events(cx);
        assert_eq!(events.len(), DemoEvents::LIMIT);
        assert_eq!((events[0].seq, events.last().unwrap().seq), (6, 55));
        assert!(events[0].detail.starts_with("5 é"));
        assert_eq!(events[0].detail.chars().count(), DemoEvents::MAX_DETAIL);
    });
}
