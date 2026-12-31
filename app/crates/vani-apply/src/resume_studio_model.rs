use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, Context};
use vani_kit::bank_store::BankStore;
use vani_kit::demo_mode;
use vani_kit::jobs::Job;
use vani_kit::resume_binding::{self, ResumeBoundCenter};
use vani_kit::resume_card::ResumeSummary;
use vani_kit::resume_draft_store::ResumeDraftStore;
use vani_kit::resume_store::ResumeStore;
use vani_kit::resume_studio::{
    ResumeDryRun, ResumeFailure, ResumeOutcome, ResumeSaved, ResumeStudioClient, ResumeUsed,
};
use vani_kit::resume_studio_replies::ResumeRedraft;
use vani_kit::resume_studio_words::{self as words, ResumeOffer};
use vani_kit::user_facing_error;
use vani_kit::vani_process::CancelFlag;

use crate::model_work::{Completion, blocking, run};

/// "Build a tailored resume" and "Use for this job" for the Jobs tab: one operation at a time,
/// estimate first, spend only on confirmation. Every step is a `vani jobs resume` call off the main
/// thread (ResumeStudioClient); the words come from `resume_studio_words`. Owned by `JobsModel`, which re-shows
/// the job (its `resume` summary) when something changed.
///
/// One operation at a time, app-wide: vani allows one paid build or render per state folder (`busy`), and
/// the daily cap is shared. `phase` carries the posting's key, so a detail pane shows only its own
/// posting's state. A version binds for applying in two places and both are said: vani's own store
/// (`jobs resume use`) and the browsers' copy (`resume_binding`, under the job's posting and application
/// addresses); if the second fails after the first, the failure says so and Use is retried, never hidden.
pub struct ResumeStudioModel {
    phase: ResumeStudioModelPhase,
    known_pdf: BTreeMap<String, ResumeStudioModelKnownPDF>,
    confirmation_host: ResumeStudioModelConfirmationHost,
    active_redraft: Option<ResumeRedraft>,
    client: Option<Rc<dyn Fn(&App) -> ResumeStudioClient>>,
    bank_store: Rc<dyn Fn(&App) -> Option<Arc<BankStore>>>,
    flag: Option<Arc<CancelFlag>>,
    generation: u64,
    last_op: Option<Op>,
    /// Called with the posting's key once something may have changed in its resume
    /// store (a version saved, a stopped build that may have saved one, a version used): JobsModel
    /// re-shows the open posting, whose `resume` summary is what vani now reports.
    pub on_change: Rc<dyn Fn(&str, &mut App) -> Completion<()>>,
    /// Where `retry()` and the offers find the posting again; set by JobsModel, and it reads JobsModel, so
    /// `retry()` is not called from inside a change to it.
    pub candidate: Rc<dyn Fn(&str, &App) -> Option<Job>>,
    /// The Studio window's way in, set by the main window once it can open another window. `None` until
    /// then: the card shows "Open Studio" disabled, and nothing pretends to open.
    pub open_studio: Option<Rc<dyn Fn(&str, &mut App)>>,
    /// The posting a Studio window was opened for, by key: its title and Use need the job even after the
    /// list has moved on (a filter, a refresh).
    pub studio_jobs: BTreeMap<String, Job>,
    external_ops: usize,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ResumeStudioModelPhase {
    Idle,
    /// Asking vani what a build would cost (`build --dry-run`). Spends nothing.
    Estimating {
        key: String,
    },
    /// The estimate is in: waiting for the owner to confirm. Nothing is spent yet.
    Confirming {
        key: String,
        dry: ResumeDryRun,
    },
    /// Opus is being asked (or, with `allow_base`, the base selection built). `cancelling`: Stop was
    /// pressed and the child is being ended.
    Building {
        key: String,
        allow_base: bool,
        cancelling: bool,
    },
    /// A version was saved (a build or a revalidation).
    Built {
        key: String,
        saved: ResumeSaved,
    },
    /// Dropping what went stale and rebuilding, with no model.
    Revalidating {
        key: String,
        version: i64,
        cancelling: bool,
    },
    /// `use` is checking the version, then the browsers' copy is being saved.
    Using {
        key: String,
        version: i64,
    },
    /// The version is bound; `note` says where, and any address that was left out.
    Used {
        key: String,
        version: i64,
        note: String,
    },
    Failed {
        key: String,
        failure: ResumeFailure,
    },
}

impl ResumeStudioModelPhase {
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Idle => None,
            Self::Estimating { key }
            | Self::Confirming { key, .. }
            | Self::Building { key, .. }
            | Self::Built { key, .. }
            | Self::Revalidating { key, .. }
            | Self::Using { key, .. }
            | Self::Used { key, .. }
            | Self::Failed { key, .. } => Some(key),
        }
    }
}

