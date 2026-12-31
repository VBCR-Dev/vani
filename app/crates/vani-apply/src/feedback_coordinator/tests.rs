//! Left out: Swift's banner that announces in a window of its own on each change; here a banner's announcement is its
//! text (`announcement_text`), and speaking it is the live region's.

use std::cell::{Cell, RefCell};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};

use super::*;
use crate::test_app::{TestApp, act, shows};

type Said = Rc<RefCell<Vec<String>>>;

struct Fixture<'a> {
    c: Entity<FeedbackCoordinator>,
    said: Said,
    cx: &'a mut TestAppContext,
}

fn coordinator(timeout_ms: u64, cx: &mut TestAppContext) -> Fixture<'_> {
    let said = Said::default();
    let heard = Rc::clone(&said);
    let announcer =
        AccessibilityAnnouncer::new(move |message, _| heard.borrow_mut().push(message.to_owned()));
    let c = cx.new(|_| FeedbackCoordinator::with(Duration::from_millis(timeout_ms), announcer));
    Fixture { c, said, cx }
}

/// An action that counts its runs.
fn counted() -> (Rc<Cell<usize>>, Action) {
    let runs = Rc::<Cell<usize>>::default();
    let count = Rc::clone(&runs);
    (
        runs,
        Rc::new(move |_| {
            count.set(count.get() + 1);
            Completion::ready(())
        }),
    )
}

fn nothing() -> Action {
    counted().1
}

fn error(message: &str) -> UserFacingError {
    UserFacingError::new(message, None, true, None)
}

impl Fixture<'_> {
    fn update<R>(
        &mut self,
        f: impl FnOnce(&mut FeedbackCoordinator, &mut Context<FeedbackCoordinator>) -> R,
    ) -> R {
        let r = self.c.update(self.cx, f);
        self.cx.run_until_parked();
        r
    }

    fn see<R>(&self, f: impl FnOnce(&FeedbackCoordinator) -> R) -> R {
        self.c.read_with(self.cx, |c, _| f(c))
    }

    fn toast(&self) -> Option<String> {
        self.see(|c| c.current_toast().map(|t| t.message.clone()))
    }

    fn alert(&self) -> Option<String> {
        self.see(|c| c.current_alert().map(|a| a.message.clone()))
    }

    fn waiting(&self) -> Vec<String> {
        self.see(|c| {
            c.pending_alerts()
                .iter()
                .map(|a| a.message.clone())
                .collect()
        })
    }

    fn pass(&mut self, milliseconds: u64) {
        self.cx
            .executor()
            .advance_clock(Duration::from_millis(milliseconds));
        self.cx.run_until_parked();
    }
}

// MARK: Confirmations

#[gpui_kit::test]
fn a_confirmed_action_runs_once(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let (runs, action) = counted();
    f.update(|c, cx| c.confirm("Remove Key?", "Deletes the key.", "Remove Key", action, cx));
    let request = f.see(|c| c.pending_confirmation().cloned()).unwrap();
    assert_eq!(
        (request.title.as_str(), request.confirm_label.as_str()),
        ("Remove Key?", "Remove Key")
    );
    f.update(|c, cx| drop(c.confirm_pending(cx)));
    assert!(f.see(|c| c.pending_confirmation().is_none()));
    assert!(f.update(|c, cx| c.perform_confirmed(&request, cx).is_none()));
    assert_eq!(runs.get(), 1);
}

#[gpui_kit::test]
fn a_cancelled_action_does_not_run(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let (runs, action) = counted();
    f.update(|c, cx| c.confirm("Clear reading?", "", "Clear Reading", action, cx));
    f.update(FeedbackCoordinator::cancel_pending);
    assert!(f.see(|c| c.pending_confirmation().is_none()));
    assert!(f.update(|c, cx| c.confirm_pending(cx).is_none()));
    assert_eq!(runs.get(), 0);
}

#[gpui_kit::test]
fn a_confirm_that_lands_after_the_dialog_closed_still_counts(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let (runs, action) = counted();
    f.update(|c, cx| {
        c.confirm(
            "Exclude Acme?",
            "Hides roles.",
            "Exclude Company",
            action,
            cx,
        )
    });
    let request = f.see(|c| c.pending_confirmation().cloned()).unwrap();
    f.update(FeedbackCoordinator::cancel_pending);
    f.update(|c, cx| drop(c.perform_confirmed(&request, cx)));
    assert_eq!(runs.get(), 1);
}

