use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{App, AppContext as _, Context, Entity};
use time::OffsetDateTime;
use vani_kit::audit::{AuditClient, AuditReason, AuditVerdict};
use vani_kit::bank_store::BankStore;
use vani_kit::cover_letter::CoverLetterClient;
use vani_kit::exclusions::ExclusionListsField;
use vani_kit::impressions::{ImpressionSurface, ImpressionsOptions};
use vani_kit::job_list_presentation::JobsPageIndex;
use vani_kit::jobs::{
    Job, JobFilter, JobMark, JobSort, JobStage, JobView, JobsAlreadyExported, JobsClient,
    JobsExport, JobsExportOptions, JobsExportRepeatPrompt, JobsExportScope, JobsListOptions,
    JobsPage, JobsStats,
};
use vani_kit::jobs_gaps::JobsGaps;
use vani_kit::labels;
use vani_kit::pipeline::local_offset;
use vani_kit::resume_studio::ResumeStudioClient;
use vani_kit::retriage::RetriageClient;
use vani_kit::retriage_batch::{self, RetriageBatchClient};

use vani_kit::user_facing_error::UserFacingError;
use vani_kit::vani_process::CancelFlag;
use vani_kit::watchlist::WatchlistEntry;

use crate::cover_letter_model::CoverLetterModel;
use crate::exclusions_model::ExclusionsModel;
use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{
    Action, Completion, SavePanel, blocking, mapped, present_error, run, run_app, show_undo,
};
use crate::resume_studio_model::{ResumeStudioModel, ResumeStudioModelConfirmationHost};
use crate::retriage_batch_model::RetriageBatchModel;
use crate::retriage_model::RetriageModel;

/// State for the Jobs tab. Every read and write is a `vani jobs` call off the
/// main thread; list, stats, gaps and show go to the resident `vani jobs serve`
/// when it can answer (a warm list is about a third of a second of CPU on the
/// owner's ledger), else to the command (about 2 s; docs/JOBS_READ_MODEL_PLAN.md).
/// A mark, stage or note write patches the page from vani's reply at once
/// (`JobsPage::patched`), then re-lists quietly once the writes stop, so what a
/// patch cannot redo (ranking, the company factor, rows past the limit,
/// exclusions) is vani's own again. A list a newer one supersedes is stopped.
/// Coming to the front re-lists: no stamp of files can say a list would read the
/// same, because the ranking reads files Vani cannot name (rkb's profile).
///
/// `retriage`, `batch`, `resume` and `cover` are entities of their own; their changes are also this model's, so a
/// view that observes only this one sees them.
pub struct JobsModel {
    view: JobView,
    query: String,
    sort: JobSort,
    filter: JobFilter,
    show_insights: bool,
    selection: Option<String>,
    selected_keys: BTreeSet<String>,
    page: Option<JobsPage>,
    page_index: Arc<JobsPageIndex>,
    page_index_revision: u64,
    page_loaded_at: Option<OffsetDateTime>,
    stats: Option<JobsStats>,
    stats_error: Option<String>,
    gaps: Option<JobsGaps>,
    gaps_error: Option<String>,
    loading: bool,
    error: Option<String>,
    detail: Option<Job>,
    detail_error: Option<String>,
    action_error: Option<String>,
    action_user_error: Option<UserFacingError>,
    action_retry: Option<Action>,
    feedback: Option<Entity<FeedbackCoordinator>>,
    exporting: bool,
    exported: Option<(PathBuf, String)>,
    show_searches: bool,
    searches: Vec<WatchlistEntry>,
    searches_error: Option<String>,
    searches_loading: bool,
    client: Rc<dyn Fn(&App) -> JobsClient>,
    searches_generation: u64,
    list_generation: u64,
    /// Stops the newest list's `vani` children; set (and replaced) when a newer list supersedes it.
    /// Some while that list runs.
    list_flag: Option<Arc<CancelFlag>>,
    /// Counts writes; a reconcile waits for the writes to stop, and runs only if none came after it.
    reconcile_generation: u64,
    reconcile_delay: Duration,
    reconciling: bool,
    detail_generation: u64,
    notes: Notes,
    flush_outstanding: Rc<Cell<usize>>,
    labels_note: Option<String>,
    labels_loaded: bool,
    impressions_error: Option<String>,
    impressions_user_error: Option<UserFacingError>,
    last_impressions: Option<(Vec<String>, JobView, u64)>,
    retrying_impressions: bool,
    would_apply: BTreeMap<String, JobsModelWouldApplyState>,
    would_apply_in_flight: BTreeSet<String>,
    would_apply_pending: BTreeMap<String, AuditVerdict>,

    /// "Re-triage with Sonnet": its state is shared by the detail pane and the row menu, and a
    /// reading made or cleared re-lists the jobs here. Without a runner (a test host) the action is
    /// not offered.
    pub retriage: Entity<RetriageModel>,
    /// "Re-triage the selection with Sonnet": the same runner, many roles; busy for `retriage` and it
    /// for this.
    pub batch: Entity<RetriageBatchModel>,
    /// "Build a tailored resume" and "Use for this job": the same detail pane and row menu, its own one
    /// operation at a time. A version built, revalidated or used re-shows the open posting, whose
    /// `resume` summary is what vani now reports. Without a runner (a test host) the actions are not offered.
    pub resume: Entity<ResumeStudioModel>,
    /// Build and Use for the posting's cover letter, on the same Resume card.
    pub cover: Entity<CoverLetterModel>,
}

/// What the "Would you apply?" control shows for a posting this session: its recorded verdict,
/// or that it was answered earlier (vani refused a second answer; a notice, not an error).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobsModelWouldApplyState {
    Answered(AuditVerdict),
    AlreadyAnswered,
}

/// `JobsModel::new`'s defaulted arguments. Without a runner its actions are not offered.
pub struct JobsModelOptions {
    pub retriage: Option<Rc<dyn Fn(&App) -> RetriageClient>>,
    pub resume: Option<Rc<dyn Fn(&App) -> ResumeStudioClient>>,
    pub cover: Option<Rc<dyn Fn(&App) -> CoverLetterClient>>,
    pub bank_store: Rc<dyn Fn(&App) -> Option<Arc<BankStore>>>,
    /// Where an exported cover letter goes.
    pub save_panel: SavePanel,
}

impl Default for JobsModelOptions {
    fn default() -> Self {
        Self {
            retriage: None,
            resume: None,
            cover: None,
            bank_store: Rc::new(|_| None),
            save_panel: Rc::new(|_, _| Completion::ready(None)),
        }
    }
}

impl JobsModel {
    /// How long a quit waits for open note drafts to be saved.
    pub const QUIT_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

