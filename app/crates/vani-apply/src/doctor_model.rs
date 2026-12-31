use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, Context};
use vani_kit::doctor::{
    self, DoctorClient, DoctorLast, DoctorReply, DoctorReport, DoctorRunOutcome,
};
use vani_kit::retriage::{RetriageFailure, RetriageOutcome};
use vani_kit::vani_process::CancelFlag;

use crate::model_work::{Completion, blocking, run};

/// The Pipeline tab's doctor: price a review (`vani doctor --dry-run`, spends nothing), confirm a budget,
/// run it (`vani doctor --budget-usd`, spends), and show the report. The newest report written, from here
/// or a shell, is read through `vani doctor --last`. Every call runs off the main thread (DoctorClient).
///
/// What must look different, and does: nothing to ask; a complete review; a partial review or a part
/// that failed (a failure, its report still shown); a refusal before anything was sent; a failure after
/// a request may have been sent; the owner stopping it.
pub struct DoctorModel {
    phase: DoctorModelPhase,
    budget: f64,
    last: Option<DoctorLast>,
    last_error: Option<String>,
    last_loaded: bool,
    client: Option<Rc<dyn Fn(&App) -> DoctorClient>>,
    flag: Option<Arc<CancelFlag>>,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DoctorModelPhase {
    Idle,
    /// Asking vani what a review would send and cost. Spends nothing.
    Estimating,
    /// The estimate is in: waiting for the owner. Nothing is spent yet.
    Confirming(DoctorReply),
    /// The model is being asked. `cancelling`: Stop was pressed and vani is being ended.
    Running {
        cancelling: bool,
    },
    /// vani exited 0: a complete review, or nothing to ask.
    Finished(DoctorReply),
    Failed(DoctorModelFailure),
    /// The owner stopped a review. A request already sent was paid for.
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoctorModelFailureStage {
    Estimate,
    Run,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DoctorModelFailure {
    pub stage: DoctorModelFailureStage,
    pub failure: RetriageFailure,
    /// vani's own reply, when it wrote one: `sent` and, for a partial review, `result`.
    pub reply: Option<DoctorReply>,
}

impl DoctorModelFailure {
    pub const UNKNOWN_OUTCOME: [&'static str; 4] = ["timeout", "no_reply", "too_large", "unknown"];

    /// What the owner is told first.
    pub fn title(&self) -> &'static str {
        if self.stage == DoctorModelFailureStage::Estimate {
            return "The review could not be priced";
        }
        match &self.reply {
            Some(DoctorReply {
                result: Some(_), ..
            }) => "The review is incomplete",
            Some(DoctorReply { sent: false, .. }) => "The review was refused; nothing was sent",
            Some(DoctorReply { sent: true, .. }) => "The review failed after a request was sent",
            None => "The review failed",
        }
    }

    /// A request may have been paid for. vani's reply says; without one, a run that timed out or
    /// answered unreadably may have, and one that never started (a launch or argument refusal,
    /// the account launcher's refusal) did not.
    pub fn may_have_spent(&self) -> bool {
        self.stage == DoctorModelFailureStage::Run
            && match &self.reply {
                Some(reply) => reply.sent,
                None => Self::UNKNOWN_OUTCOME.contains(&self.failure.code.as_str()),
            }
    }

    /// vani refused because the worst case grew past the budget (new runs since the estimate):
    /// pricing again is the way on.
    pub fn wants_new_estimate(&self) -> bool {
        self.reply.as_ref().is_some_and(|r| !r.sent)
            && self.failure.message.contains("over --budget-usd")
    }
}

impl DoctorModel {
    pub fn new(client: Option<Rc<dyn Fn(&App) -> DoctorClient>>) -> Self {
        Self {
            phase: DoctorModelPhase::Idle,
            budget: 0.0,
            last: None,
            last_error: None,
            last_loaded: false,
            client,
            flag: None,
            generation: 0,
        }
    }

    pub fn phase(&self) -> &DoctorModelPhase {
        &self.phase
    }

    /// The budget for the review being confirmed, in dollars.
    pub fn budget(&self) -> f64 {
        self.budget
    }

    pub fn set_budget(&mut self, usd: f64, cx: &mut Context<Self>) {
        self.budget = usd;
        cx.notify();
    }

    /// The newest report written, as `vani doctor --last` read it; `None` until read or when none.
    pub fn last(&self) -> Option<&DoctorLast> {
        self.last.as_ref()
    }

    /// Why the newest report could not be read.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn last_loaded(&self) -> bool {
        self.last_loaded
    }

    pub fn is_available(&self) -> bool {
        self.client.is_some()
    }

    pub fn is_busy(&self) -> bool {
        use DoctorModelPhase::*;
        match self.phase {
            Estimating | Confirming(_) | Running { .. } => true,
            Idle | Finished(_) | Failed(_) | Stopped => false,
        }
    }

    pub fn confirming(&self) -> Option<&DoctorReply> {
        match &self.phase {
            DoctorModelPhase::Confirming(reply) => Some(reply),
            _ => None,
        }
    }

    /// The report to show and its path: the run just finished (or its partial report), else the newest written.
    pub fn report(&self) -> Option<(&DoctorReport, Option<&str>)> {
        let reply = match &self.phase {
            DoctorModelPhase::Finished(reply) => Some(reply),
            DoctorModelPhase::Failed(failure) => failure.reply.as_ref(),
            _ => None,
        };
        let of_run = reply.and_then(|r| Some((r.result.as_ref()?, r.report.as_deref())));
        of_run.or_else(|| {
            let last = self.last.as_ref()?;
            Some((last.result.as_ref()?, last.report.as_deref()))
        })
    }

    /// The report shown is an older read of the newest one, and the last read of it failed: it may
    /// not be the newest. False for a report from the review just run, whatever the last read did.
    pub fn report_is_stale(&self) -> bool {
        if self.last_error.is_none() || self.last.as_ref().is_none_or(|l| l.result.is_none()) {
            return false;
        }
        match &self.phase {
            DoctorModelPhase::Finished(reply) => reply.result.is_none(),
            DoctorModelPhase::Failed(failure) => {
                failure.reply.as_ref().is_none_or(|r| r.result.is_none())
            }
            _ => true,
        }
    }

    // MARK: Steps

    /// Read the newest report written. Spends nothing.
    pub fn load_last(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(client) = self.client.clone() else {
            return Completion::ready(());
        };
        let c = client(cx);
        let work = blocking(cx, move || c.last(None));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                m.last_loaded = true;
                match result {
                    RetriageOutcome::Success(last) => {
                        m.last = last.result.is_some().then_some(last);
                        m.last_error = None;
                    }
                    RetriageOutcome::Failure(failure) => m.last_error = Some(failure.message),
                    RetriageOutcome::Cancelled => {}
                }
                cx.notify();
            });
        })
    }

    /// Ask vani what a review would send and cost. Nothing is spent.
    pub fn estimate(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.is_busy() {
            return;
        }
        let (flag, generation) = self.begin(DoctorModelPhase::Estimating, cx);
        let c = client(cx);
        let work = blocking(cx, move || c.plan(Some(flag)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return;
                }
                let next = match result {
                    RetriageOutcome::Success(reply) => {
                        m.budget = doctor::suggested_budget(reply.worst_case_usd).unwrap_or(0.0);
                        DoctorModelPhase::Confirming(reply)
                    }
                    RetriageOutcome::Failure(failure) => {
                        DoctorModelPhase::Failed(DoctorModelFailure {
                            stage: DoctorModelFailureStage::Estimate,
                            failure,
                            reply: None,
                        })
                    }
                    RetriageOutcome::Cancelled => DoctorModelPhase::Idle,
                };
                m.set_phase(next, cx);
            });
        });
    }

    /// Why the confirmed review cannot run, or `None`.
    pub fn run_blocker(&self, plan: &DoctorReply) -> Option<String> {
        let max = DoctorClient::MAX_BUDGET_USD;
        let worst = doctor::usd(plan.worst_case_usd);
        if plan.nothing_to_ask() {
            return Some(
                "Nothing to ask: no board tripped a signal and no dropped posting was sampled."
                    .to_owned(),
            );
        }
        if doctor::suggested_budget(plan.worst_case_usd).is_none() {
            return Some(format!(
                "The worst case, {worst}, is over the ${max:.0} a review may spend."
            ));
        }
        if !doctor::covers(self.budget, plan.worst_case_usd) {
            return Some(format!(
                "The budget must cover the worst case, {worst}, and be at most ${max:.0}."
            ));
        }
        None
    }

    /// The owner confirmed: ask the model. This is what spends.
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(plan) = self.confirming() else {
            return;
        };
        if self.run_blocker(plan).is_some() {
            return;
        }
        let budget = (self.budget * 100.0).round() / 100.0;
        let seed = plan.seed.clone();
        let (flag, generation) = self.begin(DoctorModelPhase::Running { cancelling: false }, cx);
        let c = client(cx);
        let work = blocking(cx, move || c.run(budget, seed.as_deref(), Some(flag)));
        run(cx, async move |this, cx| {
            let outcome = work.await;
            let reading = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return None;
                }
                match outcome {
                    DoctorRunOutcome::Finished(reply) => {
                        m.keep_as_last(Some(&reply));
                        m.set_phase(DoctorModelPhase::Finished(reply), cx);
                        None
                    }
                    DoctorRunOutcome::Failed { failure, reply } => {
                        let kept = m.keep_as_last(reply.as_ref());
                        // A review that failed without saying so may still have written a report.
                        let look = !kept && reply.as_ref().is_none_or(|r| r.sent);
                        let stage = DoctorModelFailureStage::Run;
                        m.set_phase(
                            DoctorModelPhase::Failed(DoctorModelFailure {
                                stage,
                                failure,
                                reply,
                            }),
                            cx,
                        );
                        look.then(|| m.load_last(cx))
                    }
                    DoctorRunOutcome::Cancelled => {
                        m.set_phase(DoctorModelPhase::Stopped, cx);
                        // A stopped review writes what it had (each part's error), so show that if it did.
                        Some(m.load_last(cx))
                    }
                }
            });
            if let Ok(Some(reading)) = reading {
                reading.await;
            }
        });
    }

    /// Remembers the report of a review as the newest; false when it has none.
    fn keep_as_last(&mut self, reply: Option<&DoctorReply>) -> bool {
        let Some(DoctorReply {
            result: Some(result),
            report,
            ..
        }) = reply
        else {
            return false;
        };
        self.last = Some(DoctorLast {
            report: report.clone(),
            result: Some(result.clone()),
        });
        self.last_error = None;
        true
    }

    /// Stop what is running, or close the confirmation.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            DoctorModelPhase::Estimating | DoctorModelPhase::Confirming(_) => {
                self.generation += 1;
                self.stop();
                self.set_phase(DoctorModelPhase::Idle, cx);
            }
            DoctorModelPhase::Running { .. } => {
                self.stop();
                self.set_phase(DoctorModelPhase::Running { cancelling: true }, cx);
            }
            _ => {}
        }
    }

    /// The confirmation was closed without confirming. Only a confirmation is closed: the sheet closing
    /// after Run Review must not stop the review it just started.
    pub fn dismiss_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.confirming().is_some() {
            self.cancel(cx);
        }
    }

    /// Close a finished review, a failure or a stop.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        use DoctorModelPhase::*;
        if matches!(self.phase, Finished(_) | Failed(_) | Stopped) {
            self.set_phase(Idle, cx);
        }
    }

    fn set_phase(&mut self, phase: DoctorModelPhase, cx: &mut Context<Self>) {
        self.phase = phase;
        cx.notify();
    }

    fn stop(&self) {
        if let Some(flag) = &self.flag {
            flag.set();
        }
    }

    fn begin(&mut self, next: DoctorModelPhase, cx: &mut Context<Self>) -> (Arc<CancelFlag>, u64) {
        self.generation += 1;
        let flag = Arc::new(CancelFlag::new());
        self.flag = Some(Arc::clone(&flag));
        self.set_phase(next, cx);
        (flag, self.generation)
    }
}

#[cfg(test)]
mod tests;
