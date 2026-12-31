use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui_kit::{App, Context, Entity, Task};
use time::OffsetDateTime;
use vani_kit::app_group::home_directory;
use vani_kit::demo_mode::DemoMode;
use vani_kit::manual_run::{ManualRunLauncher, ManualRunOptions, RunSheet, RunSheetSource};
use vani_kit::pipeline::{
    PipelineClient, PipelineHealth, PipelineStatus, PipelineStatusLastRunState,
    PipelineStatusLastRunTrigger,
};
use vani_kit::preferences::Preferences;
use vani_kit::run_notice::RunAnnouncer;
use vani_kit::vani_process::{self, LaunchedJob};

use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{
    Completion, Ending, Inbox, SettingsWriter, announce, blocking, mapped, run,
};

/// State for the Pipeline tab: the last `vani status --json`, re-read on a
/// timer while the app runs and on demand. Each read is also offered to the
/// announcer, which posts a finished run's notification once. A read is local files only (no
/// network, no key), so polling it costs nothing.
///
/// Any run the status shows as going, including the daemon's daily run, is
/// re-read every few seconds so the live portal moves. A run this app just
/// started is followed the same way without waiting out the rest of a minute
/// sleep. While the daemon holds the ledger, Run Now asks it (`vani run-request`)
/// instead of starting `vani run-once`.
pub struct PipelineModel {
    status: Option<PipelineStatus>,
    error: Option<String>,
    loading: bool,
    checked_at: Option<OffsetDateTime>,
    manual_run: Option<Arc<LaunchedJob>>,
    starting_run: bool,
    run_error: Option<String>,
    run_unverified: Option<String>,
    /// When the run behind `run_unverified` started; the record that clears it starts at or after this.
    run_unverified_since: Option<OffsetDateTime>,
    last_log: Option<PathBuf>,
    requested_at: Option<OffsetDateTime>,
    run_sheet: Option<RunSheet>,
    failure_copy: PipelineModelFailureCopy,
    client: Rc<dyn Fn(&App) -> PipelineClient>,
    launcher: Rc<dyn Fn(&App) -> Option<ManualRunLauncher>>,
    /// Announces each finished run once (RunNotice); `None` posts nothing.
    announcer: Option<Arc<Mutex<RunAnnouncer>>>,
    pub feedback: Option<Entity<FeedbackCoordinator>>,
    defaults: SettingsWriter,
    saved_options: ManualRunOptions,
    generation: u64,
    /// Callers whose read was superseded, waiting for the newer read that owns the result.
    settle_waiters: Vec<Ending<PipelineModelReadOutcome>>,
    /// The newest read that has landed, and what it came to.
    landed: Option<(u64, PipelineModelReadOutcome)>,
    watch_task: Option<Task<()>>,
    /// True while `follow` is the fast reader. `poll` skips its own read then, so a
    /// run this app started is not asked of vani twice.
    following: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineModelFailureCopy {
    Idle,
    Copying,
    /// The report is on the pasteboard.
    Copied,
    /// Nothing was copied, and why (vani too old, timed out, empty reply).
    Failed(String),
}

/// What a status read came to: it replaced `status`, it failed (the old status stays), or a
/// newer read started first and owns the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipelineModelReadOutcome {
    Applied,
    Failed,
    Superseded,
}

/// `PipelineModel::new`'s defaulted arguments.
pub struct PipelineModelOptions {
    pub launcher: Rc<dyn Fn(&App) -> Option<ManualRunLauncher>>,
    pub announcer: Option<RunAnnouncer>,
    pub feedback: Option<Entity<FeedbackCoordinator>>,
}

impl Default for PipelineModelOptions {
    fn default() -> Self {
        Self {
            launcher: Rc::new(|_| None),
            announcer: None,
            feedback: None,
        }
    }
}

impl PipelineModel {
    /// How often the app re-reads while it is open and nothing is running.
    pub const POLL_INTERVAL: Duration = Duration::from_secs(60);
    /// How often it re-reads while a run is going or a request is waiting.
    pub const RUNNING_POLL_INTERVAL: Duration = Duration::from_secs(3);
    /// Where the last run's options are kept between launches.
    pub const OPTIONS_KEY: &'static str = "pipeline.manualRunOptions";
    /// How far a run record's start may precede the request's time and still
    /// be its run (the two times are written by one clock, to the millisecond).
    pub const REQUEST_SLACK: Duration = Duration::from_secs(1);
    /// The same for a run this app started itself.
    const START_SLACK: Duration = Duration::from_secs(2);

