//! JobsModel in this process against the fake `vani jobs` (`jobs_fixture`).
//!
//! Left out: `testOnlyTheOtherEndingIsBlocked` tests the stage buttons, which are the Jobs view's.

use std::time::Instant;

use gpui_kit::TestAppContext;
use serde_json::{Value, json};
use vani_kit::jobs::JobsClientOptions;
use vani_kit::labels::LabelsSource;

use super::*;
use crate::jobs_fixture::*;

mod exclusions;
mod export_flight;
mod notes;

impl Jobs {
    fn plain(f: &JobsFixture, cx: &TestAppContext) -> Self {
        Self::over(f.client(), JobsModelOptions::default(), cx)
    }

    /// The re-list after a write is kept out of the test.
    fn unreconciled(f: &JobsFixture, cx: &TestAppContext) -> Self {
        let mut jobs = Self::plain(f, cx);
        jobs.update(|m, _| m.set_reconcile_delay(Duration::from_secs(30)));
        jobs
    }

    fn edit(&mut self, key: &str, text: &str) {
        self.update(|m, cx| m.edit_note(key, text, cx));
    }

    fn commit(&mut self, key: &str) -> Completion<bool> {
        self.update(|m, cx| m.commit_note(key, cx))
    }

    fn flush(&mut self, seconds: f64) -> Completion<Vec<String>> {
        self.update(|m, cx| m.flush_note_drafts(Duration::from_secs_f64(seconds), cx))
    }

    fn draft(&self, key: &str) -> Option<String> {
        self.read(|m| m.note_drafts().get(key).cloned())
    }

    fn keys(&self) -> Vec<String> {
        self.read(keys)
    }

    fn error(&self) -> Option<String> {
        self.read(|m| m.error().map(str::to_owned))
    }
}

fn keys(m: &JobsModel) -> Vec<String> {
    m.jobs().iter().map(|j| j.key.clone()).collect()
}

/// The label table is read once from `vani labels --json` and then drives
/// every menu and chart; the built-in table is not shown as vani's.
#[gpui_kit::test]
async fn labels_are_read_from_vani_once(cx: &mut TestAppContext) {
    if !alone("jobs_model::tests::labels_are_read_from_vani_once") {
        return;
    }
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    assert!(
        jobs.read(|m| m.labels_note().is_some()),
        "before the read, the fallback is declared"
    );
    jobs.refresh().await;
    jobs.refresh().await;
    assert_eq!(jobs.read(|m| m.labels_note().map(str::to_owned)), None);
    assert_eq!(labels::source(), LabelsSource::Vani);
    assert_eq!(
        Job::label("strong_fit"),
        STRONG_FIT_LABEL,
        "the menus read vani's words, not the built-in ones"
    );
    assert_eq!(f.calls_to("labels --json").len(), 1, "{:?}", f.calls());
    assert_eq!(jobs.keys(), standard_order());
}

#[gpui_kit::test]
async fn unreadable_labels_show_the_fallback_visibly_and_retry(cx: &mut TestAppContext) {
    if !alone("jobs_model::tests::unreadable_labels_show_the_fallback_visibly_and_retry") {
        return;
    }
    let f = JobsFixture::new();
    f.remove("labels.json");
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    let note = jobs
        .read(|m| m.labels_note().map(str::to_owned))
        .expect("a fallback must not look like vani's table");
    assert!(note.starts_with("Showing built-in labels"), "{note}");
    assert_eq!(labels::source(), LabelsSource::Fallback);
    assert_eq!(Job::label("strong_fit"), "Strong fit");
    assert_eq!(jobs.error(), None, "the list still loads without labels");
    assert_eq!(jobs.keys(), standard_order());
    jobs.refresh().await;
    assert_eq!(
        f.calls_to("labels --json").len(),
        2,
        "an unread table is retried at the next refresh"
    );
}

#[gpui_kit::test]
async fn refresh_lists_in_standard_order(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    assert_eq!(jobs.error(), None);
    assert_eq!(jobs.keys(), standard_order());
    jobs.read(|m| {
        assert!(!m.loading());
        assert!(
            m.stats().is_none(),
            "stats load only while Insights is open"
        );
    });
}