/// The action may ask again: the coordinator is free while it runs.
#[gpui_kit::test]
fn an_action_can_use_the_coordinator(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let c = f.c.clone();
    let action: Action = Rc::new(move |cx| {
        c.update(cx, |c, cx| c.show_undo("Deleted.", nothing(), cx));
        Completion::ready(())
    });
    f.update(|c, cx| c.confirm("Delete?", "", "Delete", action, cx));
    f.update(|c, cx| drop(c.confirm_pending(cx)));
    assert_eq!(f.toast().as_deref(), Some("Deleted."));
}

// MARK: Undo

#[gpui_kit::test]
fn undo_runs_its_action_and_ends_the_timer(cx: &mut TestAppContext) {
    let mut f = coordinator(120, cx);
    let (runs, undo) = counted();
    f.update(|c, cx| c.show_undo("Removed “jobs.lever.co” from disabled sites.", undo, cx));
    assert_eq!(
        f.toast().as_deref(),
        Some("Removed “jobs.lever.co” from disabled sites.")
    );
    f.update(|c, cx| drop(c.perform_undo(cx)));
    assert_eq!((f.toast(), runs.get()), (None, 1));
    f.pass(60_000);
    assert_eq!((f.toast(), runs.get()), (None, 1));
    assert!(f.update(|c, cx| c.perform_undo(cx).is_none()));
}

#[gpui_kit::test]
fn a_toast_goes_after_its_time_without_undoing(cx: &mut TestAppContext) {
    let mut f = coordinator(60, cx);
    let (runs, undo) = counted();
    f.update(|c, cx| c.show_undo("Excluded “Acme”.", undo, cx));
    f.pass(59);
    assert!(f.toast().is_some());
    f.pass(1);
    assert_eq!((f.toast(), runs.get()), (None, 0));
}

#[gpui_kit::test]
fn toasts_wait_for_each_other_and_are_announced_when_they_show(cx: &mut TestAppContext) {
    let mut f = coordinator(10_000, cx);
    let (first, undo_first) = counted();
    let (second, undo_second) = counted();
    f.update(|c, cx| c.show_undo("Excluded “Acme”.", undo_first, cx));
    f.update(|c, cx| c.show_undo("Second", undo_second, cx));
    let shortcut = undo_shortcut_spoken();
    assert_eq!(
        *f.said.borrow(),
        [format!("Excluded “Acme”. Undo available ({shortcut}).")]
    );
    assert_eq!(f.see(|c| c.pending_toasts().len()), 1);
    f.update(FeedbackCoordinator::dismiss_toast);
    assert_eq!(f.toast().as_deref(), Some("Second"));
    assert_eq!(
        f.said.borrow()[1],
        format!("Second. Undo available ({shortcut}).")
    );
    f.update(|c, cx| drop(c.perform_undo(cx)));
    assert_eq!(
        (f.toast(), first.get(), second.get(), f.said.borrow().len()),
        (None, 0, 1, 2)
    );
}

#[gpui_kit::test]
fn hover_and_focus_hold_a_toast_and_it_goes_on_with_the_time_left(cx: &mut TestAppContext) {
    let mut f = coordinator(160, cx);
    f.update(|c, cx| c.show_undo("Excluded “Acme”.", nothing(), cx));
    f.pass(60);
    f.update(|c, cx| c.set_toast_hovered(true, cx));
    assert!(f.see(FeedbackCoordinator::is_toast_timer_paused));
    f.pass(60_000);
    // Focus takes over before the pointer leaves.
    f.update(|c, cx| c.set_toast_focused(true, cx));
    f.update(|c, cx| c.set_toast_hovered(false, cx));
    f.pass(60_000);
    assert!(f.toast().is_some());
    f.update(|c, cx| c.set_toast_focused(false, cx));
    f.pass(99);
    assert!(
        f.toast().is_some(),
        "100 ms of the 160 ms were left when the pointer arrived"
    );
    f.pass(1);
    assert_eq!(f.toast(), None);
}

#[gpui_kit::test]
fn keep_open_holds_only_the_toast_on_screen(cx: &mut TestAppContext) {
    let mut f = coordinator(80, cx);
    f.update(|c, cx| c.show_undo("First", nothing(), cx));
    f.update(|c, cx| c.show_undo("Second", nothing(), cx));
    f.update(FeedbackCoordinator::keep_current_toast_open);
    f.pass(60_000);
    f.update(|c, cx| c.set_toast_hovered(true, cx));
    f.update(|c, cx| c.set_toast_hovered(false, cx));
    f.pass(60_000);
    assert_eq!(f.toast().as_deref(), Some("First"));
    f.update(FeedbackCoordinator::dismiss_toast);
    assert_eq!(f.toast().as_deref(), Some("Second"));
    assert!(!f.see(FeedbackCoordinator::is_toast_kept_open));
    f.pass(80);
    assert_eq!(f.toast(), None);
}