    pub fn new(
        client: Rc<dyn Fn(&App) -> JobsClient>,
        options: JobsModelOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        let JobsModelOptions {
            retriage,
            resume,
            cover,
            bank_store,
            save_panel,
        } = options;
        let resume = cx.new(|_| ResumeStudioModel::new(resume, Rc::clone(&bank_store)));
        let cover = cx.new(|_| CoverLetterModel::new(cover, bank_store, save_panel, None));
        let batch_client =
            retriage
                .clone()
                .map(|make| -> Rc<dyn Fn(&App) -> RetriageBatchClient> {
                    Rc::new(move |cx| {
                        let one = make(cx);
                        RetriageBatchClient::new(
                            one.runner,
                            RetriageClient::RUN_TIMEOUT,
                            RetriageClient::QUICK_TIMEOUT,
                        )
                    })
                });
        let retriage = cx.new(|_| RetriageModel::new(retriage, None));
        let batch = cx.new(|_| RetriageBatchModel::new(batch_client, None));
        cx.observe(&retriage, |_, _, cx| cx.notify()).detach();
        cx.observe(&batch, |_, _, cx| cx.notify()).detach();
        cx.observe(&resume, |_, _, cx| cx.notify()).detach();
        cx.observe(&cover, |_, _, cx| cx.notify()).detach();

        let this = cx.weak_entity();
        let find = {
            let this = this.clone();
            let find: Rc<dyn Fn(&str, &App) -> Option<Job>> = Rc::new(move |key, cx| {
                let this = this.upgrade()?;
                this.read(cx).known(key).cloned()
            });
            find
        };
        resume.update(cx, |m, _| {
            let this = this.clone();
            m.on_change = Rc::new(move |key, cx| {
                // Its `resume` summary is then the one vani reports.
                let _ = this.update(cx, |m, cx| {
                    if m.selection.as_deref() == Some(key) {
                        m.load_detail(cx);
                    }
                });
                Completion::ready(())
            });
            m.candidate = Rc::clone(&find);
        });
        retriage.update(cx, |m, _| {
            let (this, other) = (this.clone(), batch.downgrade());
            m.other_busy =
                Rc::new(move |cx| other.read_with(cx, |b, _| b.is_busy()).unwrap_or(false));
            // Re-list (the reading moves the job in the order) and re-read the open posting, so its
            // `manual_triage` and score factors are the ones vani now reports.
            m.on_manual_change = Rc::new(move |key, cx| {
                let key = key.to_owned();
                refresh_then(&this, cx, move |m| {
                    m.selection.as_deref() == Some(key.as_str())
                })
            });
            m.candidate = find;
        });
        batch.update(cx, |m, _| {
            let other = retriage.downgrade();
            m.other_busy =
                Rc::new(move |cx| other.read_with(cx, |r, _| r.is_busy()).unwrap_or(false));
            m.on_manual_change =
                Rc::new(move |cx| refresh_then(&this, cx, |m| m.selection.is_some()));
        });

        Self {
            view: JobView::New,
            query: String::new(),
            sort: JobSort::default_sort(JobView::New),
            filter: JobFilter::new(),
            show_insights: false,
            selection: None,
            selected_keys: BTreeSet::new(),
            page: None,
            page_index: Arc::default(),
            page_index_revision: 0,
            page_loaded_at: None,
            stats: None,
            stats_error: None,
            gaps: None,
            gaps_error: None,
            loading: false,
            error: None,
            detail: None,
            detail_error: None,
            action_error: None,
            action_user_error: None,
            action_retry: None,
            feedback: None,
            exporting: false,
            exported: None,
            show_searches: false,
            searches: Vec::new(),
            searches_error: None,
            searches_loading: false,
            client,
            searches_generation: 0,
            list_generation: 0,
            list_flag: None,
            reconcile_generation: 0,
            reconcile_delay: Duration::from_millis(500),
            reconciling: false,
            detail_generation: 0,
            notes: Notes::default(),
            flush_outstanding: Rc::default(),
            labels_note: Some(
                "Vani's label table has not been read yet; showing built-in labels.".to_owned(),
            ),
            labels_loaded: false,
            impressions_error: None,
            impressions_user_error: None,
            last_impressions: None,
            retrying_impressions: false,
            would_apply: BTreeMap::new(),
            would_apply_in_flight: BTreeSet::new(),
            would_apply_pending: BTreeMap::new(),
            retriage,
            batch,
            resume,
            cover,
        }
    }

    // MARK: What the list is of

    pub fn view(&self) -> JobView {
        self.view
    }

    pub fn set_view(&mut self, view: JobView, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.view, view);
        if old == view {
            return;
        }
        cx.notify();
        self.set_selection(None, cx);
        self.set_selected_keys(BTreeSet::new(), cx);
        // A sort still at the old view's default follows the view; one the owner
        // picked stays. Setting `sort` relists, so only one list is asked for.
        let next = JobSort::default_sort(view);
        // A picked order the new view cannot offer (priority in Awaiting triage)
        // also gives way to the view's own.
        let follows =
            self.sort == JobSort::default_sort(old) || !JobSort::options(view).contains(&self.sort);
        if follows && self.sort != next {
            self.set_sort(next, cx);
        } else {
            self.reload(cx);
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// The search text. The next list uses it; nothing is listed for it here.
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.query = query.to_owned();
        cx.notify();
    }

    pub fn sort(&self) -> JobSort {
        self.sort
    }

