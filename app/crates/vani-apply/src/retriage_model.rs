use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, Context, Entity};
use time::OffsetDateTime;
use vani_kit::jobs::Job;
use vani_kit::retriage::{
    self, RetriageCleared, RetriageClient, RetriageDryRun, RetriageFailure, RetriageOutcome,
    RetriageResult,
};
use vani_kit::vani_process::CancelFlag;

use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{Completion, announce, blocking, run};

/// "Re-triage with Sonnet" for the Jobs tab: one posting at a time, estimate first, spend only on
/// confirmation. Every step is a `vani jobs retriage` call off the main thread (RetriageClient);
/// the words come from `retriage`. Owned by `JobsModel`, which is what refreshes the
/// list after a reading is made or cleared.
///
/// One operation at a time, app-wide: the daily cap and the side store are shared, and vani refuses
/// a second run (`busy`) anyway. `phase` carries the posting's key, so a detail pane shows only its
/// own posting's state.
pub struct RetriageModel {
    phase: RetriageModelPhase,
    client: Option<Rc<dyn Fn(&App) -> RetriageClient>>,
    /// Called with the posting's key once a reading was made, may have been made (a cancelled run)
    /// or was cleared: JobsModel re-lists and reloads the open posting.
    pub on_manual_change: Rc<dyn Fn(&str, &mut App) -> Completion<()>>,
    /// A batch re-triage (`RetriageBatchModel`) is in flight; set by JobsModel.
    pub other_busy: Rc<dyn Fn(&App) -> bool>,
    /// Where `retry()` finds the posting again; set by JobsModel, and it reads JobsModel, so `retry()`
    /// is not called from inside a change to it.
    pub candidate: Rc<dyn Fn(&str, &App) -> Option<Job>>,
    pub feedback: Option<Entity<FeedbackCoordinator>>,
    flag: Option<Arc<CancelFlag>>,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RetriageModelPhase {
    Idle,
    /// Asking vani what it would cost (`--dry-run`). Spends nothing.
    Estimating {
        key: String,
    },
    /// The estimate is in: waiting for the owner to confirm. Nothing is spent yet.
    Confirming {
        key: String,
        dry: RetriageDryRun,
    },
    /// Sonnet is being asked. `cancelling`: Stop was pressed and the child is being ended.
    Running {
        key: String,
        cancelling: bool,
    },
    Succeeded {
        key: String,
        result: RetriageResult,
        at: OffsetDateTime,
    },
    Failed {
        key: String,
        failure: RetriageFailure,
    },
    Clearing {
        key: String,
    },
    Cleared {
        key: String,
        result: RetriageCleared,
        relevance_before: Option<f64>,
    },
}

impl RetriageModelPhase {
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Idle => None,
            Self::Estimating { key }
            | Self::Confirming { key, .. }
            | Self::Running { key, .. }
            | Self::Succeeded { key, .. }
            | Self::Failed { key, .. }
            | Self::Clearing { key }
            | Self::Cleared { key, .. } => Some(key),
        }
    }
}

impl RetriageModel {
    pub fn new(
        client: Option<Rc<dyn Fn(&App) -> RetriageClient>>,
        feedback: Option<Entity<FeedbackCoordinator>>,
    ) -> Self {
        Self {
            phase: RetriageModelPhase::Idle,
            client,
            on_manual_change: Rc::new(|_, _| Completion::ready(())),
            other_busy: Rc::new(|_| false),
            candidate: Rc::new(|_, _| None),
            feedback,
            flag: None,
            generation: 0,
        }
    }

    pub fn phase(&self) -> &RetriageModelPhase {
        &self.phase
    }

    /// The feature needs a runner the app built; a test host without one does not offer it.
    pub fn is_available(&self) -> bool {
        self.client.is_some()
    }

