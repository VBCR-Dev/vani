//! The re-triage flow in this process against a fake `vani jobs retriage` (and the Jobs fixture for
//! the list), through JobsModel, which owns it.

use std::cell::RefCell;

use gpui_kit::{AppContext as _, TestAppContext};

use super::*;
use crate::accessibility_controls::AccessibilityAnnouncer;
use crate::jobs_fixture::*;
use crate::jobs_model::JobsModelOptions;

const DRY: &str = r#"{"key":"fx:alpha:1","dry_run":true,"model":"claude-sonnet-5-5","estimate":{"input_tokens":1800,"typical_usd":0.0053,"max_usd":0.0164,"daily_cap_usd":20,"spent_usd":1.25,"remaining_usd":18.75,"cap_reached":false}}"#;
const RUN: &str = r#"{"key":"fx:alpha:1","model":"claude-sonnet-5-5","status":"scored",
 "before":{"slots":{"role_fit":{"value":"adjacent"}},"relevance":71.2,"priority":55.1},
 "after":{"slots":{"role_fit":{"value":"strong_fit","backend":"manual"},"seniority":{"value":"mid","backend":"manual"},
  "sponsorship":{"value":"not_stated","backend":"manual"},"work_mode":{"value":"remote","backend":"manual"}},
  "relevance":74.0,"priority":60.2,"at":"2026-10-24T10:00:00Z"},
 "cost":{"input_tokens":1790,"output_tokens":212,"usd":0.0072}}"#;
const REFUSED: &str = r#"{"error":"the model refused","code":"unreadable","cost":{"usd":0.0072}}"#;

/// A fake `vani` for `jobs retriage`; `slow` makes the paid call sleep (so a test can cancel it).
fn fake(dry: &str, run: &str) -> FakeVani {
    let f = FakeVani::new(
        r#"
case " $* " in
*" --dry-run "*)
    if [ -f "$d/dry.wait" ]; then i=0; while [ ! -f "$d/dry.go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
    cat "$d/dry.json"; exit 0 ;;
*" --clear "*) cat "$d/clear.json"; exit 0 ;;
esac
if [ -f "$d/slow" ]; then echo $$ > "$d/pid.new"; mv "$d/pid.new" "$d/pid"; exec sleep 30; fi
cat "$d/run.json"
[ -f "$d/run.fail" ] && exit 1
exit 0
"#,
    );
    f.put("dry.json", dry);
    f.put("run.json", run);
    f.put(
        "clear.json",
        r#"{"key":"fx:alpha:1","cleared":true,"had_manual":true,"relevance":71.2,"priority":55.1}"#,
    );
    f
}

struct Flow {
    list: JobsFixture,
    jobs: Jobs,
    m: Entity<RetriageModel>,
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
        let m = jobs.read(|m| m.retriage.clone());
        Self { list, jobs, m }
    }

    fn first(&self) -> Job {
        self.jobs.read(|m| m.jobs()[0].clone())
    }

    fn lists(&self) -> usize {
        self.list.calls_to("jobs list").len()
    }

    fn phase(&self) -> RetriageModelPhase {
        self.m.read_with(&self.jobs.cx, |m, _| m.phase().clone())
    }

    fn update<R>(
        &mut self,
        change: impl FnOnce(&mut RetriageModel, &mut Context<RetriageModel>) -> R,
    ) -> R {
        self.m.update(&mut self.jobs.cx, change)
    }

    fn start(&mut self) {
        let job = self.first();
        self.jobs.update(|m, cx| m.start_retriage(&job, cx));
    }

    async fn until(&mut self, what: &str, done: impl Fn(&RetriageModelPhase) -> bool) {
        let m = self.m.clone();
        eventually(&mut self.jobs.cx, what, |cx| done(m.read(cx).phase())).await;
    }

    async fn ask(&mut self) {
        self.start();
        self.until("the confirmation", |p| {
            matches!(p, RetriageModelPhase::Confirming { .. })
        })
        .await;
    }

    async fn ask_and_confirm(&mut self) {
        self.ask().await;
        self.update(|m, cx| m.confirm(cx));
    }

    async fn failure(&mut self) -> RetriageFailure {
        self.until("the failure", |p| {
            matches!(p, RetriageModelPhase::Failed { .. })
        })
        .await;
        let RetriageModelPhase::Failed { key, failure } = self.phase() else {
            unreachable!()
        };
        assert_eq!(key, A);
        failure
    }

    async fn relisted(&mut self, before: usize) {
        let list = &self.list;
        eventually(&mut self.jobs.cx, "the list to be read again", |_| {
            list.calls_to("jobs list").len() > before
        })
        .await;
    }

    fn busy(&self) -> bool {
        self.m.read_with(&self.jobs.cx, |m, _| m.is_busy())
    }
}