/// Each refresh tells vani which rows it put on screen: keys and 1-based
/// positions in list order, under one slate for the view and day, and no
/// title or company.
#[gpui_kit::test]
async fn refresh_reports_the_visible_rows_as_impressions(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    assert!(jobs.read(|m| m.impressions_error().is_none()));
    let calls = f.calls_to("impressions log");
    assert_eq!(calls.len(), 1, "{:?}", f.calls());
    assert!(
        calls[0].contains("--surface jobs") && calls[0].contains("--slate new-"),
        "{}",
        calls[0]
    );
    let sent = std::fs::read_to_string(f.path("impressions.in")).unwrap();
    let body: Value = serde_json::from_str(&sent).unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["key"].as_str().unwrap())
            .collect::<Vec<_>>(),
        standard_order()
    );
    assert_eq!(
        rows.iter()
            .map(|r| r["position"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    for role in &ROLES {
        assert!(
            !sent.contains(role.title) && !sent.contains(role.company),
            "posting text reached the request"
        );
    }
    jobs.refresh().await;
    let again = f.calls_to("impressions log").len();
    assert_eq!(
        again, 2,
        "a refresh reports again; vani keeps each key once per slate"
    );
}

#[gpui_kit::test]
async fn a_failed_impressions_report_is_kept_and_can_be_retried(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.hook(
        "\"impressions log\")",
        " if [ -f \"$d/no-imp\" ]; then echo '{\"error\":\"disk full\"}'; exit 1; fi;",
    );
    f.put("no-imp", "");
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    assert_eq!(
        jobs.read(|m| m.impressions_error().map(str::to_owned))
            .as_deref(),
        Some("disk full")
    );
    assert_eq!(
        jobs.keys(),
        standard_order(),
        "a failed report never blocks the list"
    );
    f.remove("no-imp");
    let first = jobs.update(|m, cx| m.retry_impressions(cx));
    let second = jobs.update(|m, cx| m.retry_impressions(cx));
    first.await;
    second.await;
    assert!(jobs.read(|m| m.impressions_error().is_none() && m.impressions_user_error().is_none()));
    assert_eq!(
        f.calls_to("impressions log").len(),
        2,
        "one retry at a time"
    );
}

#[gpui_kit::test]
async fn sort_and_filter_changes_relist(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.set_sort(JobSort::Fresh, cx));
    jobs.eventually("the fresh order", |m| keys(m) == fresh_order())
        .await;
    assert!(
        f.calls().iter().any(|c| c.contains("--sort fresh")),
        "{:?}",
        f.calls()
    );

    jobs.update(|m, cx| {
        m.set_sort(JobSort::Standard, cx);
        let fits = ["strong_fit".to_owned()].into();
        m.set_filter(
            JobFilter {
                fits,
                ..JobFilter::new()
            },
            cx,
        );
    });
    jobs.eventually("strong fits only", |m| keys(m) == strong_order())
        .await;
    jobs.update(|m, cx| m.clear_filter(cx));
    jobs.eventually("the full list again", |m| keys(m) == standard_order())
        .await;
}

/// Setters fire overlapping lists; whichever finishes last, the page shown
/// is the one the newest request asked for.
#[gpui_kit::test]
async fn a_newer_list_supersedes_an_older_one(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    for _ in 0..5 {
        jobs.update(|m, cx| m.set_sort(JobSort::Fresh, cx));
        jobs.update(|m, cx| m.set_sort(JobSort::Standard, cx));
    }
    jobs.refresh().await;
    // Let every superseded list finish; none of them may land.
    jobs.pause(300).await;
    assert_eq!(jobs.keys(), standard_order());
    assert!(!jobs.read(JobsModel::loading));
}

#[gpui_kit::test]
async fn insights_load_stats_with_the_list(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.set_show_insights(true, cx));
    jobs.eventually("stats", |m| m.stats().is_some()).await;
    jobs.read(|m| {
        assert_eq!(m.stats_error(), None);
        assert_eq!(m.stats().map(|s| s.total), Some(4));
        assert_eq!(m.gaps().map(|g| g.gaps.len()), Some(2));
    });
}

