//! From `JobsControlsTests`, `AccessibilityRegressionTests` and `ResponsiveLayoutTests`: what they say of the insights,
//! here over the same made-up roles. Left out: `testAnalyticsGridAutoPromotesAtAccessibilityTextSizes`, a text size no
//! system tells GPUI.

use gpui_kit::base::test_support::{snapshots, texts};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, TestAppContext};
use serde_json::json;
use vani_kit::jobs::JobView;

use super::*;
use crate::jobs_fixture::*;
use crate::test_app::{TestApp, act, alone_with_a11y_tree, shows, until_shown};

struct Open {
    app: TestApp,
    list: JobsFixture,
    window: AnyWindowHandle,
}

impl Open {
    async fn new(cx: &mut TestAppContext) -> Self {
        Self::over(|_| {}, (1000., 600.), cx).await
    }

    /// The insights over the fixture's four roles, after `change` to its files, once their charts or the reason
    /// there are none is known.
    async fn over(
        change: impl FnOnce(&JobsFixture),
        size: (f32, f32),
        cx: &mut TestAppContext,
    ) -> Self {
        let list = JobsFixture::new();
        change(&list);
        let app = TestApp::new(cx).await;
        script(
            &app.path("vani"),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", list.vani().display()),
        );
        let jobs = app.models.jobs.clone();
        jobs.update(cx, |jobs, cx| jobs.set_show_insights(true, cx));
        let listed = jobs.update(cx, |jobs, cx| jobs.refresh(false, cx));
        listed.await;
        eventually(cx, "the stats", |cx| {
            jobs.read(cx).stats().is_some() || jobs.read(cx).stats_error().is_some()
        })
        .await;
        let (window, _) = app
            .window(size, cx, |window, cx| {
                cx.new(|cx| InsightsPanel::new(window, cx))
            })
            .await;
        act(window, cx, |_, _| ());
        Self { app, list, window }
    }

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| window.click(id, cx));
    }

    fn mode(&self, title: &'static str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| {
            let at = window.find_by_label(title).bounds().center();
            click_at(window, at, cx);
        });
    }

    fn selection(&self, cx: &TestAppContext) -> Option<String> {
        self.app
            .models
            .jobs
            .read_with(cx, |jobs, _| jobs.selection().map(str::to_owned))
    }

    fn fits(&self, cx: &TestAppContext) -> Vec<String> {
        self.app
            .models
            .jobs
            .read_with(cx, |jobs, _| jobs.filter().fits.iter().cloned().collect())
    }

    async fn until_listed(&self, keys: Vec<&'static str>, cx: &mut TestAppContext) {
        let jobs = self.app.models.jobs.clone();
        eventually(cx, "the list", |cx| {
            jobs.read(cx)
                .jobs()
                .iter()
                .map(|j| j.key.as_str())
                .eq(keys.iter().copied())
        })
        .await;
        act(self.window, cx, |_, _| ());
    }
}

fn click_at(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    let down = MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
    let up = MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
}

/// Every text of the window, joined.
fn said(window: AnyWindowHandle, cx: &mut TestAppContext) -> String {
    act(window, cx, |window, _| {
        // Scrolled away or not. Buttons and headings are read by their name, other text as it is drawn.
        let named = snapshots(window)
            .into_iter()
            .filter_map(|e| e.label().map(str::to_owned));
        let drawn = texts(window).into_iter().map(|t| t.text().to_owned());
        named.chain(drawn).collect::<Vec<_>>().join("\n")
    })
}

fn has(said: &str, words: &[&str]) {
    for words in words {
        assert!(
            said.contains(words),
            "{words:?} is not on the screen:\n{said}"
        );
    }
}

#[test]
fn the_modes_have_their_order_and_titles() {
    assert_eq!(
        InsightsLayoutMode::ALL_CASES.map(InsightsLayoutMode::title),
        ["Strip", "Grid"]
    );
    assert_eq!(
        ScatterPresentationMode::ALL_CASES.map(ScatterPresentationMode::title),
        ["Chart", "Table"]
    );
    assert_eq!(InsightsLayoutMode::default(), InsightsLayoutMode::Strip);
    assert_eq!(
        ScatterPresentationMode::default(),
        ScatterPresentationMode::Chart
    );
}