/// The banner stays when the next toast replaces the current one, so no new hover event arrives while the pointer
/// stays on it: the hover it reported still holds.
#[gpui_kit::test]
fn the_next_toast_under_the_pointer_does_not_go(cx: &mut TestAppContext) {
    let mut f = coordinator(80, cx);
    f.update(|c, cx| c.show_undo("First", nothing(), cx));
    f.update(|c, cx| c.show_undo("Second", nothing(), cx));
    f.update(|c, cx| c.set_toast_hovered(true, cx));
    f.update(FeedbackCoordinator::dismiss_toast);
    f.pass(60_000);
    assert_eq!(f.toast().as_deref(), Some("Second"));
    f.update(|c, cx| c.set_toast_hovered(false, cx));
    f.pass(80);
    assert_eq!(f.toast(), None);
}

#[gpui_kit::test]
fn a_screen_reader_holds_toasts_until_it_leaves(cx: &mut TestAppContext) {
    let mut f = coordinator(60, cx);
    f.update(|c, cx| c.set_assistive_technology_on(true, cx));
    f.update(|c, cx| c.show_undo("First", nothing(), cx));
    f.update(|c, cx| c.show_undo("Second", nothing(), cx));
    f.pass(60_000);
    assert_eq!(f.toast().as_deref(), Some("First"));
    f.update(|c, cx| c.set_assistive_technology_on(false, cx));
    f.pass(60);
    assert_eq!(
        f.toast().as_deref(),
        Some("Second"),
        "the first goes and the queue moves on"
    );

    f.update(FeedbackCoordinator::keep_current_toast_open);
    f.update(|c, cx| c.set_assistive_technology_on(true, cx));
    f.update(|c, cx| c.set_assistive_technology_on(false, cx));
    f.pass(60_000);
    assert_eq!(
        f.toast().as_deref(),
        Some("Second"),
        "a toast kept open does not go"
    );
}

#[test]
fn the_toasts_keys_yield_to_text_and_sheets() {
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    let action = |key: &'static str, text_editing, sheet| {
        UndoToastKey::action(
            &Keystroke::parse(key).unwrap(),
            WindowKeyFocus {
                text_editing,
                sheet,
            },
        )
    };
    assert_eq!(action(undo, false, false), Some(UndoToastKey::Undo));
    assert_eq!(action("escape", false, false), Some(UndoToastKey::Dismiss));
    for key in [undo, "escape"] {
        assert_eq!(action(key, true, false), None, "{key} is the text field's");
        assert_eq!(action(key, false, true), None, "{key} is the sheet's");
    }
    for key in [
        "z",
        "alt-z",
        "shift-escape",
        if cfg!(target_os = "macos") {
            "cmd-shift-z"
        } else {
            "ctrl-shift-z"
        },
    ] {
        assert_eq!(action(key, false, false), None, "{key}");
    }
}

// MARK: Error scopes

#[gpui_kit::test]
fn an_error_goes_to_the_topmost_sheet_that_takes_it(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let got = Rc::<RefCell<Vec<(&str, String)>>>::default();
    let sink = |name: &'static str, takes: bool| {
        let got = Rc::clone(&got);
        move |message: &str, _: &mut App| {
            got.borrow_mut().push((name, message.to_owned()));
            takes
        }
    };
    assert!(!f.update(|c, cx| c.report_error("none", cx)));
    let outer = f.update(|c, _| c.push_error_scope(sink("outer", true)));
    let inner = f.update(|c, _| c.push_error_scope(sink("inner", true)));
    assert!(f.update(|c, cx| c.report_error("one", cx)));
    // The outer sheet may go first.
    f.update(|c, _| c.pop_error_scope(outer));
    assert!(f.update(|c, cx| c.report_error("two", cx)));
    f.update(|c, _| c.pop_error_scope(inner));
    assert!(!f.see(FeedbackCoordinator::has_active_error_scope));
    assert!(!f.update(|c, cx| c.report_error("three", cx)));
    assert_eq!(
        *got.borrow(),
        [("inner", "one".to_owned()), ("inner", "two".to_owned())]
    );

    got.borrow_mut().clear();
    f.update(|c, _| c.push_error_scope(sink("under", true)));
    f.update(|c, _| c.push_error_scope(sink("gone", false)));
    assert!(f.update(|c, cx| c.report_error("four", cx)));
    assert_eq!(
        got.borrow().last().unwrap().0,
        "under",
        "a sheet that is gone does not swallow an error"
    );
}

