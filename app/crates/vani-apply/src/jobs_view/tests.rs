//! Ports what `JobsControlsTests.swift`, `JobsBackToTopTests.swift` and `testCommandAIsTheTopTriageAsk…` say of the
//! list, and draws and works each of its other controls.
//!
//! Left out: the Insights cards and the scatter (`insights_view`), the detail's own Back to top (`job_detail`),
//! `testARowOpensWhileTheWindowIsNotKey`, about the macOS host those tests drive, and `ListTopScrollerTests`, about
//! the AppKit table under a SwiftUI list: this list scrolls itself.

use std::path::Path;

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{MouseDownEvent, MouseUpEvent, PlatformInput, ScrollDelta, TestAppContext, point};
use serde_json::Value;

use super::*;
use crate::jobs_fixture::{
    A, B, JobsFixture, ROLES, STRONG_FIT_LABEL, eventually, fresh_order, job, pause, read_json,
    script, standard_order, strong_order,
};
use crate::test_app::{TestApp, act, alone_with_a11y_tree, shows, until_shown};

struct Pane {
    app: TestApp,
    fake: JobsFixture,
    window: AnyWindowHandle,
    view: Entity<JobsView>,
}

impl Pane {
    /// The pane over a fake vani, with its first answer on the screen.
    async fn open(cx: &mut TestAppContext) -> Self {
        Self::over(JobsFixture::new(), (1180., 760.), cx).await
    }

    async fn over(fake: JobsFixture, size: (f32, f32), cx: &mut TestAppContext) -> Self {
        fake.hook(
            r#"case "$1 $2" in"#,
            "\n\"watchlist list\") exec cat \"$d/watchlist.json\" ;;",
        );
        let app = TestApp::new(cx).await;
        script(
            &app.path("vani"),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", fake.vani().display()),
        );
        let (window, view) = app
            .window(size, cx, |window, cx| {
                cx.new(|cx| JobsView::new(window, cx))
            })
            .await;
        let this = Self {
            app,
            fake,
            window,
            view,
        };
        this.until("the first answer", cx, |m| {
            m.page().is_some() || m.error().is_some()
        })
        .await;
        this.settle(cx);
        this
    }

    fn settle(&self, cx: &mut TestAppContext) {
        act(self.window, cx, |_, _| {});
        act(self.window, cx, |_, _| {});
    }

    fn model<R>(&self, cx: &mut TestAppContext, look: impl FnOnce(&JobsModel) -> R) -> R {
        self.app.models.jobs.read_with(cx, |m, _| look(m))
    }

    async fn until(&self, what: &str, cx: &mut TestAppContext, done: impl Fn(&JobsModel) -> bool) {
        let jobs = self.app.models.jobs.clone();
        eventually(cx, what, |cx| done(jobs.read(cx))).await;
        self.settle(cx);
    }

    async fn until_listed(&self, keys: Vec<&'static str>, cx: &mut TestAppContext) {
        self.until("the list", cx, |m| {
            m.jobs()
                .iter()
                .map(|j| j.key.as_str())
                .eq(keys.iter().copied())
        })
        .await;
        let drawn = self.view.read_with(cx, |v, _| {
            v.rows
                .jobs
                .iter()
                .map(|j| j.key.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(drawn, keys);
    }

    /// A dialog that closes fades first.
    async fn until_closed(&self, id: &'static str, cx: &mut TestAppContext) {
        let window = self.window;
        eventually(cx, "the dialog gone", |cx| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(id).is_none()
            })
            .unwrap()
        })
        .await;
    }

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| window.click(id, cx));
    }

    fn click_label(&self, label: &str, cx: &mut TestAppContext) {
        let label = label.to_owned();
        act(self.window, cx, move |window, cx| {
            window.render_frame(cx);
            let position = window.find_by_label(&label).bounds().center();
            let (button, click_count) = (MouseButton::Left, 1);
            let down = MouseDownEvent {
                button,
                position,
                click_count,
                ..MouseDownEvent::default()
            };
            let up = MouseUpEvent {
                button,
                position,
                click_count,
                ..MouseUpEvent::default()
            };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        });
    }

    fn click_row(&self, key: &str, modifiers: Modifiers, cx: &mut TestAppContext) {
        let id = row_id(key);
        act(self.window, cx, move |window, cx| {
            window.click_with_modifiers(id, modifiers, cx)
        });
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        let key = key.replace(
            "secondary",
            if cfg!(target_os = "macos") {
                "cmd"
            } else {
                "ctrl"
            },
        );
        act(self.window, cx, move |window, cx| window.press(&key, cx));
        // The app's own window hears the key go up.
        cx.update(crate::window_key_monitor::key_released);
    }

    fn picked(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.model(cx, |m| m.selected_keys().iter().cloned().collect())
    }

    fn label(&self, id: &'static str, cx: &mut TestAppContext) -> String {
        cx.update_window(self.window, |_, window, _| {
            let found = window.find(id);
            found
                .label()
                .or(found.value())
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap()
    }

    fn says(&self, label: &str, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.window, |_, window, _| {
            window.try_find_by_label(label).is_some_and(|e| e.visible())
        })
        .unwrap()
    }
}