#[gpui_kit::test]
async fn selection_loads_the_detail(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    let key = ROLES[2].key;
    jobs.select(Some(key));
    assert_eq!(
        jobs.read(|m| m.selected().map(|j| j.key.clone()))
            .as_deref(),
        Some(key),
        "the list's copy till then"
    );
    jobs.eventually("the detail", |m| m.detail().is_some_and(|d| d.key == key))
        .await;
    assert!(jobs.read(|m| m.detail_error().is_none()));
    assert!(
        f.calls().contains(&format!("jobs show --json {key}")),
        "{:?}",
        f.calls()
    );

    jobs.select(None);
    assert!(jobs.read(|m| m.detail().is_none() && m.selected().is_none()));
}

/// `selection` and `selected_keys` follow each other: one key is the open role, several or none open nothing.
#[gpui_kit::test]
async fn the_open_role_follows_the_selected_rows(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    let set = |keys: &[&str]| {
        keys.iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<_>>()
    };
    jobs.select(Some(A));
    assert_eq!(jobs.read(|m| m.selected_keys().clone()), set(&[A]));
    jobs.update(|m, cx| m.set_selected_keys(set(&[B, A, "fx:gone:9"]), cx));
    jobs.read(|m| {
        assert_eq!(m.selection(), None);
        assert!(m.is_multi_selection());
        let selected: Vec<_> = m.selected_jobs().into_iter().map(|j| j.key).collect();
        assert_eq!(
            selected,
            [A, B],
            "in list order, without the row a reload removed"
        );
    });
    jobs.update(|m, cx| m.set_selected_keys(set(&[B]), cx));
    assert_eq!(jobs.selection().as_deref(), Some(B));
    jobs.select(None);
    assert!(jobs.read(|m| m.selected_keys().is_empty()));
    assert!(jobs.read(|m| m.selected_jobs().is_empty()));
}

/// A missing binary is an error, not an empty list, and a later good list clears it.
#[gpui_kit::test]
async fn a_failed_list_is_reported_and_recovers(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let binary = Rc::new(std::cell::RefCell::new(f.path("missing-vani")));
    let at = Rc::clone(&binary);
    let client: Rc<dyn Fn(&App) -> JobsClient> =
        Rc::new(move |_| JobsClient::new(at.borrow().clone(), JobsClientOptions::default()));
    let mut jobs = Jobs::over(client, JobsModelOptions::default(), cx);
    jobs.refresh().await;
    assert!(jobs.error().is_some());
    assert!(jobs.read(|m| m.page().is_none() && !m.loading()));

    *binary.borrow_mut() = f.vani();
    jobs.refresh().await;
    assert_eq!(jobs.error(), None);
    assert_eq!(jobs.keys(), standard_order());
}

/// The fake answers no `jobs mark`, as a vani that refuses would: the
/// error is shown and the list is not re-read as if the mark had landed.
#[gpui_kit::test]
async fn a_failed_mark_is_shown_and_changes_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    let lists = f.calls_to("jobs list").len();
    jobs.select(Some(A));
    jobs.update(|m, cx| m.set_mark(A, Some(JobMark::Hidden), cx))
        .await;
    assert_eq!(
        jobs.action_error().as_deref(),
        Some("fake vani: no reply for jobs mark")
    );
    assert_eq!(jobs.selection().as_deref(), Some(A));
    assert_eq!(f.calls_to("jobs list").len(), lists);
}

/// A failed mark's Retry writes it again, but not over a mark made or a list read since.
#[gpui_kit::test]
async fn a_retried_mark_is_dropped_once_the_list_moved_on(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.update(|m, cx| m.set_mark(A, Some(JobMark::Saved), cx))
        .await;
    let retry = jobs
        .read(JobsModel::action_retry)
        .expect("a mark can be tried again");
    jobs.cx.update(|cx| retry(cx)).await;
    assert_eq!(f.calls_to("jobs mark").len(), 2, "{:?}", f.calls());

    let stale = jobs.read(JobsModel::action_retry).expect("it failed again");
    jobs.refresh().await;
    jobs.cx.update(|cx| stale(cx)).await;
    assert_eq!(
        f.calls_to("jobs mark").len(),
        2,
        "a newer list superseded the retry"
    );
}