#[test]
fn a_bar_says_its_count_and_its_detail() {
    let tint = gpui_kit::black();
    let row = |label: &str, segments: &[i64]| BarRow {
        label: label.into(),
        segments: segments.iter().map(|n| (*n, tint)).collect(),
        ..BarRow::default()
    };
    let simple = row("Strong fit", &[5]);
    assert_eq!(simple.accessibility_label(), "Strong fit: 5");
    assert!(simple.is_told_without_color());
    let target = BarRow {
        badge: Some("Target".into()),
        accessibility_detail: Some("in target summary".into()),
        ..row("Swift", &[12])
    };
    assert_eq!(target.accessibility_label(), "Swift: 12, in target summary");
    let company = BarRow {
        detail_text: Some("3 strong".into()),
        accessibility_detail: Some("3 strong fits".into()),
        ..row("Acme", &[3, 7])
    };
    assert_eq!(
        (company.total(), company.accessibility_label().as_str()),
        (10, "Acme: 10, 3 strong fits")
    );
    assert!(company.is_told_without_color());
    assert!(
        !row("Acme", &[3, 7]).is_told_without_color(),
        "two colours and no words"
    );
    assert!(
        !BarRow {
            badge: Some("Target".into()),
            ..row("Swift", &[1])
        }
        .is_told_without_color()
    );
}

#[test]
fn a_point_says_its_fit_and_where_its_date_is_from() {
    let job = |value: serde_json::Value| serde_json::from_value::<Job>(value).unwrap();
    let posted = job(
        json!({"key": "fx:1", "company": "Alpha Labs", "title": "Platform Engineer", "status": "kept",
        "triage": {"role_fit": "strong_fit"}, "relevance": 85, "age_days": 9, "fresh_src": "posted"}),
    );
    let fit = Job::label("strong_fit");
    assert_eq!(
        point_accessibility_label(&posted),
        format!(
            "Platform Engineer, Alpha Labs, fit {fit}, relevance 85, 9 days old, dated by board"
        )
    );
    let seen = job(
        json!({"key": "fx:2", "company": "Beta Systems", "title": "Data Engineer", "status": "kept",
        "triage": {"role_fit": "partial_fit"}, "relevance": 42, "age_days": 0, "fresh_src": "seen"}),
    );
    let label = point_accessibility_label(&seen);
    assert!(
        label.ends_with("relevance 42, today, dated by first sight"),
        "{label}"
    );
    let bare =
        job(json!({"key": "fx:3", "company": "C", "title": "T", "status": "kept", "age_days": 1}));
    let none = Job::label("none");
    assert_eq!(
        point_accessibility_label(&bare),
        format!("T, C, fit {none}, 1 day old, dated by board")
    );
    assert_eq!(place(&bare), None, "no relevance, no dot");
}

#[test]
fn a_dot_is_placed_by_relevance_and_the_root_of_its_age() {
    let at = |age: i64, relevance: f64| {
        let mut job = Job::default();
        (job.age_days, job.relevance) = (Some(age), Some(relevance));
        place(&job)
    };
    assert_eq!(at(0, 100.), Some((0., 0.)));
    assert_eq!(at(365, 0.), Some((1., 1.)));
    assert_eq!(
        at(4000, 250.),
        Some((1., 0.)),
        "off the axes is drawn at their edge"
    );
    assert_eq!(at(-3, -5.), Some((0., 1.)));
    assert_eq!(at(1, f64::NAN), None);
    assert!(
        at(30, 50.).unwrap().0 > 30. / 365.,
        "recent weeks get more room"
    );
}

#[test]
fn the_pay_caption_counts_who_states_what() {
    let salary = |listed: i64, median: f64, other: i64, unlisted: i64| {
        let stats = json!({"currency": "USD", "listed": listed, "median": median, "other": other, "unlisted": unlisted,
            "buckets": []});
        pay_caption(&serde_json::from_value(stats).unwrap())
    };
    assert_eq!(
        salary(22, 208_750., 2, 3),
        "22 state pay, median 208.8k · 2 in another currency · 3 none"
    );
    assert_eq!(salary(0, 0., 0, 4), "0 state pay · 4 none");
}

#[test]
fn a_long_range_takes_two_lines() {
    assert_eq!(tick_lines("150k–200k"), ["150k–", "200k"]);
    for short in ["4–7d", "1–2mo", ">2mo", ""] {
        assert_eq!(tick_lines(short), [short]);
    }
}

#[test]
fn a_place_turns_over_and_remote_only_is_its_own() {
    let mut filter = JobFilter::default();
    toggle_place(&mut filter, "TX");
    assert!(filter.states.contains("TX"));
    toggle_place(&mut filter, "TX");
    assert!(filter.states.is_empty());
    toggle_place(&mut filter, REMOTE_ID);
    assert!(filter.remote_only);
    toggle_place(&mut filter, REMOTE_ID);
    assert!(!filter.remote_only);
}