/// The list the fake answers with, over `change`.
fn change_list(fake: &JobsFixture, change: impl FnOnce(&mut Value)) {
    let path = fake.path("list.json");
    let mut page = read_json(&path);
    change(&mut page);
    fake.write("list.json", &page);
}

fn secondary() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::command()
    } else {
        Modifiers::control()
    }
}

// MARK: - What it shows

#[gpui_kit::test]
async fn it_opens_on_the_new_roles(cx: &mut TestAppContext) {
    if !alone_with_a11y_tree("jobs_view::tests::it_opens_on_the_new_roles") {
        return;
    }
    let pane = Pane::open(cx).await;
    pane.until_listed(standard_order(), cx).await;
    assert_eq!(pane.label("jobs.view.new", cx), "New (4)");
    assert_eq!(pane.label("jobs.view.saved", cx), "Saved");
    assert_eq!(pane.label("jobs.count", cx), "4 roles");
    assert!(shows(pane.window, "jobs.first_row", cx));
    let said = cx
        .update_window(pane.window, |_, window, _| {
            window
                .find(row_id(A))
                .label()
                .unwrap_or_default()
                .to_string()
        })
        .unwrap();
    assert!(
        said.starts_with("Platform Engineer, Alpha Labs, Best fit"),
        "{said}"
    );
    assert!(said.contains("posted 9 days ago"), "{said}");
    assert!(!shows(pane.window, "jobs.active_filters", cx));
    assert!(!shows(pane.window, "jobs.stale", cx));
}

#[gpui_kit::test]
async fn no_answer_is_an_error_with_try_again(cx: &mut TestAppContext) {
    let fake = JobsFixture::new();
    let good = read_json(&fake.path("list.json"));
    fake.break_list_reply();
    let pane = Pane::over(fake, (820., 520.), cx).await;
    assert!(shows(pane.window, "jobs.failed", cx));
    assert!(!shows(pane.window, "jobs.first_row", cx));
    assert!(
        !shows(pane.window, "jobs.count", cx),
        "a count nobody sent is not shown"
    );
    pane.fake.write("list.json", &good);
    pane.click("jobs.failed.retry", cx);
    pane.until_listed(standard_order(), cx).await;
    assert!(!shows(pane.window, "jobs.failed", cx));
}

#[gpui_kit::test]
async fn a_failed_refresh_keeps_the_rows_under_a_banner(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    let good = read_json(&pane.fake.path("list.json"));
    pane.fake.break_list_reply();
    pane.click("jobs.refresh", cx);
    until_shown(pane.window, "jobs.stale", cx).await;
    assert!(shows(pane.window, "jobs.first_row", cx));
    pane.fake.write("list.json", &good);
    pane.click("jobs.stale.retry", cx);
    pane.until("a good list", cx, |m| m.error().is_none()).await;
    assert!(!shows(pane.window, "jobs.stale", cx));
}