    /// The gap before the next status read. A run that is already going, one
    /// this app is starting, or a request waiting on the daemon, is short.
    /// The minute wait is only for a quiet app.
    pub fn status_poll_interval(
        run_in_progress: bool,
        waiting_for_daemon: bool,
        starting_run: bool,
    ) -> Duration {
        if run_in_progress || waiting_for_daemon || starting_run {
            Self::RUNNING_POLL_INTERVAL
        } else {
            Self::POLL_INTERVAL
        }
    }

    pub fn new(
        client: Rc<dyn Fn(&App) -> PipelineClient>,
        defaults: Preferences,
        options: PipelineModelOptions,
    ) -> Self {
        let stored = defaults.value(Self::OPTIONS_KEY);
        Self {
            status: None,
            error: None,
            loading: false,
            checked_at: None,
            manual_run: None,
            starting_run: false,
            run_error: None,
            run_unverified: None,
            run_unverified_since: None,
            last_log: None,
            requested_at: None,
            run_sheet: None,
            failure_copy: PipelineModelFailureCopy::Idle,
            client,
            launcher: options.launcher,
            announcer: options.announcer.map(|a| Arc::new(Mutex::new(a))),
            feedback: options.feedback,
            defaults: SettingsWriter::new(defaults),
            saved_options: stored
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
            generation: 0,
            settle_waiters: Vec::new(),
            landed: None,
            watch_task: None,
            following: false,
        }
    }

    pub fn status(&self) -> Option<&PipelineStatus> {
        self.status.as_ref()
    }

    /// Why vani could not answer at all (distinct from a section it could not read).
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn checked_at(&self) -> Option<OffsetDateTime> {
        self.checked_at
    }

    /// The run this app started, while this app has it.
    pub fn manual_run(&self) -> Option<&Arc<LaunchedJob>> {
        self.manual_run.as_ref()
    }

    /// Getting the keys and starting vani (a Keychain prompt can hold it).
    pub fn starting_run(&self) -> bool {
        self.starting_run
    }

    /// Why the last manual run could not start, or ended before vani recorded it.
    pub fn run_error(&self) -> Option<&str> {
        self.run_error.as_deref()
    }

    /// A manual run this app started ended with an error, and vani's record of it could not be
    /// read afterwards (the status read failed), so whether vani ever
    /// recorded it is not known. That is not "could not start": the run may well have started.
    /// Cleared when the next run starts, or when a status read shows the run's record.
    pub fn run_unverified(&self) -> Option<&str> {
        self.run_unverified.as_deref()
    }

    /// The log of the last run this app started.
    pub fn last_log(&self) -> Option<&Path> {
        self.last_log.as_deref()
    }

    /// When this app asked the daemon for a run that has not started yet.
    pub fn requested_at(&self) -> Option<OffsetDateTime> {
        self.requested_at
    }

    /// The Run Now sheet, when it is open. Triage now and
    /// Run Now are different sources: only a Run Now confirmation is kept.
    pub fn run_sheet(&self) -> Option<&RunSheet> {
        self.run_sheet.as_ref()
    }

    pub fn dismiss_run_sheet(&mut self, cx: &mut Context<Self>) {
        self.run_sheet = None;
        cx.notify();
    }

    /// Where Copy failures stands: vani words the report, so copying is a call to it.
    pub fn failure_copy(&self) -> &PipelineModelFailureCopy {
        &self.failure_copy
    }

    /// The overall state for the sidebar: a vani that cannot answer is a problem.
    pub fn health(&self) -> Option<PipelineHealth> {
        if self.error.is_some() {
            return Some(PipelineHealth::Problem);
        }
        self.status
            .as_ref()
            .map(|s| s.health(OffsetDateTime::now_utc()))
    }

    /// A run is going: the one this app started, or any the run record shows.
    pub fn run_in_progress(&self) -> bool {
        self.manual_run.as_ref().is_some_and(|job| job.is_running())
            || self
                .status
                .as_ref()
                .is_some_and(|s| s.last_run.state == PipelineStatusLastRunState::Running)
    }

    /// A daemon holds the ledger: Run Now asks it rather than start run-once.
    pub fn daemon_running(&self) -> bool {
        self.status
            .as_ref()
            .and_then(|s| s.daemon.as_ref())
            .is_some_and(|d| d.running)
    }

    /// This app's run request is waiting for the daemon to pick it up.
    pub fn waiting_for_daemon(&self) -> bool {
        self.requested_at.is_some()
    }