/// A version's PDF this process was told the path of (a build, a revalidation or a use). `preview_copy`
/// asks `jobs resume show` for any version's path first; this is what it falls back to when `show`
/// cannot answer (an older vani, a reply this app cannot read).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeStudioModelKnownPDF {
    pub version: i64,
    pub path: String,
    pub sha256: Option<String>,
}

/// Which window shows the cost confirmation of the step in flight: the Jobs window's sheet, or the Studio
/// window that asked (its Redraft sheet shows the confirmation itself). Only one window shows it, so a
/// redraft started in a Studio window never pops a sheet on the Jobs window behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeStudioModelConfirmationHost {
    Jobs,
    Studio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Estimate,
    Use(i64),
    Revalidate(i64),
}

enum UseResult {
    Bound(ResumeUsed, String),
    Failed(ResumeFailure),
    Cancelled,
}

impl ResumeStudioModel {
    pub fn new(
        client: Option<Rc<dyn Fn(&App) -> ResumeStudioClient>>,
        bank_store: Rc<dyn Fn(&App) -> Option<Arc<BankStore>>>,
    ) -> Self {
        Self {
            phase: ResumeStudioModelPhase::Idle,
            known_pdf: BTreeMap::new(),
            confirmation_host: ResumeStudioModelConfirmationHost::Jobs,
            active_redraft: None,
            client,
            bank_store,
            flag: None,
            generation: 0,
            last_op: None,
            on_change: Rc::new(|_, _| Completion::ready(())),
            candidate: Rc::new(|_, _| None),
            open_studio: None,
            studio_jobs: BTreeMap::new(),
            external_ops: 0,
        }
    }

    pub fn phase(&self) -> &ResumeStudioModelPhase {
        &self.phase
    }

    /// Where the Studio windows keep edits that are not fitted yet: beside the answer bank. A demo keeps none, so
    /// that each run starts alike.
    pub fn drafts(&self, cx: &App) -> Option<ResumeDraftStore> {
        let bank = (self.bank_store)(cx).filter(|_| demo_mode::root().is_none())?;
        Some(ResumeDraftStore::beside(&bank.directory))
    }

    pub fn known_pdf(&self) -> &BTreeMap<String, ResumeStudioModelKnownPDF> {
        &self.known_pdf
    }

    pub fn confirmation_host(&self) -> ResumeStudioModelConfirmationHost {
        self.confirmation_host
    }

    /// The redraft the step in flight (or the confirmation) is for; `None` for a plain build. Kept through a
    /// failure so Retry asks for the same redraft again, through the cost confirmation.
    pub fn active_redraft(&self) -> Option<&ResumeRedraft> {
        self.active_redraft.as_ref()
    }

    /// The feature needs a runner the app built; a test host without one does not offer it.
    pub fn is_available(&self) -> bool {
        self.client.is_some()
    }

