use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, Context, Entity};
use vani_kit::jobs::Job;
use vani_kit::retriage::{self, RetriageFailure, RetriageOutcome, RetriageReading, RetriageSlot};
use vani_kit::retriage_batch::{
    self, RetriageBatchClient, RetriageBatchEvent, RetriageBatchPlan, RetriageBatchSummary,
    RetriageRowState,
};
use vani_kit::vani_process::CancelFlag;

use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{Completion, Inbox, announce, blocking, run};

/// "Re-triage the selection with Sonnet": several roles at once, estimate first, spend only on
/// confirmation, progress as each reading lands. One `vani jobs retriage --batch` call off the main
/// thread (RetriageBatchClient); the words come from `retriage_batch`. Owned by
/// `JobsModel`, which re-lists once the batch ends (not after every reading, so rows do not jump
/// while the owner is looking at them).
///
/// It and the one-posting `RetriageModel` are busy for each other: they share the daily cap and the
/// side store, and vani refuses a second asker (`busy`) anyway.
pub struct RetriageBatchModel {
    phase: RetriageBatchModelPhase,
    skip_read: bool,
    rows: BTreeMap<String, RetriageRowState>,
    kept: usize,
    failed_count: usize,
    usd: f64,
    changed_keys: Vec<String>,
    client: Option<Rc<dyn Fn(&App) -> RetriageBatchClient>>,
    /// Called once a batch ends (finished, failed after it started, or stopped):
    /// JobsModel re-lists and reloads the open posting.
    pub on_manual_change: Rc<dyn Fn(&mut App) -> Completion<()>>,
    /// The one-posting re-triage is in flight.
    pub other_busy: Rc<dyn Fn(&App) -> bool>,
    pub feedback: Option<Entity<FeedbackCoordinator>>,
    flag: Option<Arc<CancelFlag>>,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum RetriageBatchModelPhase {
    Idle,
    /// Asking vani what it would cost (`--dry-run`). Spends nothing.
    Estimating {
        count: usize,
    },
    /// The estimate is in: waiting for the owner. Nothing is spent yet.
    Confirming(RetriageBatchPlan),
    /// Sonnet is being asked. `cancelling`: Stop was pressed and vani is being ended.
    Running {
        total: usize,
        cancelling: bool,
    },
    Finished(RetriageBatchSummary),
    Failed(RetriageFailure),
}

fn roles(n: usize) -> &'static str {
    if n == 1 { "role" } else { "roles" }
}

impl RetriageBatchModel {
    pub fn new(
        client: Option<Rc<dyn Fn(&App) -> RetriageBatchClient>>,
        feedback: Option<Entity<FeedbackCoordinator>>,
    ) -> Self {
        Self {
            phase: RetriageBatchModelPhase::Idle,
            skip_read: true,
            rows: BTreeMap::new(),
            kept: 0,
            failed_count: 0,
            usd: 0.0,
            changed_keys: Vec::new(),
            client,
            on_manual_change: Rc::new(|_| Completion::ready(())),
            other_busy: Rc::new(|_| false),
            feedback,
            flag: None,
            generation: 0,
        }
    }

    pub fn phase(&self) -> &RetriageBatchModelPhase {
        &self.phase
    }

    /// The confirmation's choice: leave out roles Sonnet already has a current reading of. On by
    /// default, so a second pass over the same selection pays only for what is new.
    pub fn skip_read(&self) -> bool {
        self.skip_read
    }

    pub fn set_skip_read(&mut self, on: bool, cx: &mut Context<Self>) {
        self.skip_read = on;
        cx.notify();
    }

    /// Each asked role's state, for its row; cleared when the result is dismissed.
    pub fn rows(&self) -> &BTreeMap<String, RetriageRowState> {
        &self.rows
    }

    pub fn kept(&self) -> usize {
        self.kept
    }

    pub fn failed_count(&self) -> usize {
        self.failed_count
    }

    pub fn usd(&self) -> f64 {
        self.usd
    }

    /// Roles whose role fit Sonnet changed, in the order the readings landed.
    pub fn changed_keys(&self) -> &[String] {
        &self.changed_keys
    }

    pub fn is_available(&self) -> bool {
        self.client.is_some()
    }

    pub fn is_busy(&self) -> bool {
        use RetriageBatchModelPhase::*;
        match self.phase {
            Estimating { .. } | Confirming(_) | Running { .. } => true,
            Idle | Finished(_) | Failed(_) => false,
        }
    }

    pub fn confirming(&self) -> Option<&RetriageBatchPlan> {
        match &self.phase {
            RetriageBatchModelPhase::Confirming(plan) => Some(plan),
            _ => None,
        }
    }