    /// Why Run Now is off, or `None` when a run can start.
    pub fn run_blocker(&self) -> Option<&'static str> {
        if self.starting_run {
            return Some("A run is starting.");
        }
        if self.waiting_for_daemon() {
            return Some("Your run is waiting for the daemon.");
        }
        if self.run_in_progress() {
            return Some("A run is going.");
        }
        let Some(status) = &self.status else {
            return Some("Vani has not reported its status yet.");
        };
        if status
            .run_request
            .as_ref()
            .is_some_and(|r| r.pending && !r.stale)
        {
            return Some("A run request is already waiting for the daemon.");
        }
        None
    }

    /// The options the last manual run used, or none.
    pub fn saved_options(&self) -> &ManualRunOptions {
        &self.saved_options
    }

    /// `interactive` is a Refresh the user asked for: it shows the spinner.
    /// The timer passes false, so a run that is re-read every few seconds
    /// does not flash the button.
    pub fn refresh(
        &mut self,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Completion<PipelineModelReadOutcome> {
        self.generation += 1;
        let generation = self.generation;
        if interactive {
            self.loading = true;
            cx.notify();
        }
        let c = (self.client)(cx);
        let work = blocking(cx, move || c.status());
        run(cx, async move |this, cx| {
            let result = work.await;
            let landed = this.update(cx, |m, cx| {
                if generation != m.generation {
                    return (PipelineModelReadOutcome::Superseded, None); // a newer read superseded this one
                }
                let (outcome, announced) = m.apply(result, interactive, cx);
                m.landed = Some((generation, outcome));
                for waiter in m.settle_waiters.drain(..) {
                    waiter.finish(outcome);
                }
                (outcome, announced)
            });
            let Ok((outcome, announced)) = landed else {
                return PipelineModelReadOutcome::Superseded;
            };
            // Waited for, so a run is offered to the announcer before the next read's is.
            if let Some(announced) = announced {
                announced.await;
            }
            outcome
        })
    }

    /// The result of the newest read, once it lands. For a caller whose own read was superseded:
    /// the newer read started after it, so its answer is as fresh as the caller needed. Reads can land out
    /// of order, so the newer one may be in already; waiting then would last until some later read.
    fn newest_read(&mut self) -> Completion<PipelineModelReadOutcome> {
        if let Some((generation, outcome)) = self.landed
            && generation == self.generation
        {
            return Completion::ready(outcome);
        }
        let (read, waiter) = Completion::pending();
        self.settle_waiters.push(waiter);
        read
    }

    /// Shows a read, and hands it to the announcer, whose files and lock are not the UI thread's to wait for.
    fn apply(
        &mut self,
        result: anyhow::Result<PipelineStatus>,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> (PipelineModelReadOutcome, Option<Task<()>>) {
        self.loading = false;
        self.checked_at = Some(OffsetDateTime::now_utc());
        cx.notify();
        let announcer = self.announcer.clone();
        let with = move |tell: Box<dyn FnOnce(&mut RunAnnouncer) + Send>, cx: &App| {
            let announcer = announcer?;
            Some(blocking(cx, move || {
                tell(&mut announcer.lock().unwrap_or_else(PoisonError::into_inner))
            }))
        };
        match result {
            Ok(status) => {
                self.error = None;
                self.settle_request(&status, cx);
                let started = status.last_run.started_at;
                if self
                    .run_unverified_since
                    .is_some_and(|since| started.is_some_and(|s| s >= since - Self::START_SLACK))
                {
                    // The record is readable now: the Last run section reports the run.
                    self.run_unverified = None;
                    self.run_unverified_since = None;
                }
                let (last_run, state_dir) = (status.last_run.clone(), status.state_dir.clone());
                self.status = Some(status);
                let announced = with(
                    Box::new(move |a| {
                        drop(a.consider(&last_run, &state_dir, OffsetDateTime::now_utc()))
                    }),
                    cx,
                );
                if interactive {
                    self.announce("Pipeline status refreshed.", cx);
                }
                (PipelineModelReadOutcome::Applied, announced)
            }
            Err(e) => {
                // Keep the last good status on screen, marked stale by the error banner.
                let message = mapped(&e).message;
                self.error = Some(message.clone());
                if interactive {
                    self.announce(&message, cx);
                }
                (
                    PipelineModelReadOutcome::Failed,
                    with(Box::new(move |a| a.unreadable(&message)), cx),
                )
            }
        }
    }

    /// Ask vani for the latest run's failure report (`vani runs failures`) and hand
    /// its text to `write`, the pasteboard. The call is bounded by the client's
    /// timeout; when it fails nothing is written and `failure_copy` says why, so the
    /// pasteboard never gets an empty or half report.
    pub fn copy_failures(
        &mut self,
        write: impl FnOnce(&str, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        if self.failure_copy == PipelineModelFailureCopy::Copying {
            return Completion::ready(());
        }
        self.failure_copy = PipelineModelFailureCopy::Copying;
        cx.notify();
        let c = (self.client)(cx);
        let work = blocking(cx, move || c.failure_report());
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                match result {
                    Ok(report) => {
                        write(&report.text, cx);
                        m.failure_copy = PipelineModelFailureCopy::Copied;
                        m.announce("Copied failure report.", cx);
                    }
                    Err(e) => {
                        let message =
                            format!("Could not copy the failures: {}", mapped(&e).message);
                        m.announce(&message, cx);
                        m.failure_copy = PipelineModelFailureCopy::Failed(message);
                    }
                }
                cx.notify();
            });
        })
    }

    /// Forget a copy's outcome (the checkmark times out; a failure is dismissed).
    pub fn reset_failure_copy(&mut self, cx: &mut Context<Self>) {
        if self.failure_copy != PipelineModelFailureCopy::Copying {
            self.failure_copy = PipelineModelFailureCopy::Idle;
            cx.notify();
        }
    }

    /// Re-read until the task is dropped (the app owns it, so the poll
    /// runs with the window closed). A run the status already shows as going
    /// is read on the short interval; `follow` covers the minute of sleep
    /// still left when this app itself starts one.
    #[must_use = "the poll ends when its task is dropped"]
    pub fn poll(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(read) =
                    this.update(cx, |m, cx| (!m.following).then(|| m.refresh(false, cx)))
                else {
                    return;
                };
                if let Some(read) = read {
                    read.await;
                }
                let Ok(wait) = this.read_with(cx, |m, _| {
                    Self::status_poll_interval(
                        m.run_in_progress(),
                        m.waiting_for_daemon(),
                        m.starting_run,
                    )
                }) else {
                    return;
                };
                cx.background_executor().timer(wait).await;
            }
        })
    }

    /// Offer these options from Triage now. A run that cannot start is not
    /// offered. Confirming that sheet does not keep the choices.
    pub fn propose_run(&mut self, options: ManualRunOptions, cx: &mut Context<Self>) {
        self.open_sheet(options, RunSheetSource::TriageNow, cx);
    }

    /// Offer the remembered options from Run Now. Confirming that sheet keeps
    /// the choices. A run that cannot start is not offered.
    pub fn open_run_now(&mut self, cx: &mut Context<Self>) {
        self.open_sheet(self.saved_options.clone(), RunSheetSource::RunNow, cx);
    }

    fn open_sheet(
        &mut self,
        options: ManualRunOptions,
        source: RunSheetSource,
        cx: &mut Context<Self>,
    ) {
        if self.run_blocker().is_none() {
            self.run_sheet = Some(RunSheet::new(options, source));
            cx.notify();
        }
    }

    /// Start `vani run-once` with these options, or, while the daemon runs,
    /// ask it for the run. vani refuses a run-once while another holds the
    /// ledger; that refusal, like a refused request, reaches `run_error`.
    /// `remember` is false for a sheet Triage now opened, so a refused start
    /// leaves the options Run Now will offer next time.
    pub fn start_run(
        &mut self,
        options: ManualRunOptions,
        remember: bool,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        if let Some(blocker) = self.run_blocker() {
            self.set_run_error(blocker, cx);
            return Completion::ready(());
        }
        let Some(state_dir) = self
            .status
            .as_ref()
            .map(|s| s.state_dir.clone())
            .filter(|d| !d.is_empty())
        else {
            self.set_run_error("Vani has not reported its state folder yet.", cx);
            return Completion::ready(());
        };
        self.run_error = None;
        self.run_unverified = None;
        self.run_unverified_since = None;
        // The status this app holds can predate a daemon that has just started
        // or stopped (the app relaunched beside a restarting schedule agent):
        // run-once chosen on it is refused while the daemon holds the ledger,
        // and run-request asks a daemon that is gone. Read it again so the
        // choice follows the daemon as it is now; a read that fails keeps the
        // last good status, and a run that started meanwhile blocks this one.
        self.starting_run = true;
        let read = self.refresh(false, cx);
        cx.notify();
        run(cx, async move |this, cx| {
            if read.await == PipelineModelReadOutcome::Superseded {
                let Ok(newest) = this.update(cx, |m, _| m.newest_read()) else {
                    return;
                };
                newest.await;
            }
            let started = this.update(cx, |m, cx| {
                m.starting_run = false;
                cx.notify();
                if let Some(blocker) = m.run_blocker() {
                    m.set_run_error(blocker, cx);
                    return None;
                }
                Some(if m.daemon_running() {
                    m.request_run(options, remember, cx)
                } else {
                    m.launch(options, state_dir, remember, cx)
                })
            });
            if let Ok(Some(started)) = started {
                started.await;
            }
        })
    }

    fn launch(
        &mut self,
        options: ManualRunOptions,
        state_dir: String,
        remember: bool,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let Some(launcher) = (self.launcher)(cx) else {
            self.set_run_error("This copy of the app cannot start vani.", cx);
            return Completion::ready(());
        };
        self.starting_run = true;
        self.store_options(&options, remember, cx);
        // Kept until it is asked for, so an exit that lands before `manual_run` is set is not missed.
        let exits: Inbox<i32> = Inbox::default();
        let exited = exits.clone();
        let work = blocking(cx, move || {
            launcher.start(&options, &state_dir, Arc::new(move |code| exited.put(code)))
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            let ended = this.update(cx, |m, cx| {
                m.starting_run = false;
                cx.notify();
                let job = match result {
                    Ok(job) => job,
                    Err(e) => {
                        m.set_run_error(&mapped(&e).message, cx);
                        return None;
                    }
                };
                m.manual_run = Some(Arc::clone(&job));
                m.last_log = Some(job.log.clone());
                if let Some(code) = job.exit_status() {
                    return Some(m.run_exited(code, job, cx));
                }
                m.announce("Manual pipeline run started.", cx);
                m.follow(cx);
                run(cx, async move |this, cx| {
                    let code = exits.next().await;
                    if let Ok(ended) = this.update(cx, |m, cx| m.run_exited(code, job, cx)) {
                        ended.await;
                    }
                });
                None
            });
            if let Ok(Some(ended)) = ended {
                ended.await;
            }
        })
    }

    /// SIGTERM to the run this app started; vani records it as cancelled.
    /// A run started elsewhere (the daemon, a shell) is never signalled, nor
    /// is one this app asked the daemon for.
    pub fn stop_run(&self) {
        if let Some(job) = &self.manual_run {
            job.stop();
        }
    }

    /// Keep choices for the next Run Now. A Triage now confirmation passes
    /// false, including when vani then refuses the run.
    fn store_options(&mut self, options: &ManualRunOptions, remember: bool, cx: &App) {
        if remember && let Ok(value) = serde_json::to_value(options) {
            self.saved_options = options.clone();
            self.defaults.set(Self::OPTIONS_KEY, Some(value), cx);
        }
    }

    /// Ask the daemon for the run (`vani run-request`), then follow it.
    fn request_run(
        &mut self,
        options: ManualRunOptions,
        remember: bool,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        self.starting_run = true;
        self.store_options(&options, remember, cx);
        let c = (self.client)(cx);
        let work = blocking(cx, move || c.request_run(&options));
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                m.starting_run = false;
                cx.notify();
                match result {
                    Ok(reply) => {
                        m.requested_at = Some(reply.requested_at);
                        m.announce("Requested a pipeline run from the daemon.", cx);
                        m.follow(cx);
                    }
                    Err(e) => m.set_run_error(&mapped(&e).message, cx),
                }
            });
        })
    }

    /// Settle this app's pending request against a fresh status: picked up
    /// (a manual run recorded since it was made), still waiting, or gone
    /// without a run (the daemon dropped it). A daemon that is down while the
    /// request is still pending is still waiting. A restart (the app was
    /// replaced, or the schedule agent stopped) leaves the request for up to
    /// an hour, and the next daemon runs it. Treating that gap as a failed
    /// start would show "could not start" and stop watching a run that then
    /// starts.
    fn settle_request(&mut self, status: &PipelineStatus, cx: &mut Context<Self>) {
        let Some(at) = self.requested_at else { return };
        if status.last_run.trigger == Some(PipelineStatusLastRunTrigger::Manual)
            && status
                .last_run
                .started_at
                .is_some_and(|started| started >= at - Self::REQUEST_SLACK)
        {
            self.requested_at = None; // the run record follows it from here
            return;
        }
        let mine = |d: Option<OffsetDateTime>| {
            d.is_some_and(|d| (d - at).unsigned_abs() <= Self::REQUEST_SLACK)
        };
        if let Some(request) = &status.run_request {
            if request.claimed && mine(request.claimed_requested_at) {
                return; // the daemon is starting it: the record comes next
            }
            if request.pending && mine(request.requested_at) {
                if request.stale {
                    self.set_run_error(
                        "The daemon did not pick up your run within an hour, so it will not run. Ask again.",
                        cx,
                    );
                    self.requested_at = None;
                }
                return;
            }
        }
        self.set_run_error(
            "The daemon dropped your run request without running it; its log (vani.err.log) says why.",
            cx,
        );
        self.requested_at = None;
    }

    /// Re-read every few seconds while a run is going or a request waits,
    /// then once more. Started when this app asks for a run, so the read
    /// does not wait out whatever is left of `poll`'s minute.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.following = true;
        // Replacing the task ends the follower before it, so only the newest one clears `following`.
        self.watch_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            loop {
                let Ok(read) = this.update(cx, |m, cx| m.refresh(false, cx)) else {
                    return;
                };
                read.await;
                let Ok(over) =
                    this.read_with(cx, |m, _| !m.run_in_progress() && !m.waiting_for_daemon())
                else {
                    return;
                };
                if over {
                    break;
                }
                cx.background_executor()
                    .timer(Self::RUNNING_POLL_INTERVAL)
                    .await;
            }
            let _ = this.update(cx, |m, _| m.following = false);
        }));
    }

    /// The run this app started has exited; called once per job. A non-zero exit whose run vani never
    /// recorded (it was refused before it began) is reported here; a run that
    /// was recorded reports itself in the Last run section.
    fn run_exited(
        &mut self,
        code: i32,
        job: Arc<LaunchedJob>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        // Re-read before letting go of the job, so the tab never shows the
        // record from before the run as this run's outcome.
        let first = self.refresh(false, cx);
        run(cx, async move |this, cx| {
            let mut read = first.await;
            // A read a newer one superseded left the old status in place. That is not a failed read:
            // a newer read started, so take its result rather than give up or start another.
            while read == PipelineModelReadOutcome::Superseded {
                let Ok(newest) = this.update(cx, |m, _| m.newest_read()) else {
                    return;
                };
                read = newest.await;
            }
            let recorded = this.read_with(cx, |m, _| {
                let started = m.status.as_ref().and_then(|s| s.last_run.started_at);
                started.is_some_and(|s| s >= job.started_at - Self::START_SLACK)
            });
            let Ok(recorded) = recorded else { return };
            let why = if code != 0 && !recorded {
                let log = job.log.clone();
                let said = cx
                    .background_executor()
                    .spawn(vani_kit::blocking_work::value(move || {
                        vani_process::last_vani_line(&log, 300)
                    }));
                Some(said.await.unwrap_or_else(|| {
                    let home = home_directory();
                    let log = DemoMode::shown(
                        &job.log.to_string_lossy(),
                        DemoMode::root(),
                        &home.to_string_lossy(),
                    );
                    format!("vani run-once exited {code}; see {log}")
                }))
            } else {
                None
            };
            let _ = this.update(cx, |m, cx| {
                match why {
                    Some(why) if read == PipelineModelReadOutcome::Applied => {
                        m.set_run_error(&why, cx)
                    }
                    Some(why) => {
                        // The old status says nothing about this run: it may have been recorded after
                        // it. Do not call it a run that could not start.
                        m.announce(&why, cx);
                        m.run_unverified = Some(why);
                        m.run_unverified_since = Some(job.started_at);
                    }
                    None => {
                        let state = m.status.as_ref().map(|s| s.last_run.state);
                        m.announce(
                            if state == Some(PipelineStatusLastRunState::Cancelled) {
                                "Manual pipeline run cancelled."
                            } else {
                                "Manual pipeline run finished."
                            },
                            cx,
                        );
                    }
                }
                m.manual_run = None;
                cx.notify();
            });
        })
    }

    fn set_run_error(&mut self, message: &str, cx: &mut Context<Self>) {
        self.run_error = Some(message.to_owned());
        cx.notify();
        self.announce(message, cx);
    }

    fn announce(&self, message: &str, cx: &mut Context<Self>) {
        announce(self.feedback.as_ref(), message, cx);
    }
}

#[cfg(test)]
mod tests;