#[gpui_kit::test]
async fn an_empty_ledger_and_an_empty_view_say_so(cx: &mut TestAppContext) {
    let fake = JobsFixture::new();
    fake.set_list_reply(&[], &json!({"new": 0, "all": 0}), &[]);
    change_list(&fake, |page| page["records"] = json!(0));
    let pane = Pane::over(fake, (1180., 760.), cx).await;
    assert!(shows(pane.window, "jobs.no_postings", cx));
    // Postings, but none in this view, and some waiting for triage.
    change_list(&pane.fake, |page| {
        page["records"] = json!(9);
        page["pending"] = json!({"total": 5, "matching": 5, "companies": []});
    });
    pane.click("jobs.refresh", cx);
    until_shown(pane.window, "jobs.empty", cx).await;
    assert!(shows(pane.window, "jobs.triage_now", cx));
    assert!(!shows(pane.window, "jobs.empty.clear_search", cx));
}

#[gpui_kit::test]
async fn a_role_with_everything_and_a_role_with_nothing_draw(cx: &mut TestAppContext) {
    let fake = JobsFixture::new();
    change_list(&fake, |page| {
        let long = "Principal ".repeat(400);
        let full = &mut page["jobs"][0];
        full["title"] = json!(long);
        full["note"] = json!("**not bold** <b>nor this</b>");
        full["closed"] = json!(true);
        full["rank"] = json!(91.4);
        full["mark"] = json!("applied");
        full["source"] = json!("himalayas");
        full["source_note"] = json!("Roles from this board carry its notice.");
        full["keywords"] = json!([{"term": "Rust", "cat": "lang", "n": 1, "target": true}, {"term": "COBOL", "cat": "lang", "n": 1}]);
        page["jobs"][1] = json!({"key": B, "company": "", "title": "", "status": ""});
        page["total"] = json!(5000);
    });
    let pane = Pane::over(fake, (820., 520.), cx).await;
    assert_eq!(pane.model(cx, |m| m.error().map(str::to_owned)), None);
    let first = cx
        .update_window(pane.window, |_, window, _| {
            window.find("jobs.first_row").bounds()
        })
        .unwrap();
    assert!(
        f32::from(first.size.height) < 400.,
        "a huge title takes two lines: {first:?}"
    );
    assert!(shows(pane.window, "jobs.cap_pill", cx));
    assert_eq!(pane.model(cx, |m| m.jobs().len()), 4);
}

// MARK: - The toolbar

#[gpui_kit::test]
async fn sort_newest_first_sorts_by_freshness(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    pane.click("jobs.sort", cx);
    pane.click_label(JobSort::Fresh.title(), cx);
    pane.until_listed(fresh_order(), cx).await;
    assert_eq!(pane.model(cx, JobsModel::sort), JobSort::Fresh);
    let calls = pane.fake.calls_to("jobs list");
    assert!(
        calls.iter().any(|c| c.contains("--sort fresh")),
        "{calls:?}"
    );
}

#[gpui_kit::test]
async fn a_fit_is_filtered_by_its_vani_label_and_removed_by_its_chip(cx: &mut TestAppContext) {
    // The label table belongs to the whole process.
    if !crate::jobs_fixture::alone(
        "jobs_view::tests::a_fit_is_filtered_by_its_vani_label_and_removed_by_its_chip",
    ) {
        return;
    }
    let pane = Pane::open(cx).await;
    pane.until("vani's labels", cx, |_| {
        Job::label("strong_fit") == STRONG_FIT_LABEL
    })
    .await;
    pane.click("jobs.filter_button", cx);
    pane.click_label("Role fit", cx);
    pane.click_label(STRONG_FIT_LABEL, cx);
    pane.until_listed(strong_order(), cx).await;
    assert!(shows(pane.window, "jobs.active_filters", cx));
    pane.click("jobs.filter_chip.fit:strong_fit", cx);
    pane.until_listed(standard_order(), cx).await;
    assert!(!shows(pane.window, "jobs.active_filters", cx));
}