    /// Why `jobs` cannot be re-triaged together now, or `None`.
    pub fn blocked_reason(&self, jobs: &[Job], cx: &App) -> Option<String> {
        let busy = self.is_busy() || (self.other_busy)(cx);
        retriage_batch::blocked_reason(&retriage_batch::selection(jobs), busy)
    }

    // MARK: Steps

    /// Ask vani what reading `jobs` would cost. Nothing is spent. Untriaged roles are passed too, so
    /// the confirmation can say they were skipped.
    pub fn start(&mut self, jobs: &[Job], cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.blocked_reason(jobs, cx).is_some() {
            return;
        }
        let keys: Vec<String> = jobs.iter().map(|j| j.key.clone()).collect();
        let count = keys.len();
        let (flag, generation) = self.begin(RetriageBatchModelPhase::Estimating { count }, cx);
        self.announce(
            &format!(
                "Asking Vani what reading {count} {} would cost.",
                roles(count)
            ),
            cx,
        );
        let c = client(cx);
        let work = blocking(cx, move || c.plan(&keys, Some(flag)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return;
                }
                match result {
                    RetriageOutcome::Success(plan) => {
                        m.set_phase(RetriageBatchModelPhase::Confirming(plan), cx)
                    }
                    RetriageOutcome::Failure(failure) => m.fail(failure, cx),
                    RetriageOutcome::Cancelled => m.set_phase(RetriageBatchModelPhase::Idle, cx),
                }
            });
        });
    }

    /// The owner confirmed: ask Sonnet. This is what spends.
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(plan) = self.confirming() else {
            return;
        };
        let confirmation = retriage_batch::confirmation(plan, self.skip_read);
        if !confirmation.can_confirm {
            return;
        }
        let model = retriage::display_model(plan.model.as_deref());
        let (keys, skip) = (confirmation.keys, self.skip_read);
        let total = keys.len();
        let (flag, generation) = self.begin(
            RetriageBatchModelPhase::Running {
                total,
                cancelling: false,
            },
            cx,
        );
        self.announce(
            &format!("Asking {model} to re-triage {total} {}.", roles(total)),
            cx,
        );
        self.rows = keys
            .iter()
            .map(|k| (k.clone(), RetriageRowState::Queued))
            .collect();
        let c = client(cx);
        let events: Inbox<RetriageBatchEvent> = Inbox::default();
        let into = events.clone();
        let work = blocking(cx, move || {
            c.run(
                &keys,
                skip,
                Some(flag),
                Arc::new(move |event| into.put(event)),
            )
        });
        let landing = events.clone();
        // Rows change as their readings land; this ends with the batch, below.
        let progress = cx.spawn(async move |this, cx| {
            loop {
                let event = landing.next().await;
                if this
                    .update(cx, |m, cx| m.apply(event, generation, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            drop(progress);
            let changed = this.update(cx, |m, cx| {
                // Let the events put in before the call returned land first.
                while let Some(event) = events.take() {
                    m.apply(event, generation, cx);
                }
                if generation != m.generation {
                    return None;
                }
                match result {
                    RetriageOutcome::Success(summary) => m.finish(summary, cx),
                    RetriageOutcome::Cancelled => {
                        let summary = m.local_summary(total, "cancelled");
                        m.finish(summary, cx);
                    }
                    RetriageOutcome::Failure(failure) => {
                        // Readings may have landed before it failed: keep their rows, say what failed.
                        m.mark_not_asked();
                        m.fail(failure, cx);
                    }
                }
                Some(Rc::clone(&m.on_manual_change))
            });
            if let Ok(Some(changed)) = changed {
                cx.update(|cx| changed(cx)).await;
            }
        });
    }

    fn apply(&mut self, event: RetriageBatchEvent, generation: u64, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        match event {
            RetriageBatchEvent::Start { .. } | RetriageBatchEvent::Done(_) => return,
            RetriageBatchEvent::Item {
                key,
                outcome: Ok(result),
            } => {
                let after = result
                    .after
                    .slots
                    .get(&RetriageSlot::RoleFit)
                    .and_then(RetriageReading::usable_value);
                let before = result
                    .before
                    .as_ref()
                    .and_then(|b| b.slots.get(&RetriageSlot::RoleFit));
                let changed = before.and_then(RetriageReading::usable_value) != after;
                self.rows
                    .insert(key.clone(), RetriageRowState::Done { changed });
                self.kept += 1;
                self.usd += result.cost.and_then(|c| c.usd).unwrap_or(0.0);
                if changed {
                    self.changed_keys.push(key);
                }
            }
            RetriageBatchEvent::Item {
                key,
                outcome: Err(failure),
            } => {
                let why = retriage::error_text(&failure, None).map(|t| t.message);
                self.rows.insert(
                    key,
                    RetriageRowState::Failed(why.unwrap_or(failure.message)),
                );
                self.failed_count += 1;
                self.usd += failure.cost.and_then(|c| c.usd).unwrap_or(0.0);
            }
        }
        cx.notify();
    }

    fn finish(&mut self, summary: RetriageBatchSummary, cx: &mut Context<Self>) {
        self.mark_not_asked();
        let line = retriage_batch::summary_line(&summary, None);
        self.set_phase(RetriageBatchModelPhase::Finished(summary), cx);
        self.announce(&line, cx);
    }

    fn fail(&mut self, failure: RetriageFailure, cx: &mut Context<Self>) {
        let text = retriage::error_text(&failure, None);
        let mut message = text
            .as_ref()
            .map_or_else(|| failure.message.clone(), |t| t.message.clone());
        if let Some(cost) = text.and_then(|t| t.cost_note) {
            message.push_str(&format!(" {cost}"));
        }
        if self.kept > 0 {
            let were = if self.kept == 1 {
                "reading was"
            } else {
                "readings were"
            };
            message.push_str(&format!(" {} {were} kept before it failed.", self.kept));
        }
        self.set_phase(RetriageBatchModelPhase::Failed(failure), cx);
        self.announce(&message, cx);
    }

    fn mark_not_asked(&mut self) {
        for state in self
            .rows
            .values_mut()
            .filter(|s| **s == RetriageRowState::Queued)
        {
            *state = RetriageRowState::NotAsked;
        }
    }

    /// What the app saw, for a batch whose own summary never arrived (the owner stopped it).
    fn local_summary(&self, total: usize, stopped: &str) -> RetriageBatchSummary {
        let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        let queued = self
            .rows
            .iter()
            .filter(|(_, s)| **s == RetriageRowState::Queued);
        RetriageBatchSummary {
            kept: count(self.kept),
            failed: count(self.failed_count),
            not_asked: count(total.saturating_sub(self.kept + self.failed_count)),
            changed: count(self.changed_keys.len()),
            usd: Some(self.usd),
            stopped: Some(stopped.to_owned()),
            not_asked_keys: queued.map(|(k, _)| k.clone()).collect(),
            ..Default::default()
        }
    }

    /// Stop what is running, or close the confirmation.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            RetriageBatchModelPhase::Estimating { .. } | RetriageBatchModelPhase::Confirming(_) => {
                self.generation += 1;
                self.stop();
                self.set_phase(RetriageBatchModelPhase::Idle, cx);
            }
            RetriageBatchModelPhase::Running { total, .. } => {
                self.stop();
                self.set_phase(
                    RetriageBatchModelPhase::Running {
                        total,
                        cancelling: true,
                    },
                    cx,
                );
                self.announce("Stopping batch re-triage.", cx);
            }
            _ => {}
        }
    }

    /// The confirmation was closed without confirming.
    pub fn dismiss_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.confirming().is_some() {
            self.cancel(cx);
        }
    }

    /// Close a finished batch or an error, and forget the rows' states.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.phase,
            RetriageBatchModelPhase::Finished(_) | RetriageBatchModelPhase::Failed(_)
        ) {
            self.rows.clear();
            self.changed_keys.clear();
            self.set_phase(RetriageBatchModelPhase::Idle, cx);
        }
    }

    /// The roles that failed or were not asked, to try again (through the confirmation).
    pub fn retryable(&self) -> Vec<String> {
        let open = self
            .rows
            .iter()
            .filter(|(_, s)| !matches!(s, RetriageRowState::Done { .. }));
        open.map(|(k, _)| k.clone()).collect()
    }

    fn set_phase(&mut self, phase: RetriageBatchModelPhase, cx: &mut Context<Self>) {
        self.phase = phase;
        cx.notify();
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
        next: RetriageBatchModelPhase,
        cx: &mut Context<Self>,
    ) -> (Arc<CancelFlag>, u64) {
        self.generation += 1;
        let flag = Arc::new(CancelFlag::new());
        self.flag = Some(Arc::clone(&flag));
        self.kept = 0;
        self.failed_count = 0;
        self.usd = 0.0;
        self.changed_keys.clear();
        if matches!(next, RetriageBatchModelPhase::Estimating { .. }) {
            self.rows.clear();
        }
        self.set_phase(next, cx);
        (flag, self.generation)
    }
}

#[cfg(test)]
mod tests;