    pub fn set_sort(&mut self, sort: JobSort, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.sort, sort) != sort {
            cx.notify();
            self.reload(cx);
        }
    }

    pub fn filter(&self) -> &JobFilter {
        &self.filter
    }

    pub fn set_filter(&mut self, filter: JobFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
            self.reload(cx);
        }
    }

    /// Turn every filter off.
    pub fn clear_filter(&mut self, cx: &mut Context<Self>) {
        let mut filter = self.filter.clone();
        filter.clear();
        self.set_filter(filter, cx);
    }

    /// The Insights pane (charts over the current selection) is open.
    pub fn show_insights(&self) -> bool {
        self.show_insights
    }

    pub fn set_show_insights(&mut self, on: bool, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.show_insights, on);
        cx.notify();
        if on && !was {
            self.reload(cx);
        }
    }

    // MARK: Selection

    /// The one open role, shown in the detail pane; `None` when none is, or several are selected.
    pub fn selection(&self) -> Option<&str> {
        self.selection.as_deref()
    }

    /// Opens a role, and selects it alone.
    pub fn set_selection(&mut self, selection: Option<String>, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.selection, selection);
        cx.notify();
        if old != self.selection {
            // The detail pane is rebuilt per job, so a note typed in it is saved here, where every
            // way the selection moves (arrow keys, a click, a mark or exclusion moving it, a view
            // change, a refresh) passes, not in the view that is about to be torn down.
            if let Some(old) = old
                && self.notes.drafts.contains_key(&old)
            {
                run(cx, async move |this, cx| {
                    let _ = this.update(cx, |m, cx| m.commit_note(&old, cx));
                });
            }
            self.load_detail(cx);
        }
        if let Some(selection) = &self.selection {
            let alone = BTreeSet::from([selection.clone()]);
            if self.selected_keys != alone {
                self.set_selected_keys(alone, cx);
            }
        } else if self.selected_keys.len() == 1 {
            self.set_selected_keys(BTreeSet::new(), cx);
        }
    }

    /// Every selected row (⌘-click, ⇧-click). One key makes it the open role (`selection`); several
    /// show the selection pane, whose action is the batch re-triage. Mark shortcuts stay one-role.
    pub fn selected_keys(&self) -> &BTreeSet<String> {
        &self.selected_keys
    }

    pub fn set_selected_keys(&mut self, keys: BTreeSet<String>, cx: &mut Context<Self>) {
        if self.selected_keys == keys {
            return;
        }
        self.selected_keys = keys;
        cx.notify();
        let single = self
            .selected_keys
            .first()
            .filter(|_| self.selected_keys.len() == 1);
        if self.selection.as_ref() != single {
            self.set_selection(single.cloned(), cx);
        }
    }

    /// Several rows are selected.
    pub fn is_multi_selection(&self) -> bool {
        self.selected_keys.len() > 1
    }

    /// The selected roles in list order (selected rows a reload removed are left out).
    pub fn selected_jobs(&self) -> Vec<Job> {
        match self.selected_keys.first() {
            None => Vec::new(),
            Some(key) if self.selected_keys.len() == 1 => self
                .page_index
                .by_key
                .get(key)
                .map(|j| Job::clone(j))
                .into_iter()
                .collect(),
            Some(_) => self
                .jobs()
                .iter()
                .filter(|j| self.selected_keys.contains(&j.key))
                .cloned()
                .collect(),
        }
    }

    /// The selected job: the full one once shown, the list's copy until then.
    pub fn selected(&self) -> Option<&Job> {
        self.known(self.selection.as_deref()?)
    }

    /// The posting as last shown, else its row.
    fn known(&self, key: &str) -> Option<&Job> {
        self.detail
            .as_ref()
            .filter(|d| d.key == key)
            .or_else(|| self.page_index.by_key.get(key).map(Arc::as_ref))
    }

    /// The posting's row, else the posting as last shown.
    fn listed(&self, key: &str) -> Option<&Job> {
        let row = self.page_index.by_key.get(key).map(Arc::as_ref);
        row.or_else(|| self.detail.as_ref().filter(|d| d.key == key))
    }

    fn row_index(&self, key: &str) -> Option<usize> {
        self.jobs().iter().position(|j| j.key == key)
    }

    /// When the open role left the list, open the one that took its place.
    fn move_on(&mut self, key: &str, index: Option<usize>, cx: &mut Context<Self>) {
        if self.selection.as_deref() == Some(key) && !self.page_index.by_key.contains_key(key) {
            let next =
                index.and_then(|i| self.jobs().get(i.min(self.jobs().len().saturating_sub(1))));
            self.set_selection(next.map(|j| j.key.clone()), cx);
        }
    }

    // MARK: What is on screen

    pub fn page(&self) -> Option<&JobsPage> {
        self.page.as_ref()
    }

    pub fn jobs(&self) -> &[Job] {
        self.page.as_ref().map_or(&[], |p| &p.jobs)
    }

    fn set_page(&mut self, page: JobsPage, source: &Source) {
        self.page_index = Arc::new(JobsPageIndex::new(&page.jobs));
        self.page_index_revision += 1;
        for job in &page.jobs {
            self.notes.learn(job, source);
        }
        self.page = Some(page);
        self.prune_notes();
    }

    /// Precomputed posting groups, key lookup, duplicate-filtered slices, and scatter points for `page`.
    pub fn page_index(&self) -> &Arc<JobsPageIndex> {
        &self.page_index
    }

    /// Increments each time `page_index` is rebuilt from a `page` update.
    pub fn page_index_revision(&self) -> u64 {
        self.page_index_revision
    }

    /// When `page` was last read from vani without error. While `error` is set the rows on screen are
    /// from this time, not current (`last_good_load`).
    pub fn page_loaded_at(&self) -> Option<OffsetDateTime> {
        self.page_loaded_at
    }

    /// The time the rows on screen were last read, once a refresh has failed since; `None` while they
    /// are current (or there are none). A failed refresh keeps the rows, so they are never shown as
    /// current without this.
    pub fn last_good_load(&self) -> Option<OffsetDateTime> {
        self.page_loaded_at
            .filter(|_| self.page.is_some() && self.error.is_some())
    }

    /// Distributions over the selection, loaded with the list while Insights is open.
    pub fn stats(&self) -> Option<&JobsStats> {
        self.stats.as_ref()
    }

    pub fn stats_error(&self) -> Option<&str> {
        self.stats_error.as_deref()
    }

    /// "Skills to build" (`vani jobs gaps`) over the same selection, loaded with the stats.
    /// Display-only: nothing here reaches the list. Cleared when a reload fails, so a
    /// failure never sits under another selection's skills.
    pub fn gaps(&self) -> Option<&JobsGaps> {
        self.gaps.as_ref()
    }

    pub fn gaps_error(&self) -> Option<&str> {
        self.gaps_error.as_deref()
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The selected job as `vani jobs show` returned it (with its description).
    pub fn detail(&self) -> Option<&Job> {
        self.detail.as_ref()
    }

    fn set_detail(&mut self, detail: Option<Job>, source: &Source) {
        if let Some(detail) = &detail {
            self.notes.learn(detail, source);
        }
        self.detail = detail;
        self.prune_notes();
    }

    pub fn detail_error(&self) -> Option<&str> {
        self.detail_error.as_deref()
    }

    /// The last failed mark, stage, export, or note, shown through `FeedbackCoordinator` (or fallback alert).
    pub fn action_error(&self) -> Option<&str> {
        self.action_error.as_deref()
    }

    pub fn action_user_error(&self) -> Option<&UserFacingError> {
        self.action_user_error.as_ref()
    }

    pub fn action_retry(&self) -> Option<Action> {
        self.action_retry.clone()
    }

    pub fn clear_action_error(&mut self, cx: &mut Context<Self>) {
        self.action_error = None;
        self.action_user_error = None;
        self.action_retry = None;
        cx.notify();
    }

    pub fn set_feedback(
        &mut self,
        feedback: Option<Entity<FeedbackCoordinator>>,
        cx: &mut Context<Self>,
    ) {
        self.retriage
            .update(cx, |m, _| m.feedback = feedback.clone());
        self.batch.update(cx, |m, _| m.feedback = feedback.clone());
        self.cover.update(cx, |m, _| m.feedback = feedback.clone());
        self.feedback = feedback;
    }

    // MARK: Re-triage and resumes

    /// Build a tailored resume from a row or the detail: show the posting (the progress, the answer and any
    /// error appear in its detail pane) and ask vani for the cost.
    pub fn start_resume(&mut self, job: &Job, cx: &mut Context<Self>) {
        let resume = self.resume.read(cx);
        if !resume.is_available() || resume.blocked_reason(job).is_some() {
            return;
        }
        self.set_selection(Some(job.key.clone()), cx);
        self.resume.update(cx, |m, cx| {
            m.start(job, None, ResumeStudioModelConfirmationHost::Jobs, cx)
        });
    }

    /// Open the Resume Studio window for a job (the window for a job already open is brought forward).
    /// The posting is remembered by key so the window keeps its title and its Use after the list changes.
    pub fn open_studio(&mut self, job: &Job, cx: &mut Context<Self>) {
        let open = self.resume.update(cx, |m, _| {
            let open = m.open_studio.clone().filter(|_| m.is_available())?;
            m.studio_jobs.insert(job.key.clone(), job.clone());
            Some(open)
        });
        if let Some(open) = open {
            let key = job.key.clone();
            cx.defer(move |cx| open(&key, cx));
        }
    }

    /// Re-triage from a row or the detail: show the posting (the progress, the answer and any error
    /// appear in its detail pane) and ask vani for the cost.
    pub fn start_retriage(&mut self, job: &Job, cx: &mut Context<Self>) {
        if self.retriage.read(cx).blocked_reason(job, cx).is_some() {
            return;
        }
        self.set_selection(Some(job.key.clone()), cx);
        self.retriage.update(cx, |m, cx| m.start(job, cx));
    }

    /// Re-triage every selected role at once: ask vani for the cost, then confirm.
    pub fn start_batch_retriage(&mut self, cx: &mut Context<Self>) {
        let jobs = self.selected_jobs();
        self.batch.update(cx, |m, cx| m.start(&jobs, cx));
    }

    /// Select the first `n` of `shown` (the rows on screen, in their order) and ask what
    /// re-triaging them would cost. One role just opens. A blocked selection stays selected
    /// and is not asked. Nothing is spent here: the batch still confirms the cost first.
    pub fn select_top_for_triage(&mut self, n: usize, shown: &[Job], cx: &mut Context<Self>) {
        let picked = retriage_batch::top_jobs(shown, n);
        if picked.is_empty() {
            return;
        }
        self.set_selected_keys(picked.iter().map(|j| j.key.clone()).collect(), cx);
        let batch = self.batch.read(cx);
        if picked.len() > 1 && batch.is_available() && batch.blocked_reason(picked, cx).is_none() {
            self.batch.update(cx, |m, cx| m.start(picked, cx));
        }
    }

    /// Select the roles whose fit Sonnet changed in the last batch, to look them over.
    pub fn select_changed(&mut self, cx: &mut Context<Self>) {
        let changed = self.batch.read(cx).changed_keys().iter();
        let keys: BTreeSet<_> = changed
            .filter(|k| self.page_index.by_key.contains_key(*k))
            .cloned()
            .collect();
        if !keys.is_empty() {
            self.set_selected_keys(keys, cx);
        }
    }

    /// Ask again about the roles of the last batch that failed or were not asked.
    pub fn retry_batch(&mut self, cx: &mut Context<Self>) {
        let keys: BTreeSet<_> = self.batch.read(cx).retryable().into_iter().collect();
        let again: Vec<Job> = self
            .jobs()
            .iter()
            .filter(|j| keys.contains(&j.key))
            .cloned()
            .collect();
        self.batch.update(cx, |m, cx| m.dismiss(cx));
        if again.is_empty() {
            return;
        }
        self.set_selected_keys(again.iter().map(|j| j.key.clone()).collect(), cx);
        self.batch.update(cx, |m, cx| m.start(&again, cx));
    }

    // MARK: Reading

    /// Re-list once what is being changed now has changed.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        run(cx, async move |this, cx| {
            let _ = this.update(cx, |m, cx| m.refresh(false, cx));
        });
    }

    /// The app came to the front: a mark may have been written meanwhile (the browser
    /// extension marks a job Applied through `vani jobs mark`), a run may have added
    /// postings, or a store the ranking reads may have changed, so re-list and re-read
    /// the open job rather than show the state from before.
    pub fn reload_after_activation(&mut self, cx: &mut Context<Self>) {
        self.reload(cx);
        if self.show_searches {
            self.reload_searches(cx);
        }
        if self.selection.is_some() {
            self.load_detail(cx);
        }
    }

    /// Why the label table is the built-in fallback (vani's could not be read), or
    /// `None` once vani's own is loaded. Shown beside the filters: fallback words are
    /// never presented as vani's.
    pub fn labels_note(&self) -> Option<&str> {
        self.labels_note.as_deref()
    }

    /// Read `vani labels --json` once; on failure keep the fallback, say so in
    /// `labels_note` and try again at the next refresh.
    pub fn load_labels(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.labels_loaded {
            return Completion::ready(());
        }
        let c = (self.client)(cx);
        let work = blocking(cx, move || c.labels());
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                match result {
                    Ok(table) => {
                        labels::install(table);
                        m.labels_loaded = true;
                        m.labels_note = None;
                    }
                    Err(e) => {
                        labels::use_fallback();
                        let why = mapped(&e).message;
                        m.labels_note = Some(format!(
                            "Showing built-in labels: vani labels could not be read ({why})"
                        ));
                    }
                }
                cx.notify();
            });
        })
    }

    /// Re-list (with stats and gaps while Insights shows them). A `quiet` list shows no progress: it
    /// is the reconcile after writes, over a page the owner is already working in.
    pub fn refresh(&mut self, quiet: bool, cx: &mut Context<Self>) -> Completion<()> {
        if self.labels_loaded {
            return self.list(quiet, cx);
        }
        let labels = self.load_labels(cx);
        run(cx, async move |this, cx| {
            labels.await;
            if let Ok(listed) = this.update(cx, |m, cx| m.list(quiet, cx)) {
                listed.await;
            }
        })
    }

    fn list(&mut self, quiet: bool, cx: &mut Context<Self>) -> Completion<()> {
        self.list_generation += 1;
        let generation = self.list_generation;
        let read_start = self.notes.save_clock;
        // A list starting now reads every write made so far: a reconcile still waiting is not needed.
        self.reconcile_generation += 1;
        // The list this one supersedes is stopped rather than left to run to its timeout; its
        // result (cancelled) is dropped by the generation check below.
        self.stop_list();
        let flag = Arc::new(CancelFlag::new());
        self.list_flag = Some(Arc::clone(&flag));
        if !quiet {
            self.loading = true;
            cx.notify();
        }
        let view = self.view;
        let options = JobsListOptions {
            query: self.query.clone(),
            sort: self.sort,
            filter: self.filter.clone(),
            cancellation: Some(Arc::clone(&flag)),
            ..Default::default()
        };
        let c = (self.client)(cx);
        // Stats and gaps chart fit, relevance and priority, which postings awaiting
        // triage have none of: vani refuses them, so they are not asked.
        let charts = (self.show_insights && view.is_ranked()).then(|| {
            let (c, query, filter, flag) = (
                c.clone(),
                self.query.clone(),
                self.filter.clone(),
                Arc::clone(&flag),
            );
            let (c2, query2, filter2, flag2) =
                (c.clone(), query.clone(), filter.clone(), flag.clone());
            let counted = blocking(cx, move || c.stats(view, &query, &filter, Some(&flag)));
            (
                counted,
                blocking(cx, move || c2.gaps(view, &query2, &filter2, Some(&flag2))),
            )
        });
        let listed = blocking(cx, move || c.list(view, options));
        run(cx, async move |this, cx| {
            let result = listed.await;
            let charts = match charts {
                Some((counted, gapped)) => Some((counted.await, gapped.await)),
                None => None,
            };
            let reported = this.update(cx, |m, cx| {
                if generation != m.list_generation {
                    return None; // a newer list superseded this one
                }
                cx.notify();
                m.loading = false;
                m.list_flag = None;
                // The newest list read every write: a write made while it ran stopped it (`apply_write`) or
                // started a newer one, so a list that lands here began after the last write.
                m.reconciling = false;
                let mut impressions = None;
                match result {
                    Ok(page) => {
                        // Only ranked roles were put in front of the owner to pass over; an
                        // unranked posting awaiting triage is not "seen and passed".
                        if view.is_ranked() {
                            let keys: Vec<_> = page
                                .jobs
                                .iter()
                                .take(JobsClient::IMPRESSION_ROWS)
                                .map(|j| j.key.clone())
                                .collect();
                            impressions = Some(keys);
                        }
                        m.set_page(page, &Source::Read(read_start));
                        m.page_loaded_at = Some(OffsetDateTime::now_utc());
                        m.error = None;
                    }
                    Err(e) => m.error = Some(mapped(&e).message),
                }
                if let Some((stats, gaps)) = charts {
                    // Charts over an older selection never sit under the error that says this one failed.
                    (m.stats, m.stats_error) = shown(stats);
                    (m.gaps, m.gaps_error) = shown(gaps);
                }
                impressions.map(|keys| m.report_impressions(keys, view, generation, cx))
            });
            if let Ok(Some(reported)) = reported {
                reported.await;
            }
        })
    }

    fn stop_list(&mut self) {
        if let Some(flag) = self.list_flag.take() {
            flag.set();
        }
    }

    /// Why the rows on screen could not be reported to `vani impressions log`;
    /// `None` when they were. Reporting is measurement only: a failure never blocks
    /// the list, and it is kept here rather than dropped.
    pub fn impressions_error(&self) -> Option<&str> {
        self.impressions_error.as_deref()
    }

    pub fn impressions_user_error(&self) -> Option<&UserFacingError> {
        self.impressions_user_error.as_ref()
    }

    /// Retries logging impressions for the current list if it has not been superseded.
    pub fn retry_impressions(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.retrying_impressions {
            return Completion::ready(());
        }
        let last = self
            .last_impressions
            .clone()
            .filter(|(_, _, g)| *g == self.list_generation);
        let Some((keys, view, generation)) = last else {
            self.dismiss_impressions_error(cx);
            return Completion::ready(());
        };
        self.retrying_impressions = true;
        let reported = self.report_impressions(keys, view, generation, cx);
        run(cx, async move |this, cx| {
            reported.await;
            let _ = this.update(cx, |m, _| m.retrying_impressions = false);
        })
    }

    /// Clears the impressions error banner.
    pub fn dismiss_impressions_error(&mut self, cx: &mut Context<Self>) {
        self.impressions_error = None;
        self.impressions_user_error = None;
        cx.notify();
    }

    /// Tells vani which rows the list put on screen (keys and positions only), so
    /// an unmarked job counts as seen-and-passed. One slate per view per day:
    /// refreshing again the same day logs only what is new.
    fn report_impressions(
        &mut self,
        keys: Vec<String>,
        view: JobView,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        self.last_impressions = Some((keys.clone(), view, generation));
        let c = (self.client)(cx);
        let work = blocking(cx, move || {
            let now = OffsetDateTime::now_utc();
            let slate = JobsClient::jobs_slate(view, now, local_offset(now));
            let options = ImpressionsOptions {
                section: view.raw_value().to_owned(),
                ..Default::default()
            };
            c.log_impressions(ImpressionSurface::Jobs, &slate, &keys, &options)
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.list_generation {
                    return;
                }
                let failed = result.err().map(|e| mapped(&e));
                m.impressions_error = failed.as_ref().map(|e| e.message.clone());
                m.impressions_user_error = failed;
                cx.notify();
            });
        })
    }

    // MARK: Saved searches

    /// The "Saved searches" section is open. It reads the watchlist when opened.
    pub fn show_searches(&self) -> bool {
        self.show_searches
    }

    pub fn set_show_searches(&mut self, on: bool, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.show_searches, on);
        cx.notify();
        if on && !was {
            self.reload_searches(cx);
        }
    }

    pub fn searches(&self) -> &[WatchlistEntry] {
        &self.searches
    }

    /// Why the watchlist could not be read; shown in place of the list, never as an empty list.
    pub fn searches_error(&self) -> Option<&str> {
        self.searches_error.as_deref()
    }

    pub fn searches_loading(&self) -> bool {
        self.searches_loading
    }

    pub fn reload_searches(&mut self, cx: &mut Context<Self>) {
        run(cx, async move |this, cx| {
            let _ = this.update(cx, |m, cx| m.refresh_searches(cx));
        });
    }

    /// Read `vani watchlist list --json`. A failure keeps the message and clears the list, so
    /// stale boards are not shown beside the reason they could not be refreshed.
    pub fn refresh_searches(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        self.searches_generation += 1;
        let generation = self.searches_generation;
        self.searches_loading = true;
        cx.notify();
        let c = (self.client)(cx);
        let work = blocking(cx, move || c.watchlist());
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.searches_generation {
                    return;
                }
                m.searches_loading = false;
                let (list, failed) = shown(result);
                m.searches = list.unwrap_or_default();
                m.searches_error = failed;
                cx.notify();
            });
        })
    }

    // MARK: The open posting

    fn load_detail(&mut self, cx: &mut Context<Self>) {
        self.detail_generation += 1;
        let generation = self.detail_generation;
        self.detail_error = None;
        cx.notify();
        let Some(key) = self.selection.clone() else {
            self.set_detail(None, &Source::Reply);
            return;
        };
        if self.detail.as_ref().is_some_and(|d| d.key != key) {
            self.set_detail(None, &Source::Reply);
        }
        let c = (self.client)(cx);
        let read_start = self.notes.save_clock;
        let work = blocking(cx, move || c.show(&key));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.detail_generation {
                    return;
                }
                match result {
                    Ok(job) => m.set_detail(Some(job), &Source::Read(read_start)),
                    Err(e) => m.detail_error = Some(mapped(&e).message),
                }
                cx.notify();
            });
        });
    }

    // MARK: Failures

    /// What Retry runs: a call to this model, as it is by then.
    fn retrying(
        cx: &Context<Self>,
        retry: impl Fn(&mut Self, &mut Context<Self>) -> Completion<()> + 'static,
    ) -> Option<Action> {
        let this = cx.weak_entity();
        Some(Rc::new(move |cx| {
            this.update(cx, &retry)
                .unwrap_or_else(|_| Completion::ready(()))
        }))
    }

    fn report_action_error(
        &mut self,
        error: &anyhow::Error,
        prefix: &str,
        on_retry: Option<Action>,
        cx: &mut Context<Self>,
    ) {
        let mut mapped = mapped(error);
        mapped.message.insert_str(0, prefix);
        self.present_action_error(mapped, None, on_retry, cx);
    }

    fn present_action_error(
        &mut self,
        mapped: UserFacingError,
        via: Option<&Entity<FeedbackCoordinator>>,
        on_retry: Option<Action>,
        cx: &mut Context<Self>,
    ) {
        let retry = on_retry.filter(|_| mapped.can_retry);
        self.action_error = Some(mapped.message.clone());
        self.action_user_error = Some(mapped.clone());
        self.action_retry = retry.clone();
        cx.notify();
        if let Some(feedback) = via.or(self.feedback.as_ref()).cloned() {
            let (this, message) = (cx.weak_entity(), mapped.message.clone());
            let dismiss = Rc::new(move |cx: &mut App| {
                let _ = this.update(cx, |m, cx| {
                    if m.action_error.as_deref() == Some(message.as_str()) {
                        m.clear_action_error(cx);
                    }
                });
            });
            present_error(&feedback, &mapped, "Jobs", retry, dismiss, cx);
        }
    }

    // MARK: Marks and stages

    /// Set (or, with `None`, clear) a job's mark. When the job leaves the current
    /// view, selection moves to the job that took its place, so a list can be
    /// worked through from the keyboard.
    pub fn set_mark(
        &mut self,
        key: &str,
        mark: Option<JobMark>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let key = key.to_owned();
        let generation = self.list_generation;
        let previous = self.listed(&key).and_then(Job::mark);
        let index = self.row_index(&key);
        let c = (self.client)(cx);
        let asked = key.clone();
        let work = blocking(cx, move || c.mark(&asked, mark));
        run(cx, async move |this, cx| {
            let result = work.await;
            let applied = this.update(cx, |m, cx| match result {
                Ok(reply) => Some(m.show_write(reply, cx)),
                Err(e) => {
                    let key = key.clone();
                    let retry = Self::retrying(cx, move |m, cx| {
                        if m.list_generation != generation
                            || m.listed(&key).and_then(Job::mark) != previous
                        {
                            return Completion::ready(());
                        }
                        m.set_mark(&key, mark, cx)
                    });
                    m.report_action_error(&e, "", retry, cx);
                    None
                }
            });
            let Ok(Some(applied)) = applied else { return };
            applied.await;
            let _ = this.update(cx, |m, cx| m.move_on(&key, index, cx));
        })
    }

    /// Toggle: marking a job with the mark it already has clears it.
    pub fn toggle(&mut self, job: &Job, mark: JobMark, cx: &mut Context<Self>) -> Completion<()> {
        let next = (job.mark() != Some(mark)).then_some(mark);
        self.set_mark(&job.key, next, cx)
    }

    /// Set the stage of an applied job, or with `None` set it back to plain applied. The job stays Applied, so
    /// it stays in its view and selection does not move.
    pub fn set_stage(
        &mut self,
        key: &str,
        stage: Option<JobStage>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let key = key.to_owned();
        let generation = self.list_generation;
        let previous = self.listed(&key).and_then(Job::stage);
        let c = (self.client)(cx);
        let asked = key.clone();
        let work = blocking(cx, move || c.stage(&asked, stage));
        run(cx, async move |this, cx| {
            let result = work.await;
            let applied = this.update(cx, |m, cx| match result {
                Ok(reply) => Some(m.show_write(reply, cx)),
                Err(e) => {
                    let retry = Self::retrying(cx, move |m, cx| {
                        if m.list_generation != generation
                            || m.listed(&key).and_then(Job::stage) != previous
                        {
                            return Completion::ready(());
                        }
                        m.set_stage(&key, stage, cx)
                    });
                    m.report_action_error(&e, "", retry, cx);
                    None
                }
            });
            if let Ok(Some(applied)) = applied {
                applied.await;
            }
        })
    }

    // MARK: Would you apply?

    pub fn would_apply(&self) -> &BTreeMap<String, JobsModelWouldApplyState> {
        &self.would_apply
    }

    /// Keys whose answer is being written, so a double tap sends one.
    pub fn would_apply_in_flight(&self) -> &BTreeSet<String> {
        &self.would_apply_in_flight
    }

    /// A maybe or a no waiting for its reason, by posting key: nothing is written until the owner
    /// picks one, says none, or cancels, as in the Audit tab.
    pub fn would_apply_pending(&self) -> &BTreeMap<String, AuditVerdict> {
        &self.would_apply_pending
    }

    /// A yes is written at once; a maybe or a no first asks what kept it from a yes.
    pub fn choose_would_apply(
        &mut self,
        key: &str,
        verdict: AuditVerdict,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        if self.would_apply.contains_key(key) || self.would_apply_in_flight.contains(key) {
            return Completion::ready(());
        }
        if !AuditReason::allowed(verdict) {
            return self.answer_would_apply(key, verdict, None, cx);
        }
        self.would_apply_pending.insert(key.to_owned(), verdict);
        cx.notify();
        Completion::ready(())
    }

    /// Writes the pending maybe or no with its reason, or with none.
    pub fn give_would_apply_reason(
        &mut self,
        key: &str,
        reason: Option<AuditReason>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let Some(verdict) = self.would_apply_pending.get(key).copied() else {
            return Completion::ready(());
        };
        let answered = self.answer_would_apply(key, verdict, reason, cx);
        let key = key.to_owned();
        run(cx, async move |this, cx| {
            answered.await;
            let _ = this.update(cx, |m, cx| {
                if m.would_apply.contains_key(&key) {
                    m.would_apply_pending.remove(&key);
                    cx.notify();
                }
            });
        })
    }

    /// Takes the pending verdict back; nothing was written.
    pub fn cancel_would_apply_reason(&mut self, key: &str, cx: &mut Context<Self>) {
        self.would_apply_pending.remove(key);
        cx.notify();
    }

    /// Record a one-tap verdict through `vani audit answer --shown`. A failure other than
    /// "already answered" goes to the same alert as a failed mark, and a pending reason stays.
    pub fn answer_would_apply(
        &mut self,
        key: &str,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        if self.would_apply.contains_key(key) || !self.would_apply_in_flight.insert(key.to_owned())
        {
            return Completion::ready(());
        }
        cx.notify();
        let key = key.to_owned();
        let c = AuditClient::new((self.client)(cx));
        let asked = key.clone();
        let work = blocking(cx, move || c.answer_shown(&asked, verdict, reason));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                m.would_apply_in_flight.remove(&key);
                cx.notify();
                match result {
                    Ok(_) => {
                        m.would_apply
                            .insert(key, JobsModelWouldApplyState::Answered(verdict));
                    }
                    Err(e) if AuditClient::is_already_answered(&e) => {
                        m.would_apply
                            .insert(key, JobsModelWouldApplyState::AlreadyAnswered);
                    }
                    Err(e) => {
                        let retry = Self::retrying(cx, move |m, cx| {
                            m.answer_would_apply(&key, verdict, reason, cx)
                        });
                        m.report_action_error(&e, "", retry, cx);
                    }
                }
            });
        })
    }

    // MARK: Placing a write

    /// A mark's or a stage's reply, put in the detail and the list.
    fn show_write(&mut self, reply: Job, cx: &mut Context<Self>) -> Completion<()> {
        if self.detail.as_ref().is_some_and(|d| d.key == reply.key) {
            self.set_detail(Some(self.merged(&reply)), &Source::Reply);
        }
        self.apply_write(&reply, false, cx)
    }

    /// Put a successful mark, stage or note write into the list. The page is patched from vani's reply
    /// at once when `JobsPage::patched` can place it, and re-listed quietly once the writes stop
    /// (`reconcile_delay`): the patch leaves the row's ranking, the company factor on its company's
    /// other rows, rows past the limit and exclusions as they were listed, and the re-list makes the
    /// page vani's own again. It re-lists at once and visibly instead when the patch cannot place the
    /// write, when a visible list is in flight (it may have read the marks before the write and would
    /// land over the patch), and while Insights is open (its charts are over the selection, and only
    /// vani can recount them).
    fn apply_write(
        &mut self,
        reply: &Job,
        own_note: bool,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        cx.notify();
        let next = self
            .page
            .as_ref()
            .and_then(|p| p.patched(reply, self.filter.min_relevance));
        let placed = next.is_some();
        if let Some(next) = next {
            self.set_page(
                next,
                &Source::Patch {
                    key: reply.key.clone(),
                    learns: !own_note,
                },
            );
        }
        if !placed || self.loading || (self.show_insights && self.view.is_ranked()) {
            return self.refresh(false, cx);
        }
        // A quiet list started before this write may have read the marks before it: stop it, so its
        // page does not land over the patch, and reconcile after this write instead.
        if self.list_flag.is_some() {
            self.list_generation += 1;
            self.stop_list();
        }
        self.schedule_reconcile(cx);
        Completion::ready(())
    }

    /// How long after the last write the quiet re-list starts, so a burst of writes costs one list.
    pub fn set_reconcile_delay(&mut self, delay: Duration) {
        self.reconcile_delay = delay;
    }

    /// A quiet re-list (one that shows no progress) is waiting or running.
    pub fn reconciling(&self) -> bool {
        self.reconciling
    }

    /// Re-list quietly `reconcile_delay` after the last write, unless another write or any list
    /// starts first (a list started after a write reads it).
    fn schedule_reconcile(&mut self, cx: &mut Context<Self>) {
        self.reconcile_generation += 1;
        let generation = self.reconcile_generation;
        self.reconciling = true;
        let delay = self.reconcile_delay;
        run(cx, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |m, cx| {
                if generation == m.reconcile_generation {
                    m.refresh(true, cx);
                }
            });
        });
    }

    /// A mark or note reply carries no description and no `resume` summary (only `jobs show` does); keep
    /// the ones already shown, so saving a job never turns its resumes into "no resume".
    fn merged(&self, reply: &Job) -> Job {
        let mut out = reply.clone();
        if let Some(detail) = &self.detail {
            if out.description.is_none() {
                out.description = detail.description.clone();
            }
            if out.resume().is_none() && detail.key == out.key {
                out.set_resume(detail.resume());
            }
        }
        out
    }

    // MARK: Exclusions

    /// Adds the job's company to the exclusions Settings edits, and saves them;
    /// the re-list then hides its unmarked roles, and the next run drops them.
    /// Selection moves on as it does when a mark takes a job out of the view.
    /// This one write always re-lists: which postings the exclusion hides is vani's
    /// matching (company names normalised, and the config's other exclusion lists),
    /// over postings this page does not hold.
    pub fn exclude_company(
        &mut self,
        job: &Job,
        exclusions: &Entity<ExclusionsModel>,
        feedback: Option<Entity<FeedbackCoordinator>>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let (job, exclusions) = (job.clone(), exclusions.clone());
        let index = self.row_index(&job.key);
        let added = exclusions.update(cx, |e, cx| {
            e.add(&job.company, ExclusionListsField::Companies, cx)
        });
        run(cx, async move |this, cx| {
            let problem = added.await;
            let refreshed = this.update(cx, |m, cx| {
                let Some(problem) = problem else {
                    return Some(m.refresh(false, cx));
                };
                let (job, exclusions, via) = (job.clone(), exclusions.clone(), feedback.clone());
                let retry = Self::retrying(cx, move |m, cx| {
                    m.exclude_company(&job, &exclusions, via.clone(), cx)
                });
                let error = UserFacingError::new(&problem, None, true, None);
                m.present_action_error(error, feedback.as_ref(), retry, cx);
                None
            });
            let Ok(Some(refreshed)) = refreshed else {
                return;
            };
            refreshed.await;
            let _ = this.update(cx, |m, cx| {
                m.move_on(&job.key, index, cx);
                let Some(feedback) = feedback.or_else(|| m.feedback.clone()) else {
                    return;
                };
                let company = job.company.clone();
                let undo = Self::retrying(cx, move |m, cx| {
                    m.unexclude_company(&company, &exclusions, cx)
                });
                if let Some(undo) = undo {
                    show_undo(
                        &feedback,
                        &format!("Excluded \u{201C}{}\u{201D}.", job.company),
                        undo,
                        cx,
                    );
                }
            });
        })
    }

    pub fn unexclude_company(
        &mut self,
        company: &str,
        exclusions: &Entity<ExclusionsModel>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let (company, exclusions) = (company.to_owned(), exclusions.clone());
        let removed = exclusions.update(cx, |e, cx| {
            e.remove(&company, ExclusionListsField::Companies, cx)
        });
        run(cx, async move |this, cx| {
            let problem = removed.await;
            let refreshed = this.update(cx, |m, cx| {
                let Some(problem) = problem else {
                    return Some(m.refresh(false, cx));
                };
                let retry = Self::retrying(cx, move |m, cx| {
                    m.unexclude_company(&company, &exclusions, cx)
                });
                m.present_action_error(
                    UserFacingError::new(&problem, None, true, None),
                    None,
                    retry,
                    cx,
                );
                None
            });
            if let Ok(Some(refreshed)) = refreshed {
                refreshed.await;
            }
        })
    }

    // MARK: Export

    /// An export is being written.
    pub fn exporting(&self) -> bool {
        self.exporting
    }

    /// The workbook the last export wrote and what it holds, shown as an alert.
    pub fn exported(&self) -> Option<&(PathBuf, String)> {
        self.exported.as_ref()
    }

    pub fn clear_exported(&mut self, cx: &mut Context<Self>) {
        self.exported = None;
        cx.notify();
    }

    /// Takes the single-flight flag for an export, including the alert and the save panel
    /// that follow the check. False when one is already in flight.
    pub fn begin_export(&mut self, cx: &mut Context<Self>) -> bool {
        if self.exporting {
            return false;
        }
        self.exporting = true;
        cx.notify();
        true
    }

    /// Releases the flag `begin_export` took. The menu stays disabled until this runs,
    /// which is after the panels return or the user cancels.
    pub fn end_export(&mut self, cx: &mut Context<Self>) {
        self.exporting = false;
        cx.notify();
    }

    /// What exporting `scope` of the list as it is viewed would write, written nowhere: how many of
    /// those roles an earlier export wrote. `None` when the check failed (`action_error` says why).
    ///
    /// A flight that already holds `exporting` keeps it. This method clears the flag only when it
    /// took the flag itself, so the alert and the save panel that follow a check are not left open
    /// to a second export.
    pub fn check_export(
        &mut self,
        scope: &JobsExportScope,
        on_retry: Option<Action>,
        cx: &mut Context<Self>,
    ) -> Completion<Option<JobsExport>> {
        let owns = self.begin_export(cx);
        let c = (self.client)(cx);
        let (view, query, sort, filter) = (
            self.view,
            self.query.clone(),
            self.sort,
            self.filter.clone(),
        );
        let scope = scope.clone();
        let work = blocking(cx, move || {
            c.export_check(view, &query, sort, &filter, &scope)
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            let checked = this.update(cx, |m, cx| {
                if owns {
                    m.end_export(cx);
                }
                result
                    .map_err(|e| m.report_action_error(&e, "Export failed: ", on_retry, cx))
                    .ok()
            });
            checked.ok().flatten()
        })
    }

    /// Write the list as it is viewed, sorted and filtered (its first N roles, or the roles `scope`
    /// names) to `to` as an Excel workbook. `already` is the owner's answer about roles exported
    /// before; `None` when the check found none, so vani refuses if one was exported meanwhile.
    ///
    /// Same flag rule as `check_export`: a caller that already began the flight keeps it until
    /// `end_export`.
    pub fn export(
        &mut self,
        scope: &JobsExportScope,
        to: PathBuf,
        already: Option<JobsAlreadyExported>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let owns = self.begin_export(cx);
        let c = (self.client)(cx);
        let view = self.view;
        let options = JobsExportOptions {
            query: self.query.clone(),
            sort: self.sort,
            filter: self.filter.clone(),
            already,
        };
        let (scope, asked, dest) = (scope.clone(), scope.clone(), to.clone());
        let work = blocking(cx, move || c.export(view, &asked, &dest, &options));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if owns {
                    m.end_export(cx);
                }
                match result {
                    Ok(reply) => {
                        let summary = reply.summary(&scope);
                        m.exported = Some((PathBuf::from(reply.path), summary));
                        cx.notify();
                    }
                    Err(e) => {
                        let retry = Self::retrying(cx, move |m, cx| {
                            m.export(&scope, to.clone(), already, cx)
                        });
                        m.report_action_error(&e, "Export failed: ", retry, cx);
                    }
                }
            });
        })
    }

    // MARK: Notes

    /// Notes typed in the detail pane and not yet saved, by job key. A draft is dropped once it is
    /// saved or typed back to the saved note; one that could not be saved stays, and the pane
    /// shows it again when the job is reopened.
    pub fn note_drafts(&self) -> &BTreeMap<String, String> {
        &self.notes.drafts
    }

    /// Whether any note draft is open (unsaved).
    pub fn has_note_drafts(&self) -> bool {
        !self.notes.drafts.is_empty()
    }

    fn prune_notes(&mut self) {
        let (index, detail) = (&self.page_index, &self.detail);
        self.notes.prune(|key| {
            index.by_key.contains_key(key) || detail.as_ref().is_some_and(|d| d.key == key)
        });
    }

    /// Keep what is typed in the note box for `key` as its draft (nothing when it equals the saved note).
    /// A blank box for a job whose stored note this app never read keeps no draft: saving it would
    /// clear a note nobody saw. Only an edit of a known note can clear it.
    pub fn edit_note(&mut self, key: &str, text: &str, cx: &mut Context<Self>) {
        self.notes.edit(key, text);
        cx.notify();
    }

    /// Save the draft for `key`, if it differs from the saved note and fits. One save per job at a time:
    /// a draft committed while a save of the same job is in flight is queued and saved, as it stands
    /// then, when that save ends (false is returned for the queued call). An oversized draft is kept,
    /// unsaved, for the pane to show.
    pub fn commit_note(&mut self, key: &str, cx: &mut Context<Self>) -> Completion<bool> {
        let Some(text) = self.notes.drafts.get(key).cloned() else {
            return Completion::ready(false);
        };
        let key = key.to_owned();
        if self.notes.saving.contains(&key) {
            self.notes.queued.insert(key);
            return Completion::ready(false);
        }
        let trimmed = text.trim();
        if self.notes.is_no_change(&key, trimmed) {
            self.notes.drafts.remove(&key);
            cx.notify();
            return Completion::ready(false);
        }
        if trimmed.len() > JobsClient::MAX_NOTE_BYTES {
            return Completion::ready(false);
        }
        self.notes.saving.insert(key.clone());
        let save = self.save_note(&key, &text, cx);
        run(cx, async move |this, cx| {
            let saved = save.await;
            let again = this.update(cx, |m, cx| {
                m.notes.saving.remove(&key);
                (m.notes.queued.remove(&key) && m.notes.drafts.contains_key(&key))
                    .then(|| m.commit_note(&key, cx))
            });
            match again {
                Ok(Some(again)) => again.await || saved,
                _ => saved,
            }
        })
    }

    /// Save every open note draft, waiting at most `timeout` (a save already in flight counts).
    /// Returns the keys whose drafts are still unsaved: a save that failed, an oversized draft, or one
    /// still running at the deadline. The caller must not discard those silently (the app asks at quit).
    pub fn flush_note_drafts(
        &mut self,
        timeout: Duration,
        cx: &mut Context<Self>,
    ) -> Completion<Vec<String>> {
        let deadline = cx.background_executor().now() + timeout;
        let keys: Vec<String> = self.notes.drafts.keys().cloned().collect();
        self.flush_outstanding.update(|n| n + keys.len());
        for key in keys {
            let commit = self.commit_note(&key, cx);
            let outstanding = Rc::clone(&self.flush_outstanding);
            run(cx, async move |_, _| {
                commit.await;
                outstanding.update(|n| n - 1);
            });
        }
        run(cx, async move |this, cx| {
            loop {
                let state = this.read_with(cx, |m, _| {
                    let saving = m.flush_outstanding.get() > 0 || !m.notes.saving.is_empty();
                    (saving, m.notes.drafts.keys().cloned().collect::<Vec<_>>())
                });
                let Ok((saving, unsaved)) = state else {
                    return Vec::new();
                };
                if !saving || cx.background_executor().now() >= deadline {
                    return unsaved;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            }
        })
    }

    pub fn save_note(&mut self, key: &str, text: &str, cx: &mut Context<Self>) -> Completion<bool> {
        let (key, trimmed) = (key.to_owned(), text.trim().to_owned());
        let c = (self.client)(cx);
        self.notes.began(&key, &trimmed);
        let (asked, note) = (key.clone(), trimmed.clone());
        let work = blocking(cx, move || c.note(&asked, &note));
        run(cx, async move |this, cx| {
            let result = work.await;
            let applied = this.update(cx, |m, cx| {
                cx.notify();
                m.notes.ended(&key);
                match result {
                    Ok(reply) => {
                        m.notes.confirmed_by_save(&key, &trimmed);
                        if m.detail.as_ref().is_some_and(|d| d.key == key) {
                            // The reply is no read of vani's state after the save, so it teaches nothing.
                            m.set_detail(Some(m.merged(&reply)), &Source::OwnReply(key.clone()));
                        }
                        Some(m.apply_write(&reply, true, cx))
                    }
                    Err(e) => {
                        // The text that failed to save is not lost: it is the draft again unless a newer one was typed.
                        m.notes.restore(&key, &trimmed);
                        let key = key.clone();
                        let retry = Self::retrying(cx, move |m, cx| {
                            m.notes.restore(&key, &trimmed);
                            let commit = m.commit_note(&key, cx);
                            run(cx, async move |_, _| {
                                commit.await;
                            })
                        });
                        m.report_action_error(&e, "", retry, cx);
                        None
                    }
                }
            });
            let Ok(Some(applied)) = applied else {
                return false;
            };
            applied.await;
            let _ = this.update(cx, |m, _| m.notes.finalizing.remove(&key));
            true
        })
    }
}

