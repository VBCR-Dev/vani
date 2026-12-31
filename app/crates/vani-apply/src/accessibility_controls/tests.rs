//! The parts of ResponsiveLayoutTests and AccessibleStatusPrimitivesTests about these controls. SpendCapStatus, the
//! board's segments and the job stages are tested with the views that have them.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Context, Render, TestAppContext};

use super::*;
use crate::test_app::{TestApp, act, alone_with_a11y_tree};

#[test]
fn a_blank_label_is_no_label() {
    assert_eq!(validated_label(""), None);
    assert_eq!(validated_label("   \n\t  "), None);
    assert_eq!(
        validated_label("  Loading jobs  ").as_deref(),
        Some("Loading jobs")
    );
    assert_eq!(AccessibleSpinner::new("s", " ").label, "Loading");
    assert_eq!(InlineLoadingStatus::new("s", "Saving…").message, "Saving…");
}

#[test]
fn a_copy_says_what_was_copied() {
    for (label, said) in [
        ("Copy job title", "Copied job title"),
        ("copy error details", "Copied error details"),
        ("Copy", "Copied to clipboard"),
        ("Copy ", "Copied to clipboard"),
        ("", "Copied to clipboard"),
        ("Titel kopiëren", "Copied to clipboard"),
        ("東京", "Copied to clipboard"),
    ] {
        assert_eq!(
            AccessibleCopyButton::default_announcement(label),
            said,
            "{label}"
        );
    }
}

#[test]
fn a_reorder_button_says_why_it_is_off() {
    assert_eq!(
        ReorderControlPair::move_up_help("entry", true),
        "Move entry up."
    );
    assert_eq!(
        ReorderControlPair::move_up_help("entry", false),
        "entry is already first."
    );
    assert_eq!(
        ReorderControlPair::move_down_help("entry", false),
        "entry is already last."
    );
}

/// No tone is told by colour alone, and each symbol and border stands out (WCAG 2.2 SC 1.4.1 and 1.4.11).
#[test]
fn every_badge_tone_has_its_own_symbol_and_a_visible_border() {
    let symbols: HashSet<String> = AccessibleStatusTone::ALL_CASES
        .iter()
        .map(|t| format!("{:?}", t.default_symbol()))
        .collect();
    assert_eq!(symbols.len(), AccessibleStatusTone::ALL_CASES.len());
    for tone in AccessibleStatusTone::ALL_CASES
        .into_iter()
        .filter(|t| *t != AccessibleStatusTone::Neutral)
    {
        assert_ne!(tone.border_rgba(false), tone.border_rgba(true));
        assert!(tone.border_rgba(false).is_some());
    }
}

struct Page {
    said: Rc<RefCell<Vec<String>>>,
    pressed: Rc<Cell<usize>>,
    open: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let heard = Rc::clone(&self.said);
        let press = || {
            let pressed = Rc::clone(&self.pressed);
            move |_: &ClickEvent, _: &mut Window, _: &mut App| pressed.set(pressed.get() + 1)
        };
        v_flex()
            .size_full()
            .child(
                AccessibleIconButton::new("icon", "Settings", IconName::Settings).on_click(press()),
            )
            .child(
                AccessibleIconButton::new("off", "Delete", IconName::Trash)
                    .disabled(true)
                    .on_click(press()),
            )
            .child(ReorderControlPair::new(
                "order",
                "entry",
                false,
                true,
                press(),
                press(),
            ))
            .child(
                AccessibleCopyButton::new("copy", "Copy job title", "Staff Engineer").announcer(
                    AccessibilityAnnouncer::new(move |m, _| heard.borrow_mut().push(m.to_owned())),
                ),
            )
            .child(AccessibleSelectionChip::new(
                "chip",
                "Remote",
                true,
                press(),
            ))
            .child(AccessibleStatusBadge::new(
                "badge",
                "Near cap",
                AccessibleStatusTone::Warning,
            ))
            .child(
                Disclosure::new(
                    "more",
                    "Details",
                    self.open,
                    cx.listener(|this, _, _, cx| {
                        this.open = !this.open;
                        cx.notify();
                    }),
                )
                .child(Label::new("Inside").id("inside")),
            )
            .child(heading("title", "Shared pieces", 1))
    }
}

