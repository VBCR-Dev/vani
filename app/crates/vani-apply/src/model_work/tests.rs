use std::cell::Cell;
use std::time::Duration;

use gpui_kit::TestAppContext;
use serde_json::json;

use super::*;
use crate::jobs_fixture::wait_for_processes;

struct Counter(usize);

/// A view that goes away must not leave a save half done.
#[gpui_kit::test]
async fn work_goes_on_when_nobody_waits_for_it(cx: &mut TestAppContext) {
    let m = cx.new(|_| Counter(0));
    let step = |m: &mut Counter, cx: &mut Context<Counter>| {
        m.0 += 1;
        run(cx, async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            this.update(cx, |m, _| m.0 += 1).is_ok()
        })
    };
    drop(m.update(cx, step));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(m.read_with(cx, |m, _| m.0), 2);
    assert!(m.update(cx, step).await);
    assert_eq!(m.read_with(cx, |m, _| m.0), 4);
}

#[gpui_kit::test]
async fn a_completion_gives_its_result_whether_it_ends_before_or_after_it_is_awaited(
    cx: &mut TestAppContext,
) {
    assert_eq!(Completion::ready(3).await, 3);
    let (done, end) = Completion::pending();
    cx.update(|cx| run_app(cx, async move |_| end.finish(4)));
    assert_eq!(done.await, 4);
}

#[gpui_kit::test]
async fn an_inbox_keeps_the_order_and_what_came_before_its_reader(cx: &mut TestAppContext) {
    wait_for_processes(cx);
    let inbox = Inbox::default();
    inbox.put(0);
    let into = inbox.clone();
    let sender = std::thread::spawn(move || (1..50).for_each(|n| into.put(n)));
    for n in 0..50 {
        assert_eq!(inbox.next().await, n);
    }
    sender.join().unwrap();
    assert_eq!(inbox.take(), None);
}

#[gpui_kit::test]
async fn settings_are_written_in_the_order_they_were_set(cx: &mut TestAppContext) {
    wait_for_processes(cx);
    let folder = tempfile::tempdir().unwrap();
    let preferences = Preferences::new(folder.path().join("settings.json"));
    let writer = SettingsWriter::new(preferences.clone());
    cx.update(|cx| {
        for n in 0..20 {
            writer.set("n", Some(json!(n)), cx);
        }
        writer.set("gone", Some(json!(1)), cx);
        writer.set("gone", None, cx);
        writer.set("last", Some(json!(true)), cx);
    });
    let done = Cell::new(false);
    crate::jobs_fixture::eventually(cx, "the last setting", |_| {
        done.set(preferences.bool("last") == Some(true));
        done.get()
    })
    .await;
    assert_eq!(preferences.integer("n"), Some(19));
    assert_eq!(preferences.value("gone"), None);
}

/// The tests' pauses are real time: a pause that only moved the fake clock would prove nothing about a child.
#[gpui_kit::test]
async fn a_pause_is_real_time(cx: &mut TestAppContext) {
    crate::jobs_fixture::wait_for_processes(cx);
    let started = std::time::Instant::now();
    crate::jobs_fixture::pause(cx, 200).await;
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(190),
        "{:?}",
        started.elapsed()
    );
}