#[gpui_kit::test]
async fn the_grid_shows_every_chart_with_its_counts(cx: &mut TestAppContext) {
    let open = Open::over(
        |f| {
            let mut s = read_json(&f.path("stats.json"));
            s["insight"] = json!({"target": false, "warning": "no target summary yet"});
            f.write("stats.json", &s);
        },
        (1300., 1700.),
        cx,
    )
    .await;
    open.mode("Grid", cx);
    act(open.window, cx, |window, cx| {
        let panel = window
            .root::<gpui_kit::component::Root>()
            .unwrap()
            .unwrap()
            .read(cx)
            .view()
            .clone();
        let panel = panel.downcast::<InsightsPanel>().unwrap();
        panel.update(cx, |panel, cx| panel.set_max_expanded_height(1500., cx));
    });
    act(open.window, cx, |_, _| ());
    let said = said(open.window, cx);
    has(
        &said,
        &[
            "4 roles",
            "relevance: ",
            "dated by board",
            "no target summary yet",
            "Relevance × age",
            "Role fit",
            "Age",
            "Top keywords",
            "Companies",
            &format!("{STRONG_FIT_LABEL}: 2"),
            "Age: this week 2, this month 1, older 1",
            "No keywords",
        ],
    );
    let stats = open
        .app
        .models
        .jobs
        .read_with(cx, |jobs, _| jobs.stats().cloned().unwrap());
    for company in stats.companies.iter().take(8) {
        has(
            &said,
            &[&format!(
                "{}: {}, {} strong fit",
                company.company, company.n, company.strong
            )],
        );
    }
    assert!(!said.contains("Clear Filters"), "nothing is filtered");
}

#[gpui_kit::test]
async fn a_click_on_a_fit_row_turns_the_fit_over(cx: &mut TestAppContext) {
    let open = Open::new(cx).await;
    open.click("insights.fit.strong_fit", cx);
    assert_eq!(open.fits(cx), ["strong_fit"]);
    open.until_listed(strong_order(), cx).await;
    open.click("insights.fit.strong_fit", cx);
    assert!(open.fits(cx).is_empty());
    open.until_listed(standard_order(), cx).await;
    open.click("insights.fit.adjacent", cx);
    assert_eq!(open.fits(cx), ["adjacent"]);
    until_shown(open.window, "insights.clearFilters", cx).await;
    open.click("insights.clearFilters", cx);
    assert!(open.fits(cx).is_empty());
}

/// Gamma stands alone; alpha is above delta at nearly the same age, so a plot read upside down would pick delta.
#[gpui_kit::test]
async fn a_click_on_a_dot_selects_its_role_and_one_on_nothing_selects_none(
    cx: &mut TestAppContext,
) {
    let open = Open::new(cx).await;
    let dot = |key: &str, cx: &mut TestAppContext| {
        let role = ROLES.iter().find(|r| r.key == key).unwrap();
        let x = (role.age_days as f32 / 365.).sqrt();
        let y = 1. - role.relevance as f32 / 100.;
        act(open.window, cx, |window, cx| {
            let b = window.find("insights.scatter.plot").bounds();
            // The border and the padding around the plot.
            let edge = PLOT_INSET + px(1.);
            let (w, h) = (b.size.width - edge * 2., b.size.height - edge * 2.);
            click_at(
                window,
                point(b.left() + edge + w * x, b.top() + edge + h * y),
                cx,
            );
        });
    };
    act(open.window, cx, |window, cx| {
        let b = window.find("insights.scatter.plot").bounds();
        click_at(window, point(b.right() - px(10.), b.top() + px(10.)), cx);
    });
    assert_eq!(open.selection(cx), None);
    for key in ["fx:gamma:3", "fx:alpha:1"] {
        dot(key, cx);
        assert_eq!(open.selection(cx).as_deref(), Some(key));
    }
}

#[gpui_kit::test]
async fn the_arrow_keys_move_the_selection_through_the_dots_and_around(cx: &mut TestAppContext) {
    let open = Open::new(cx).await;
    let points: Vec<String> = open.app.models.jobs.read_with(cx, |jobs, _| {
        jobs.page_index()
            .scatter_points
            .iter()
            .map(|j| j.key.clone())
            .collect()
    });
    assert_eq!(points.len(), 4);
    act(open.window, cx, |window, cx| {
        let b = window.find("insights.scatter.plot").bounds();
        click_at(window, point(b.right() - px(10.), b.top() + px(10.)), cx);
        assert_eq!(cx.global::<AppModels>().jobs.read(cx).selection(), None);
        window.press("enter", cx);
    });
    assert_eq!(
        open.selection(cx).as_ref(),
        points.first(),
        "Enter takes the first"
    );
    for (key, at) in [
        ("right", 1),
        ("down", 2),
        ("left", 1),
        ("up", 0),
        ("left", 3),
        ("right", 0),
    ] {
        act(open.window, cx, |window, cx| window.press(key, cx));
        assert_eq!(open.selection(cx), Some(points[at].clone()), "{key}");
    }
}