#[gpui_kit::test]
async fn asking_shows_the_cost_and_spends_nothing_until_confirmed(cx: &mut TestAppContext) {
    let f = fake(DRY, RUN);
    let mut t = Flow::new(Some(&f), cx).await;
    t.start();
    assert_eq!(
        t.jobs.selection().as_deref(),
        Some(A),
        "the detail pane shows the posting the answer is about"
    );
    t.until("the confirmation", |p| {
        matches!(p, RetriageModelPhase::Confirming { .. })
    })
    .await;
    assert_eq!(
        f.calls(),
        ["jobs retriage --json --dry-run fx:alpha:1"],
        "only the estimate has run"
    );
    assert!(t.busy());
    let job = t.first();
    assert!(
        t.m.read_with(&t.jobs.cx, |m, cx| m.blocked_reason(&job, cx))
            .is_some(),
        "nothing else starts meanwhile"
    );
    t.update(|m, cx| m.cancel(cx));
    assert_eq!(t.phase(), RetriageModelPhase::Idle);
    assert_eq!(f.calls().len(), 1, "closing the confirmation asked nothing");
}

#[gpui_kit::test]
async fn confirming_asks_sonnet_and_relists_the_jobs(cx: &mut TestAppContext) {
    let f = fake(DRY, RUN);
    let mut t = Flow::new(Some(&f), cx).await;
    let before = t.lists();
    t.ask_and_confirm().await;
    t.until("the answer", |p| {
        matches!(p, RetriageModelPhase::Succeeded { .. })
    })
    .await;
    let RetriageModelPhase::Succeeded { key, result, .. } = t.phase() else {
        unreachable!()
    };
    assert_eq!(key, A);
    let fit = &result.after.slots[&retriage::RetriageSlot::RoleFit];
    assert_eq!(fit.backend.as_deref(), Some("manual"));
    assert_eq!(
        f.calls(),
        [
            "jobs retriage --json --dry-run fx:alpha:1",
            "jobs retriage --json fx:alpha:1"
        ]
    );
    t.relisted(before).await;
    assert!(
        !t.busy(),
        "a shown result does not block the next re-triage"
    );
    t.update(|m, cx| m.dismiss(cx));
    assert_eq!(t.phase(), RetriageModelPhase::Idle);
}

#[gpui_kit::test]
async fn an_untriaged_posting_is_never_started_and_without_a_runner_the_action_is_absent(
    cx: &mut TestAppContext,
) {
    let f = fake(DRY, RUN);
    let mut t = Flow::new(Some(&f), cx).await;
    let mut job = t.first();
    job.set_untriaged(Some(true));
    t.jobs.update(|m, cx| m.start_retriage(&job, cx));
    t.jobs.pause(100).await;
    assert_eq!(t.phase(), RetriageModelPhase::Idle);
    assert!(f.calls().is_empty());

    let mut bare = Flow::new(None, cx).await;
    assert!(!bare.m.read_with(&bare.jobs.cx, |m, _| m.is_available()));
    bare.start();
    assert_eq!(bare.phase(), RetriageModelPhase::Idle);
}

#[gpui_kit::test]
async fn a_spent_cap_cannot_be_confirmed(cx: &mut TestAppContext) {
    let spent = r#"{"key":"fx:alpha:1","estimate":{"typical_usd":0.005,"max_usd":0.016,"daily_cap_usd":20,"spent_usd":20,"remaining_usd":0,"cap_reached":true}}"#;
    let f = fake(spent, RUN);
    let mut t = Flow::new(Some(&f), cx).await;
    t.ask_and_confirm().await;
    t.jobs.pause(150).await;
    assert!(
        matches!(t.phase(), RetriageModelPhase::Confirming { .. }),
        "confirm is refused while the cap is spent"
    );
    assert_eq!(f.calls().len(), 1, "the paid call never ran");
}