#[gpui_kit::test]
async fn every_filter_has_a_chip_that_removes_only_it(_cx: &mut TestAppContext) {
    let one = |s: &str| BTreeSet::from([s.to_owned()]);
    let mut all = JobFilter::default();
    for codes in [
        &mut all.categories,
        &mut all.fits,
        &mut all.work_modes,
        &mut all.sponsorships,
        &mut all.seniorities,
        &mut all.countries,
        &mut all.states,
        &mut all.areas,
    ] {
        *codes = one("none");
    }
    all.or_remote = true;
    all.min_salary = Some(150_000);
    all.salary_listed = true;
    all.min_relevance = Some(50);
    all.max_age_days = Some(7);
    all.open_only = true;
    let chips = filter_chips(&all);
    assert_eq!(chips.len(), 14);
    let labels: Vec<_> = chips.iter().map(|c| c.label.as_str()).collect();
    for label in [
        "No country",
        "No state",
        "Or remote",
        "≥ 150k/yr",
        "Stating pay",
        "Relevance ≥ 50",
        "≤ 7 days",
    ] {
        assert!(labels.contains(&label), "{label}: {labels:?}");
    }
    let mut left = all.clone();
    for (n, chip) in chips.iter().enumerate() {
        let before = left.clone();
        (chip.remove)(&mut left);
        // Or remote stops widening once the last place is gone.
        assert!(
            chip.id == "orRemote" || left != before,
            "{} removed nothing",
            chip.id
        );
        assert!(
            filter_chips(&left).iter().all(|c| c.id != chip.id),
            "{n}: {}",
            chip.id
        );
    }
    assert!(left.is_empty());
    all.set_remote_only(true);
    assert!(filter_chips(&all).iter().any(|c| c.label == "Remote only"));
}

#[gpui_kit::test]
async fn a_search_waits_for_the_typing_and_clears_at_once(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    let before = pane.fake.calls_to("jobs list").len();
    pane.click("jobs.search", cx);
    for letter in ["z", "z", "z"] {
        act(pane.window, cx, |window, cx| window.input(letter, cx));
    }
    assert_eq!(pane.model(cx, |m| m.query().to_owned()), "zzz");
    pane.fake
        .set_list_reply(&[], &json!({"new": 4, "all": 4}), &[]);
    until_shown(pane.window, "jobs.empty", cx).await;
    let calls = pane.fake.calls_to("jobs list")[before..].to_vec();
    assert_eq!(
        calls.iter().filter(|c| c.contains("zzz")).count(),
        1,
        "{calls:?}"
    );
    pane.fake.list_notes(&[]);
    pane.click("jobs.empty.clear_search", cx);
    pane.until_listed(standard_order(), cx).await;
    assert_eq!(pane.model(cx, |m| m.query().to_owned()), "");
}

#[gpui_kit::test]
async fn a_query_set_elsewhere_reaches_the_field_and_the_list(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    pane.app
        .models
        .jobs
        .update(cx, |m, cx| m.set_query("alpha", cx));
    pane.settle(cx);
    assert_eq!(
        pane.view
            .read_with(cx, |v, cx| v.search.read(cx).value().to_string()),
        "alpha"
    );
    let fake = &pane.fake;
    eventually(cx, "a list for it", |_| {
        fake.calls_to("jobs list")
            .iter()
            .any(|c| c.contains("alpha"))
    })
    .await;
}

#[gpui_kit::test]
async fn a_place_is_searched_for_and_ticked(cx: &mut TestAppContext) {
    let fake = JobsFixture::new();
    change_list(&fake, |page| {
        page["where"] = json!({"country": {"Canada": 1200, "United States": 3, "none": 1},
            "state": {"TX": 2}, "area": [{"area": "Austin", "n": 2}, {"area": "Paris, France", "n": 1}]});
    });
    let pane = Pane::over(fake, (820., 520.), cx).await;
    pane.click("jobs.location", cx);
    until_shown(pane.window, "jobs.location.content", cx).await;
    let bounds = cx
        .update_window(pane.window, |_, w, _| {
            w.find("jobs.location.content").bounds()
        })
        .unwrap();
    assert!(bounds.bottom() <= px(520.), "{bounds:?}");
    let disabled = cx
        .update_window(pane.window, |_, w, _| {
            w.find("jobs.location.or_remote").disabled()
        })
        .unwrap();
    assert_eq!(disabled, Some(true), "nothing to widen yet");
    // The search field has the keys, and filters only this list.
    let before = pane.fake.calls_to("jobs list").len();
    act(pane.window, cx, |window, cx| window.input("cana", cx));
    let found = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(pane.window, |_, w, _| w.try_find(id).is_some())
            .unwrap()
    };
    assert!(found(cx, "jobs.location.Countries.Canada"));
    assert!(!found(cx, "jobs.location.Countries.United States"));
    assert_eq!(pane.fake.calls_to("jobs list").len(), before);
    pane.app
        .models
        .jobs
        .update(cx, |m, _| assert_eq!(m.query(), ""));
    act(pane.window, cx, |window, cx| {
        window.scroll(
            "jobs.location.content",
            ScrollDelta::Pixels(point(px(0.), px(-400.))),
            cx,
        );
    });
    pane.click("jobs.location.Countries.Canada", cx);
    pane.until("the country", cx, |m| {
        m.filter().countries.contains("Canada")
    })
    .await;
    pane.click("jobs.location.clear", cx);
    pane.until("no place", cx, |m| m.filter().is_empty()).await;
    // A name with a comma would be two filters.
    let areas = pane.model(cx, |m| PlaceKind::Area.rows(m, ""));
    assert_eq!(
        areas.iter().map(|r| r.token.as_str()).collect::<Vec<_>>(),
        ["Austin"]
    );
}