/// Re-lists, then re-reads the open posting if `open` says so.
fn refresh_then(
    this: &gpui_kit::WeakEntity<JobsModel>,
    cx: &mut App,
    open: impl FnOnce(&JobsModel) -> bool + 'static,
) -> Completion<()> {
    let this = this.clone();
    run_app(cx, async move |cx| {
        let Ok(refreshed) = this.update(cx, |m, cx| m.refresh(false, cx)) else {
            return;
        };
        refreshed.await;
        let _ = this.update(cx, |m, cx| {
            if open(m) {
                m.load_detail(cx);
            }
        });
    })
}

/// A reading to show, or why there is none.
fn shown<T>(result: anyhow::Result<T>) -> (Option<T>, Option<String>) {
    match result {
        Ok(value) => (Some(value), None),
        Err(e) => (None, Some(mapped(&e).message)),
    }
}

/// Where a posting put on screen came from, which says what it teaches about its note.
enum Source {
    /// A read that began at this tick of `Notes::save_clock`: it learns no note of a job saved since.
    Read(u64),
    /// A note save's own reply, being placed in the detail: the save already settled the record of this job.
    OwnReply(String),
    /// A write's reply patched into the page: the other rows are what the page already held,
    /// not a read, so only the written job (and not for a note save's own reply) is learned.
    Patch { key: String, learns: bool },
    /// A mark's or a stage's reply shown in the detail, which is as of now; or nothing shown.
    Reply,
}

