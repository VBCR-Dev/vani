//! The batch re-triage flow, in this process, through JobsModel, against a fake `vani jobs retriage --batch`
//! (and the Jobs fixture for the list).
//!
//! Left out: `testCommandAIsTheTopTriageAskUnlessTextOrASheetHasTheKey` tests `TopTriageKey`, which is the Jobs
//! view's.

use std::cell::RefCell;
use std::collections::BTreeSet;

use gpui_kit::{AppContext as _, TestAppContext};
use vani_kit::jobs::JobView;
use vani_kit::retriage::RetriageClient;

use super::*;
use crate::accessibility_controls::AccessibilityAnnouncer;
use crate::jobs_fixture::*;
use crate::jobs_model::JobsModelOptions;
use crate::retriage_model::RetriageModelPhase;

const C: &str = "fx:beta:2";
const PLAN: &str = r#"{"batch":true,"dry_run":true,"model":"claude-sonnet-5-5",
 "items":[{"key":"fx:alpha:1"},{"key":"fx:beta:2","read":"current"}],
 "estimate":{"input_tokens":2200,"typical_usd":0.008,"max_usd":0.03,"daily_cap_usd":30,"spent_usd":1,"remaining_usd":29,"cap_reached":false,"postings":2,"fit_at_max":2},
 "estimate_unread":{"input_tokens":1100,"typical_usd":0.004,"max_usd":0.015,"daily_cap_usd":30,"spent_usd":1,"remaining_usd":29,"cap_reached":false,"postings":1,"fit_at_max":1}}"#;
const START_ONE: &str = r#"{"event":"start","total":1}"#;
const DONE_ONE: &str = r#"{"event":"done","summary":{"kept":1,"failed":0,"not_asked":0,"skipped":1,"changed":1,"usd":0.004}}"#;

fn item(key: &str, after: &str) -> String {
    format!(
        r#"{{"event":"item","key":"{key}","result":{{"key":"{key}","model":"claude-sonnet-5-5","status":"scored","before":{{"slots":{{"role_fit":{{"value":"adjacent"}}}},"relevance":50}},"after":{{"slots":{{"role_fit":{{"value":"{after}","backend":"manual"}}}},"relevance":60}},"cost":{{"usd":0.004}}}}}}"#
    )
}

/// `run` is printed line by line; with `wait`, the fake stops after the first line until `go` exists.
fn fake(run: &[&str], wait: bool) -> FakeVani {
    let f = FakeVani::new(
        r#"
case " $* " in
*" --dry-run "*)
    if [ -f "$d/dry.wait" ]; then i=0; while [ ! -f "$d/dry.go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
    cat "$d/plan.json"; exit 0 ;;
esac
cat "$d/first"
if [ -f "$d/wait" ]; then i=0; while [ ! -f "$d/go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
cat "$d/rest"
[ -f "$d/fail" ] && exit 1
exit 0
"#,
    );
    f.put("plan.json", PLAN);
    f.put("first", &format!("{}\n", run.first().unwrap_or(&"")));
    f.put(
        "rest",
        &format!("{}\n", run.get(1..).unwrap_or(&[]).join("\n")),
    );
    if wait {
        f.put("wait", "");
    }
    f
}

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|k| (*k).to_owned()).collect()
}

struct Flow {
    list: JobsFixture,
    jobs: Jobs,
    m: Entity<RetriageBatchModel>,
}

impl Flow {
    async fn new(f: Option<&FakeVani>, cx: &TestAppContext) -> Self {
        let list = JobsFixture::new();
        let runner = f.map(FakeVani::runner);
        let retriage = runner.map(|runner| -> Rc<dyn Fn(&App) -> RetriageClient> {
            Rc::new(move |_| {
                RetriageClient::new(
                    runner.clone(),
                    RetriageClient::RUN_TIMEOUT,
                    RetriageClient::QUICK_TIMEOUT,
                )
            })
        });
        let options = JobsModelOptions {
            retriage,
            ..Default::default()
        };
        let mut jobs = Jobs::over(list.client(), options, cx);
        jobs.refresh().await;
        let m = jobs.read(|m| m.batch.clone());
        Self { list, jobs, m }
    }

    fn lists(&self) -> usize {
        self.list.calls_to("jobs list").len()
    }

    fn read<R>(&self, look: impl FnOnce(&RetriageBatchModel) -> R) -> R {
        self.m.read_with(&self.jobs.cx, |m, _| look(m))
    }

    fn phase(&self) -> RetriageBatchModelPhase {
        self.read(|m| m.phase().clone())
    }