#[gpui_kit::test]
async fn an_export_asks_about_exported_roles_and_shows_the_file(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    let export = |pane: &Pane, cx: &mut TestAppContext| {
        pane.click("jobs.export", cx);
        pane.click_label("All 4 Roles", cx);
    };
    export(&pane, cx);
    until_shown(pane.window, "jobs.export.repeat.title", cx).await;
    // Cancel writes nothing and says nothing.
    pane.click("jobs.export.repeat.cancel", cx);
    pane.until("the end", cx, |m| !m.exporting()).await;
    assert!(!cx.did_prompt_for_new_path());
    assert!(
        pane.app
            .models
            .feedback
            .read_with(cx, |f, _| f.current_alert().is_none())
    );
    pane.until_closed("jobs.export.repeat.title", cx).await;

    export(&pane, cx);
    until_shown(pane.window, "jobs.export.repeat.title", cx).await;
    pane.click("jobs.export.include", cx);
    for _ in 0..500 {
        if cx.did_prompt_for_new_path() {
            break;
        }
        pause(cx, 10).await;
    }
    let file = pane.app.path("roles.xlsx");
    let answer = file.clone();
    cx.simulate_new_path_selection(move |folder: &Path| {
        assert!(folder.is_absolute());
        Some(answer)
    });
    let feedback = pane.app.models.feedback.clone();
    eventually(cx, "the alert", |cx| {
        feedback.read(cx).current_alert().is_some()
    })
    .await;
    let alert = feedback.read_with(cx, |f, _| f.current_alert().cloned().unwrap());
    assert_eq!(alert.title, "Exported to Excel");
    assert_eq!(alert.retry_label, SHOW_IN_FILES);
    assert!(alert.on_retry.is_some());
    assert!(pane.model(cx, |m| m.exported().is_none()), "said once");
    let calls = pane.fake.calls_to("jobs export");
    assert!(
        calls.last().unwrap().contains(file.to_str().unwrap()),
        "{calls:?}"
    );
}

#[gpui_kit::test]
async fn a_question_whose_window_goes_is_cancelled(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    let prompt = JobsExportRepeatPrompt {
        title: "Again?".into(),
        message: "One of them.".into(),
    };
    let answer = cx.update(|cx| ask_about_exported(&prompt, pane.window, cx));
    pane.settle(cx);
    assert!(shows(pane.window, "jobs.export.repeat.title", cx));
    cx.update_window(pane.window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(answer.await, None);
    let answer = cx.update(|cx| ask_about_exported(&prompt, pane.window, cx));
    assert_eq!(answer.await, None);
}

#[test]
fn command_a_is_the_top_triage_ask_unless_text_or_a_sheet_has_the_key() {
    let offer = |key: &'static str, text_editing: bool, sheet: bool| {
        let (modifiers, key) = key.rsplit_once('-').unwrap_or(("", key));
        let mut held = if modifiers.contains("secondary") {
            secondary()
        } else {
            Modifiers::default()
        };
        held.shift = modifiers.contains("shift");
        held.alt = modifiers.contains("alt");
        let key = Keystroke {
            modifiers: held,
            key: key.into(),
            ..Keystroke::default()
        };
        TopTriageKey::should_offer(
            &key,
            WindowKeyFocus {
                text_editing,
                sheet,
            },
        )
    };
    assert!(offer("secondary-a", false, false));
    assert!(
        !offer("secondary-shift-a", false, false),
        "that is Mark Applied"
    );
    assert!(!offer("secondary-alt-a", false, false));
    assert!(!offer("secondary-a", true, false));
    assert!(!offer("secondary-a", false, true));
    assert!(!offer("secondary-b", false, false));
    assert!(!offer("a", false, false));
}