    /// An operation is in flight (or waiting on the owner's confirmation), so no other may start. A Studio
    /// window's Preview or Fit counts: it holds vani's build lock too, and answers `busy` to a second one.
    pub fn is_busy(&self) -> bool {
        use ResumeStudioModelPhase::*;
        self.external_ops > 0
            || match self.phase {
                Estimating { .. }
                | Confirming { .. }
                | Building { .. }
                | Revalidating { .. }
                | Using { .. } => true,
                Idle | Built { .. } | Used { .. } | Failed { .. } => false,
            }
    }

    /// Studio renders in flight (Preview or Fit; at most one app-wide, see `claim_render`).
    pub fn external_ops(&self) -> usize {
        self.external_ops
    }

    /// A Studio window's Preview or Fit takes the one slot, or is refused when any resume step is running.
    pub fn claim_render(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_busy() {
            return false;
        }
        self.external_ops += 1;
        cx.notify();
        true
    }

    pub fn release_render(&mut self, cx: &mut Context<Self>) {
        self.external_ops = self.external_ops.saturating_sub(1);
        cx.notify();
    }

    /// The Studio saved a version (a fitted edit): remember its PDF and let the Jobs tab re-show the posting.
    pub fn note_saved(
        &mut self,
        key: &str,
        saved: &ResumeSaved,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        self.remember(key, saved);
        cx.notify();
        let (changed, key) = (Rc::clone(&self.on_change), key.to_owned());
        run(cx, async move |_, cx| {
            cx.update(|cx| changed(&key, cx)).await
        })
    }

    /// The estimate is in and the confirmation is open.
    pub fn confirming(&self) -> Option<(&str, &ResumeDryRun)> {
        match &self.phase {
            ResumeStudioModelPhase::Confirming { key, dry } => Some((key, dry)),
            _ => None,
        }
    }

    /// The confirmation the Jobs window's sheet shows: not one a Studio window shows itself.
    pub fn confirming_in_jobs(&self) -> bool {
        self.confirming().is_some()
            && self.confirmation_host == ResumeStudioModelConfirmationHost::Jobs
    }

    /// The confirmation for `key` that a Studio window shows (its Redraft sheet).
    pub fn confirming_in_studio(&self, key: &str) -> Option<(&str, &ResumeDryRun)> {
        let studio = self.confirmation_host == ResumeStudioModelConfirmationHost::Studio;
        self.confirming().filter(|(k, _)| studio && *k == key)
    }