/// A mark that takes the job out of the view opens the job that took its place, and the page is vani's own
/// again once the writes stop.
#[gpui_kit::test]
async fn a_mark_patches_the_page_moves_on_and_reconciles(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, _| m.set_reconcile_delay(Duration::from_millis(50)));
    jobs.refresh().await;
    jobs.select(Some(A));
    f.set_write_reply(A, &json!({"mark": "hidden"}));
    f.list_without(A);
    let lists = f.calls_to("jobs list").len();
    jobs.update(|m, cx| m.set_mark(A, Some(JobMark::Hidden), cx))
        .await;
    assert!(
        !jobs.keys().contains(&A.to_owned()),
        "patched before any re-list"
    );
    assert_eq!(jobs.selection().as_deref(), Some(B));
    assert!(
        jobs.read(|m| m.reconciling() && !m.loading()),
        "the re-list is quiet"
    );
    jobs.eventually("the reconcile", |m| !m.reconciling()).await;
    assert_eq!(f.calls_to("jobs list").len(), lists + 1);
}

/// A second refresh stops the `vani` children of the one it supersedes.
#[gpui_kit::test]
async fn a_superseded_list_is_stopped(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    f.slow_next_list(None);
    let slow = jobs.refresh();
    jobs.eventually("the slow list", |_| f.exists("slow.started"))
        .await;
    jobs.refresh().await;
    slow.await;
    jobs.eventually("its SIGTERM", |_| f.exists("term.log"))
        .await;
    assert_eq!(jobs.keys(), standard_order());
    assert_eq!(jobs.error(), None);
}

/// The stopped list ends while the newer one still runs, which is still shown as loading.
#[gpui_kit::test]
async fn a_superseded_list_does_not_end_the_newer_ones_progress(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    f.slow_next_list(None);
    let slow = jobs.refresh();
    jobs.eventually("the slow list", |_| f.exists("slow.started"))
        .await;
    f.slow_next_list(Some(0.5));
    let newer = jobs.refresh();
    slow.await;
    assert!(
        jobs.read(JobsModel::loading),
        "the newer list is still running"
    );
    assert_eq!(jobs.error(), None);
    newer.await;
    assert_eq!(jobs.keys(), standard_order());
}

/// Each write puts the quiet re-list off again.
#[gpui_kit::test]
async fn a_second_write_within_the_delay_makes_one_quiet_relist(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, _| m.set_reconcile_delay(Duration::from_millis(1000)));
    jobs.refresh().await;
    f.set_write_reply(A, &json!({"mark": "saved"}));
    f.set_write_reply(B, &json!({"mark": "saved"}));
    let lists = f.calls_to("jobs list").len();
    jobs.update(|m, cx| m.set_mark(A, Some(JobMark::Saved), cx))
        .await;
    jobs.pause(500).await;
    jobs.update(|m, cx| m.set_mark(B, Some(JobMark::Saved), cx))
        .await;
    jobs.pause(700).await;
    assert_eq!(
        f.calls_to("jobs list").len(),
        lists,
        "the first write's delay is over, the second's is not"
    );
    jobs.eventually("the reconcile", |m| !m.reconciling()).await;
    assert_eq!(f.calls_to("jobs list").len(), lists + 1);
}

#[gpui_kit::test]
async fn an_oversized_note_is_refused_before_vani_runs(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let long = "x".repeat(JobsClient::MAX_NOTE_BYTES + 1);
    assert!(!jobs.update(|m, cx| m.save_note(A, &long, cx)).await);
    assert!(jobs.action_error().is_some());
    assert!(f.calls_to("jobs note").is_empty());
}

/// New opens by priority; another view gets its own default; a sort the owner
/// picked is kept across view changes.
#[gpui_kit::test]
async fn each_view_opens_in_its_default_sort_unless_one_was_picked(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    assert_eq!(jobs.read(JobsModel::sort), JobSort::Priority);
    jobs.refresh().await;
    assert!(
        f.calls().iter().any(|c| c.contains("--sort priority")),
        "{:?}",
        f.calls()
    );

    let mut open = |view| {
        jobs.update(|m, cx| m.set_view(view, cx));
        jobs.read(JobsModel::sort)
    };
    assert_eq!(
        open(JobView::Saved),
        JobSort::Standard,
        "marked views list by when they were marked"
    );
    assert_eq!(open(JobView::New), JobSort::Priority);

    jobs.update(|m, cx| m.set_sort(JobSort::Fresh, cx));
    jobs.update(|m, cx| m.set_view(JobView::Applied, cx));
    assert_eq!(
        jobs.read(JobsModel::sort),
        JobSort::Fresh,
        "a picked sort survives a view change"
    );
    jobs.update(|m, cx| m.set_view(JobView::New, cx));
    assert_eq!(jobs.read(JobsModel::sort), JobSort::Fresh);
    jobs.eventually("the fresh order", |m| keys(m) == fresh_order())
        .await;
}