#[gpui_kit::test]
async fn the_top_of_the_list_is_asked_about_and_selected(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    pane.press("secondary-a", cx);
    assert!(shows(pane.window, "jobs.triage.top.title", cx));
    pane.click("jobs.triage.top.cancel", cx);
    pane.until_closed("jobs.triage.top.title", cx).await;
    assert!(pane.picked(cx).is_empty());
    assert!(!pane.view.read_with(cx, |v, _| v.asking_top_triage));
    pane.press("secondary-a", cx);
    assert!(shows(pane.window, "jobs.triage.top.title", cx));
    pane.click("jobs.triage.top.4", cx);
    pane.until("the selection", cx, |m| m.selected_keys().len() == 4)
        .await;
    // In the search field the key is the field's Select All.
    pane.until_closed("jobs.triage.top.title", cx).await;
    pane.click("jobs.search", cx);
    pane.press("secondary-a", cx);
    assert!(!shows(pane.window, "jobs.triage.top.title", cx));
}

#[gpui_kit::test]
async fn insights_opens_from_its_button_and_its_key(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    pane.click("jobs.insights", cx);
    assert!(pane.model(cx, JobsModel::show_insights));
    assert!(pane.view.read_with(cx, |v, _| v.insights.is_some()));
    pane.press("secondary-i", cx);
    assert!(!pane.model(cx, JobsModel::show_insights));
    assert!(pane.view.read_with(cx, |v, _| v.insights.is_none()));
}

// MARK: - Saved searches

#[gpui_kit::test]
async fn saved_searches_list_their_boards_or_say_why_not(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    // No watchlist file: the read fails, and is not an empty list.
    pane.click("jobs.saved_searches", cx);
    until_shown(pane.window, "jobs.saved_searches.error", cx).await;
    pane.fake.put("watchlist.json", "[]");
    pane.click("jobs.saved_searches.retry", cx);
    until_shown(pane.window, "jobs.saved_searches.empty", cx).await;
    pane.click("jobs.saved_searches.setup", cx);
    assert!(
        pane.app
            .models
            .app
            .read_with(cx, |app, _| app.show_onboarding_wizard())
    );
}

// MARK: - The rows

#[gpui_kit::test]
async fn clicks_and_keys_select_rows(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    let keys = standard_order();
    pane.click_row(A, Modifiers::default(), cx);
    assert_eq!(pane.picked(cx), [A]);
    pane.click_row(B, secondary(), cx);
    assert_eq!(pane.picked(cx), [A, B]);
    pane.click_row(A, secondary(), cx);
    assert_eq!(pane.picked(cx), [B]);
    // From the last plain or toggling click to this one.
    pane.click_row(keys[1], Modifiers::default(), cx);
    pane.click_row(keys[3], Modifiers::shift(), cx);
    assert_eq!(pane.picked(cx).len(), 3);
    pane.click_row(keys[0], Modifiers::shift(), cx);
    assert_eq!(pane.picked(cx).len(), 2);

    pane.click_row(keys[0], Modifiers::default(), cx);
    pane.press("down", cx);
    assert_eq!(pane.picked(cx), [keys[1]]);
    pane.press("shift-down", cx);
    pane.press("shift-down", cx);
    assert_eq!(pane.picked(cx).len(), 3);
    pane.press("shift-up", cx);
    assert_eq!(pane.picked(cx).len(), 2);
    pane.press("end", cx);
    assert_eq!(pane.picked(cx), [keys[3]]);
    pane.press("down", cx);
    assert_eq!(pane.picked(cx), [keys[3]], "the end is the end");
    pane.press("home", cx);
    assert_eq!(pane.picked(cx), [keys[0]]);
    pane.press("pagedown", cx);
    assert_ne!(pane.picked(cx), [keys[0]]);
}