#[gpui_kit::test]
async fn a_failure_shows_inline_and_retry_goes_back_through_the_confirmation(
    cx: &mut TestAppContext,
) {
    let f = fake(DRY, REFUSED);
    f.put("run.fail", "");
    let mut t = Flow::new(Some(&f), cx).await;
    t.ask_and_confirm().await;
    assert_eq!(t.failure().await.code, "unreadable");
    assert_eq!(
        t.jobs.action_error(),
        None,
        "an error is inline in the detail, never the blocking alert"
    );
    assert!(!t.busy());
    f.remove("run.fail");
    f.put("run.json", RUN);
    t.update(|m, cx| m.retry(cx));
    t.until("the new confirmation", |p| {
        matches!(p, RetriageModelPhase::Confirming { .. })
    })
    .await;
    let dry = f.calls().iter().filter(|c| c.contains("--dry-run")).count();
    assert_eq!(dry, 2, "a retry asks for the cost again");
    assert_eq!(
        f.calls().len() - dry,
        1,
        "and spends nothing until confirmed"
    );
}

#[gpui_kit::test]
async fn an_estimate_failure_is_shown_and_spends_nothing(cx: &mut TestAppContext) {
    let f = fake(
        r#"{"error":"no run has triaged it","code":"untriaged"}"#,
        RUN,
    );
    let mut t = Flow::new(Some(&f), cx).await;
    t.start();
    assert_eq!(t.failure().await.code, "untriaged");
    assert_eq!(f.calls().len(), 1);
}