/// Awaiting triage opens newest first, and a priority order picked in another
/// view (which it cannot offer) gives way to it.
#[gpui_kit::test]
async fn awaiting_triage_opens_newest_first_and_drops_an_order_it_cannot_offer(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.set_sort(JobSort::Relevance, cx));
    jobs.update(|m, cx| m.set_view(JobView::Pending, cx));
    assert_eq!(
        jobs.read(JobsModel::sort),
        JobSort::Fresh,
        "relevance needs scores these postings do not have"
    );
    let pending = |c: &String| c.contains("--view pending") && c.contains("--sort fresh");
    jobs.eventually("the pending list", |_| {
        f.calls_to("jobs list").iter().any(pending)
    })
    .await;
    jobs.update(|m, cx| m.set_sort(JobSort::Company, cx));
    for view in [JobView::Applied, JobView::Pending, JobView::New] {
        jobs.update(|m, cx| m.set_view(view, cx));
        assert_eq!(
            jobs.read(JobsModel::sort),
            JobSort::Company,
            "an order all these views offer is kept"
        );
    }
}

/// Stats and gaps of unranked postings are refused by vani, and no impression
/// is logged for rows that were never ranked: the app asks for neither.
#[gpui_kit::test]
async fn awaiting_triage_asks_no_stats_gaps_or_impressions(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.set_show_insights(true, cx)); // starts a reload; the one that ends last reports
    jobs.refresh().await;
    let asked = |verb, what: &str| f.calls_to(verb).iter().any(|c| c.contains(what));
    jobs.eventually("a ranked view's stats and impressions", |_| {
        asked("jobs stats", "--view new") && asked("impressions log", "--slate new-")
    })
    .await;

    jobs.update(|m, cx| m.set_view(JobView::Pending, cx));
    jobs.eventually("the pending list", |_| asked("jobs list", "--view pending"))
        .await;
    jobs.refresh().await;
    jobs.eventually("settled", |m| !m.loading()).await;
    assert!(
        !asked("jobs stats", "--view pending") && !asked("jobs gaps", "--view pending"),
        "{:?}",
        f.calls()
    );
    assert!(!asked("impressions log", "pending"), "{:?}", f.calls());
    jobs.read(|m| {
        assert_eq!(
            (m.stats_error(), m.gaps_error(), m.impressions_error()),
            (None, None, None)
        );
    });
}

/// `page_index` rebuilds when `page` reloads or patches via `apply_write`, and stays
/// unchanged when interactive state (`selection`, `selected_keys`, `query`, `note_drafts`,
/// or `would_apply`) changes.
#[gpui_kit::test]
async fn the_page_index_rebuilds_on_page_updates_only(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, _| m.set_reconcile_delay(Duration::from_secs(5)));
    assert_eq!(jobs.read(JobsModel::page_index_revision), 0);
    assert!(jobs.read(|m| m.page_index().all_keys.is_empty()));

    jobs.refresh().await;
    let revision = jobs.read(JobsModel::page_index_revision);
    let index = jobs.read(|m| Arc::clone(m.page_index()));
    assert_eq!(revision, 1);
    assert_eq!(index.all_keys, standard_order());
    assert_eq!(index.by_key.len(), ROLES.len());

    // Interactive state changes must not rebuild the index.
    jobs.select(Some(A));
    assert_eq!(
        jobs.read(|m| m.selected().map(|j| j.key.clone()))
            .as_deref(),
        Some(A)
    );
    jobs.update(|m, cx| m.set_selected_keys([A.to_owned(), B.to_owned()].into(), cx));
    jobs.select(Some(B));
    jobs.update(|m, cx| m.set_query("engineer", cx));
    jobs.edit(A, "draft note");
    jobs.update(|m, cx| m.choose_would_apply(A, AuditVerdict::Yes, cx))
        .await;
    assert_eq!(
        jobs.read(JobsModel::page_index_revision),
        revision,
        "interactive changes must not rebuild it"
    );
    assert!(jobs.read(|m| Arc::ptr_eq(m.page_index(), &index)));

    // A write that patches the page must.
    f.set_write_reply(B, &json!({"note": "patched note"}));
    assert!(
        jobs.update(|m, cx| m.save_note(B, "patched note", cx))
            .await
    );
    assert_eq!(jobs.read(JobsModel::page_index_revision), revision + 1);
    assert_eq!(
        jobs.read(|m| m.page_index().by_key[B].note.clone())
            .as_deref(),
        Some("patched note")
    );
}