    fn update<R>(
        &mut self,
        change: impl FnOnce(&mut RetriageBatchModel, &mut Context<RetriageBatchModel>) -> R,
    ) -> R {
        self.m.update(&mut self.jobs.cx, change)
    }

    fn select(&mut self, keys: &[&str]) {
        self.jobs.update(|m, cx| m.set_selected_keys(set(keys), cx));
    }

    fn selected(&self) -> BTreeSet<String> {
        self.jobs.read(|m| m.selected_keys().clone())
    }

    fn rows(&self) -> Vec<(String, RetriageRowState)> {
        self.read(|m| m.rows().clone().into_iter().collect())
    }

    async fn until(&mut self, what: &str, done: impl Fn(&RetriageBatchModel) -> bool) {
        let m = self.m.clone();
        eventually(&mut self.jobs.cx, what, |cx| done(m.read(cx))).await;
    }

    async fn ask(&mut self) {
        self.select(&[A, C]);
        self.jobs.update(|m, cx| m.start_batch_retriage(cx));
        self.until("the confirmation", |m| m.confirming().is_some())
            .await;
    }

    async fn finished(&mut self) -> RetriageBatchSummary {
        self.until("the end", |m| {
            matches!(m.phase(), RetriageBatchModelPhase::Finished(_))
        })
        .await;
        let RetriageBatchModelPhase::Finished(summary) = self.phase() else {
            unreachable!()
        };
        summary
    }
}

#[gpui_kit::test]
async fn selecting_several_rows_closes_the_detail_and_one_row_opens_it(cx: &mut TestAppContext) {
    let mut t = Flow::new(None, cx).await;
    t.jobs.select(Some(A));
    assert_eq!(t.selected(), set(&[A]));
    t.select(&[A, C]);
    assert_eq!(t.jobs.selection(), None, "several rows open no one role");
    assert!(t.jobs.read(|m| m.is_multi_selection()));
    assert_eq!(t.jobs.read(|m| m.selected_jobs().len()), 2);
    t.select(&[C]);
    assert_eq!(
        t.jobs.selection().as_deref(),
        Some(C),
        "one row left open is the open role"
    );
    t.jobs.select(None);
    assert!(t.selected().is_empty());
    t.select(&[A, C]);
    t.jobs.update(|m, cx| m.set_view(JobView::Saved, cx));
    assert!(
        t.selected().is_empty(),
        "switching views clears the selection"
    );
}

#[gpui_kit::test]
async fn a_batch_shows_the_cost_then_streams_and_relists_once(cx: &mut TestAppContext) {
    let f = fake(&[START_ONE, &item(A, "strong_fit"), DONE_ONE], true);
    let mut t = Flow::new(Some(&f), cx).await;
    t.ask().await;
    assert_eq!(f.calls().len(), 1);
    assert!(
        f.calls()[0].starts_with("jobs retriage --json --batch --dry-run"),
        "{:?}",
        f.calls()
    );
    let blocked = t.jobs.m.read_with(&t.jobs.cx, |m, cx| {
        m.retriage.read(cx).blocked_reason(&m.jobs()[0], cx)
    });
    assert!(
        blocked.is_some(),
        "one-role re-triage waits while a batch is pending"
    );
    assert!(
        t.read(RetriageBatchModel::skip_read),
        "already-read roles are left out unless asked"
    );

    let before = t.lists();
    t.update(|m, cx| m.confirm(cx));
    assert!(matches!(
        t.phase(),
        RetriageBatchModelPhase::Running {
            total: 1,
            cancelling: false
        }
    ));
    t.until("the paid call to start", |_| f.calls().len() == 2)
        .await;
    assert_eq!(
        f.calls()[1],
        "jobs retriage --json --batch --skip-read fx:alpha:1",
        "only the unread role is asked"
    );
    assert_eq!(
        t.rows(),
        [(A.to_owned(), RetriageRowState::Queued)],
        "a skipped role gets no row state"
    );
    t.jobs.pause(200).await;
    assert_eq!(
        t.lists(),
        before,
        "the list is not re-read while the batch runs"
    );
    f.put("go", "");
    t.finished().await;
    assert_eq!(
        t.rows(),
        [(A.to_owned(), RetriageRowState::Done { changed: true })]
    );
    assert_eq!(t.read(|m| m.changed_keys().to_vec()), [A]);
    assert_eq!(t.read(RetriageBatchModel::kept), 1);
    let list = &t.list;
    eventually(&mut t.jobs.cx, "one re-list", |_| {
        list.calls_to("jobs list").len() == before + 1
    })
    .await;
    assert!(!t.read(RetriageBatchModel::is_busy));

    t.jobs.update(|m, cx| m.select_changed(cx));
    assert_eq!(t.selected(), set(&[A]));
    t.update(|m, cx| m.dismiss(cx));
    assert!(t.rows().is_empty());
    assert_eq!(t.phase(), RetriageBatchModelPhase::Idle);
}

