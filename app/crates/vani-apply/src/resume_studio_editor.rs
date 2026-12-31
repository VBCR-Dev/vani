//! The Resume Studio window's model, one per job window. It shows one version of the job's resume, holds
//! the owner's draft of it, and runs the steps that need vani: `show` (the versions, the editor's pool, the
//! posting's keywords), `render` (a page to look at, nothing saved) and `render --fit` (a new "edited"
//! version). It owns no rule: the draft and its checks are `ResumeDraft` (vani_kit), what Go refuses is
//! shown in `resume_studio_words`' sentences, and "Use for this job" and "Revalidate" go through the card's own
//! `ResumeStudioModel`, the one owner of those two steps (one step at a time app-wide, vani's build lock).
//!
//! The draft is never lost to a step: a failed Preview or Fit leaves it as it was, a reload that would
//! replace it (a version switch, a reset, a close) asks first (`pending`). Nor is it lost with the app: every change
//! goes to the job's file (`ResumeDraftStore`) at once, and the next window for the job starts from it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, AsyncApp, Context, Entity, WeakEntity};
use vani_kit::demo_mode;
use vani_kit::jobs::Job;
use vani_kit::resume_binding;
use vani_kit::resume_card::{self, ResumeSummary, ResumeUseAction};
use vani_kit::resume_draft_store::{ResumeDraftStore, ResumeDraftUnread, ResumeSavedDraft};
use vani_kit::resume_edit::{
    self, ResumeDraft, ResumeDraftIssue, ResumeDraftIssueTarget, ResumeDraftPlace,
    ResumeOverrideField, ResumePool, ResumePoolBullet, ResumePoolEntry,
};
use vani_kit::resume_preview_file;
use vani_kit::resume_store::ResumeStore;
use vani_kit::resume_studio::{
    ResumeChecks, ResumeFailure, ResumeOutcome, ResumeShown, ResumeStudioClient, ResumeVersion,
};
use vani_kit::resume_studio_replies::{ResumeCoverage, ResumeDiff, ResumeGaps};
use vani_kit::resume_studio_words::{
    self as words, ResumeCheckWord, ResumeFailureText, ResumeOffer,
};
use vani_kit::resume_versions::{
    self as versions, ResumeCoverageView, ResumeDiffView, ResumeRedraftForm,
    ResumeRedraftFormScope, ResumeRedraftTargets, ResumeVersionRow,
};
use vani_kit::user_facing_error;
use vani_kit::vani_process::CancelFlag;

use crate::model_work::{Completion, Ending, blocking, run};
use crate::resume_studio_model::{
    ResumeStudioModel, ResumeStudioModelConfirmationHost as ConfirmationHost,
    ResumeStudioModelPhase as Phase,
};
use crate::studio_windows::StudioWindows;

/// The longest reason quoted from vani in a warning.
const CLIP: usize = 240;

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ResumeStudioEditorLoading {
    Loading,
    Loaded,
    /// `show` failed and there is nothing to show yet.
    Failed(ResumeFailure),
}

/// The one step this window is running. `Fitting { cancelling }`: Stop was pressed and vani is being ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeStudioEditorStep {
    Loading,
    Previewing,
    Fitting { cancelling: bool },
}

/// What the owner was about to do that would replace the draft, waiting on Discard or Keep editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeStudioEditorPending {
    SwitchTo(i64),
    Reset,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeStudioEditorPDFPreview {
    pub version: i64,
    pub data: Arc<Vec<u8>>,
}

/// An unfitted render, read from the file vani left and already deleted (it held the header).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeStudioEditorHTMLPreview {
    pub id: u64,
    pub page: Rc<str>,
    pub checks: ResumeChecks,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResumeStudioEditorRightPane {
    #[default]
    Page,
    Coverage,
    Versions,
}

impl ResumeStudioEditorRightPane {
    pub const ALL_CASES: [Self; 3] = [Self::Page, Self::Coverage, Self::Versions];

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Page => "Page",
            Self::Coverage => "Coverage",
            Self::Versions => "Versions",
        }
    }
}