// MARK: Rows from an older read

#[gpui_kit::test]
async fn a_failed_refresh_marks_the_kept_rows_as_from_the_last_good_load(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    let before = OffsetDateTime::now_utc();
    jobs.refresh().await;
    assert_eq!(jobs.error(), None);
    assert_eq!(
        jobs.read(JobsModel::last_good_load),
        None,
        "fresh rows are current"
    );
    let loaded = jobs.read(JobsModel::page_loaded_at).expect("loaded");
    assert!(loaded >= before);

    f.break_list_reply();
    jobs.refresh().await;
    assert!(jobs.error().is_some());
    assert_eq!(jobs.keys(), standard_order(), "the rows stay");
    assert_eq!(
        jobs.read(JobsModel::last_good_load),
        Some(loaded),
        "and say when they were read"
    );

    f.list_notes(&[]);
    jobs.refresh().await;
    assert_eq!(jobs.error(), None);
    assert_eq!(
        jobs.read(JobsModel::last_good_load),
        None,
        "a good load makes them current again"
    );
}

#[gpui_kit::test]
async fn no_rows_and_a_failure_is_not_a_stale_load(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.break_list_reply();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    assert!(jobs.error().is_some());
    assert!(jobs.read(|m| m.page().is_none()));
    assert_eq!(
        jobs.read(JobsModel::last_good_load),
        None,
        "nothing was loaded, so no rows are stale"
    );
}

// MARK: The stats follow the newest list

/// Turns Insights on and waits for the stats to land. Switching Insights on starts its own reload,
/// which races an explicit refresh: whichever starts second supersedes the other, and a superseded
/// refresh returns before the newest list has landed. So the test waits on the model's state.
async fn show_insights_and_settle(jobs: &mut Jobs) {
    jobs.update(|m, cx| m.set_show_insights(true, cx));
    jobs.eventually("the first list's stats", |m| {
        m.stats().is_some() && !m.loading()
    })
    .await;
}

fn put_stats_total(f: &JobsFixture, total: i64) {
    let mut stats = read_json(&f.path("stats.json"));
    stats["total"] = json!(total);
    f.write("stats.json", &stats);
}

#[gpui_kit::test]
async fn a_failed_reload_clears_the_stats_and_shows_the_error(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    show_insights_and_settle(&mut jobs).await;
    assert_eq!(jobs.read(|m| m.stats().map(|s| s.total)), Some(4));

    let good = read_json(&f.path("stats.json"));
    f.put("stats.json", "not json\n");
    jobs.refresh().await;
    assert!(
        jobs.read(|m| m.stats().is_none()),
        "the old selection's charts must not sit under the failure"
    );
    assert!(jobs.read(|m| m.stats_error().is_some()));

    f.write("stats.json", &good);
    put_stats_total(&f, 7);
    jobs.refresh().await;
    assert_eq!(jobs.read(|m| m.stats().map(|s| s.total)), Some(7));
    assert!(jobs.read(|m| m.stats_error().is_none()));
}