/// The notes this app holds unsaved, and what it knows of the ones vani holds.
#[derive(Default)]
struct Notes {
    drafts: BTreeMap<String, String>,
    saving: BTreeSet<String>,
    /// Jobs whose draft was committed while a save of the same job was in flight; the save that is
    /// running saves the newest draft once it ends (latest wins).
    queued: BTreeSet<String>,
    /// The note vani holds for a job, as far as this app knows: read from the list or the detail, or
    /// confirmed by a save. Kept apart from the list, which loses a job that leaves the filter and
    /// lags behind a save in flight. A job with no entry has never been read (a blank draft for it
    /// is not a clear).
    confirmed: HashMap<String, String>,
    /// The text of the note save running for a job. A read that lands meanwhile may predate it, so
    /// it is ignored; the save's own reply settles the record.
    inflight: BTreeMap<String, String>,
    /// Jobs whose non-blank note a save confirmed and no read has shown since.
    by_save: BTreeSet<String>,
    /// Moves whenever a note save for a job starts or ends. A read of that job (the detail) records it
    /// when it starts and, if it moved by the time the read lands, the read may predate the save, so
    /// what it holds of the note is not learned (the same rule a list read follows through
    /// `apply_write`, which stops a list that started before a write).
    save_generation: BTreeMap<String, u64>,
    /// Ticks at every save start and end; `save_generation` holds the tick of a job's latest one, so a
    /// read that began at tick T predates a save of a job when that job's generation is above T.
    save_clock: u64,
    /// Ticks below this were forgotten by `prune`: a read that began before it cannot tell
    /// whether it predates a save, so it learns no note.
    prune_floor: u64,
    /// Jobs whose save succeeded and is still placing its reply and re-listing: a read landing meanwhile
    /// began before the save finished, so it learns nothing of that job.
    finalizing: BTreeSet<String>,
    /// Jobs whose note a read after the save reported blank while the save's confirmation still stood:
    /// the note is neither erased nor trusted, so no draft for it is dropped as "no change" (a commit
    /// sends it, and the write's reply settles it).
    unsettled: BTreeSet<String>,
}