#[gpui_kit::test]
async fn the_menu_of_a_selection_copies_it_and_of_a_row_marks_it(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    pane.click_row(A, Modifiers::default(), cx);
    pane.click_row(B, secondary(), cx);
    act(pane.window, cx, |window, cx| {
        window.right_click(row_id(B), cx)
    });
    pane.click_label("Copy 2 Titles", cx);
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_eq!(
        copied,
        "Platform Engineer · Alpha Labs\nBackend Engineer · Delta Tools"
    );

    // A row outside the selection has a menu of its own, which leaves the selection alone.
    let other = ROLES[2].key;
    pane.fake.set_write_reply(other, &json!({"mark": "saved"}));
    act(pane.window, cx, |window, cx| {
        window.right_click(row_id(other), cx)
    });
    assert!(pane.says("Mark Applied", cx));
    assert_eq!(pane.picked(cx), [A, B]);
    pane.click_label("Save", cx);
    let fake = &pane.fake;
    eventually(cx, "the mark", |_| {
        fake.calls_to("jobs mark").iter().any(|c| c.contains(other))
    })
    .await;
}

#[gpui_kit::test]
async fn excluding_a_company_is_confirmed_first(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    act(pane.window, cx, |window, cx| {
        window.right_click(row_id(A), cx)
    });
    pane.click_label(
        "Exclude “Alpha Labs”. Add this company to Settings › Exclude postings: Jobs hides its roles and the next run drops them.",
        cx,
    );
    let asked = pane
        .app
        .models
        .feedback
        .read_with(cx, |f, _| f.pending_confirmation().map(|r| r.title.clone()));
    assert_eq!(asked.as_deref(), Some("Exclude “Alpha Labs”?"));
    assert!(pane.fake.calls_to("config exclude --set").is_empty());
}

/// The question of the cost goes up over the list, and closing it spends nothing.
#[gpui_kit::test]
async fn a_cost_is_asked_over_the_list_and_closing_it_spends_nothing(cx: &mut TestAppContext) {
    let pane = Pane::open(cx).await;
    pane.fake.put(
        "dry.json",
        r#"{"key":"fx:alpha:1","dry_run":true,"model":"claude-sonnet-5-5","estimate":{"input_tokens":1800,"typical_usd":0.0053,"max_usd":0.0164,"daily_cap_usd":20,"spent_usd":1.25,"remaining_usd":18.75,"cap_reached":false}}"#,
    );
    pane.fake.hook(
        r#"case "$1 $2" in"#,
        "\n\"jobs retriage\") exec cat \"$d/dry.json\" ;;",
    );
    let jobs = pane.app.models.jobs.clone();
    let job = pane.model(cx, |m| m.jobs()[0].clone());
    jobs.update(cx, |m, cx| m.start_retriage(&job, cx));
    let retriage = pane.model(cx, |m| m.retriage.clone());
    eventually(cx, "the question", |cx| {
        retriage.read(cx).confirming().is_some()
    })
    .await;
    until_shown(pane.window, "retriage.confirm", cx).await;
    act(pane.window, cx, |window, cx| window.press("escape", cx));
    assert!(
        !retriage.read_with(cx, |m, _| m.is_busy()),
        "another may start"
    );
    let calls = pane.fake.calls_to("jobs retriage");
    assert!(
        !calls.is_empty() && calls.iter().all(|c| c.contains("--dry-run")),
        "{calls:?}"
    );
}

#[test]
fn a_terminal_stage_does_not_become_the_other() {
    assert!(!stage_blocked(JobStage::Rejected, None));
    assert!(stage_blocked(JobStage::Rejected, Some(JobStage::Withdrawn)));
    assert!(!stage_blocked(JobStage::Rejected, Some(JobStage::Rejected)));
    assert!(!stage_blocked(
        JobStage::Rejected,
        Some(JobStage::Interview)
    ));
}

/// Adds `n` roles to the four.
fn with_fillers(fake: &JobsFixture, n: usize) {
    change_list(fake, |page| {
        let jobs = page["jobs"].as_array_mut().unwrap();
        for i in 0..n {
            let mut filler = job(&ROLES[3]);
            filler["key"] = json!(format!("fx:filler:{i:02}"));
            filler["title"] = json!(format!("Filler Role {i:02}"));
            filler["company"] = json!(format!("Filler {i:02}"));
            jobs.push(filler);
        }
        page["total"] = json!(n + 4);
        page["shown"] = json!(n + 4);
    });
}