/// The older list is held in its impressions report while a newer list lands; it then must not
/// write its stats over the newer one's.
#[gpui_kit::test]
async fn an_older_lists_stats_do_not_overwrite_a_newer_ones(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    show_insights_and_settle(&mut jobs).await; // labels read, nothing in flight
    f.hook(
        "\"impressions log\")",
        " if [ -f \"$d/slow-imp\" ]; then rm -f \"$d/slow-imp\"; : > \"$d/imp.waiting\"; sleep 1.5; fi;",
    );
    f.put("slow-imp", "");
    put_stats_total(&f, 4);

    let older = jobs.refresh();
    jobs.eventually("the older list's report", |_| f.exists("imp.waiting"))
        .await;
    put_stats_total(&f, 99);
    jobs.refresh().await;
    assert_eq!(jobs.read(|m| m.stats().map(|s| s.total)), Some(99));
    older.await;
    assert_eq!(
        jobs.read(|m| m.stats().map(|s| s.total)),
        Some(99),
        "the older reply must be dropped"
    );
}

// MARK: Stages

/// The fake answers no `jobs mark`, as a vani that refuses would (an older one, or an illegal stage): the
/// error is shown, the list is not re-read as if the stage had landed, and selection stays.
#[gpui_kit::test]
async fn a_refused_stage_is_shown_and_changes_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.refresh().await;
    let lists = f.calls_to("jobs list").len();
    jobs.select(Some(A));
    jobs.update(|m, cx| m.set_stage(A, Some(JobStage::Interview), cx))
        .await;
    assert_eq!(
        jobs.action_error().as_deref(),
        Some("fake vani: no reply for jobs mark")
    );
    assert_eq!(jobs.selection().as_deref(), Some(A));
    assert_eq!(f.calls_to("jobs list").len(), lists);
    let sent = |word| {
        f.calls()
            .iter()
            .any(|c| c.contains(&format!("jobs mark --json {A} {word}")))
    };
    assert!(sent("interview"), "{:?}", f.calls());
    jobs.update(|m, cx| m.set_stage(A, None, cx)).await;
    assert!(sent("unstage"), "{:?}", f.calls());
}

// MARK: Would you apply?

/// A yes is written at once; a maybe or a no first asks
/// what kept it from a yes, as the Audit tab does, and nothing is written until it is answered.
#[gpui_kit::test]
async fn a_yes_is_written_at_once(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let first = jobs.update(|m, cx| m.choose_would_apply(A, AuditVerdict::Yes, cx));
    let double = jobs.update(|m, cx| m.choose_would_apply(A, AuditVerdict::Yes, cx));
    first.await;
    double.await;
    assert_eq!(
        f.calls_to("audit answer"),
        ["audit answer --json --shown --key=fx:alpha:1 --verdict=yes"]
    );
    jobs.read(|m| {
        assert_eq!(
            m.would_apply().get(A),
            Some(&JobsModelWouldApplyState::Answered(AuditVerdict::Yes))
        );
        assert!(m.would_apply_pending().is_empty() && m.would_apply_in_flight().is_empty());
    });
}

#[gpui_kit::test]
async fn a_maybe_waits_for_its_reason_then_writes_it(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.choose_would_apply(A, AuditVerdict::Maybe, cx))
        .await;
    assert_eq!(
        jobs.read(|m| m.would_apply_pending().get(A).copied()),
        Some(AuditVerdict::Maybe)
    );
    assert!(
        f.calls_to("audit answer").is_empty(),
        "nothing is written until the reason is given"
    );
    let give = |m: &mut JobsModel, cx: &mut Context<JobsModel>| {
        m.give_would_apply_reason(A, Some(AuditReason::Domain), cx)
    };
    let (first, double) = (jobs.update(give), jobs.update(give));
    first.await;
    double.await;
    assert_eq!(
        f.calls_to("audit answer").len(),
        1,
        "a second press while it is written writes nothing"
    );
    let sent = "audit answer --json --shown --key=fx:alpha:1 --verdict=maybe --reason=domain";
    assert_eq!(f.calls_to("audit answer"), [sent]);
    jobs.read(|m| {
        assert_eq!(
            m.would_apply().get(A),
            Some(&JobsModelWouldApplyState::Answered(AuditVerdict::Maybe))
        );
        assert!(m.would_apply_pending().is_empty());
    });
}