    /// Why nothing can start for `job` right now, or `None` when it can.
    pub fn blocked_reason(&self, _job: &Job) -> Option<&'static str> {
        self.is_busy()
            .then_some("Another resume step is running. Wait for it to finish, or cancel it.")
    }

    // MARK: Build

    /// Ask vani what building a tailored resume for `job` would cost, and whether Opus can run. Nothing is spent.
    /// With a `redraft` it asks for that redraft (`--from`, `--scope`, `--lock`, `--instruction`); `host` is the
    /// window that shows the confirmation.
    pub fn start(
        &mut self,
        job: &Job,
        redraft: Option<ResumeRedraft>,
        host: ResumeStudioModelConfirmationHost,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.blocked_reason(job).is_some() {
            return;
        }
        self.active_redraft = redraft.clone();
        self.confirmation_host = host;
        let key = job.key.clone();
        let (flag, generation) = self.begin(
            ResumeStudioModelPhase::Estimating { key: key.clone() },
            Op::Estimate,
            cx,
        );
        let c = client(cx);
        let asked = key.clone();
        let work = blocking(cx, move || {
            c.estimate(&asked, redraft.as_ref(), Some(&flag))
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return;
                }
                let next = match result {
                    ResumeOutcome::Success(dry) => ResumeStudioModelPhase::Confirming { key, dry },
                    ResumeOutcome::Failure(failure) => {
                        ResumeStudioModelPhase::Failed { key, failure }
                    }
                    ResumeOutcome::Cancelled => ResumeStudioModelPhase::Idle,
                };
                m.set_phase(next, cx);
            });
        });
    }

    /// The owner confirmed the cost: ask Opus. This is what spends. Refused while Opus cannot run or the cap is spent.
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some((key, dry)) = self.confirming() else {
            return;
        };
        if words::confirmation(dry, self.active_redraft.as_ref()).can_confirm {
            self.build(key.to_owned(), false, cx);
        }
    }

    /// The owner's explicit choice when Opus cannot run: build the base selection instead (`--allow-base`).
    /// Offered only on a confirmation that says Opus cannot run, and never taken for the paid path. Never for
    /// a redraft: the base selection is not a redraft and would not keep what was kept.
    pub fn confirm_base(&mut self, cx: &mut Context<Self>) {
        let Some((key, dry)) = self.confirming() else {
            return;
        };
        if !dry.opus_usable && self.active_redraft.is_none() && dry.from.is_none() {
            self.build(key.to_owned(), true, cx);
        }
    }

    fn build(&mut self, key: String, allow_base: bool, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let redraft = self.active_redraft.clone();
        let phase = ResumeStudioModelPhase::Building {
            key: key.clone(),
            allow_base,
            cancelling: false,
        };
        let (flag, generation) = self.begin(phase, Op::Estimate, cx);
        let c = client(cx);
        let asked = key.clone();
        let work = blocking(cx, move || {
            c.build(&asked, allow_base, redraft.as_ref(), Some(&flag))
        });
        self.finish_save(key, generation, work, cx);
    }

    /// The end of a build or a revalidation.
    fn finish_save(
        &self,
        key: String,
        generation: u64,
        work: gpui_kit::Task<ResumeOutcome<ResumeSaved>>,
        cx: &Context<Self>,
    ) {
        run(cx, async move |this, cx| {
            let result = work.await;
            let changed = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return None;
                }
                match result {
                    ResumeOutcome::Success(saved) => {
                        m.remember(&key, &saved);
                        m.set_phase(
                            ResumeStudioModelPhase::Built {
                                key: key.clone(),
                                saved,
                            },
                            cx,
                        );
                    }
                    ResumeOutcome::Failure(failure) => {
                        m.set_phase(
                            ResumeStudioModelPhase::Failed {
                                key: key.clone(),
                                failure,
                            },
                            cx,
                        );
                        return None;
                    }
                    // A version saved a moment before the stop is kept (vani writes it on a context a stop does
                    // not end): look, say nothing.
                    ResumeOutcome::Cancelled => m.set_phase(ResumeStudioModelPhase::Idle, cx),
                }
                Some(Rc::clone(&m.on_change))
            });
            if let Ok(Some(changed)) = changed {
                cx.update(|cx| changed(&key, cx)).await;
            }
        });
    }

    // MARK: Revalidate

    /// Drop what went stale from version `version` and rebuild it with fit. No model, so nothing is spent.
    pub fn revalidate(&mut self, job: &Job, version: i64, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.blocked_reason(job).is_some() {
            return;
        }
        let key = job.key.clone();
        let phase = ResumeStudioModelPhase::Revalidating {
            key: key.clone(),
            version,
            cancelling: false,
        };
        let (flag, generation) = self.begin(phase, Op::Revalidate(version), cx);
        let c = client(cx);
        let asked = key.clone();
        let work = blocking(cx, move || c.revalidate(&asked, version, Some(&flag)));
        self.finish_save(key, generation, work, cx);
    }

    // MARK: Use

    /// "Use for this job": `use KEY vN` checks the version afresh (a stale or unchecked one is refused), then
    /// its PDF is read, checked and saved for the browsers under the job's posting and application addresses.
    pub fn r#use(&mut self, job: &Job, version: i64, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.blocked_reason(job).is_some() {
            return;
        }
        let key = job.key.clone();
        let phase = ResumeStudioModelPhase::Using {
            key: key.clone(),
            version,
        };
        let (flag, generation) = self.begin(phase, Op::Use(version), cx);
        let (c, bank) = (client(cx), (self.bank_store)(cx));
        let targets = resume_binding::targets(job.url.as_deref(), job.apply_url.as_deref());
        let asked = key.clone();
        let work = blocking(cx, move || {
            let used = match c.r#use(&asked, version, Some(&flag)) {
                ResumeOutcome::Cancelled => return UseResult::Cancelled,
                ResumeOutcome::Failure(failure) => return UseResult::Failed(failure),
                ResumeOutcome::Success(used) => used,
            };
            let Some(bank) = bank else {
                let why =
                    "the answer bank is not open in this window, so there is nowhere to save it";
                return UseResult::Failed(bind_failure(&used, why));
            };
            let center = ResumeBoundCenter::default_center();
            match resume_binding::bind_used(&used, &targets, &resumes(&bank), Some(&bank), center) {
                Ok(out) => UseResult::Bound(used, resume_binding::note(&out, &targets)),
                Err(e) => UseResult::Failed(bind_failure(&used, &e.message)),
            }
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            let changed = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return None;
                }
                let changed = match result {
                    UseResult::Bound(used, note) => {
                        let version = used.version;
                        let known = ResumeStudioModelKnownPDF {
                            version,
                            path: used.pdf_path,
                            sha256: Some(used.pdf_sha256),
                        };
                        m.known_pdf.insert(key.clone(), known);
                        m.set_phase(
                            ResumeStudioModelPhase::Used {
                                key: key.clone(),
                                version,
                                note,
                            },
                            cx,
                        );
                        true
                    }
                    UseResult::Failed(failure) => {
                        // `use` may have marked the version used in vani before the browsers' copy failed.
                        let marked = failure.code == "bind";
                        m.set_phase(
                            ResumeStudioModelPhase::Failed {
                                key: key.clone(),
                                failure,
                            },
                            cx,
                        );
                        marked
                    }
                    UseResult::Cancelled => {
                        m.set_phase(ResumeStudioModelPhase::Idle, cx);
                        false
                    }
                };
                changed.then(|| Rc::clone(&m.on_change))
            });
            if let Ok(Some(changed)) = changed {
                cx.update(|cx| changed(&key, cx)).await;
            }
        });
    }

    // MARK: Stop, retry, offers

    /// Stop what is running (the child gets SIGTERM and is reaped), or close the confirmation.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.phase.clone() {
            ResumeStudioModelPhase::Estimating { .. } => {
                self.generation += 1;
                self.stop();
                self.set_phase(ResumeStudioModelPhase::Idle, cx);
            }
            ResumeStudioModelPhase::Confirming { .. } => {
                self.generation += 1;
                self.set_phase(ResumeStudioModelPhase::Idle, cx);
            }
            ResumeStudioModelPhase::Building {
                key, allow_base, ..
            } => {
                self.stop();
                self.set_phase(
                    ResumeStudioModelPhase::Building {
                        key,
                        allow_base,
                        cancelling: true,
                    },
                    cx,
                );
            }
            ResumeStudioModelPhase::Revalidating { key, version, .. } => {
                self.stop();
                self.set_phase(
                    ResumeStudioModelPhase::Revalidating {
                        key,
                        version,
                        cancelling: true,
                    },
                    cx,
                );
            }
            _ => {}
        }
    }

    /// The confirmation was closed without confirming. Only that: a build that has begun is stopped by
    /// `cancel()`, never by a sheet going away.
    pub fn dismiss_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.confirming().is_some() {
            self.cancel(cx);
        }
    }

    /// Close a result, an error or a note.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        use ResumeStudioModelPhase::*;
        if matches!(self.phase, Built { .. } | Used { .. } | Failed { .. }) {
            self.set_phase(Idle, cx);
        }
    }

    /// Try the same step again. A build goes back through the cost confirmation, never straight to a spend.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        let ResumeStudioModelPhase::Failed { key, .. } = &self.phase else {
            return;
        };
        let Some(op) = self.last_op else { return };
        let Some(job) = (self.candidate)(key, cx) else {
            return;
        };
        self.set_phase(ResumeStudioModelPhase::Idle, cx);
        match op {
            Op::Estimate => self.start(
                &job,
                self.active_redraft.clone(),
                self.confirmation_host,
                cx,
            ),
            Op::Use(version) => self.r#use(&job, version, cx),
            Op::Revalidate(version) => self.revalidate(&job, version, cx),
        }
    }

    /// The owner chose what a failure offered. Each goes back through its own confirmation or check:
    /// nothing here spends on its own, and "build the base" only reaches vani from the confirmation that
    /// says Opus cannot run.
    pub fn take(&mut self, offer: ResumeOffer, job: &Job, cx: &mut Context<Self>) {
        let target = match self.last_op {
            Some(Op::Use(version) | Op::Revalidate(version)) => Some(version),
            _ => job.resume().map(|r| r.current),
        };
        self.set_phase(ResumeStudioModelPhase::Idle, cx);
        match offer {
            ResumeOffer::Revalidate => {
                if let Some(target) = target {
                    self.revalidate(job, target, cx);
                }
            }
            ResumeOffer::BuildAgain | ResumeOffer::BuildBase => {
                self.start(job, None, ResumeStudioModelConfirmationHost::Jobs, cx);
            }
        }
    }

    // MARK: Preview

    /// The runner the Studio window's editor uses; `None` in a host without one.
    pub fn make_client(&self, cx: &App) -> Option<ResumeStudioClient> {
        self.client.as_ref().map(|client| client(cx))
    }

    /// A copy of the job's current version's PDF Preview can open. `jobs resume show` names the PDF of any
    /// version that has one, so that is asked first (stored files only, no check). When it cannot answer
    /// (an older vani, a reply this app cannot read), the PDF this process was told the path of is used,
    /// else the browsers' copy when that version is the one in use. Failure is a sentence, never an empty
    /// success.
    pub fn preview_copy(
        &self,
        job: &Job,
        summary: Option<&ResumeSummary>,
        cx: &mut Context<Self>,
    ) -> Completion<Result<PathBuf, ResumePreviewError>> {
        let current = summary.map_or(0, |s| s.current);
        let preview = Preview {
            client: self.make_client(cx).filter(|_| current > 0),
            bank: (self.bank_store)(cx),
            known: self.known_pdf.get(&job.key).cloned(),
            current,
            used_is_current: current > 0 && summary.is_some_and(|s| s.used == current),
            urls: [job.url.clone(), job.apply_url.clone()]
                .into_iter()
                .flatten()
                .collect(),
            name: words::resume_file_name(&job.company),
            key: job.key.clone(),
        };
        let work = blocking(cx, move || preview.copy());
        run(cx, async move |_, _| work.await)
    }

    // MARK: Internals

    fn remember(&mut self, key: &str, saved: &ResumeSaved) {
        let Some(path) = saved.pdf_path.clone().filter(|_| saved.version.has_pdf()) else {
            return;
        };
        let (version, sha256) = (saved.version.version, saved.version.pdf_sha256.clone());
        self.known_pdf.insert(
            key.to_owned(),
            ResumeStudioModelKnownPDF {
                version,
                path,
                sha256,
            },
        );
    }

    fn set_phase(&mut self, phase: ResumeStudioModelPhase, cx: &mut Context<Self>) {
        self.phase = phase;
        cx.notify();
    }

    fn stop(&self) {
        if let Some(flag) = &self.flag {
            flag.set();
        }
    }

    fn begin(
        &mut self,
        next: ResumeStudioModelPhase,
        op: Op,
        cx: &mut Context<Self>,
    ) -> (Arc<CancelFlag>, u64) {
        self.generation += 1;
        let flag = Arc::new(CancelFlag::new());
        self.flag = Some(Arc::clone(&flag));
        self.last_op = Some(op);
        self.set_phase(next, cx);
        (flag, self.generation)
    }
}