#[gpui_kit::test]
async fn back_to_top_appears_once_scrolled_and_returns_to_the_first_row(cx: &mut TestAppContext) {
    let fake = JobsFixture::new();
    with_fillers(&fake, 60);
    let pane = Pane::over(fake, (1180., 760.), cx).await;
    let top = |cx: &mut TestAppContext| {
        pane.view
            .read_with(cx, |v, _| v.list.logical_scroll_top().item_ix)
    };
    assert_eq!(top(cx), 0);
    assert!(!shows(pane.window, "jobs.back_to_top", cx));
    act(pane.window, cx, |window, cx| {
        window.scroll(
            "jobs.rows",
            ScrollDelta::Pixels(point(px(0.), px(-2000.))),
            cx,
        );
    });
    pane.settle(cx);
    let scrolled = top(cx);
    assert!(scrolled > 5, "{scrolled}");
    assert!(shows(pane.window, "jobs.back_to_top", cx));
    // A reload with one more row on top keeps the place.
    change_list(&pane.fake, |page| {
        let mut first = job(&ROLES[0]);
        first["key"] = json!("fx:fresh:9");
        page["jobs"].as_array_mut().unwrap().insert(0, first);
    });
    pane.click("jobs.refresh", cx);
    pane.until("the longer list", cx, |m| m.jobs().len() == 65)
        .await;
    assert_eq!(top(cx), scrolled + 1);
    pane.click("jobs.back_to_top", cx);
    pane.settle(cx);
    assert_eq!(top(cx), 0);
    assert!(!shows(pane.window, "jobs.back_to_top", cx));
    assert!(pane.picked(cx).is_empty(), "scrolling back selects nothing");
    // The keys bring their row into view.
    pane.click_row("fx:fresh:9", Modifiers::default(), cx);
    pane.press("end", cx);
    pane.settle(cx);
    assert!(top(cx) > 40);
    let last = row_id("fx:filler:59");
    assert!(
        cx.update_window(pane.window, |_, w, _| w.find(last).visible())
            .unwrap()
    );
}

#[gpui_kit::test]
async fn possible_duplicates_are_hidden_on_request_and_shown_again(cx: &mut TestAppContext) {
    let fake = JobsFixture::new();
    change_list(&fake, |page| {
        page["jobs"][1]["dup_candidate_of"] = json!(A);
    });
    let pane = Pane::over(fake, (1180., 760.), cx).await;
    let drawn = |cx: &mut TestAppContext| pane.view.read_with(cx, |v, _| v.rows.jobs.len());
    let kept = 3;
    assert_eq!(
        pane.model(cx, |m| m.page_index().without_possible_duplicates.len()),
        kept
    );
    assert_eq!(drawn(cx), 4);
    pane.click("jobs.filter_button", cx);
    pane.click_label(
        "Hide possible duplicates. Hides a role that looks like another one in this list. The role stays saved.",
        cx,
    );
    assert!(cx.update(|cx| hide_duplicates(cx)));
    assert_eq!(drawn(cx), kept);
    let preferences = pane
        .app
        .models
        .app
        .read_with(cx, |app, _| app.preferences().clone());
    eventually(cx, "the setting kept", |_| {
        preferences.bool(HIDE_DUPLICATES_KEY) == Some(true)
    })
    .await;
    cx.update(|cx| set_hide_duplicates(false, cx));
    pane.settle(cx);
    assert_eq!(drawn(cx), 4);
}

// MARK: - Words

#[test]
fn numbers_places_and_filters_in_words() {
    assert_eq!(
        [0, 999, 1000, 1_234_567, -4321].map(formatted),
        ["0", "999", "1,000", "1,234,567", "-4,321"]
    );
    let names: Vec<String> = (1..=8).map(|n| format!("P{n}")).collect();
    assert_eq!(listed_places(&names), "P1, P2, P3, P4, P5, P6, and 2 more");
    assert_eq!(listed_places(&names[..2]), "P1, P2");
    let mut filter = JobFilter::default();
    assert_eq!(
        location_help(&filter),
        "Tick countries to include them when you export."
    );
    filter.set_remote_only(true);
    assert!(location_help(&filter).ends_with(" Remote roles only."));
    assert_eq!(location_count(&filter), 1);
}