#[gpui_kit::test]
async fn the_table_lists_the_same_roles_and_selects_them(cx: &mut TestAppContext) {
    let open = Open::new(cx).await;
    open.mode("Table", cx);
    has(
        &said(open.window, cx),
        &[
            "Platform Engineer, Alpha Labs, fit ",
            "relevance 85, 9 days old, dated by board",
        ],
    );
    assert!(!shows(open.window, "insights.scatter.plot", cx));
    let row = "insights.scatter.row.fx:gamma:3";
    act(open.window, cx, |window, cx| {
        window.scroll(
            "insights.scatter.row.fx:alpha:1",
            gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-60.))),
            cx,
        );
    });
    until_shown(open.window, row, cx).await;
    act(open.window, cx, |window, _| {
        assert!(window.find(row).bounds().size.height >= px(24.))
    });
    open.click(row, cx);
    assert_eq!(open.selection(cx).as_deref(), Some("fx:gamma:3"));
}

#[gpui_kit::test]
async fn postings_no_run_triaged_have_no_charts(cx: &mut TestAppContext) {
    let open = Open::new(cx).await;
    open.app
        .models
        .jobs
        .update(cx, |jobs, cx| jobs.set_view(JobView::Pending, cx));
    let said = said(open.window, cx);
    has(
        &said,
        &[
            "These charts show fit, relevance and priority, which postings awaiting triage do not have yet.",
        ],
    );
    assert!(!said.contains("Role fit"));
}

#[gpui_kit::test]
async fn stats_with_nothing_in_them_say_so_card_by_card(cx: &mut TestAppContext) {
    let open = Open::over(
        |f| {
            let mut s = read_json(&f.path("stats.json"));
            for (part, empty) in [
                ("total", json!(0)),
                ("companies", json!([])),
                ("keywords", json!([])),
                ("fit", json!({})),
                ("state", json!({})),
                ("remote_listed", json!(0)),
                (
                    "salary",
                    json!({"currency": "USD", "listed": 0, "other": 0, "unlisted": 0, "median": 0, "buckets": []}),
                ),
            ] {
                s[part] = empty;
            }
            f.write("stats.json", &s);
            let mut page = read_json(&f.path("list.json"));
            page["jobs"] = json!([]);
            f.write("list.json", &page);
        },
        (3000., 600.),
        cx,
    )
    .await;
    has(
        &said(open.window, cx),
        &[
            "0 roles",
            "No dated roles",
            "No keywords",
            "No companies",
            "No stated pay",
            "0 state pay · 0 none",
            "No locations",
            "Pay (USD)",
            "Where",
        ],
    );
}

#[gpui_kit::test]
async fn charts_that_could_not_be_read_say_why(cx: &mut TestAppContext) {
    let open = Open::over(|f| f.remove("stats.json"), (1000., 600.), cx).await;
    let error = open
        .app
        .models
        .jobs
        .read_with(cx, |jobs, _| jobs.stats_error().unwrap().to_owned());
    let said = said(open.window, cx);
    has(&said, &[&error]);
    assert!(!said.contains("Role fit"), "no chart of nothing");
    assert!(!open.list.calls_to("jobs stats").is_empty());
}

/// What assistive technology is told: each dot and each row a button, with its fit, its state and its hint.
#[gpui_kit::test]
async fn the_dots_and_the_bars_are_buttons_that_say_themselves(cx: &mut TestAppContext) {
    if !alone_with_a11y_tree(
        "insights_view::tests::the_dots_and_the_bars_are_buttons_that_say_themselves",
    ) {
        return;
    }
    let open = Open::new(cx).await;
    act(open.window, cx, |window, _| {
        let bar = window.find("insights.fit.strong_fit");
        assert!(
            bar.label()
                .unwrap()
                .starts_with(&format!("{STRONG_FIT_LABEL}: ")),
            "{:?}",
            bar.label()
        );
        assert_eq!(bar.description(), Some("Toggles fit filter"));
        assert!(bar.bounds().size.height >= px(24.));
    });
    assert!(act(open.window, cx, |window, _| window.is_a11y_active()));
    let point = format!(
        "Platform Engineer, Alpha Labs, fit {STRONG_FIT_LABEL}, relevance 85, 9 days old, dated by board"
    );
    has(
        &said(open.window, cx),
        &[
            &point,
            "Relevance against age for 4 roles",
            "Insights layout",
            "Relevance × age presentation",
        ],
    );
    open.click("insights.scatter.point.fx:alpha:1", cx);
    assert_eq!(open.selection(cx).as_deref(), Some(A));
    act(open.window, cx, |window, _| {
        assert_eq!(
            window.find("insights.scatter.point.fx:alpha:1").selected(),
            Some(true)
        );
        assert_eq!(
            window.find("insights.fit.strong_fit").selected(),
            Some(false)
        );
    });
    open.click("insights.fit.strong_fit", cx);
    act(open.window, cx, |window, _| {
        assert_eq!(
            window.find("insights.fit.strong_fit").selected(),
            Some(true)
        )
    });
}