    /// An operation is in flight (or waiting on the owner's confirmation), so no other may start.
    pub fn is_busy(&self) -> bool {
        use RetriageModelPhase::*;
        match self.phase {
            Estimating { .. } | Confirming { .. } | Running { .. } | Clearing { .. } => true,
            Idle | Succeeded { .. } | Failed { .. } | Cleared { .. } => false,
        }
    }

    /// The estimate is in and the confirmation is open.
    pub fn confirming(&self) -> Option<(&str, &RetriageDryRun)> {
        match &self.phase {
            RetriageModelPhase::Confirming { key, dry } => Some((key, dry)),
            _ => None,
        }
    }

    /// Why `job` cannot be re-triaged right now, or `None` when it can.
    pub fn blocked_reason(&self, job: &Job, cx: &App) -> Option<String> {
        retriage::blocked_reason(job, self.is_busy() || (self.other_busy)(cx))
    }

    // MARK: Steps

    /// Ask vani what re-triaging `job` would cost. Nothing is spent.
    pub fn start(&mut self, job: &Job, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.blocked_reason(job, cx).is_some() {
            return;
        }
        let key = job.key.clone();
        let (flag, generation) =
            self.begin(RetriageModelPhase::Estimating { key: key.clone() }, cx);
        self.announce("Asking Vani what re-triaging this posting would cost.", cx);
        let c = client(cx);
        let asked = key.clone();
        let work = blocking(cx, move || c.estimate(&asked, Some(flag)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return;
                }
                match result {
                    RetriageOutcome::Success(dry) => {
                        m.set_phase(RetriageModelPhase::Confirming { key, dry }, cx)
                    }
                    RetriageOutcome::Failure(failure) => m.fail(key, failure, cx),
                    RetriageOutcome::Cancelled => m.set_phase(RetriageModelPhase::Idle, cx),
                }
            });
        });
    }

    /// The owner confirmed the cost: ask Sonnet. This is what spends.
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let RetriageModelPhase::Confirming { key, dry } = &self.phase else {
            return;
        };
        if !retriage::confirmation(dry).can_confirm {
            return;
        }
        let (key, model) = (key.clone(), retriage::display_model(dry.model.as_deref()));
        let (flag, generation) = self.begin(
            RetriageModelPhase::Running {
                key: key.clone(),
                cancelling: false,
            },
            cx,
        );
        self.announce(&format!("Asking {model} to re-triage this posting."), cx);
        let c = client(cx);
        let asked = key.clone();
        let work = blocking(cx, move || c.run(&asked, Some(flag)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let changed = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return None;
                }
                let look = match result {
                    RetriageOutcome::Success(result) => {
                        let order = retriage::order_note(result.before.as_ref(), &result.after);
                        let at = OffsetDateTime::now_utc();
                        m.set_phase(
                            RetriageModelPhase::Succeeded {
                                key: key.clone(),
                                result,
                                at,
                            },
                            cx,
                        );
                        m.announce(&format!("Re-triage complete. {order}"), cx);
                        true
                    }
                    RetriageOutcome::Failure(failure) => {
                        // A stop that came after Sonnet answered may have stored its reading: look.
                        let stopped = failure.code == "cancelled";
                        m.fail(key.clone(), failure, cx);
                        stopped
                    }
                    RetriageOutcome::Cancelled => {
                        // The child may have stored its reading before it was stopped: look, say nothing.
                        m.set_phase(RetriageModelPhase::Idle, cx);
                        true
                    }
                };
                look.then(|| Rc::clone(&m.on_manual_change))
            });
            if let Ok(Some(changed)) = changed {
                cx.update(|cx| changed(&key, cx)).await;
            }
        });
    }

    /// Stop what is running (the child gets SIGTERM and is reaped), or close the confirmation.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match &self.phase {
            RetriageModelPhase::Estimating { .. } => {
                self.generation += 1;
                self.stop();
                self.set_phase(RetriageModelPhase::Idle, cx);
            }
            RetriageModelPhase::Confirming { .. } => {
                self.generation += 1;
                self.set_phase(RetriageModelPhase::Idle, cx);
            }
            RetriageModelPhase::Running { key, .. } => {
                let key = key.clone();
                self.stop();
                self.set_phase(
                    RetriageModelPhase::Running {
                        key,
                        cancelling: true,
                    },
                    cx,
                );
                self.announce("Stopping re-triage.", cx);
            }
            _ => {}
        }
    }

    /// The confirmation was closed without confirming. Only that: a run that has begun is stopped
    /// by `cancel()`, never by a sheet going away.
    pub fn dismiss_confirmation(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, RetriageModelPhase::Confirming { .. }) {
            self.cancel(cx);
        }
    }

    /// Try the same posting again from the confirmation (a retry never spends without it).
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        let RetriageModelPhase::Failed { key, .. } = &self.phase else {
            return;
        };
        let Some(job) = (self.candidate)(key, cx) else {
            return;
        };
        self.set_phase(RetriageModelPhase::Idle, cx);
        self.start(&job, cx);
    }

    /// Forget the stored reading. Spends nothing.
    pub fn clear(&mut self, job: &Job, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.is_busy() || (self.other_busy)(cx) {
            return;
        }
        let (key, before) = (job.key.clone(), job.relevance);
        let (flag, generation) = self.begin(RetriageModelPhase::Clearing { key: key.clone() }, cx);
        self.announce("Clearing the manual reading…", cx);
        let c = client(cx);
        let asked = key.clone();
        let work = blocking(cx, move || c.clear(&asked, Some(flag)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let changed = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return None;
                }
                match result {
                    RetriageOutcome::Success(result) => {
                        let said = if result.had_manual == Some(false) {
                            "There was no manual reading to clear."
                        } else {
                            "The manual reading was cleared."
                        };
                        let key = key.clone();
                        m.set_phase(
                            RetriageModelPhase::Cleared {
                                key,
                                result,
                                relevance_before: before,
                            },
                            cx,
                        );
                        m.announce(said, cx);
                        return Some(Rc::clone(&m.on_manual_change));
                    }
                    RetriageOutcome::Failure(failure) => m.fail(key.clone(), failure, cx),
                    RetriageOutcome::Cancelled => m.set_phase(RetriageModelPhase::Idle, cx),
                }
                None
            });
            if let Ok(Some(changed)) = changed {
                cx.update(|cx| changed(&key, cx)).await;
            }
        });
    }

    /// Close a result, an error or a note.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        use RetriageModelPhase::*;
        if matches!(
            self.phase,
            Succeeded { .. } | Failed { .. } | Cleared { .. }
        ) {
            self.set_phase(Idle, cx);
        }
    }

    fn set_phase(&mut self, phase: RetriageModelPhase, cx: &mut Context<Self>) {
        self.phase = phase;
        cx.notify();
    }

    fn fail(&mut self, key: String, failure: RetriageFailure, cx: &mut Context<Self>) {
        let text = retriage::error_text(&failure, None);
        self.set_phase(RetriageModelPhase::Failed { key, failure }, cx);
        if let Some(text) = text {
            let message = match text.cost_note {
                Some(cost) => format!("{} {cost}", text.message),
                None => text.message,
            };
            self.announce(&message, cx);
        }
    }

    fn announce(&self, message: &str, cx: &mut Context<Self>) {
        announce(self.feedback.as_ref(), message, cx);
    }

    fn stop(&self) {
        if let Some(flag) = &self.flag {
            flag.set();
        }
    }

    fn begin(
        &mut self,
        next: RetriageModelPhase,
        cx: &mut Context<Self>,
    ) -> (Arc<CancelFlag>, u64) {
        self.generation += 1;
        let flag = Arc::new(CancelFlag::new());
        self.flag = Some(Arc::clone(&flag));
        self.set_phase(next, cx);
        (flag, self.generation)
    }
}

#[cfg(test)]
mod tests;