/// A comparison of two stored versions: running, read, or refused (never an empty "no difference").
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ResumeStudioEditorComparison {
    Loading {
        from: i64,
        to: i64,
    },
    Loaded(ResumeDiff),
    Failed {
        from: i64,
        to: i64,
        failure: ResumeFailure,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResumeStudioEditorCoverageState {
    Idle,
    Loading { version: Option<i64> },
    Loaded(ResumeCoverage),
    Failed(ResumeFailure),
}

/// Sending the terms no bullet covers to the career session: ask which (a dry run), then confirm, then write.
#[derive(Clone, Debug, PartialEq)]
pub enum ResumeStudioEditorHandOff {
    Idle,
    Asking,
    Confirming(ResumeGaps),
    Sending(ResumeGaps),
    Done(ResumeGaps),
    Failed(ResumeFailure),
}

/// Why the shown version's PDF cannot be handed out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeStudioEditorFileFailure {
    None,
    Message(String),
}

impl ResumeStudioEditorFileFailure {
    pub fn text(&self) -> &str {
        match self {
            Self::None => "This version has no PDF: its layout was never fitted to pages.",
            Self::Message(m) => m,
        }
    }
}

type FileResult<R> = Result<R, ResumeStudioEditorFileFailure>;

pub struct ResumeStudioEditor {
    key: String,
    resume: Entity<ResumeStudioModel>,
    opened: Option<Job>,
    loading: ResumeStudioEditorLoading,
    shown: Option<ResumeShown>,
    shown_version: Option<i64>,
    pool: Option<Rc<ResumePool>>,
    seed: Option<ResumeDraft>,
    draft: Option<ResumeDraft>,
    selection_problem: Option<String>,
    step: Option<ResumeStudioEditorStep>,
    failure: Option<ResumeFailure>,
    remote_issues: Vec<ResumeDraftIssue>,
    notice: Option<String>,
    edit_note: Option<String>,
    pdf: Option<ResumeStudioEditorPDFPreview>,
    html: Option<ResumeStudioEditorHTMLPreview>,
    preview_error: Option<String>,
    pending: Option<ResumeStudioEditorPending>,
    close_approved: bool,
    /// The draft file was looked for and is not one that may be whole and could not be read: before that it is not
    /// this window's to replace.
    draft_read: bool,
    /// The draft a fit saved as a version, until the window shows that version.
    fitted: Option<ResumeDraft>,
    /// What the draft file holds, as far as this window knows.
    kept: Option<ResumeSavedDraft>,
    /// Why the draft file does not hold the draft, after the last try.
    keep_failure: Option<String>,
    /// Why the edits of an earlier window could not be had back.
    draft_lost: Option<String>,
    /// A write of the draft file runs, and who waits for it to hold the draft.
    keeping: bool,
    keep_waiting: Vec<Ending<()>>,

    // The right pane's three views, the comparison, the coverage and the hand-off, and the redraft form.
    right_pane: ResumeStudioEditorRightPane,
    comparison: Option<ResumeStudioEditorComparison>,
    versions_note: Option<String>,
    versions_failure: Option<ResumeFailure>,
    coverage: ResumeStudioEditorCoverageState,
    hand_off: ResumeStudioEditorHandOff,
    selected_bullet: Option<String>,
    selection_tick: u64,
    redraft_form: ResumeRedraftForm,
    is_redraft_open: bool,

    generation: u64,
    html_count: u64,
    flag: Arc<CancelFlag>,
    panel_flag: Arc<CancelFlag>,
    compare_gen: u64,
    coverage_gen: u64,
    hand_off_gen: u64,
}

impl ResumeStudioEditor {
    pub fn new(
        key: impl Into<String>,
        resume: Entity<ResumeStudioModel>,
        job: Option<Job>,
    ) -> Self {
        Self {
            key: key.into(),
            resume,
            opened: job,
            loading: ResumeStudioEditorLoading::Loading,
            shown: None,
            shown_version: None,
            pool: None,
            seed: None,
            draft: None,
            selection_problem: None,
            step: None,
            failure: None,
            remote_issues: Vec::new(),
            notice: None,
            edit_note: None,
            pdf: None,
            html: None,
            preview_error: None,
            pending: None,
            close_approved: false,
            draft_read: false,
            fitted: None,
            kept: None,
            keep_failure: None,
            draft_lost: None,
            keeping: false,
            keep_waiting: Vec::new(),
            right_pane: ResumeStudioEditorRightPane::Page,
            comparison: None,
            versions_note: None,
            versions_failure: None,
            coverage: ResumeStudioEditorCoverageState::Idle,
            hand_off: ResumeStudioEditorHandOff::Idle,
            selected_bullet: None,
            selection_tick: 0,
            redraft_form: ResumeRedraftForm::default(),
            is_redraft_open: false,
            generation: 0,
            html_count: 0,
            flag: Arc::new(CancelFlag::new()),
            panel_flag: Arc::new(CancelFlag::new()),
            compare_gen: 0,
            coverage_gen: 0,
            hand_off_gen: 0,
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn resume(&self) -> &Entity<ResumeStudioModel> {
        &self.resume
    }

    /// The posting this window is for: the one it was opened with, else what the Jobs list or detail holds now
    /// (a window restored at launch finds it once the list has loaded).
    pub fn job(&self, cx: &App) -> Option<Job> {
        if self.opened.is_some() {
            return self.opened.clone();
        }
        let resume = self.resume.read(cx);
        resume
            .studio_jobs
            .get(&self.key)
            .cloned()
            .or_else(|| (resume.candidate)(&self.key, cx))
    }

    pub fn loading(&self) -> &ResumeStudioEditorLoading {
        &self.loading
    }

    pub fn shown(&self) -> Option<&ResumeShown> {
        self.shown.as_ref()
    }

    /// The version the draft was made from (and the one Fit builds on), `None` for a job with none yet.
    pub fn shown_version(&self) -> Option<i64> {
        self.shown_version
    }

    pub fn pool(&self) -> Option<&Rc<ResumePool>> {
        self.pool.as_ref()
    }

    pub fn seed(&self) -> Option<&ResumeDraft> {
        self.seed.as_ref()
    }

    pub fn draft(&self) -> Option<&ResumeDraft> {
        self.draft.as_ref()
    }

    /// Why the shown version's choice could not become a draft, when it could not.
    pub fn selection_problem(&self) -> Option<&str> {
        self.selection_problem.as_deref()
    }

    pub fn step(&self) -> Option<ResumeStudioEditorStep> {
        self.step
    }

    /// The last step's failure, as vani said it. Shown until the next step or Dismiss.
    pub fn failure(&self) -> Option<&ResumeFailure> {
        self.failure.as_ref()
    }

    /// What Go refused, put on the row it names (or on the page).
    pub fn remote_issues(&self) -> &[ResumeDraftIssue] {
        &self.remote_issues
    }

    /// A sentence about what just happened ("v5 saved: ...").
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Why the last edit was refused.
    pub fn edit_note(&self) -> Option<&str> {
        self.edit_note.as_deref()
    }

    pub fn pdf(&self) -> Option<&ResumeStudioEditorPDFPreview> {
        self.pdf.as_ref()
    }

    pub fn html(&self) -> Option<&ResumeStudioEditorHTMLPreview> {
        self.html.as_ref()
    }

    /// Why the shown version's PDF could not be drawn.
    pub fn preview_error(&self) -> Option<&str> {
        self.preview_error.as_deref()
    }

    pub fn pending(&self) -> Option<ResumeStudioEditorPending> {
        self.pending
    }

    /// Discard was chosen for a close: the window may now close without asking again.
    pub fn close_approved(&self) -> bool {
        self.close_approved
    }

    pub fn right_pane(&self) -> ResumeStudioEditorRightPane {
        self.right_pane
    }

    pub fn set_right_pane(&mut self, pane: ResumeStudioEditorRightPane, cx: &mut Context<Self>) {
        self.right_pane = pane;
        cx.notify();
    }

    pub fn comparison(&self) -> Option<&ResumeStudioEditorComparison> {
        self.comparison.as_ref()
    }

    /// What Make current said, or why it failed.
    pub fn versions_note(&self) -> Option<&str> {
        self.versions_note.as_deref()
    }

    pub fn versions_failure(&self) -> Option<&ResumeFailure> {
        self.versions_failure.as_ref()
    }

    pub fn coverage(&self) -> &ResumeStudioEditorCoverageState {
        &self.coverage
    }

    pub fn hand_off(&self) -> &ResumeStudioEditorHandOff {
        &self.hand_off
    }

    /// The bullet a coverage hit was clicked on: the outline marks and scrolls to it. `selection_tick` changes on
    /// every click so clicking the same bullet again scrolls again.
    pub fn selected_bullet(&self) -> Option<&str> {
        self.selected_bullet.as_deref()
    }

    pub fn selection_tick(&self) -> u64 {
        self.selection_tick
    }

    /// The Redraft sheet's fields: they stay across a refusal, so the owner corrects them in place.
    pub fn redraft_form(&self) -> &ResumeRedraftForm {
        &self.redraft_form
    }

    pub fn set_redraft_form(
        &mut self,
        change: impl FnOnce(&mut ResumeRedraftForm),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.redraft_form);
        cx.notify();
    }

    pub fn is_redraft_open(&self) -> bool {
        self.is_redraft_open
    }

    // MARK: Words for the window

    pub fn title(&self, cx: &App) -> String {
        self.job_name(cx).map_or_else(
            || "Resume Studio".to_owned(),
            |name| format!("Resume — {name}"),
        )
    }

    /// "Company, Role", `None` when the posting is not known or has neither.
    pub fn job_name(&self, cx: &App) -> Option<String> {
        let job = self.job(cx)?;
        let name: Vec<&str> = [job.company.as_str(), job.title.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        (!name.is_empty()).then(|| name.join(", "))
    }

    /// The job's name when quitting would lose this window's edits, for the question at quitting.
    pub fn unsaved_job(&self, cx: &App) -> Option<String> {
        (self.is_unsaved() && !self.is_kept()).then(|| {
            let unlisted = || {
                format!(
                    "a job that is not in the Jobs list ({})",
                    words::clipped(&self.key, 40)
                )
            };
            self.job_name(cx).unwrap_or_else(unlisted)
        })
    }

    pub fn failure_text(&self) -> Option<ResumeFailureText> {
        words::failure(self.failure.as_ref()?, None)
    }

    /// The shown version's record (without its choice, which is the draft's seed).
    pub fn version(&self) -> Option<&ResumeVersion> {
        self.version_numbered(self.shown_version?)
    }

    fn version_numbered(&self, version: i64) -> Option<&ResumeVersion> {
        self.shown
            .as_ref()?
            .versions
            .iter()
            .find(|v| v.version == version)
    }

    fn all_versions(&self) -> &[ResumeVersion] {
        self.shown.as_ref().map_or(&[], |s| &s.versions)
    }

    /// Every version, the newest first.
    pub fn versions(&self) -> Vec<&ResumeVersion> {
        let mut all: Vec<&ResumeVersion> = self.all_versions().iter().collect();
        all.sort_by_key(|v| std::cmp::Reverse(v.version));
        all
    }

    pub fn keyword_terms(&self) -> Vec<String> {
        self.shown.as_ref().map_or_else(Vec::new, |s| {
            s.keywords.iter().map(|k| k.term.clone()).collect()
        })
    }

    /// What the top bar is not sure of, from `show` itself: never silent.
    pub fn warnings(&self) -> Vec<String> {
        let Some(shown) = &self.shown else {
            return Vec::new();
        };
        let said = |e: &Option<String>| {
            e.as_deref()
                .filter(|e| !e.is_empty())
                .map(|e| words::clipped(e, CLIP))
        };
        let mut out = Vec::new();
        if let Some(e) = said(&self.keep_failure).filter(|_| self.is_unsaved()) {
            out.push(format!(
                "Your edits could not be kept on this computer ({e}). Fit them before you close the app."
            ));
        }
        if let Some(e) = said(&self.draft_lost) {
            out.push(format!(
                "Your unsaved edits from last time could not be read ({e})."
            ));
        }
        if let Some(e) = said(&shown.versions_error) {
            out.push(format!(
                "Not every saved version could be read ({e}). The list may be incomplete."
            ));
        }
        if let Some(e) = said(&shown.check_error) {
            out.push(format!(
                "Your knowledge base could not be checked ({e}), so no version is treated as vouched for and editing is paused."
            ));
        }
        if let Some(e) = said(&shown.keywords_error) {
            out.push(format!("The posting's keywords could not be read ({e})."));
        }
        out.extend(self.selection_problem.clone());
        if let Some(detail) = self.eligibility_detail() {
            out.push(format!(
                "v{} is not vouched for: {detail}",
                self.shown_version.unwrap_or(0)
            ));
        }
        out
    }

    /// The version's eligibility in words: fresh when this `show` checked it, as built otherwise.
    pub fn eligibility_word(&self) -> Option<ResumeCheckWord> {
        let v = self.version()?;
        let checked = self.shown.as_ref().is_some_and(|s| s.eligibility_checked);
        let fresh = checked && v.eligibility.is_some() && !self.check_failed();
        Some(words::eligibility(Some(self.eligibility_state(v)), fresh))
    }

    /// `show` could not run its check (no pool either): whatever a version says, none is vouched for.
    fn check_failed(&self) -> bool {
        self.shown
            .as_ref()
            .and_then(|s| s.check_error.as_deref())
            .is_some_and(|e| !e.is_empty())
    }

    /// The state to word and to gate Use on: the fresh verdict, else what was recorded when the version was
    /// built, and `unknown` whenever the check could not run, so a check that did not run is never a pass.
    fn eligibility_state<'v>(&self, v: &'v ResumeVersion) -> &'v str {
        if self.check_failed() {
            return "unknown";
        }
        v.eligibility
            .as_ref()
            .map_or(&v.checks.eligibility, |e| &e.state)
    }

    pub fn fit_word(&self) -> Option<ResumeCheckWord> {
        self.version().map(|v| words::fit(Some(&v.checks.fit)))
    }

    /// "2 pages", "pages not known".
    pub fn pages_word(&self) -> Option<String> {
        self.version().map(|v| words::pages_phrase(v.pages))
    }

    /// rkb's own note about the page ("cut ~2 lines"), as it said it.
    pub fn note_line(&self) -> Option<String> {
        self.version()?
            .notes
            .first()
            .map(|n| words::clipped(n, 140))
    }

    pub fn cost_word(&self) -> Option<String> {
        words::cost_chip(self.version()?.cost.as_ref())
    }

    pub fn source_word(&self) -> Option<String> {
        self.version().map(|v| words::source(Some(&v.source)))
    }

    /// "Resume_<Company>.pdf", the file Save PDF As offers.
    pub fn suggested_file_name(&self, cx: &App) -> String {
        words::resume_file_name(&self.job(cx).map_or_else(String::new, |j| j.company))
    }

    // MARK: The draft

    pub fn is_dirty(&self) -> bool {
        self.draft.is_some() && self.draft != self.seed
    }

    /// The draft has edits that no version holds. After a fit the window could not reload, the draft still differs
    /// from the version shown, but it is saved.
    pub fn is_unsaved(&self) -> bool {
        self.is_dirty() && self.draft != self.fitted
    }

    pub fn is_fitting(&self) -> bool {
        matches!(self.step, Some(ResumeStudioEditorStep::Fitting { .. }))
    }

    pub fn issues(&self) -> Vec<ResumeDraftIssue> {
        let mut out = self
            .draft
            .as_ref()
            .map_or_else(Vec::new, |d| d.issues(self.pool.as_deref()));
        out.extend(self.remote_issues.iter().cloned());
        out
    }

    pub fn blocking_issues(&self) -> Vec<ResumeDraftIssue> {
        self.issues().into_iter().filter(|i| i.blocking).collect()
    }

    pub fn issues_for(&self, target: &ResumeDraftIssueTarget) -> Vec<ResumeDraftIssue> {
        self.issues()
            .into_iter()
            .filter(|i| i.target == *target)
            .collect()
    }

    /// Whether a section's order may change (see `ResumePool::reorderable_sections`).
    pub fn is_reorderable(&self, title: &str) -> bool {
        self.pool
            .as_ref()
            .is_some_and(|p| p.reorderable_sections.contains(title))
    }

    /// Why the outline cannot be edited right now, `None` when it can.
    pub fn edit_blocked_reason(&self) -> Option<String> {
        if self.draft.is_none() {
            return Some(if self.loading == ResumeStudioEditorLoading::Loading {
                "Loading…".into()
            } else {
                self.selection_problem
                    .clone()
                    .unwrap_or_else(|| "There is no choice to edit yet.".into())
            });
        }
        if self.pool.is_none() {
            let paused = "Editing is paused: your knowledge base could not be checked, so what may go where is not known.";
            return Some(paused.into());
        }
        match self.step {
            Some(ResumeStudioEditorStep::Loading) => Some("Loading…".into()),
            Some(ResumeStudioEditorStep::Fitting { .. }) => Some("A fit is running.".into()),
            _ => None,
        }
    }

    pub fn can_edit(&self) -> bool {
        self.edit_blocked_reason().is_none()
    }

    /// The shown version, only while the draft is exactly it and it was fitted: what the fit report said of a
    /// bullet would be a guess on a moved or swapped one.
    fn fitted_version(&self) -> Option<&ResumeVersion> {
        if self.is_dirty() {
            return None;
        }
        self.version()
            .filter(|v| v.checks.fit == "passed" || v.checks.fit == "soft")
    }

    /// A line count for a bullet of the fitted version.
    pub fn lines(&self, bullet_id: &str) -> Option<i64> {
        self.fitted_version()?.fit_lines.get(bullet_id).copied()
    }

    /// The pool's bullets that may go in `place`, each with the posting's keywords it holds. Bullets that answer
    /// more of the posting come first; the pool's order among equals.
    pub fn candidates(&self, place: &ResumeDraftPlace) -> Vec<(ResumePoolBullet, Vec<String>)> {
        let (Some(draft), Some(pool)) = (&self.draft, &self.pool) else {
            return Vec::new();
        };
        let terms = self.keyword_terms();
        let mut all: Vec<(ResumePoolBullet, Vec<String>)> = draft
            .candidates(place, pool)
            .into_iter()
            .map(|b| (b.clone(), resume_edit::hits(&b.text, &terms)))
            .collect();
        all.sort_by_key(|(_, hits)| std::cmp::Reverse(hits.len()));
        all
    }

    pub fn addable_entries(&self, section: &str) -> Vec<ResumePoolEntry> {
        let (Some(draft), Some(pool)) = (&self.draft, &self.pool) else {
            return Vec::new();
        };
        draft
            .addable_entries(section, pool)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Run one edit on the draft. Nothing is sent anywhere; Go's refusal for the old draft is cleared (it was
    /// about a page that no longer is).
    pub fn mutate(
        &mut self,
        body: impl FnOnce(&mut ResumeDraft, &ResumePool) -> Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        cx.notify();
        if let Some(reason) = self.edit_blocked_reason() {
            self.edit_note = Some(reason.clone());
            return Some(reason);
        }
        let (Some(draft), Some(pool)) = (&mut self.draft, &self.pool) else {
            return None;
        };
        let refusal = body(draft, pool);
        self.remote_issues.clear();
        self.edit_note = refusal.clone();
        drop(self.keep_draft(cx));
        refusal
    }

    // MARK: The draft file

    /// What the draft file should hold: nothing without unsaved edits.
    fn to_keep(&self) -> Option<ResumeSavedDraft> {
        let draft = self.draft.as_ref().filter(|_| self.is_unsaved())?;
        Some(ResumeSavedDraft {
            from: self.shown_version,
            draft: draft.clone(),
        })
    }

    /// The draft file holds the draft (or is gone, with nothing unsaved).
    pub fn is_kept(&self) -> bool {
        self.keep_failure.is_none()
            && match &self.kept {
                Some(kept) => {
                    self.is_unsaved()
                        && kept.from == self.shown_version
                        && Some(&kept.draft) == self.draft.as_ref()
                }
                None => !self.is_unsaved(),
            }
    }

    /// Brings the draft file up to the draft, one write at a time: what changes during a write goes into the next.
    /// Done when the file holds the draft or a try failed (`is_kept`).
    pub fn keep_draft(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let store = self.resume.read(cx).drafts(cx).filter(|_| self.draft_read);
        let Some(store) = store.filter(|_| self.keeping || !self.is_kept()) else {
            return Completion::ready(());
        };
        let (done, end) = Completion::pending();
        self.keep_waiting.push(end);
        if !std::mem::replace(&mut self.keeping, true) {
            let key = self.key.clone();
            drop(run(cx, async move |this, cx| {
                write_drafts(&this, &store, &key, cx).await
            }));
        }
        done
    }

    /// Goes on from the edits an earlier window left.
    fn restore(&mut self, saved: ResumeSavedDraft) {
        let mut draft = saved.draft.clone();
        if let Some(pool) = &self.pool {
            draft.offer_sections(pool);
        }
        let over = match (saved.from, self.shown_version) {
            (from, shown) if from == shown => String::new(),
            (Some(v), _) => format!(" v{v}, which they were made from, cannot be shown."),
            (None, _) => {
                " They were made from your base selection, not from the version shown.".into()
            }
        };
        self.kept = Some(saved);
        self.draft = Some(draft);
        if self.is_dirty() {
            self.notice = Some(format!(
                "Your unsaved edits from last time are back.{over} Fit saves them as a version."
            ));
        }
    }

    pub fn set_included(
        &mut self,
        id: &str,
        on: bool,
        place: &ResumeDraftPlace,
        cx: &mut Context<Self>,
    ) {
        self.mutate(|d, p| d.set_included(id, on, place, p), cx);
    }

    pub fn move_group(
        &mut self,
        place: &ResumeDraftPlace,
        from: usize,
        to_offset: usize,
        cx: &mut Context<Self>,
    ) {
        self.mutate(
            |d, p| {
                d.move_group(place, from, to_offset, p);
                None
            },
            cx,
        );
    }

    pub fn add_bullet(&mut self, id: &str, place: &ResumeDraftPlace, cx: &mut Context<Self>) {
        self.mutate(|d, p| d.add_bullet(id, place, p), cx);
    }

    pub fn swap_bullet(
        &mut self,
        old: &str,
        new: &str,
        place: &ResumeDraftPlace,
        cx: &mut Context<Self>,
    ) {
        self.mutate(|d, p| d.swap_bullet(old, new, place, p), cx);
    }

    pub fn add_entry(&mut self, id: &str, section: &str, cx: &mut Context<Self>) {
        self.mutate(|d, p| d.add_entry(id, section, p), cx);
    }

    pub fn remove_entry(&mut self, id: &str, cx: &mut Context<Self>) {
        self.mutate(
            |d, _| {
                d.remove_entry(id);
                None
            },
            cx,
        );
    }

    pub fn can_move_entry(&self, id: &str, delta: i64) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|d| d.can_move_entry(id, delta))
    }

    pub fn move_entry(&mut self, id: &str, delta: i64, cx: &mut Context<Self>) {
        self.mutate(
            |d, _| {
                d.move_entry(id, delta);
                None
            },
            cx,
        );
    }

    pub fn can_move_section(&self, title: &str, delta: i64) -> bool {
        let (Some(draft), Some(pool)) = (&self.draft, &self.pool) else {
            return false;
        };
        draft.can_move_section(title, delta, &pool.reorderable_sections)
    }

    pub fn move_section(&mut self, title: &str, delta: i64, cx: &mut Context<Self>) {
        self.mutate(
            |d, p| {
                d.move_section(title, delta, &p.reorderable_sections);
                None
            },
            cx,
        );
    }

    pub fn set_override(
        &mut self,
        field: ResumeOverrideField,
        value: &str,
        entry: &str,
        cx: &mut Context<Self>,
    ) {
        self.mutate(
            |d, _| {
                d.set_override(field, value, entry);
                None
            },
            cx,
        );
    }

    // MARK: Loading

    /// Open the window: every version, with the fresh check and the pool (`show`, up to a minute).
    pub fn open(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        self.reload(None, true, false, cx)
    }

    fn client(&self, cx: &App) -> Option<ResumeStudioClient> {
        self.resume.read(cx).make_client(cx)
    }

    fn begin(
        &mut self,
        step: ResumeStudioEditorStep,
        cx: &mut Context<Self>,
    ) -> (u64, Arc<CancelFlag>) {
        self.generation += 1;
        self.flag = Arc::new(CancelFlag::new());
        self.step = Some(step);
        cx.notify();
        (self.generation, Arc::clone(&self.flag))
    }

    /// Ask vani for the job's resumes. `check: false` reads the stored files only (5 s): the versions and the
    /// asked-for version's choice, with the verdicts and the pool of the last full `show` carried over, since
    /// switching versions changes neither the knowledge base nor the posting. `keep_draft` refreshes the list
    /// and leaves the owner's draft and preview alone.
    pub fn reload(
        &mut self,
        version: Option<i64>,
        check: bool,
        keep_draft: bool,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let Some(client) = self.client(cx) else {
            let why = "Vani Apply has no way to run vani in this window.";
            self.loading = ResumeStudioEditorLoading::Failed(plain_failure("config", why));
            cx.notify();
            return Completion::ready(());
        };
        let (generation, cancel) = self.begin(ResumeStudioEditorStep::Loading, cx);
        let key = self.key.clone();
        let drafts = self.resume.read(cx).drafts(cx).filter(|_| !self.draft_read);
        let work = blocking(cx, move || {
            let saved = drafts.map_or(Ok(None), |store| store.load(&key));
            // Edits are shown over the version they were made from, whichever was asked for, or over the current one
            // when that cannot be shown.
            let Ok(Some(edits)) = &saved else {
                return (client.show(&key, version, check, Some(&cancel)), saved);
            };
            let unshowable = |code: &str| ["not_found", "damaged", "unsupported"].contains(&code);
            let shown = match client.show(&key, edits.from, check, Some(&cancel)) {
                ResumeOutcome::Failure(f) if edits.from.is_some() && unshowable(&f.code) => {
                    client.show(&key, None, check, Some(&cancel))
                }
                shown => shown,
            };
            (shown, saved)
        });
        run(cx, async move |this, cx| {
            let (result, saved) = work.await;
            let pdf = this.update(cx, |e, cx| {
                // Said whatever became of the rest: a file that was set aside is not found by a later look.
                let mut unread = false;
                let saved = match saved {
                    Ok(saved) => {
                        // Left by a look that could not read the file, which this one could.
                        if saved.is_some() {
                            e.draft_lost = None;
                        }
                        saved
                    }
                    Err(why) => {
                        unread = matches!(why, ResumeDraftUnread::Unreadable(_));
                        e.draft_lost = Some(said(why.error()));
                        None
                    }
                };
                if generation != e.generation {
                    return None;
                }
                e.step = None;
                cx.notify();
                match result {
                    ResumeOutcome::Success(shown) => {
                        let replaced = e.apply(shown, check, keep_draft);
                        match saved {
                            // Edits made while the file could not be read are not dropped for the ones in it.
                            Some(_) if keep_draft && e.is_unsaved() => {
                                e.draft_lost = Some(
                                    "they are still on disk: fit or discard the ones here, then refresh"
                                        .into(),
                                );
                            }
                            saved => {
                                e.draft_read |= !unread;
                                if let Some(saved) = saved {
                                    e.restore(saved);
                                }
                            }
                        }
                        drop(e.keep_draft(cx));
                        return replaced.then_some(());
                    }
                    ResumeOutcome::Failure(f) if e.shown.is_none() => {
                        e.loading = ResumeStudioEditorLoading::Failed(f)
                    }
                    ResumeOutcome::Failure(f) => e.failure = Some(f),
                    ResumeOutcome::Cancelled if e.shown.is_none() => {
                        let why = "Stopped before anything was shown.";
                        e.loading =
                            ResumeStudioEditorLoading::Failed(plain_failure("cancelled", why));
                    }
                    ResumeOutcome::Cancelled => {}
                }
                None
            });
            if let Ok(Some(())) = pdf {
                load_pdf(&this, generation, cx).await;
            }
        })
    }

    /// Takes in what `show` said. True when the shown version's PDF is to be read next.
    fn apply(&mut self, mut s: ResumeShown, check: bool, keep_draft: bool) -> bool {
        if !check && let Some(old) = &self.shown {
            s.pool = old.pool.clone();
            s.eligibility_checked = old.eligibility_checked;
            s.check_error = old.check_error.clone();
            if s.keywords.is_empty() {
                s.keywords = old.keywords.clone();
            }
            for v in &mut s.versions {
                if let Some(o) = old.versions.iter().find(|o| o.version == v.version) {
                    v.eligibility = o.eligibility.clone();
                }
            }
        }
        let had_pool = self.pool.is_some();
        self.pool = ResumePool::new(s.pool.as_ref()).map(Rc::new);
        self.loading = ResumeStudioEditorLoading::Loaded;
        if keep_draft {
            // Without the pool both lack its sections, and could never be equal to what is read with it.
            if let Some(pool) = self
                .pool
                .clone()
                .filter(|_| !had_pool && s.version == self.shown_version.unwrap_or(0))
            {
                (self.seed, self.selection_problem) = read_choice(&s, Some(&pool));
                if let Some(draft) = &mut self.draft {
                    draft.offer_sections(&pool);
                }
            }
            self.shown = Some(s);
            return false;
        }
        self.shown_version = shown_meta(&s).map(|v| v.version);
        (self.seed, self.selection_problem) = read_choice(&s, self.pool.as_deref());
        self.shown = Some(s);
        self.draft = self.seed.clone();
        self.fitted = None;
        self.remote_issues.clear();
        self.html = None;
        self.edit_note = None;
        true
    }

    // MARK: Replacing the draft

    /// Switch the shown version. With unsaved edits it waits for Discard or Keep editing.
    pub fn request_switch(&mut self, version: i64, cx: &mut Context<Self>) -> Completion<()> {
        if Some(version) == self.shown_version || self.is_fitting() {
            return Completion::ready(());
        }
        if self.is_unsaved() {
            self.pending = Some(ResumeStudioEditorPending::SwitchTo(version));
            cx.notify();
            return Completion::ready(());
        }
        self.reload(Some(version), false, false, cx)
    }

    /// Why "Reset to base" is greyed out.
    pub fn reset_blocked_reason(&self) -> Option<&'static str> {
        if self.pool.as_ref().is_none_or(|p| p.base.is_none()) {
            return Some(
                "Your base selection is not known: the knowledge base could not be checked.",
            );
        }
        self.is_fitting().then_some("A fit is running.")
    }

    pub fn refresh_blocked_reason(&self) -> Option<&'static str> {
        self.step.map(|_| "A step of this window is running.")
    }

    /// Start over from the owner's base selection (the pool's `base`).
    pub fn request_reset(&mut self, cx: &mut Context<Self>) {
        if self.is_fitting() {
            return;
        }
        cx.notify();
        if self.pool.as_ref().is_none_or(|p| p.base.is_none()) {
            let why = "Your base selection is not known (the knowledge base could not be checked).";
            self.edit_note = Some(why.into());
        } else if self.is_unsaved() {
            self.pending = Some(ResumeStudioEditorPending::Reset);
        } else {
            self.perform_reset();
            drop(self.keep_draft(cx));
        }
    }

    fn perform_reset(&mut self) {
        let pool = self.pool.as_deref();
        let Some(base) = pool.and_then(|p| ResumeDraft::parse(p.base.as_ref(), Some(p))) else {
            self.edit_note = Some("Your base selection could not be read.".into());
            return;
        };
        self.draft = Some(base);
        self.remote_issues.clear();
        self.html = None;
        self.edit_note = None;
    }

    /// The window's close button: true when it may close now. With unsaved edits it asks first.
    pub fn request_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.close_approved || (!self.is_unsaved() && !self.keeping) {
            self.shutdown(cx);
            return true;
        }
        if !self.is_unsaved() {
            // An edit just undone may still be on its way to the draft file: the window goes once it is out of it.
            self.approve_close(cx);
            return false;
        }
        self.pending = Some(ResumeStudioEditorPending::Close);
        cx.notify();
        false
    }

    /// Discard was chosen: do what was waiting.
    pub fn confirm_pending(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(pending) = self.pending.take() else {
            return Completion::ready(());
        };
        cx.notify();
        match pending {
            ResumeStudioEditorPending::SwitchTo(v) => {
                return self.reload(Some(v), false, false, cx);
            }
            ResumeStudioEditorPending::Reset => {
                self.perform_reset();
                drop(self.keep_draft(cx));
            }
            ResumeStudioEditorPending::Close => {
                self.draft = self.seed.clone();
                return self.approve_close(cx);
            }
        }
        Completion::ready(())
    }

    /// Closes a window without unsaved edits once the draft file is gone, or could not be deleted: a draft that comes
    /// back loses nothing.
    fn approve_close(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let gone = self.keep_draft(cx);
        run(cx, async move |this, cx| {
            gone.await;
            let _ = this.update(cx, |e, cx| {
                e.close_approved = true;
                cx.notify();
            });
        })
    }

    /// Whether the window can close without losing the edits.
    pub fn can_keep(&self, cx: &App) -> bool {
        self.resume.read(cx).drafts(cx).is_some()
    }

    /// "Close and keep edits" was chosen. Edits that cannot be kept leave the window open, with the reason.
    pub fn close_and_keep(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        self.pending = None;
        cx.notify();
        let kept = self.keep_draft(cx);
        run(cx, async move |this, cx| {
            kept.await;
            let _ = this.update(cx, |e, cx| {
                e.close_approved = e.is_kept();
                cx.notify();
            });
        })
    }

    pub fn keep_editing(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        cx.notify();
    }

    /// The window is closing: stop what is running. A page vani left for Preview is deleted by the step
    /// that reads it, which runs whether or not anyone is still looking.
    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.flag.set();
        self.panel_flag.set();
        self.compare_gen += 1;
        self.coverage_gen += 1;
        self.hand_off_gen += 1;
        self.step = None;
        StudioWindows::forget(&self.key, cx);
        cx.notify();
    }

    // MARK: Preview and Fit

    fn edit_data(&mut self) -> Option<Vec<u8>> {
        match self.draft.as_ref()?.edit_json() {
            Ok(data) => Some(data),
            Err(e) => {
                let why = format!("the edit could not be written: {}", said(&e));
                self.failure = Some(plain_failure("bad_edit", &why));
                None
            }
        }
    }

    /// Why Preview cannot run now.
    pub fn preview_blocked_reason(&self, cx: &App) -> Option<String> {
        if let Some(reason) = self.edit_blocked_reason() {
            return Some(reason);
        }
        if self.step.is_some() {
            return Some("Another step of this window is running.".into());
        }
        if let Some(first) = self.blocking_issues().into_iter().next() {
            return Some(first.message);
        }
        let busy = self.resume.read(cx).is_busy();
        busy.then(|| "Another resume step is running. Wait for it to finish.".into())
    }

    /// Why Fit cannot run now.
    pub fn fit_blocked_reason(&self, cx: &App) -> Option<String> {
        if let Some(reason) = self.preview_blocked_reason(cx) {
            return Some(reason);
        }
        let v = self.version().filter(|v| !self.is_dirty() && v.has_pdf())?;
        Some(format!("Nothing changed since v{} was fitted.", v.version))
    }

    /// Takes the app's one render slot and starts `step`, or nothing when it cannot run now.
    fn begin_render(
        &mut self,
        step: ResumeStudioEditorStep,
        cx: &mut Context<Self>,
    ) -> Option<(ResumeStudioClient, Vec<u8>, u64, Arc<CancelFlag>)> {
        let client = self.client(cx)?;
        let edit = self.edit_data()?;
        if !self.resume.update(cx, |m, cx| m.claim_render(cx)) {
            return None;
        }
        let (generation, cancel) = self.begin(step, cx);
        self.right_pane = ResumeStudioEditorRightPane::Page;
        self.failure = None;
        self.notice = None;
        Some((client, edit, generation, cancel))
    }

    /// Render the draft without fitting it: a page to look at, nothing saved, no model.
    pub fn preview(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.preview_blocked_reason(cx).is_some() {
            return Completion::ready(());
        }
        let Some((client, edit, generation, cancel)) =
            self.begin_render(ResumeStudioEditorStep::Previewing, cx)
        else {
            return Completion::ready(());
        };
        let (key, resume) = (self.key.clone(), self.resume.clone());
        // Read and delete the page in the same step, whatever became of the window: it holds the header.
        let work = blocking(cx, move || {
            match client.render_preview(&key, &edit, Some(&cancel)) {
                ResumeOutcome::Success(rendered) => {
                    let page = resume_preview_file::take(&rendered.html_path);
                    ResumeOutcome::Success((page, rendered.checks, rendered.notes))
                }
                ResumeOutcome::Failure(f) => ResumeOutcome::Failure(f),
                ResumeOutcome::Cancelled => ResumeOutcome::Cancelled,
            }
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            cx.update(|cx| resume.update(cx, |m, cx| m.release_render(cx)));
            let _ = this.update(cx, |e, cx| {
                if generation != e.generation {
                    return;
                }
                e.step = None;
                cx.notify();
                match result {
                    ResumeOutcome::Success((Ok(page), checks, notes)) => {
                        e.html_count += 1;
                        let (id, page) = (e.html_count, page.into());
                        e.html = Some(ResumeStudioEditorHTMLPreview {
                            id,
                            page,
                            checks,
                            notes,
                        });
                    }
                    ResumeOutcome::Success((Err(why), ..)) => {
                        e.failure = Some(plain_failure("render", &said(&why)))
                    }
                    ResumeOutcome::Failure(f) => e.fail(f),
                    ResumeOutcome::Cancelled => {}
                }
            });
        })
    }

    /// Fit the draft in Chrome and save it as a new version made from the shown one (`render --fit`, up to
    /// 275 s, no model), then show that version.
    pub fn fit(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.fit_blocked_reason(cx).is_some() {
            return Completion::ready(());
        }
        let step = ResumeStudioEditorStep::Fitting { cancelling: false };
        let Some((client, edit, generation, cancel)) = self.begin_render(step, cx) else {
            return Completion::ready(());
        };
        let (key, from, resume) = (self.key.clone(), self.shown_version, self.resume.clone());
        let asked = key.clone();
        let (fitted, drafts) = (self.draft.clone(), resume.read(cx).drafts(cx));
        let work = blocking(cx, move || {
            client.render_fit(&asked, &edit, from, Some(&cancel))
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            cx.update(|cx| resume.update(cx, |m, cx| m.release_render(cx)));
            match result {
                ResumeOutcome::Success(saved) => {
                    // The draft file goes now, not with the reload, which can fail or be cut short.
                    let kept = this.update(cx, |e, cx| {
                        e.fitted = fitted.clone();
                        e.keep_draft(cx)
                    });
                    match (kept, drafts, fitted) {
                        (Ok(kept), ..) => kept.await,
                        (Err(_), Some(drafts), Some(fitted)) => {
                            let key = key.clone();
                            // One that stays is offered again, which loses nothing.
                            let gone = cx.update(|cx| {
                                blocking(cx, move || drafts.remove_fitted(&key, &fitted).is_ok())
                            });
                            gone.await;
                        }
                        _ => {}
                    }
                    // The version exists whether or not this window is still open: tell the card.
                    let noted =
                        cx.update(|cx| resume.update(cx, |m, cx| m.note_saved(&key, &saved, cx)));
                    noted.await;
                    let version = saved.version.version;
                    let reload = this.update(cx, |e, cx| {
                        (generation == e.generation).then(|| {
                            e.step = None;
                            e.notice = Some(words::saved_line(&saved));
                            e.pending = None;
                            e.reload(Some(version), true, false, cx)
                        })
                    });
                    let Ok(Some(reload)) = reload else { return };
                    reload.await;
                    let _ = this.update(cx, |e, cx| {
                        if e.shown_version != Some(version) {
                            // The version is saved; only the look at it failed. The draft stays as it is.
                            let lost =
                                "This window could not reload it: close and reopen it to see it.";
                            e.notice = Some(format!("{} {lost}", words::saved_line(&saved)));
                            cx.notify();
                        }
                    });
                }
                ResumeOutcome::Failure(f) => {
                    let _ = this.update(cx, |e, cx| {
                        if generation == e.generation {
                            e.step = None;
                            e.fail(f);
                            cx.notify();
                        }
                    });
                }
                ResumeOutcome::Cancelled => {
                    // A version saved a moment before the stop is kept (vani writes it on a context a stop does
                    // not end): look, and leave the draft alone.
                    let reload = this.update(cx, |e, cx| {
                        (generation == e.generation).then(|| {
                            e.step = None;
                            e.reload(e.shown_version, false, true, cx)
                        })
                    });
                    if let Ok(Some(reload)) = reload {
                        reload.await;
                    }
                }
            }
        })
    }

    /// Stop what is running (the child gets SIGTERM and is reaped).
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        match self.step {
            Some(ResumeStudioEditorStep::Previewing) => self.flag.set(),
            Some(ResumeStudioEditorStep::Fitting { .. }) => {
                self.flag.set();
                self.step = Some(ResumeStudioEditorStep::Fitting { cancelling: true });
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn dismiss_failure(&mut self, cx: &mut Context<Self>) {
        self.failure = None;
        self.remote_issues.clear();
        cx.notify();
    }

    /// Show the saved version's PDF again, not the unfitted render.
    pub fn show_saved(&mut self, cx: &mut Context<Self>) {
        self.html = None;
        cx.notify();
    }

    /// A refusal from Go, on the row it names when it names one: a quoted id the draft holds.
    fn fail(&mut self, f: ResumeFailure) {
        self.remote_issues.clear();
        let text = words::failure(&f, None);
        let on_the_page =
            ["ineligible", "bad_edit", "pages", "figures", "lint"].contains(&f.code.as_str());
        if let (Some(text), Some(draft), true) = (text, &self.draft, on_the_page) {
            let named = |id: &str| f.message.contains(&format!("\"{id}\""));
            let mut targets = Vec::new();
            for s in &draft.sections {
                let bullet = |b: &resume_edit::ResumeDraftBulletRow| {
                    named(&b.id).then(|| ResumeDraftIssueTarget::Bullet(b.id.clone()))
                };
                targets.extend(s.bullets.iter().filter_map(bullet));
                for e in &s.entries {
                    targets
                        .extend(named(&e.id).then(|| ResumeDraftIssueTarget::Entry(e.id.clone())));
                    targets.extend(e.bullets.iter().filter_map(bullet));
                }
            }
            if targets.is_empty() {
                targets.push(ResumeDraftIssueTarget::Page);
            }
            self.remote_issues = targets
                .into_iter()
                .map(|t| ResumeDraftIssue::new(t, text.message.clone(), true))
                .collect();
        }
        self.failure = Some(f);
    }

    // MARK: Use, Revalidate (the card's own steps)

    /// What "Use for this job" does for the shown version, from its fresh states.
    pub fn use_action(&self) -> ResumeUseAction {
        let Some(v) = self.version() else {
            return ResumeUseAction::None;
        };
        resume_card::use_action(&ResumeSummary {
            current: v.version,
            used: if v.used { v.version } else { 0 },
            versions: 1,
            pages: v.pages,
            fit: Some(v.checks.fit.clone()),
            eligibility: Some(self.eligibility_state(v).to_owned()),
            source: Some(v.source.clone()),
            error: None,
        })
    }

    /// Why a step of the card cannot start for this job now, whatever the version is.
    fn card_blocked_reason(&self, cx: &App) -> Option<String> {
        if let Some(step) = self.step {
            return Some(step_reason(step));
        }
        let resume = self.resume.read(cx);
        let Some(job) = self.job(cx).filter(|_| resume.is_available()) else {
            let gone = "This job is not in the Jobs list right now. Select it there and open the Studio again.";
            return Some(gone.into());
        };
        resume.blocked_reason(&job).map(str::to_owned)
    }

    /// Why Use cannot run now; `None` when it can.
    pub fn use_blocked_reason(&self, cx: &App) -> Option<String> {
        if self.is_dirty() {
            return Some(
                "Fit your edits to save them as a version first. Use works on a saved version."
                    .into(),
            );
        }
        if let Some(reason) = self.card_blocked_reason(cx) {
            return Some(reason);
        }
        match self.use_action() {
            ResumeUseAction::None => {
                Some("There is no saved version to use yet. Fit your draft first.".into())
            }
            ResumeUseAction::InUse { version } => {
                Some(format!("v{version} is already in use for this job."))
            }
            ResumeUseAction::Blocked { reason, .. } => Some(reason),
            ResumeUseAction::Available { .. } => None,
        }
    }

    /// Revalidate is what the version needs: it is out of date or was not checked, and nothing is unsaved.
    pub fn can_revalidate(&self, cx: &App) -> bool {
        if self.is_dirty() || self.step.is_some() {
            return false;
        }
        if self
            .job(cx)
            .is_none_or(|job| self.resume.read(cx).blocked_reason(&job).is_some())
        {
            return false;
        }
        matches!(
            self.use_action(),
            ResumeUseAction::Blocked {
                offer: ResumeOffer::Revalidate,
                ..
            }
        )
    }

    pub fn r#use(&mut self, cx: &mut Context<Self>) {
        if self.use_blocked_reason(cx).is_some() {
            return;
        }
        if let (Some(job), Some(v)) = (self.job(cx), self.shown_version) {
            self.resume.update(cx, |m, cx| m.r#use(&job, v, cx));
        }
    }

    pub fn revalidate(&mut self, cx: &mut Context<Self>) {
        if !self.can_revalidate(cx) {
            return;
        }
        if let (Some(job), Some(v)) = (self.job(cx), self.shown_version) {
            self.resume.update(cx, |m, cx| m.revalidate(&job, v, cx));
        }
    }

    /// The card's step for this job ended (used, revalidated, built): look again. A new version made while
    /// the draft is clean is shown; with unsaved edits the list is refreshed and the draft kept.
    pub fn phase_changed(&mut self, phase: &Phase, cx: &mut Context<Self>) -> Completion<()> {
        if phase.key() != Some(&self.key) {
            return Completion::ready(());
        }
        let ours = self.resume.read(cx).confirmation_host() == ConfirmationHost::Studio;
        cx.notify();
        match phase {
            Phase::Estimating { .. } | Phase::Confirming { .. } if ours => {
                self.is_redraft_open = true
            }
            // The build runs in the window's status band, where it can be stopped; the sheet gets out of the way.
            Phase::Building { .. } if ours => self.is_redraft_open = false,
            // A refusal of the redraft itself (the instruction, the scope, the model's reply) opens the form again
            // with what the owner typed, the refusal on it, so it is corrected in place.
            Phase::Failed { failure, .. } if ours && is_redraft_code(&failure.code) => {
                self.is_redraft_open = true
            }
            Phase::Used { .. } => {
                return self.reload(self.shown_version, true, self.is_dirty(), cx);
            }
            Phase::Built { saved, .. } => {
                self.is_redraft_open = false;
                let line = words::saved_line(saved);
                let was_dirty = self.is_dirty();
                let (reload, notice) = if was_dirty {
                    let kept = format!("{line} Your edits here are unchanged.");
                    (self.reload(self.shown_version, false, true, cx), kept)
                } else {
                    (
                        self.reload(Some(saved.version.version), true, false, cx),
                        line,
                    )
                };
                return run(cx, async move |this, cx| {
                    reload.await;
                    let _ = this.update(cx, |e, cx| {
                        // The first look at the job may just have brought back edits.
                        let back = e.notice.take().filter(|_| !was_dirty && e.is_unsaved());
                        e.notice =
                            Some(back.map_or(notice.clone(), |back| format!("{notice} {back}")));
                        cx.notify();
                    });
                });
            }
            _ => {}
        }
        Completion::ready(())
    }

    // MARK: Files

    fn pdf_source(&self) -> Option<(String, String)> {
        let v = self.version()?;
        let sha = v.pdf_sha256.clone().filter(|s| !s.is_empty())?;
        Some((v.pdf_path.clone()?, sha))
    }

    /// The shown version's PDF, checked against the hash vani reported. Save PDF As, Open in Preview and
    /// Reveal all start here.
    pub fn pdf_bytes(&self, cx: &mut Context<Self>) -> Completion<FileResult<Vec<u8>>> {
        self.with_pdf(Ok, cx)
    }

    /// A copy for the PDF viewer (a temporary copy under the owner's file name; the store's own file is not
    /// opened).
    pub fn preview_copy(&self, cx: &mut Context<Self>) -> Completion<FileResult<PathBuf>> {
        let name = self.suggested_file_name(cx);
        let copy = move |data: Vec<u8>| {
            ResumeStore::preview_copy(&name, &data, None, demo_mode::root())
                .map_err(|e| ResumeStudioEditorFileFailure::Message(said(&e)))
        };
        self.with_pdf(copy, cx)
    }

    fn with_pdf<R: Send + 'static>(
        &self,
        then: impl FnOnce(Vec<u8>) -> FileResult<R> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Completion<FileResult<R>> {
        let Some((path, sha)) = self.pdf_source() else {
            return Completion::ready(Err(ResumeStudioEditorFileFailure::None));
        };
        let work = blocking(cx, move || {
            let data = resume_binding::load_pdf(&path, &sha);
            data.map_err(|e| ResumeStudioEditorFileFailure::Message(said(&e)))
                .and_then(then)
        });
        run(cx, async move |_, _| work.await)
    }

    /// The PDF's path, for Reveal, when the shown version has a PDF. Whether it is still there is asked when it
    /// is revealed, not on every draw.
    pub fn pdf_path(&self) -> Option<PathBuf> {
        self.version()?.pdf_path.as_ref().map(PathBuf::from)
    }

    pub fn has_pdf(&self) -> bool {
        self.version().is_some_and(ResumeVersion::has_pdf)
    }

    // MARK: Orphans

    /// Why the bullet rows say "ends with a one-word line", from the shown version's fit note; only while the
    /// draft is exactly the fitted version (as a line count is).
    pub fn orphan_bullets(&self) -> HashSet<String> {
        self.fitted_version()
            .map_or_else(HashSet::new, |v| versions::orphan_ids(&v.notes, &v.bullets))
    }

    /// Why a version is out of date, naming the bullets (a figure rkb no longer verifies among them).
    pub fn eligibility_detail(&self) -> Option<String> {
        if self.check_failed() {
            return None;
        }
        words::eligibility_detail(self.version()?.eligibility.as_ref())
    }

    // MARK: Redraft

    /// What the redraft may be scoped to or lock: the shown version's own sections and entries.
    pub fn redraft_targets(&self) -> Option<ResumeRedraftTargets> {
        ResumeRedraftTargets::of(self.version()?.selection.as_ref(), self.pool.as_deref())
    }

    /// Why Redraft cannot be asked for now; `None` when it can. A redraft starts from the version as saved.
    pub fn redraft_blocked_reason(&self, cx: &App) -> Option<String> {
        let Some(v) = self.version() else {
            let none = "There is no saved version to redraft yet. Fit your draft first, or build one from the Jobs tab.";
            return Some(none.into());
        };
        if self.pool.is_none() {
            let paused = "Redrafting is paused: your knowledge base could not be checked, so what the model may fill is not known.";
            return Some(paused.into());
        }
        if self.is_dirty() {
            return Some(format!(
                "Fit or discard your edits first: a redraft starts from v{} as saved, so it would not use them.",
                v.version
            ));
        }
        if let Some(reason) = self.card_blocked_reason(cx) {
            return Some(reason);
        }
        self.redraft_targets()
            .is_none()
            .then(|| format!("v{} has no section Vani can redraft.", v.version))
    }

    /// Why the form cannot be sent yet, in sentences (the instruction's length, every section locked).
    pub fn redraft_problems(&self) -> Vec<String> {
        self.redraft_targets()
            .map_or_else(Vec::new, |t| self.redraft_form.problems(&t))
    }

    fn own_phase<'a>(&self, cx: &'a App) -> &'a Phase {
        let phase = self.resume.read(cx).phase();
        if phase.key() == Some(&self.key) {
            phase
        } else {
            &Phase::Idle
        }
    }

    /// Why "Estimate cost…" is greyed out.
    pub fn redraft_ask_blocked_reason(&self, cx: &App) -> Option<String> {
        let phase = self.own_phase(cx);
        if matches!(phase, Phase::Estimating { .. }) {
            return Some("Asking already.".into());
        }
        if self
            .resume
            .read(cx)
            .confirming_in_studio(&self.key)
            .is_some()
        {
            return Some("The cost is already shown.".into());
        }
        // The editor's own estimate step makes `redraft_blocked_reason` say another step is running: that is this one.
        let our_own_step = matches!(phase, Phase::Confirming { .. } | Phase::Failed { .. });
        if let Some(reason) = self.redraft_blocked_reason(cx).filter(|_| !our_own_step) {
            return Some(reason);
        }
        self.redraft_problems().into_iter().next()
    }

    pub fn open_redraft(&mut self, cx: &mut Context<Self>) {
        if self.redraft_blocked_reason(cx).is_some() {
            return;
        }
        let Some(targets) = self.redraft_targets() else {
            return;
        };
        // What the last form named may not be on this version: drop it rather than send a name Go will refuse.
        let still_there = match &self.redraft_form.scope {
            ResumeRedraftFormScope::Whole => true,
            ResumeRedraftFormScope::Section(t) => targets.sections.iter().any(|s| s.title == *t),
            ResumeRedraftFormScope::Entry(id) => targets.section_containing_entry(id).is_some(),
        };
        if !still_there {
            self.redraft_form.scope = ResumeRedraftFormScope::Whole;
        }
        self.redraft_form
            .locked
            .retain(|l| targets.sections.iter().any(|s| s.title == *l));
        if matches!(self.own_phase(cx), Phase::Failed { .. }) {
            self.resume.update(cx, |m, cx| m.dismiss(cx));
        }
        self.is_redraft_open = true;
        cx.notify();
    }

    /// Close the sheet. A cost that was asked for and not confirmed is dropped: nothing was spent.
    pub fn close_redraft(&mut self, cx: &mut Context<Self>) {
        match self.own_phase(cx) {
            Phase::Estimating { .. } | Phase::Confirming { .. } => {
                self.resume.update(cx, |m, cx| m.cancel(cx))
            }
            Phase::Failed { .. } => self.resume.update(cx, |m, cx| m.dismiss(cx)),
            _ => {}
        }
        self.is_redraft_open = false;
        cx.notify();
    }

    /// Ask what the redraft would cost (a dry run: no model, nothing spent). The confirmation is shown in this
    /// window's sheet, and Build is only there.
    pub fn ask_redraft_cost(&mut self, cx: &mut Context<Self>) {
        if self.redraft_blocked_reason(cx).is_some() {
            return;
        }
        let (Some(job), Some(targets), Some(from)) =
            (self.job(cx), self.redraft_targets(), self.shown_version)
        else {
            return;
        };
        if self.redraft_form.problems(&targets).is_empty() {
            let request = self.redraft_form.request(from, &targets);
            self.resume.update(cx, |m, cx| {
                m.start(&job, Some(request), ConfirmationHost::Studio, cx)
            });
        }
    }

    // MARK: Versions

    pub fn version_rows(&self) -> Vec<ResumeVersionRow> {
        versions::rows(self.all_versions())
    }

    /// What the comparison says, with the pool's wording where it has it.
    pub fn comparison_view(&self) -> Option<ResumeDiffView> {
        let Some(ResumeStudioEditorComparison::Loaded(d)) = &self.comparison else {
            return None;
        };
        Some(versions::make_diff(
            d,
            self.pool.as_deref(),
            self.all_versions(),
        ))
    }

    pub fn clear_comparison(&mut self, cx: &mut Context<Self>) {
        self.compare_gen += 1;
        self.comparison = None;
        cx.notify();
    }

    /// `to` against `from`: what changed from one stored version to the other (stored files only).
    pub fn compare(&mut self, from: i64, to: i64, cx: &mut Context<Self>) -> Completion<()> {
        let Some(client) = self.client(cx) else {
            return Completion::ready(());
        };
        self.compare_gen += 1;
        let (generation, key, cancel) = (
            self.compare_gen,
            self.key.clone(),
            Arc::clone(&self.panel_flag),
        );
        self.comparison = Some(ResumeStudioEditorComparison::Loading { from, to });
        cx.notify();
        let work = blocking(cx, move || client.diff(&key, from, to, Some(&cancel)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |e, cx| {
                if generation == e.compare_gen {
                    e.comparison = match result {
                        ResumeOutcome::Success(d) => Some(ResumeStudioEditorComparison::Loaded(d)),
                        ResumeOutcome::Failure(failure) => {
                            Some(ResumeStudioEditorComparison::Failed { from, to, failure })
                        }
                        ResumeOutcome::Cancelled => None,
                    };
                    cx.notify();
                }
            });
        })
    }

    /// A version against the one it was made from.
    pub fn compare_with_parent(&mut self, version: i64, cx: &mut Context<Self>) -> Completion<()> {
        match self.version_numbered(version).map(|v| v.parent) {
            Some(parent) if parent >= 1 => self.compare(parent, version, cx),
            _ => Completion::ready(()),
        }
    }

    /// Why Make current cannot run for `version`; `None` when it can.
    pub fn make_current_blocked_reason(&self, version: i64, cx: &App) -> Option<String> {
        if self.version_numbered(version).is_some_and(|v| v.current) {
            return Some(format!("v{version} already is the current version."));
        }
        if let Some(step) = self.step {
            return Some(step_reason(step));
        }
        let busy = "Another resume step is running: it may move the current version itself. Wait for it to finish.";
        self.resume.read(cx).is_busy().then(|| busy.into())
    }

    /// Make a stored version the current one: the one this window shows and a redraft starts from. Nothing is
    /// deleted and the version in use does not change.
    pub fn make_current(&mut self, version: i64, cx: &mut Context<Self>) -> Completion<()> {
        if self.make_current_blocked_reason(version, cx).is_some() {
            return Completion::ready(());
        }
        let Some(client) = self.client(cx) else {
            return Completion::ready(());
        };
        self.versions_note = None;
        self.versions_failure = None;
        cx.notify();
        let (key, cancel, resume) = (
            self.key.clone(),
            Arc::clone(&self.panel_flag),
            self.resume.clone(),
        );
        let asked = key.clone();
        let work = blocking(cx, move || {
            client.make_current(&asked, version, Some(&cancel))
        });
        run(cx, async move |this, cx| {
            let note = match work.await {
                ResumeOutcome::Success(r) if r.changed => {
                    let was = r
                        .previous
                        .map_or_else(|| ".".into(), |p| format!(" (it was v{p})."));
                    format!("v{} is now the current version{was}", r.version)
                }
                ResumeOutcome::Success(r) => {
                    format!(
                        "v{} already was the current version. Nothing changed.",
                        r.version
                    )
                }
                ResumeOutcome::Failure(f) => {
                    let _ = this.update(cx, |e, cx| {
                        e.versions_failure = Some(f);
                        cx.notify();
                    });
                    return;
                }
                ResumeOutcome::Cancelled => return,
            };
            let _ = this.update(cx, |e, cx| {
                e.versions_note = Some(note);
                cx.notify();
            });
            let changed = cx.update(|cx| {
                let changed = Rc::clone(&resume.read(cx).on_change);
                changed(&key, cx)
            });
            changed.await;
            if let Ok(reload) = this.update(cx, |e, cx| {
                e.reload(e.shown_version, false, e.is_dirty(), cx)
            }) {
                reload.await;
            }
        })
    }

    pub fn dismiss_versions_message(&mut self, cx: &mut Context<Self>) {
        self.versions_note = None;
        self.versions_failure = None;
        cx.notify();
    }

    // MARK: Coverage

    pub fn coverage_view(&self) -> Option<ResumeCoverageView> {
        let ResumeStudioEditorCoverageState::Loaded(c) = &self.coverage else {
            return None;
        };
        Some(versions::make_coverage(
            c,
            self.pool.as_deref(),
            self.is_dirty(),
        ))
    }

    /// The coverage on screen belongs to another version than the shown one (a version was switched to).
    pub fn coverage_is_stale(&self) -> bool {
        matches!(&self.coverage, ResumeStudioEditorCoverageState::Loaded(c) if c.version != self.shown_version)
    }

    /// Measure the shown version (the base selection when the job has none). One pool read, no model.
    pub fn load_coverage(&mut self, force: bool, cx: &mut Context<Self>) -> Completion<()> {
        let loaded = matches!(self.coverage, ResumeStudioEditorCoverageState::Loaded(_));
        if !force && loaded && !self.coverage_is_stale() {
            return Completion::ready(());
        }
        let Some(client) = self.client(cx) else {
            return Completion::ready(());
        };
        self.coverage_gen += 1;
        let (generation, key, version) = (self.coverage_gen, self.key.clone(), self.shown_version);
        let cancel = Arc::clone(&self.panel_flag);
        self.coverage = ResumeStudioEditorCoverageState::Loading { version };
        cx.notify();
        let work = blocking(cx, move || client.coverage(&key, version, Some(&cancel)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |e, cx| {
                if generation == e.coverage_gen {
                    e.coverage = match result {
                        ResumeOutcome::Success(c) => ResumeStudioEditorCoverageState::Loaded(c),
                        ResumeOutcome::Failure(f) => ResumeStudioEditorCoverageState::Failed(f),
                        ResumeOutcome::Cancelled => ResumeStudioEditorCoverageState::Idle,
                    };
                    cx.notify();
                }
            });
        })
    }

    /// A coverage hit was clicked: show that bullet's row in the outline. The coverage is of the saved version, so
    /// the bullet may not be in an edited draft.
    pub fn select_bullet(&mut self, id: &str, cx: &mut Context<Self>) {
        cx.notify();
        let has = |rows: &[resume_edit::ResumeDraftBulletRow]| rows.iter().any(|b| b.id == id);
        let present = self.draft.as_ref().is_some_and(|d| {
            d.sections
                .iter()
                .any(|s| has(&s.bullets) || s.entries.iter().any(|e| has(&e.bullets)))
        });
        if !present {
            self.edit_note = Some(format!(
                "That bullet is not on the page you are editing (it is on v{} as saved).",
                self.shown_version.unwrap_or(0)
            ));
            return;
        }
        self.edit_note = None;
        self.selected_bullet = Some(id.to_owned());
        self.selection_tick += 1;
    }

    // MARK: Hand-off to the career session

    /// The version `gaps` measures is the current one, which may not be the one on screen.
    pub fn hand_off_note(&self) -> Option<String> {
        let current = self.shown.as_ref().map(|s| s.current).filter(|c| *c > 0)?;
        let shown = self.shown_version.filter(|v| *v != current)?;
        Some(format!(
            "The hand-off uses the current version, v{current}, not the v{shown} on screen."
        ))
    }

    /// Which terms would go (a dry run: nothing is written), for the owner to confirm.
    pub fn start_hand_off(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        self.ask_gaps(
            ResumeStudioEditorHandOff::Asking,
            true,
            ResumeStudioEditorHandOff::Confirming,
            cx,
        )
    }

    /// The owner confirmed the terms: write them for the career session.
    pub fn confirm_hand_off(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        match &self.hand_off {
            ResumeStudioEditorHandOff::Confirming(dry) if !dry.terms.is_empty() => {
                let sending = ResumeStudioEditorHandOff::Sending(dry.clone());
                self.ask_gaps(sending, false, ResumeStudioEditorHandOff::Done, cx)
            }
            _ => Completion::ready(()),
        }
    }

    fn ask_gaps(
        &mut self,
        meanwhile: ResumeStudioEditorHandOff,
        dry_run: bool,
        then: fn(ResumeGaps) -> ResumeStudioEditorHandOff,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let Some(client) = self.client(cx) else {
            return Completion::ready(());
        };
        self.hand_off_gen += 1;
        let (generation, key, cancel) = (
            self.hand_off_gen,
            self.key.clone(),
            Arc::clone(&self.panel_flag),
        );
        self.hand_off = meanwhile;
        cx.notify();
        let work = blocking(cx, move || client.gaps(&key, dry_run, Some(&cancel)));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |e, cx| {
                if generation == e.hand_off_gen {
                    e.hand_off = match result {
                        ResumeOutcome::Success(g) => then(g),
                        ResumeOutcome::Failure(f) => ResumeStudioEditorHandOff::Failed(f),
                        ResumeOutcome::Cancelled => ResumeStudioEditorHandOff::Idle,
                    };
                    cx.notify();
                }
            });
        })
    }

    pub fn dismiss_hand_off(&mut self, cx: &mut Context<Self>) {
        self.hand_off_gen += 1;
        self.hand_off = ResumeStudioEditorHandOff::Idle;
        cx.notify();
    }
}

