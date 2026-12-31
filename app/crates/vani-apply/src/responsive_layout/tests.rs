//! Left out of ResponsiveLayoutTests: the accessibility text sizes, which no system tells GPUI, and the cases of the
//! insights and the Resume Studio, which are in those modules. ModalSheetConformanceTests reads the Swift source for
//! what the `Sheet` trait enforces here: `open_sheet` takes no other view, and `AdaptiveModalSheet::new` a title.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};

use super::*;
use crate::test_app::{TestApp, act, shows};

#[test]
fn four_columns_step_down_to_two_and_one_and_never_leave_an_orphan() {
    for (width, columns) in [(960., 4), (600., 4), (520., 2), (300., 2), (220., 1)] {
        assert_eq!(column_count(width, 140., 4, 12.), columns, "{width}");
    }
}

#[test]
fn three_columns_step_down_one_by_one() {
    for (width, columns) in [(1240., 3), (976., 2), (616., 1)] {
        assert_eq!(column_count(width, 320., 3, 12.), columns, "{width}");
    }
}

#[test]
fn a_width_that_makes_no_sense_still_gives_a_column() {
    assert_eq!(column_count(0., 140., 4, 12.), 1);
    assert_eq!(column_count(-50., 140., 4, 12.), 1);
    assert_eq!(column_count(f32::INFINITY, 140., 4, 12.), 4);
    assert_eq!(column_count(f32::NAN, 140., 4, 12.), 4);
    assert_eq!(column_count(500., 0., 0, -10.), 1);
}

#[test]
fn a_sheet_never_outgrows_its_window() {
    let window = gpui_kit::size(px(820.), px(520.));
    assert_eq!(
        SheetSize::new(560., 460.).fitting(window),
        gpui_kit::size(px(560.), px(460.))
    );
    assert_eq!(
        SheetSize::new(2000., 2000.).fitting(window),
        gpui_kit::size(px(772.), px(472.))
    );
    assert_eq!(
        SheetSize::default().fitting(gpui_kit::size(px(10.), px(10.))),
        gpui_kit::size(px(0.), px(0.))
    );
}

struct Page;

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

struct Form {
    error: Option<String>,
    has_slot: bool,
    is_saving: bool,
}

impl Sheet for Form {
    fn dismiss(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.is_saving
    }

    fn error_slot(&mut self) -> Option<&mut Option<String>> {
        self.has_slot.then_some(&mut self.error)
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        AdaptiveModalSheet::new("form", "A form", self, cx)
            .subtitle("What it is for")
            .children((0..60).map(|i| div().h(px(20.)).child(format!("line {i}"))))
            .primary_action(Button::new("form.save").label("Save"))
    }
}

async fn open(has_slot: bool, cx: &mut TestAppContext) -> (TestApp, AnyWindowHandle, Entity<Form>) {
    let app = TestApp::new(cx).await;
    let (window, _) = app.window((820., 520.), cx, |_, cx| cx.new(|_| Page)).await;
    let form = cx.new(|_| Form {
        error: None,
        has_slot,
        is_saving: false,
    });
    let shown = form.clone();
    act(window, cx, |window, cx| {
        open_sheet(&shown, window, cx);
        open_sheet(&shown, window, cx); // already up: not a second time
    });
    (app, window, form)
}

#[gpui_kit::test]
async fn a_sheet_keeps_its_footer_on_screen_and_closes_when_it_may(cx: &mut TestAppContext) {
    let (_app, window, form) = open(true, cx).await;
    act(window, cx, |window, _| {
        let sheet = window.find("form").bounds();
        assert!(
            sheet.top() >= px(0.) && sheet.bottom() <= px(520.),
            "{sheet:?}"
        );
        for id in ["form.dismiss", "form.save"] {
            let button = window.find(id);
            assert!(
                button.visible() && button.bounds().bottom() <= sheet.bottom(),
                "{id}: {:?}",
                button.bounds()
            );
        }
        assert_eq!(window.find_all("form").len(), 1);
    });
    form.update(cx, |form, _| form.is_saving = true);
    act(window, cx, |window, cx| window.press("escape", cx));
    act(window, cx, |window, cx| window.click("form.dismiss", cx));
    assert!(shows(window, "form", cx), "a sheet that is saving stays");
    form.update(cx, |form, _| form.is_saving = false);
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(!shows(window, "form", cx));
    assert!(!cx.update(|cx| is_sheet_open(form.entity_id(), cx)));

    act(window, cx, |window, cx| open_sheet(&form, window, cx));
    act(window, cx, |window, cx| window.click("form.dismiss", cx));
    assert!(!shows(window, "form", cx));
}