impl Notes {
    fn learn(&mut self, job: &Job, source: &Source) {
        let key = &job.key;
        if self.inflight.contains_key(key) || self.finalizing.contains(key) {
            return;
        }
        let silent = match source {
            Source::OwnReply(own) => own == key,
            Source::Patch {
                key: written,
                learns,
            } => !(*learns && written == key),
            Source::Read(start) => {
                *start < self.prune_floor
                    || self
                        .save_generation
                        .get(key)
                        .is_some_and(|saved| saved > start)
            }
            Source::Reply => false,
        };
        if silent {
            return;
        }
        let note = job.note.as_deref().unwrap_or_default().trim();
        // A read with no note for a job whose non-blank note this app just confirmed by a save is no
        // evidence the note is gone: the resident reader's list can lag a write. A read that carries a
        // note ends that protection and is believed.
        if note.is_empty() && self.by_save.contains(key) {
            self.unsettled.insert(key.clone());
            return;
        }
        self.by_save.remove(key);
        self.unsettled.remove(key);
        self.confirmed.insert(key.clone(), note.to_owned());
    }

    /// Forgets the save bookkeeping of a job that is on neither the page nor the detail and has no draft
    /// or save in flight, so it does not grow with every job ever noted.
    fn prune(&mut self, on_screen: impl Fn(&str) -> bool) {
        let live = |key: &String| {
            on_screen(key)
                || self.drafts.contains_key(key)
                || self.saving.contains(key)
                || self.inflight.contains_key(key)
        };
        let held = self
            .save_generation
            .keys()
            .chain(&self.by_save)
            .chain(&self.unsettled);
        let gone: BTreeSet<String> = held.filter(|key| !live(key)).cloned().collect();
        if gone.is_empty() {
            return;
        }
        self.save_generation.retain(|key, _| !gone.contains(key));
        self.by_save.retain(|key| !gone.contains(key));
        self.unsettled.retain(|key| !gone.contains(key));
        self.prune_floor = self.save_clock;
    }