async fn load_pdf(this: &WeakEntity<ResumeStudioEditor>, generation: u64, cx: &mut AsyncApp) {
    let started = this.update(cx, |e, cx| {
        e.pdf = None;
        e.preview_error = None;
        cx.notify();
        let version = e.version()?.version;
        let (path, sha) = e.pdf_source()?;
        Some((
            version,
            blocking(cx, move || resume_binding::load_pdf(&path, &sha)),
        ))
    });
    let Ok(Some((version, work))) = started else {
        return;
    };
    let result = work.await;
    let _ = this.update(cx, |e, cx| {
        if generation != e.generation {
            return;
        }
        match result {
            Ok(data) => {
                e.pdf = Some(ResumeStudioEditorPDFPreview {
                    version,
                    data: Arc::new(data),
                })
            }
            Err(why) => {
                e.preview_error = Some(format!("v{version}'s PDF cannot be shown: {}", said(&why)))
            }
        }
        cx.notify();
    });
}

/// The version `show` answered with, `None` for the base selection.
fn shown_meta(s: &ResumeShown) -> Option<&ResumeVersion> {
    s.versions
        .iter()
        .find(|v| s.version > 0 && v.version == s.version)
}

/// What the shown version (or the base) chose, or why that could not be read.
fn read_choice(
    s: &ResumeShown,
    pool: Option<&ResumePool>,
) -> (Option<ResumeDraft>, Option<String>) {
    let (choice, why) = if let Some(meta) = shown_meta(s) {
        let why = format!(
            "v{}'s saved choice could not be read, so it cannot be edited here.",
            meta.version
        );
        (meta.selection.as_ref(), why)
    } else if let Some(base) = pool.and_then(|p| p.base.as_ref()) {
        (
            Some(base),
            "Your base selection could not be read, so there is nothing to start from.".into(),
        )
    } else {
        return (None, None);
    };
    let draft = ResumeDraft::parse(choice, pool);
    let problem = draft.is_none().then_some(why);
    (draft, problem)
}