#[gpui_kit::test]
async fn a_no_with_no_reason_is_written_bare(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.choose_would_apply("fx:beta:2", AuditVerdict::No, cx))
        .await;
    jobs.update(|m, cx| m.give_would_apply_reason("fx:beta:2", None, cx))
        .await;
    assert_eq!(
        f.calls_to("audit answer"),
        ["audit answer --json --shown --key=fx:beta:2 --verdict=no"]
    );
}

#[gpui_kit::test]
async fn cancel_takes_the_verdict_back_and_writes_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.choose_would_apply(B, AuditVerdict::No, cx))
        .await;
    jobs.update(|m, cx| m.cancel_would_apply_reason(B, cx));
    assert!(jobs.read(|m| m.would_apply_pending().is_empty()));
    // Nothing pending: a stray tap writes nothing.
    jobs.update(|m, cx| m.give_would_apply_reason(B, Some(AuditReason::Level), cx))
        .await;
    assert!(f.calls_to("audit answer").is_empty());
    assert!(jobs.read(|m| m.would_apply().is_empty()));
}

/// vani refusing a second answer is a notice; any other failure is an error, and the pending reason stays.
#[gpui_kit::test]
async fn an_answered_posting_is_a_notice_and_a_failure_keeps_the_reason_pending(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    f.hook(
        "\"audit answer\")",
        " case \"$*\" in *alpha*) echo '{\"error\":\"fx:alpha:1 was already answered\"}'; exit 1;; *) echo '{\"error\":\"no disk\"}'; exit 1;; esac;",
    );
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.choose_would_apply(A, AuditVerdict::Yes, cx))
        .await;
    assert_eq!(
        jobs.read(|m| m.would_apply().get(A).copied()),
        Some(JobsModelWouldApplyState::AlreadyAnswered)
    );
    assert_eq!(jobs.action_error(), None);

    jobs.update(|m, cx| m.choose_would_apply(B, AuditVerdict::No, cx))
        .await;
    jobs.update(|m, cx| m.give_would_apply_reason(B, None, cx))
        .await;
    assert_eq!(jobs.action_error().as_deref(), Some("no disk"));
    assert!(
        jobs.read(
            |m| m.would_apply_pending().contains_key(B) && m.would_apply_in_flight().is_empty()
        )
    );
}

/// The alert's Dismiss clears the error it showed, and not one that replaced it.
#[gpui_kit::test]
async fn dismissing_the_alert_clears_only_its_own_error(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let feedback = jobs.cx.new(|_| FeedbackCoordinator::new());
    jobs.update(|m, cx| m.set_feedback(Some(feedback.clone()), cx));
    jobs.update(|m, cx| m.set_mark(A, Some(JobMark::Saved), cx))
        .await;
    assert!(jobs.action_error().is_some());
    assert!(!jobs.update(|m, cx| m.save_note(A, "n", cx)).await);
    assert_eq!(
        jobs.action_error().as_deref(),
        Some("fake vani: no reply for jobs note")
    );
    feedback.update(&mut jobs.cx, |f, cx| f.dismiss_alert(None, cx));
    assert_eq!(
        jobs.action_error().as_deref(),
        Some("fake vani: no reply for jobs note"),
        "the newer error stays"
    );
    feedback.update(&mut jobs.cx, |f, cx| f.dismiss_alert(None, cx));
    assert_eq!(jobs.action_error(), None);
    assert!(jobs.read(|m| m.action_user_error().is_none() && m.action_retry().is_none()));
}

/// The searches are read when their section opens; a failure empties the list and says why.
#[gpui_kit::test]
async fn saved_searches_are_read_when_opened_and_a_failure_is_not_an_empty_list(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    jobs.update(|m, cx| m.set_show_searches(true, cx));
    jobs.eventually("the failure", |m| m.searches_error().is_some())
        .await;
    assert!(jobs.read(|m| m.searches().is_empty() && !m.searches_loading()));
    let read = f.calls_to("watchlist list").len();
    assert_eq!(read, 1, "{:?}", f.calls());
    jobs.update(|m, cx| m.reload_after_activation(cx));
    jobs.eventually("the activation's re-read", |_| {
        f.calls_to("watchlist list").len() == 2
    })
    .await;
    let took = Instant::now();
    jobs.refresh().await;
    assert!(took.elapsed() < Duration::from_secs(10));
}