#[gpui_kit::test]
async fn reading_them_again_asks_every_role(cx: &mut TestAppContext) {
    let run = [
        r#"{"event":"start","total":2}"#,
        &item(A, "adjacent"),
        &item(C, "adjacent"),
        r#"{"event":"done","summary":{"kept":2,"changed":0}}"#,
    ];
    let f = fake(&run, false);
    let mut t = Flow::new(Some(&f), cx).await;
    t.ask().await;
    t.update(|m, cx| m.set_skip_read(false, cx));
    t.update(|m, cx| m.confirm(cx));
    t.finished().await;
    assert_eq!(
        f.calls()[1],
        "jobs retriage --json --batch fx:alpha:1 fx:beta:2"
    );
    assert_eq!(
        t.rows()[1],
        (C.to_owned(), RetriageRowState::Done { changed: false })
    );
    assert!(t.read(|m| m.changed_keys().is_empty()));
}

#[gpui_kit::test]
async fn stop_keeps_what_landed_and_marks_the_rest_not_asked(cx: &mut TestAppContext) {
    let f = fake(
        &[
            &item(A, "strong_fit"),
            r#"{"event":"done","summary":{"kept":2}}"#,
        ],
        true,
    );
    let mut t = Flow::new(Some(&f), cx).await;
    t.ask().await;
    t.update(|m, cx| m.set_skip_read(false, cx));
    t.update(|m, cx| m.confirm(cx));
    t.until("the first reading", |m| m.kept() == 1).await;
    t.update(|m, cx| m.cancel(cx));
    let s = t.finished().await;
    assert_eq!(
        (s.stopped.as_deref(), s.kept, s.not_asked),
        (Some("cancelled"), 1, 1)
    );
    let states = [
        RetriageRowState::Done { changed: true },
        RetriageRowState::NotAsked,
    ];
    assert_eq!(
        t.rows().into_iter().map(|r| r.1).collect::<Vec<_>>(),
        states
    );
    assert_eq!(t.read(RetriageBatchModel::retryable), [C]);
}

/// A batch that fails after a reading landed keeps the reading, and says what failed.
#[gpui_kit::test]
async fn a_batch_that_fails_midway_keeps_the_readings_that_landed(cx: &mut TestAppContext) {
    let f = fake(&[&item(A, "strong_fit"), "not json"], false);
    f.put("fail", "");
    let mut t = Flow::new(Some(&f), cx).await;
    let before = t.lists();
    t.ask().await;
    t.update(|m, cx| m.set_skip_read(false, cx));
    t.update(|m, cx| m.confirm(cx));
    t.until("the failure", |m| {
        matches!(m.phase(), RetriageBatchModelPhase::Failed(_))
    })
    .await;
    assert_eq!(t.read(RetriageBatchModel::kept), 1);
    assert_eq!(t.rows()[1], (C.to_owned(), RetriageRowState::NotAsked));
    let list = &t.list;
    eventually(&mut t.jobs.cx, "the re-list", |_| {
        list.calls_to("jobs list").len() > before
    })
    .await;
}

#[gpui_kit::test]
async fn a_single_retriage_blocks_the_batch_and_without_a_runner_there_is_none(
    cx: &mut TestAppContext,
) {
    let f = fake(&[], false);
    f.put(
        "plan.json",
        r#"{"key":"fx:alpha:1","estimate":{"typical_usd":0.005,"max_usd":0.016}}"#,
    );
    let mut t = Flow::new(Some(&f), cx).await;
    let all = t.jobs.read(|m| m.jobs().to_vec());
    t.jobs.update(|m, cx| m.start_retriage(&all[0], cx));
    let single = t.jobs.read(|m| m.retriage.clone());
    eventually(&mut t.jobs.cx, "the single confirmation", |cx| {
        matches!(
            single.read(cx).phase(),
            RetriageModelPhase::Confirming { .. }
        )
    })
    .await;
    assert!(
        t.m.read_with(&t.jobs.cx, |m, cx| m.blocked_reason(&all, cx))
            .is_some()
    );
    t.update(|m, cx| m.start(&all, cx));
    assert_eq!(
        t.phase(),
        RetriageBatchModelPhase::Idle,
        "a batch never starts while one role's is pending"
    );
    assert_eq!(f.calls().len(), 1);

    let mut bare = Flow::new(None, cx).await;
    assert!(!bare.read(RetriageBatchModel::is_available));
    bare.update(|m, cx| m.start(&all, cx));
    assert_eq!(bare.phase(), RetriageBatchModelPhase::Idle);
}