// MARK: Alerts

#[gpui_kit::test]
fn an_error_and_a_notice_at_once_both_show(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let gone = Rc::<RefCell<Vec<&str>>>::default();
    let on_dismiss = |name: &'static str| -> Option<Dismissed> {
        let gone = Rc::clone(&gone);
        Some(Rc::new(move |_| gone.borrow_mut().push(name)))
    };
    let (e, n) = (on_dismiss("error"), on_dismiss("notice"));
    f.update(|c, cx| c.present_error(error("Could not save changes."), APP_TITLE, None, e, cx));
    f.update(|c, cx| c.present_notice("Chrome can now reach Vani Apply.", APP_TITLE, n, cx));
    assert_eq!(f.alert().as_deref(), Some("Could not save changes."));
    f.update(|c, cx| c.dismiss_alert(None, cx));
    assert_eq!(*gone.borrow(), ["error"]);
    assert_eq!(
        f.alert().as_deref(),
        Some("Chrome can now reach Vani Apply.")
    );
    f.update(|c, cx| c.dismiss_alert(None, cx));
    assert_eq!(*gone.borrow(), ["error", "notice"]);
    assert_eq!(f.alert(), None);
}

#[gpui_kit::test]
fn a_retry_runs_once_and_shows_the_next_alert(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let (runs, retry) = counted();
    f.update(|c, cx| c.present_error(error("Failed to save mark."), "Jobs", Some(retry), None, cx));
    f.update(|c, cx| c.present_notice("Queued notice.", APP_TITLE, None, cx));
    let item = f.see(|c| c.current_alert().cloned()).unwrap();
    assert!(f.update(|c, cx| c.retry_alert(&item, cx).is_some()));
    assert!(f.update(|c, cx| c.retry_alert(&item, cx).is_none()));
    assert_eq!(runs.get(), 1);
    // The dialog of the first alert closes late: it must not take the next one with it.
    f.update(|c, cx| c.dismiss_alert(Some(item.id()), cx));
    assert_eq!(f.alert().as_deref(), Some("Queued notice."));
}

#[gpui_kit::test]
fn the_same_alert_is_up_once(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    for _ in 0..5 {
        f.update(|c, cx| c.present_error(error("Bad settings."), APP_TITLE, None, None, cx));
        f.update(|c, cx| c.present_notice("Connected.", APP_TITLE, None, cx));
    }
    assert_eq!(f.waiting(), ["Connected."]);
    f.update(|c, cx| c.present_notice("Connected.", "Browsers", None, cx));
    assert_eq!(f.waiting().len(), 2, "another title is another alert");
    for _ in 0..3 {
        f.update(|c, cx| c.dismiss_alert(None, cx));
    }
    f.update(|c, cx| c.present_error(error("Bad settings."), APP_TITLE, None, None, cx));
    assert_eq!(
        f.alert().as_deref(),
        Some("Bad settings."),
        "once dismissed it may be raised again"
    );
}

#[gpui_kit::test]
fn a_burst_of_alerts_keeps_the_newest(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    let dropped = Rc::<RefCell<Vec<usize>>>::default();
    f.update(|c, cx| c.present_notice("shown", APP_TITLE, None, cx));
    for i in 0..20 {
        let gone = Rc::clone(&dropped);
        let on_dismiss: Dismissed = Rc::new(move |_| gone.borrow_mut().push(i));
        f.update(|c, cx| {
            c.present_error(
                error(&format!("error {i}")),
                APP_TITLE,
                None,
                Some(on_dismiss),
                cx,
            )
        });
    }
    assert_eq!(
        f.alert().as_deref(),
        Some("shown"),
        "the alert on screen is never dropped"
    );
    assert_eq!(
        f.waiting(),
        (12..20).map(|i| format!("error {i}")).collect::<Vec<_>>()
    );
    assert_eq!(
        *dropped.borrow(),
        (0..12).collect::<Vec<_>>(),
        "a dropped alert's owner clears its state"
    );
}

#[gpui_kit::test]
fn a_status_is_said_once_until_another_is(cx: &mut TestAppContext) {
    let mut f = coordinator(100, cx);
    for message in [
        "",
        "  \n\t ",
        "Saved.",
        "Saved.",
        "  Saved.\n",
        "   ",
        "Saved.",
        "Step 2 of 4",
        "Saved.",
    ] {
        f.update(|c, cx| c.announce_status(message, cx));
    }
    assert_eq!(*f.said.borrow(), ["Saved.", "Step 2 of 4", "Saved."]);
}