    /// The newest note state this app knows for `key`: the save in flight, else the confirmed note;
    /// `None` when the note was never read.
    fn known(&self, key: &str) -> Option<&str> {
        self.inflight
            .get(key)
            .or_else(|| self.confirmed.get(key))
            .map(String::as_str)
    }

    /// Whether a draft is no change from the newest known note. A blank draft is no change either
    /// when the stored note was never read: saving it would clear a note nobody saw.
    fn is_no_change(&self, key: &str, trimmed: &str) -> bool {
        !self.unsettled.contains(key) && trimmed == self.known(key).unwrap_or_default()
    }

    fn edit(&mut self, key: &str, text: &str) {
        let trimmed = text.trim();
        // While a save of this job runs, no draft is dropped as "no change": a draft equal to the text in
        // flight is the only copy of it if that save fails (save_note restores or keeps it, and clears it
        // once the save confirms).
        if !self.inflight.contains_key(key) && self.is_no_change(key, trimmed) {
            self.drafts.remove(key);
            return;
        }
        self.drafts.insert(key.to_owned(), text.to_owned());
        // Typed back to the confirmed note while a save of this job runs: an undo of that save, which
        // nothing else would send (the pane commits on blur, and this draft is no longer "unsaved"
        // to anyone who compares with the list). Saved, latest wins, when that save ends. Any other
        // text stays an open draft until it is committed, as flush_note_drafts reports.
        if self.saving.contains(key) && self.confirmed.get(key).is_some_and(|c| c == trimmed) {
            self.queued.insert(key.to_owned());
        }
    }