/// Cmd-A's choice: the first N rows, in the order given, then the cost question. One row only opens.
#[gpui_kit::test]
async fn selecting_the_top_asks_for_the_cost_in_that_order(cx: &mut TestAppContext) {
    let f = fake(&[], false);
    let mut t = Flow::new(Some(&f), cx).await;
    let by_key = t.jobs.read(|m| std::sync::Arc::clone(m.page_index()));
    let mut shown: Vec<Job> = [C, A, "fx:gamma:3"]
        .iter()
        .map(|k| by_key.by_key[*k].as_ref().clone())
        .collect();

    t.jobs
        .update(|m, cx| m.select_top_for_triage(1, &shown, cx));
    assert_eq!(
        t.jobs.selection().as_deref(),
        Some(C),
        "one role opens, it is not a batch"
    );
    assert_eq!(t.phase(), RetriageBatchModelPhase::Idle);
    assert!(f.calls().is_empty());

    t.jobs
        .update(|m, cx| m.select_top_for_triage(2, &shown, cx));
    assert_eq!(t.selected(), set(&[C, A]));
    t.until("the confirmation", |m| m.confirming().is_some())
        .await;
    assert_eq!(
        f.calls(),
        ["jobs retriage --json --batch --dry-run fx:beta:2 fx:alpha:1"]
    );

    t.update(|m, cx| m.cancel(cx));
    shown.iter_mut().for_each(|j| j.set_untriaged(Some(true)));
    t.jobs
        .update(|m, cx| m.select_top_for_triage(100, &shown, cx));
    assert_eq!(t.selected().len(), 3);
    assert_eq!(
        t.phase(),
        RetriageBatchModelPhase::Idle,
        "what vani cannot read is selected and not asked"
    );
    assert_eq!(f.calls().len(), 1);

    let mut quiet = Flow::new(None, cx).await;
    let all = quiet.jobs.read(|m| m.jobs().to_vec());
    quiet
        .jobs
        .update(|m, cx| m.select_top_for_triage(100, &all, cx));
    assert_eq!(quiet.selected(), set(&standard_order()));
    assert_eq!(quiet.phase(), RetriageBatchModelPhase::Idle);
}

/// An estimate given up ends as "cancelled" while the next one runs, and must not end that one with it.
#[gpui_kit::test]
async fn an_estimate_given_up_does_not_end_the_next_one(cx: &mut TestAppContext) {
    let f = fake(&[START_ONE, DONE_ONE], false);
    f.put("dry.wait", "");
    let mut t = Flow::new(Some(&f), cx).await;
    t.select(&[A, C]);
    t.jobs.update(|m, cx| m.start_batch_retriage(cx));
    t.jobs
        .eventually("the first estimate", |_| f.calls().len() == 1)
        .await;
    t.update(|m, cx| m.cancel(cx));
    t.jobs.update(|m, cx| m.start_batch_retriage(cx));
    t.jobs.pause(500).await;
    assert!(
        matches!(t.phase(), RetriageBatchModelPhase::Estimating { count: 2 }),
        "{:?}",
        t.phase()
    );
    f.put("dry.go", "");
    t.until("the confirmation", |m| m.confirming().is_some())
        .await;
}

#[gpui_kit::test]
async fn each_step_is_announced(cx: &mut TestAppContext) {
    let f = fake(&[START_ONE, &item(A, "strong_fit"), DONE_ONE], false);
    let mut t = Flow::new(Some(&f), cx).await;
    let said = Rc::<RefCell<Vec<String>>>::default();
    let heard = Rc::clone(&said);
    let feedback = t.jobs.cx.new(|_| {
        let announcer =
            AccessibilityAnnouncer::new(move |m, _| heard.borrow_mut().push(m.to_owned()));
        FeedbackCoordinator::with(FeedbackCoordinator::DEFAULT_UNDO_TIMEOUT, announcer)
    });
    t.jobs.update(|m, cx| m.set_feedback(Some(feedback), cx));
    t.ask().await;
    t.update(|m, cx| m.confirm(cx));
    t.finished().await;
    let said = said.take();
    assert_eq!(said.len(), 3, "{said:?}");
    assert_eq!(said[0], "Asking Vani what reading 2 roles would cost.");
    assert_eq!(said[1], "Asking claude-sonnet-5-5 to re-triage 1 role.");
    assert!(
        said[2].contains("The triage model read 1 of 1 role"),
        "{said:?}"
    );
}