#[gpui_kit::test]
async fn cancelling_a_run_stops_the_child_says_nothing_and_looks_for_the_reading(
    cx: &mut TestAppContext,
) {
    let f = fake(DRY, RUN);
    f.put("slow", "");
    let mut t = Flow::new(Some(&f), cx).await;
    let before = t.lists();
    t.ask_and_confirm().await;
    eventually(&mut t.jobs.cx, "the child to start", |_| f.exists("pid")).await;
    let child: i32 = std::fs::read_to_string(f.path("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let running = |cancelling| RetriageModelPhase::Running {
        key: A.to_owned(),
        cancelling,
    };
    // Closing the confirmation sheet must never stop a run.
    t.update(|m, cx| m.dismiss_confirmation(cx));
    assert_eq!(t.phase(), running(false));
    assert!(t.busy());

    t.update(|m, cx| m.cancel(cx));
    assert_eq!(
        t.phase(),
        running(true),
        "still busy until the child is gone"
    );
    t.until("the run to end", |p| *p == RetriageModelPhase::Idle)
        .await;
    let seen = std::process::Command::new("/bin/kill")
        .args(["-0", &child.to_string()])
        .output()
        .unwrap();
    assert!(
        !seen.status.success(),
        "the child was terminated and reaped"
    );
    t.relisted(before).await;
    assert_eq!(t.jobs.action_error(), None);
}

/// The owner stops a call after Sonnet answered and was paid: vani replies cancelled with the cost.
#[gpui_kit::test]
async fn a_stop_after_sonnet_was_paid_shows_what_it_cost_and_looks_for_the_reading(
    cx: &mut TestAppContext,
) {
    let paid = r#"{"error":"cancelled","code":"cancelled","cost":{"input_tokens":1790,"output_tokens":212,"usd":0.0072}}"#;
    let f = fake(DRY, paid);
    f.put("run.fail", "");
    let mut t = Flow::new(Some(&f), cx).await;
    let before = t.lists();
    t.ask_and_confirm().await;
    let failure = t.failure().await;
    assert_eq!(failure.code, "cancelled");
    let text = retriage::error_text(&failure, None).unwrap();
    assert_eq!(text.message, "Stopped after the triage model answered.");
    let cost = "The triage model was asked and charged $0.007 before you stopped it.";
    assert_eq!(text.cost_note.as_deref(), Some(cost));
    t.relisted(before).await;
    assert!(!t.busy());
    t.update(|m, cx| m.dismiss(cx));
    assert_eq!(t.phase(), RetriageModelPhase::Idle);
}

#[gpui_kit::test]
async fn a_stop_that_cost_nothing_goes_idle_with_nothing_to_show(cx: &mut TestAppContext) {
    let f = fake(DRY, r#"{"error":"cancelled","code":"cancelled"}"#);
    f.put("run.fail", "");
    let mut t = Flow::new(Some(&f), cx).await;
    t.ask_and_confirm().await;
    t.until("the run to end", |p| *p == RetriageModelPhase::Idle)
        .await;
    assert_eq!(f.calls().len(), 2);
    assert_eq!(t.jobs.action_error(), None);
}

#[gpui_kit::test]
async fn clearing_forgets_the_reading_and_relists(cx: &mut TestAppContext) {
    let f = fake(DRY, RUN);
    let mut t = Flow::new(Some(&f), cx).await;
    let (before, job) = (t.lists(), t.first());
    t.update(|m, cx| m.clear(&job, cx));
    t.until("the clear", |p| {
        matches!(p, RetriageModelPhase::Cleared { .. })
    })
    .await;
    assert_eq!(f.calls(), ["jobs retriage --json --clear fx:alpha:1"]);
    t.relisted(before).await;
    let RetriageModelPhase::Cleared {
        result,
        relevance_before,
        ..
    } = t.phase()
    else {
        unreachable!()
    };
    assert_eq!(result.relevance, Some(71.2));
    assert_eq!(relevance_before, job.relevance);
}

/// An estimate that lands after it was given up must not open a confirmation.
#[gpui_kit::test]
async fn an_estimate_given_up_never_opens_the_confirmation(cx: &mut TestAppContext) {
    let f = fake(DRY, RUN);
    let mut t = Flow::new(Some(&f), cx).await;
    t.start();
    t.update(|m, cx| m.cancel(cx));
    assert_eq!(t.phase(), RetriageModelPhase::Idle);
    t.jobs.pause(300).await;
    assert_eq!(t.phase(), RetriageModelPhase::Idle);
}

/// An estimate given up ends as "cancelled" while the next one runs, and must not end that one with it.
#[gpui_kit::test]
async fn an_estimate_given_up_does_not_end_the_next_one(cx: &mut TestAppContext) {
    let f = fake(DRY, RUN);
    f.put("dry.wait", "");
    let mut t = Flow::new(Some(&f), cx).await;
    t.start();
    t.jobs
        .eventually("the first estimate", |_| f.calls().len() == 1)
        .await;
    t.update(|m, cx| m.cancel(cx));
    t.start();
    t.jobs.pause(500).await;
    assert_eq!(
        t.phase(),
        RetriageModelPhase::Estimating { key: A.to_owned() }
    );
    f.put("dry.go", "");
    t.until("the confirmation", |p| {
        matches!(p, RetriageModelPhase::Confirming { .. })
    })
    .await;
}

#[gpui_kit::test]
async fn each_step_and_error_is_announced_once(cx: &mut TestAppContext) {
    let f = fake(DRY, RUN);
    let mut t = Flow::new(Some(&f), cx).await;
    let said = Rc::<RefCell<Vec<String>>>::default();
    let heard = Rc::clone(&said);
    let feedback = t.jobs.cx.new(|_| {
        let announcer =
            AccessibilityAnnouncer::new(move |m, _| heard.borrow_mut().push(m.to_owned()));
        FeedbackCoordinator::with(FeedbackCoordinator::DEFAULT_UNDO_TIMEOUT, announcer)
    });
    t.jobs.update(|m, cx| m.set_feedback(Some(feedback), cx));
    let job = t.first();

    t.ask_and_confirm().await;
    t.until("the answer", |p| {
        matches!(p, RetriageModelPhase::Succeeded { .. })
    })
    .await;
    let steps = said.take();
    assert_eq!(steps.len(), 3, "{steps:?}");
    assert_eq!(
        steps[0],
        "Asking Vani what re-triaging this posting would cost."
    );
    assert_eq!(
        steps[1],
        "Asking claude-sonnet-5-5 to re-triage this posting."
    );
    assert!(steps[2].starts_with("Re-triage complete."), "{steps:?}");

    t.update(|m, cx| m.clear(&job, cx));
    t.until("the clear", |p| {
        matches!(p, RetriageModelPhase::Cleared { .. })
    })
    .await;
    assert_eq!(
        said.take(),
        [
            "Clearing the manual reading\u{2026}",
            "The manual reading was cleared."
        ]
    );

    f.put("run.json", REFUSED);
    f.put("run.fail", "");
    t.ask_and_confirm().await;
    t.failure().await;
    let steps = said.take();
    assert_eq!(steps.len(), 3, "{steps:?}");
    assert!(
        steps[2].contains("The triage model's reply could not be used."),
        "{steps:?}"
    );
}