async fn write_drafts(
    this: &WeakEntity<ResumeStudioEditor>,
    store: &ResumeDraftStore,
    key: &str,
    cx: &mut AsyncApp,
) {
    let mut tried = None;
    loop {
        let next = this.update(cx, |e, _| {
            let next = e.to_keep();
            if tried.as_ref() != Some(&next) {
                return Some(next);
            }
            e.keeping = false;
            std::mem::take(&mut e.keep_waiting)
                .into_iter()
                .for_each(|end| end.finish(()));
            None
        });
        let Ok(Some(next)) = next else { return };
        let (store, key, saved) = (store.clone(), key.to_owned(), next.clone());
        let work = cx.update(|cx| {
            blocking(cx, move || match &saved {
                Some(saved) => store.save(&key, saved),
                None => store.remove(&key),
            })
        });
        let failure = work.await.err().map(|e| said(&e));
        let _ = this.update(cx, |e, cx| {
            if failure.is_none() {
                e.kept = next.clone();
            }
            if e.keep_failure != failure {
                e.keep_failure = failure;
                cx.notify();
            }
        });
        tried = Some(next);
    }
}

/// The codes that mean the redraft itself was refused: the form opens again with the refusal on it.
pub fn is_redraft_code(code: &str) -> bool {
    ["bad_instruction", "bad_scope", "scope", "redraft"].contains(&code)
}

fn step_reason(step: ResumeStudioEditorStep) -> String {
    let loading = step == ResumeStudioEditorStep::Loading;
    if loading {
        "Loading…"
    } else {
        "A step of this window is running."
    }
    .into()
}

fn plain_failure(code: &str, message: &str) -> ResumeFailure {
    ResumeFailure::new(code, message, None, false, None)
}

/// The app's sentence for an error.
fn said(e: &(dyn std::error::Error + 'static)) -> String {
    user_facing_error::map(e, user_facing_error::DEFAULT_FALLBACK).message
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
pub(crate) mod redraft_tests;
#[cfg(test)]
mod tests;