fn resumes(bank: &BankStore) -> ResumeStore {
    ResumeStore::new(
        bank.directory.join("resumes"),
        ResumeStore::DEFAULT_LOCK_WAIT,
    )
}

fn bind_failure(used: &ResumeUsed, why: &str) -> ResumeFailure {
    let message = format!(
        "v{} is marked in use in Vani, but its PDF could not be saved for the browsers ({why}). Use it again to retry.",
        used.version
    );
    ResumeFailure::new("bind", message, None, false, None)
}

/// What `preview_copy` needs, off the UI thread.
struct Preview {
    client: Option<ResumeStudioClient>,
    bank: Option<Arc<BankStore>>,
    known: Option<ResumeStudioModelKnownPDF>,
    current: i64,
    used_is_current: bool,
    urls: Vec<String>,
    name: String,
    key: String,
}

impl Preview {
    fn copy(&self) -> Result<PathBuf, ResumePreviewError> {
        let mut asked = None;
        if let Some(client) = &self.client {
            match client.show(&self.key, Some(self.current), false, None) {
                ResumeOutcome::Success(shown) => {
                    let version = shown.versions.iter().find(|v| v.version == self.current);
                    let sha = version
                        .and_then(|v| v.pdf_sha256.as_deref())
                        .filter(|s| !s.is_empty());
                    if let (Some(path), Some(sha)) =
                        (version.and_then(|v| v.pdf_path.as_deref()), sha)
                    {
                        return self.open(path, sha);
                    }
                    if version.is_some() && shown.versions_error.is_none() {
                        let unfitted = "This version has no PDF: its layout was never fitted to pages. Fit it in the Studio window.";
                        return Err(ResumePreviewError::new(unfitted));
                    }
                    asked = Some("Vani did not name this version's PDF".to_owned());
                }
                ResumeOutcome::Failure(f) => {
                    asked = Some(words::failure(&f, None).map_or(f.message, |t| t.message))
                }
                ResumeOutcome::Cancelled => asked = Some("the request was stopped".to_owned()),
            }
        }
        if let Some(known) = self.known.as_ref().filter(|k| k.version == self.current)
            && let Some(sha) = &known.sha256
        {
            return self.open(&known.path, sha);
        }
        let Some(bank) = self.bank.as_ref().filter(|_| self.used_is_current) else {
            let asked = asked.map_or(String::new(), |why| format!(" ({why})"));
            return Err(ResumePreviewError::new(&format!(
                "This version's PDF is not on hand{asked}. Build or use it from here to open it in Preview, or open the Studio window."
            )));
        };
        let resumes = resumes(bank);
        let listed = resumes.catalog().map_err(|e| preview_error(&e))?;
        let hit = ResumeStore::match_urls(&self.urls, &listed);
        let got = hit
            .map(|hit| resumes.get(&hit.key))
            .transpose()
            .map_err(|e| preview_error(&e))?
            .flatten();
        let Some((entry, data)) = got else {
            let none = "The browsers have no saved copy of this version. Use it again to save one.";
            return Err(ResumePreviewError::new(none));
        };
        ResumeStore::preview_copy(&entry.name, &data, None, demo_mode::root())
            .map_err(|e| preview_error(&e))
    }

    fn open(&self, path: &str, sha256: &str) -> Result<PathBuf, ResumePreviewError> {
        resume_binding::load_pdf(path, sha256)
            .and_then(|data| ResumeStore::preview_copy(&self.name, &data, None, demo_mode::root()))
            .map_err(|e| preview_error(&e))
    }
}

fn preview_error(e: &(dyn std::error::Error + 'static)) -> ResumePreviewError {
    ResumePreviewError {
        message: user_facing_error::map(e, user_facing_error::DEFAULT_FALLBACK).message,
    }
}

/// Why a PDF could not be opened in Preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumePreviewError {
    pub message: String,
}

impl ResumePreviewError {
    fn new(message: &str) -> Self {
        Self {
            message: message.to_owned(),
        }
    }
}

impl fmt::Display for ResumePreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ResumePreviewError {}

#[cfg(test)]
mod tests;