#[test]
fn a_banner_is_read_with_its_hint() {
    let with_hint = UserFacingError::new(
        "Could not save changes.",
        None,
        false,
        Some("Try again in a moment."),
    );
    assert_eq!(
        InlineErrorBanner::announcement_text(&with_hint),
        "Could not save changes. Try again in a moment."
    );
    let bare = UserFacingError::new(
        "Network connection failed",
        None,
        false,
        Some("Check your connection."),
    );
    assert_eq!(
        InlineErrorBanner::announcement_text(&bare),
        "Network connection failed. Check your connection."
    );
}

// MARK: The host

struct Page(Entity<FeedbackHost>);

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().relative().child(self.0.clone())
    }
}

#[gpui_kit::test]
async fn the_window_asks_undoes_and_tells(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let feedback = app.models.feedback.clone();
    let shown = feedback.clone();
    let (window, _) = app
        .window((820., 520.), cx, move |window, cx| {
            let host = cx.new(|cx| FeedbackHost::new(shown, window, cx));
            cx.new(|_| Page(host))
        })
        .await;

    let (runs, action) = counted();
    for (button, ran) in [("feedback.confirmCancel", 0), ("feedback.confirm", 1)] {
        let action = Rc::clone(&action);
        act(window, cx, |_, cx| {
            feedback.update(cx, |c, cx| {
                c.confirm("Delete?", "For good.", "Delete", action, cx)
            })
        });
        assert!(shows(window, button, cx));
        act(window, cx, |window, cx| window.click(button, cx));
        assert!(!shows(window, button, cx));
        assert_eq!(runs.get(), ran);
    }
    // Enter does not run what cannot be taken back; Escape is Cancel.
    act(window, cx, |_, cx| {
        feedback.update(cx, |c, cx| {
            c.confirm("Delete?", "", "Delete", Rc::clone(&action), cx)
        })
    });
    act(window, cx, |window, cx| window.press("enter", cx));
    assert_eq!(runs.get(), 1);
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(!shows(window, "feedback.confirm", cx));
    assert_eq!(runs.get(), 1);

    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    act(window, cx, |_, cx| {
        feedback.update(cx, |c, cx| c.show_undo("Deleted.", Rc::clone(&action), cx))
    });
    assert!(shows(window, "feedback.undoToast", cx));
    act(window, cx, |window, cx| window.press(undo, cx));
    assert!(!shows(window, "feedback.undoToast", cx));
    assert_eq!(runs.get(), 2);

    act(window, cx, |_, cx| {
        feedback.update(cx, |c, cx| {
            c.present_error(error("No."), "Jobs", Some(action), None, cx)
        })
    });
    let dismiss = "feedback.alertDismiss";
    assert!(shows(window, dismiss, cx));
    act(window, cx, |window, cx| window.click(dismiss, cx));
    assert!(!shows(window, dismiss, cx));
    assert_eq!(runs.get(), 2);
}

/// The pointer on the toast holds it (WCAG 2.2 SC 2.2.1), and its controls are at least 24 points (SC 2.5.8).
#[gpui_kit::test]
async fn the_toast_is_held_by_the_pointer_and_its_controls_are_large_enough(
    cx: &mut TestAppContext,
) {
    let app = TestApp::new(cx).await;
    let feedback = app.models.feedback.clone();
    let shown = feedback.clone();
    let (window, _) = app
        .window((820., 520.), cx, move |window, cx| {
            let host = cx.new(|cx| FeedbackHost::new(shown, window, cx));
            cx.new(|_| Page(host))
        })
        .await;
    act(window, cx, |_, cx| {
        feedback.update(cx, |c, cx| {
            c.show_undo("Deleted.".repeat(60), nothing(), cx)
        })
    });
    act(window, cx, |window, cx| {
        let toast = window.find("feedback.undoToast").bounds();
        assert!(
            toast.left() >= px(0.) && toast.right() <= px(820.),
            "{toast:?}"
        );
        for id in [
            "feedback.undoButton",
            "feedback.undoKeepOpen",
            "feedback.undoDismiss",
        ] {
            let size = window.find(id).bounds().size;
            assert!(
                size.width >= px(24.) && size.height >= px(24.),
                "{id}: {size:?}"
            );
        }
        window.hover("feedback.undoMessage", cx);
    });
    assert!(feedback.read_with(cx, |c, _| c.is_toast_timer_paused()));
}