async fn page(cx: &mut TestAppContext) -> (TestApp, gpui_kit::AnyWindowHandle, Entity<Page>) {
    let app = TestApp::new(cx).await;
    let (window, page) = app
        .window((820., 520.), cx, |_, cx| {
            cx.new(|_| Page {
                said: Rc::default(),
                pressed: Rc::default(),
                open: false,
            })
        })
        .await;
    (app, window, page)
}

#[gpui_kit::test]
async fn icon_buttons_reach_28_points_and_an_off_one_does_nothing(cx: &mut TestAppContext) {
    let (_app, window, page) = page(cx).await;
    let pressed = page.read_with(cx, |p, _| Rc::clone(&p.pressed));
    act(window, cx, |window, _| {
        for id in ["icon", "off", "order.up", "order.down", "copy"] {
            let size = window.find(id).bounds().size;
            assert!(
                size.width >= px(28.) && size.height >= px(28.),
                "{id}: {size:?}"
            );
        }
        assert!(window.find("chip").bounds().size.height >= px(24.));
    });
    for (id, presses) in [
        ("icon", 1),
        ("off", 1),
        ("order.up", 1),
        ("order.down", 2),
        ("chip", 3),
    ] {
        act(window, cx, |window, cx| window.click(id, cx));
        assert_eq!(pressed.get(), presses, "{id}");
    }
    // Reached and pressed by the keyboard alone.
    act(window, cx, |window, cx| {
        window.blur(cx);
        window.press("tab", cx);
        assert_eq!(window.find("icon").focused(), Some(true));
        window.press("enter", cx);
    });
    assert_eq!(pressed.get(), 4);
}

#[gpui_kit::test]
async fn a_copy_puts_the_text_on_the_clipboard_and_says_so(cx: &mut TestAppContext) {
    let (_app, window, page) = page(cx).await;
    act(window, cx, |window, cx| window.click("copy", cx));
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("Staff Engineer")
    );
    assert_eq!(
        *page.read_with(cx, |p, _| Rc::clone(&p.said)).borrow(),
        ["Copied job title"]
    );
}

#[gpui_kit::test]
async fn a_disclosure_shows_what_is_under_it_only_while_open(cx: &mut TestAppContext) {
    let (_app, window, _page) = page(cx).await;
    let inside = |window: &mut Window| window.try_find("inside").is_some();
    act(window, cx, |window, _| assert!(!inside(window)));
    act(window, cx, |window, cx| window.click("more", cx));
    act(window, cx, |window, _| assert!(inside(window)));
    act(window, cx, |window, cx| window.click("more", cx));
    act(window, cx, |window, _| assert!(!inside(window)));
}

#[gpui_kit::test]
fn the_same_announcement_twice_is_two_changes_of_the_live_region(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let live = AccessibilityAnnouncer::live();
        live.announce(" ", cx);
        assert!(!cx.has_global::<Announcements>());
        live.announce(" Saved. ", cx);
        let first = cx.global::<Announcements>().message.clone();
        live.announce("Saved.", cx);
        let again = cx.global::<Announcements>();
        assert_ne!(first, again.message);
        assert_eq!(again.message(), "Saved.");
    });
}

/// What assistive technology reads.
#[gpui_kit::test]
async fn controls_are_read_by_name_and_state(cx: &mut TestAppContext) {
    if !alone_with_a11y_tree("accessibility_controls::tests::controls_are_read_by_name_and_state") {
        return;
    }
    let (_app, window, _page) = page(cx).await;
    act(window, cx, |window, _| {
        assert!(window.is_a11y_active(), "or this test reads no tree");
        assert_eq!(window.find("icon").label(), Some("Settings"));
        assert_eq!(window.find("order.up").label(), Some("Move entry up"));
        assert_eq!(window.find("off").disabled(), Some(true));
        assert_eq!(window.find("chip").selected(), Some(true));
        assert_eq!(window.find("more").expanded(), Some(false));
        assert_eq!(window.find("title").role(), Some(Role::Heading));
        assert_eq!(window.find("title").label(), Some("Shared pieces"));
    });
}