#[gpui_kit::test]
async fn an_error_shows_in_the_sheet_above_its_footer_until_it_is_dismissed(
    cx: &mut TestAppContext,
) {
    let (app, window, form) = open(true, cx).await;
    let feedback = app.models.feedback.clone();
    act(window, cx, |_, cx| {
        assert!(feedback.update(cx, |f, cx| f.report_error("It was not saved.", cx)))
    });
    assert!(
        shows(window, "form.error", cx),
        "seen without scrolling, however long the form is"
    );
    act(window, cx, |window, cx| {
        window.click("feedback.inlineErrorDismiss", cx)
    });
    assert!(!shows(window, "form.error", cx));
    act(window, cx, |window, cx| {
        close_sheet(form.entity_id(), window, cx)
    });
    assert!(!feedback.read_with(cx, |f, _| f.has_active_error_scope()));
    assert!(!feedback.update(cx, |f, cx| f.report_error("late", cx)));
}

/// An error raised while such a sheet is up would vanish in it: it is the main window's.
#[gpui_kit::test]
async fn a_sheet_without_a_slot_takes_no_errors(cx: &mut TestAppContext) {
    let (app, _window, _form) = open(false, cx).await;
    assert!(
        !app.models
            .feedback
            .update(cx, |f, cx| f.report_error("No.", cx))
    );
}

#[gpui_kit::test]
async fn a_window_that_closes_takes_its_sheets_along(cx: &mut TestAppContext) {
    let (app, window, form) = open(true, cx).await;
    cx.update(|cx| window_closed(window.window_id(), cx));
    assert!(!cx.update(|cx| is_sheet_open(form.entity_id(), cx)));
    assert!(
        !app.models
            .feedback
            .read_with(cx, |f, _| f.has_active_error_scope())
    );
}

struct Tiles;

impl Render for Tiles {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::base::TestSupportExt as _;
        div()
            .w(window.viewport_size().width)
            .child(AdaptiveMetricGrid::new("grid").children(
                (0..4usize).map(|i| div().id(("tile", i)).test_support().h(px(40.)).child("7")),
            ))
    }
}

#[gpui_kit::test]
async fn the_grid_follows_its_width(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    for (width, first_row) in [(1180., 4), (520., 2), (220., 1)] {
        let (window, _) = app
            .window((width, 520.), cx, |_, cx| cx.new(|_| Tiles))
            .await;
        act(window, cx, |_, _| {});
        act(window, cx, |window, _| {
            let tops: Vec<_> = (0..4usize)
                .map(|i| window.find(("tile", i)).bounds().top())
                .collect();
            assert_eq!(
                tops.iter().filter(|top| **top == tops[0]).count(),
                first_row,
                "{width}: {tops:?}"
            );
        });
    }
}

/// Drawn only when something asks for it: a frame the test forced would hide a grid that asked for none.
#[gpui_kit::test]
async fn a_window_made_narrower_steps_the_grid_down_by_itself(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, _) = app
        .window((1180., 520.), cx, |_, cx| cx.new(|_| Tiles))
        .await;
    act(window, cx, |_, _| {});
    cx.simulate_window_resize(window, gpui_kit::size(px(220.), px(520.)));
    cx.run_until_parked();
    cx.update_window(window, |_, window, _| {
        assert!(
            window.find(("tile", 1usize)).bounds().top()
                > window.find(("tile", 0usize)).bounds().top()
        );
    })
    .unwrap();
}

struct Question {
    answers: usize,
    ask_focus: gpui_kit::FocusHandle,
}

impl Sheet for Question {
    fn submit(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.answers += 1;
    }
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        AdaptiveModalSheet::new("question", "A question", self, cx)
            .child(
                div()
                    .id("text")
                    .track_focus(&self.ask_focus)
                    .child("Enter answers it"),
            )
            .primary_action(Button::new("question.ask").label("Ask"))
    }
}

#[gpui_kit::test]
async fn enter_that_no_control_takes_does_what_the_primary_action_does(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, _) = app.window((820., 520.), cx, |_, cx| cx.new(|_| Page)).await;
    let sheet = cx.new(|cx| Question {
        answers: 0,
        ask_focus: cx.focus_handle(),
    });
    let shown = sheet.clone();
    act(window, cx, |window, cx| {
        open_sheet(&shown, window, cx);
        let focus = shown.read(cx).ask_focus.clone();
        window.focus(&focus, cx);
    });
    act(window, cx, |window, cx| window.press("enter", cx));
    assert_eq!(sheet.read_with(cx, |s, _| s.answers), 1);
    assert!(
        cx.update(|cx| is_sheet_open(sheet.entity_id(), cx)),
        "the sheet closes itself, when it is done"
    );
}