    fn tick(&mut self, key: &str) {
        self.save_clock += 1;
        self.save_generation.insert(key.to_owned(), self.save_clock);
    }

    fn began(&mut self, key: &str, trimmed: &str) {
        self.inflight.insert(key.to_owned(), trimmed.to_owned());
        self.tick(key);
        self.unsettled.remove(key);
    }

    fn ended(&mut self, key: &str) {
        self.inflight.remove(key);
        self.tick(key);
    }

    /// vani took `trimmed` as the note. `finalizing` holds the job until its reply is placed.
    fn confirmed_by_save(&mut self, key: &str, trimmed: &str) {
        self.confirmed.insert(key.to_owned(), trimmed.to_owned());
        self.unsettled.remove(key);
        self.finalizing.insert(key.to_owned());
        if trimmed.is_empty() {
            self.by_save.remove(key);
        } else {
            self.by_save.insert(key.to_owned());
        }
        if self.drafts.get(key).is_some_and(|d| d.trim() == trimmed) {
            self.drafts.remove(key);
        }
    }

    fn restore(&mut self, key: &str, trimmed: &str) {
        self.drafts
            .entry(key.to_owned())
            .or_insert_with(|| trimmed.to_owned());
    }
}

// MARK: - The export flight

/// What the Export menu asked for, before hide-duplicates is applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportMenuChoice {
    Top(usize),
    All,
    Selected(Vec<String>),
}

/// The scope an export sends. Hide-duplicates is client-side, so while it is on the file is the
/// rows on screen (`on_screen_keys`), never a server `Top` sized from the page's total. While it is off,
/// Top and All stay `Top`, which is the list the server already filtered.
pub struct OnScreenExport;

impl OnScreenExport {
    pub fn scope(
        hide_duplicates: bool,
        on_screen_keys: &[String],
        choice: ExportMenuChoice,
    ) -> JobsExportScope {
        let n = match choice {
            ExportMenuChoice::Selected(selected) => return JobsExportScope::Keys(selected),
            ExportMenuChoice::Top(n) => n,
            ExportMenuChoice::All => JobsClient::MAX_EXPORT_ROWS,
        };
        if hide_duplicates {
            JobsExportScope::Keys(on_screen_keys.iter().take(n).cloned().collect())
        } else {
            JobsExportScope::Top(n)
        }
    }

    /// The count the menu labels use. While hide-duplicates is on, that is the on-screen list.
    pub fn menu_total(hide_duplicates: bool, on_screen_count: usize, page_total: usize) -> usize {
        if hide_duplicates {
            on_screen_count
        } else {
            page_total
        }
    }
}

type AskAboutExported =
    Rc<dyn Fn(&JobsExportRepeatPrompt, &mut App) -> Completion<Option<JobsAlreadyExported>>>;
type AskWhereToExport = Rc<dyn Fn(&JobsExportScope, &mut App) -> Completion<Option<PathBuf>>>;

/// The alert and the save panel. Tests pass their own; the Jobs view has the app's.
#[derive(Clone)]
pub struct ExportPanels {
    /// Skip, include, or `None` for Cancel.
    pub ask: AskAboutExported,
    pub save: AskWhereToExport,
}

/// Check what the export would hold; when an earlier export wrote some of those roles, ask whether
/// to skip them or write them again; then ask where to save, and export. `exporting` stays set
/// from before the check until this returns, including while the alert and the save panel are open,
/// so a second export does not start. Cancel releases it.
pub fn export_jobs(
    jobs: &Entity<JobsModel>,
    scope: JobsExportScope,
    panels: ExportPanels,
    cx: &mut App,
) -> Completion<()> {
    let jobs = jobs.clone();
    run_app(cx, async move |cx| {
        if !jobs.update(cx, |m, cx| m.begin_export(cx)) {
            return;
        }
        fly(&jobs, scope, panels, cx).await;
        jobs.update(cx, |m, cx| m.end_export(cx));
    })
}

async fn fly(
    jobs: &Entity<JobsModel>,
    scope: JobsExportScope,
    panels: ExportPanels,
    cx: &mut gpui_kit::AsyncApp,
) -> Option<()> {
    let retry: Action = {
        let (jobs, scope, panels) = (jobs.downgrade(), scope.clone(), panels.clone());
        Rc::new(move |cx| match jobs.upgrade() {
            Some(jobs) => export_jobs(&jobs, scope.clone(), panels.clone(), cx),
            None => Completion::ready(()),
        })
    };
    let check = jobs
        .update(cx, |m, cx| m.check_export(&scope, Some(retry), cx))
        .await?;
    let offset = local_offset(OffsetDateTime::now_utc());
    let already = match check.repeat_prompt(&scope, offset) {
        Some(prompt) => Some(cx.update(|cx| (panels.ask)(&prompt, cx)).await?),
        None => None,
    };
    let to = cx.update(|cx| (panels.save)(&scope, cx)).await?;
    jobs.update(cx, |m, cx| m.export(&scope, to, already, cx))
        .await;
    Some(())
}

#[cfg(test)]
mod tests;
