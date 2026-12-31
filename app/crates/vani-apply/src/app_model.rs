//! The app's view of the shared answer bank, the draft settings, and the browsers.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use gpui_kit::{App, Context, Entity, Task};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use vani_kit::agent::{self, XPCAgentClient};
use vani_kit::agent_launch::AgentLaunch;
use vani_kit::audit::AuditClient;
use vani_kit::bank::{Answer, Bank, FieldKind, MAX_BANK_BYTES, Settings, iso_now};
use vani_kit::bank_store::{
    ActivityEntry, ActivityEntryEvent, BankStore, BankStoreActivityStamp,
    BankStoreBackupNotRemoved, BankStoreBankStamp, PathProbeLeaf, ReplaceResult, Snapshot, Source,
    leaf,
};
use vani_kit::bank_validator::{BankError, validate_json};
use vani_kit::chrome_connector::{ChromeConnector, ChromeConnectorBrowser, ChromeConnectorStatus};
use vani_kit::contacts::{
    self, ContactsClient, ContactsRunning as _, JarvisLocation, JarvisLocationState,
};
use vani_kit::cover_letter::CoverLetterClient;
use vani_kit::dedup::{self, DedupCluster, DedupMergePlan};
use vani_kit::demo_mode;
use vani_kit::distribution_channel::DistributionChannel;
use vani_kit::doctor::DoctorClient;
use vani_kit::draft_settings::{DraftSettings, DraftSettingsJobsClientOptions};
use vani_kit::drafting::{self, DraftReply, DraftRequest, DraftRunner, DraftRunnerKeySource};
use vani_kit::editing;
use vani_kit::jobs::JobsClient;
use vani_kit::manual_run::ManualRunLauncher;
use vani_kit::pipeline::{PipelineClient, PipelineStatusDaemon};
use vani_kit::preferences::Preferences;
use vani_kit::resume_studio::{ResumeStudioClient, ResumeStudioClientTimeouts};
use vani_kit::retriage::RetriageClient;
use vani_kit::schedule_agent::{ScheduleAgentBundleCopy, ScheduleUnit};
use vani_kit::schedule_toggle::{ScheduleToggle, ScheduleToggleEpoch, ScheduleToggleRegistration};
use vani_kit::security_scoped_bookmarks::SecurityScopedBookmarksActiveScopes;
use vani_kit::similar_labels::{SimilarLabels, SimilarLabelsOptions, SimilarResult};
use vani_kit::target_summary::{TargetSummaryClient, TargetSummaryClientOptions};
use vani_kit::user_facing_error::UserFacingError;
use vani_kit::vani_process;

use crate::feedback_coordinator::{APP_TITLE, FeedbackCoordinator};
use crate::model_work::{Action, Completion, SettingsWriter, blocking, mapped, run};
use crate::vani_apply_app::Pane;

const WIZARD_STEP_KEY: &str = "onboarding.wizardStep";
const EXTENSION_ID_KEY: &str = "chromeExtensionID";
const ALLOW_UNPACKED_KEY: &str = "allowUnpackedChromeExtension";
const BANK_UNAVAILABLE: &str = "The answer bank is unavailable.";

/// What a tick or a render would otherwise do again and again, as seams a test can count.
#[derive(Clone)]
pub struct AppModelSeams {
    pub read_bank: Arc<dyn Fn(&BankStore) -> anyhow::Result<Snapshot> + Send + Sync>,
    pub read_activity: Arc<dyn Fn(&BankStore) -> anyhow::Result<Vec<ActivityEntry>> + Send + Sync>,
    pub load_draft_settings: Rc<dyn Fn(&Path) -> anyhow::Result<DraftSettings>>,
    pub measure_bank: Rc<dyn Fn(&Bank) -> usize>,
}

impl Default for AppModelSeams {
    fn default() -> Self {
        Self {
            read_bank: Arc::new(BankStore::read),
            read_activity: Arc::new(recent_activity),
            load_draft_settings: Rc::new(|dir| Ok(DraftSettings::load(dir)?)),
            measure_bank: Rc::new(|bank| bank.encoded().map_or(0, |data| data.len())),
        }
    }
}

pub struct AppModelOptions {
    pub feedback: Option<Entity<FeedbackCoordinator>>,
    /// The two-second look at the bank. Off in tests, which tick themselves.
    pub auto_start_timer: bool,
    /// The vani to run instead of the app's own, for a test.
    pub vani: Option<PathBuf>,
    /// What "Run on schedule" turns on. `AppModel::new` gives the app its own; a test names one or has no switch.
    pub schedule: Option<ScheduleUnit>,
    pub seams: AppModelSeams,
}

impl Default for AppModelOptions {
    fn default() -> Self {
        Self {
            feedback: None,
            auto_start_timer: true,
            vani: None,
            schedule: None,
            seams: AppModelSeams::default(),
        }
    }
}

/// The schedule agent's registration, as last read.
struct Schedule {
    unit: Option<ScheduleUnit>,
    copy: ScheduleAgentBundleCopy,
    registration: ScheduleToggleRegistration,
    error: Option<String>,
    is_busy: bool,
    /// Invalidates a read that started before a change.
    epoch: ScheduleToggleEpoch,
}

/// A checked import file, waiting for the owner to say yes.
#[derive(Clone, PartialEq)]
pub struct PendingImport {
    pub file_name: String,
    pub current_answer_count: usize,
    pub incoming_answer_count: usize,
    pub dropped_secret_count: usize,
    pub base_rev: i64,
    pub bank: Bank,
}

/// The app's view of the shared bank. Every change goes through BankStore (validated, locked, revisioned), the
/// same path the browser extensions use; the app re-reads when another process writes.
pub struct AppModel {
    store: Option<Arc<BankStore>>,
    snapshot: Snapshot,
    bank_bytes_cache: OnceCell<usize>,
    activity: Vec<ActivityEntry>,
    store_failure: Option<UserFacingError>,
    action_error: Option<String>,
    notice: Option<String>,
    feedback: Option<Entity<FeedbackCoordinator>>,
    has_pre_import_backup: bool,
    pane: Pane,
    show_onboarding_wizard: bool,
    onboarding_step: i64,
    chrome_status: BTreeMap<ChromeConnectorBrowser, ChromeConnectorStatus>,
    extension_id: String,
    allow_unpacked_chrome_extension: bool,
    /// Whether a login agent answered, or nothing before the first ask.
    agent_answers: Option<bool>,
    /// A demo's schedule switch, which nothing stands behind.
    demo_schedule_on: bool,
    schedule: Schedule,
    draft_settings: DraftSettings,
    draft_settings_problem: Option<String>,
    active_bookmark_scopes: SecurityScopedBookmarksActiveScopes,
    preferences: Preferences,
    settings_writer: SettingsWriter,
    vani: PathBuf,
    seams: AppModelSeams,
    /// The bank.json stamp the current snapshot was read under, taken before that read so a write landing during it
    /// shows up as a changed stamp on the next tick.
    bank_stamp_seen: Option<BankStoreBankStamp>,
    /// Bumped by every read or write applied here, so a background read that started before one cannot overwrite
    /// what it produced.
    bank_generation: u64,
    reload_generation: u64,
    tick_reading: bool,
    /// The activity log as last read, by its files' stamp, so a tick does not decode 500 lines nothing was added to.
    activity_stamp: Option<BankStoreActivityStamp>,
    /// Bumped by Clear: an activity read that started before it is from before the clear and is not applied.
    activity_epoch: u64,
    _ticks: Option<Task<()>>,
}

/// What a write gives back for the screen: the bank, and the log when it changed.
struct Written {
    snapshot: Snapshot,
    stamp: BankStoreActivityStamp,
    entries: Option<Vec<ActivityEntry>>,
}

impl Written {
    fn after(
        store: &BankStore,
        snapshot: Snapshot,
        previous: Option<&BankStoreActivityStamp>,
    ) -> Self {
        let stamp = store.activity_stamp();
        let entries = if Some(&stamp) == previous {
            None
        } else {
            recent_activity(store).ok()
        };
        Self {
            snapshot,
            stamp,
            entries,
        }
    }
}

impl AppModel {
    const TICK: Duration = Duration::from_secs(2);

    /// The shared store, with the settings and the bank being read.
    pub fn new(mut options: AppModelOptions, cx: &mut Context<Self>) -> Self {
        let is_demo = demo_mode::root().is_some();
        match BankStore::shared() {
            Ok(store) => {
                // A rig leaves the owner's login items alone.
                let arguments: Vec<String> = std::env::args_os()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                if !is_demo && AgentLaunch::from(&arguments).0 == AgentLaunch::Register {
                    let vani = options.vani.clone().unwrap_or_else(vani_binary);
                    options.schedule = ScheduleUnit::for_current_user(&vani, &store.directory);
                }
                Self::with_store(Some(Arc::new(store)), options, cx)
            }
            Err(e) => {
                let mut this = Self::with_store(None, options, cx);
                this.store_failure = Some(Self::store_failure_for(&e));
                this
            }
        }
    }

    pub fn with_store(
        store: Option<Arc<BankStore>>,
        options: AppModelOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        // Without a store folder there is nowhere to keep a setting: under the null device every read is empty and
        // every write fails, which `SettingsWriter` says on stderr.
        let nowhere = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let folder = store
            .as_ref()
            .map_or_else(|| PathBuf::from(nowhere), |s| s.directory.clone());
        let preferences = Preferences::in_store(&folder);
        let ticks = options.auto_start_timer.then(|| {
            // Re-read when a browser writes: a stat of bank.json every tick, the read itself (in the background)
            // only when that stamp moved.
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Self::TICK).await;
                    let Ok(tick) = this.update(cx, |m, cx| m.reload_if_changed(cx)) else {
                        return;
                    };
                    tick.await;
                }
            })
        });
        let mut this = Self {
            store,
            snapshot: Snapshot::new(0, Bank::empty()),
            bank_bytes_cache: OnceCell::new(),
            activity: Vec::new(),
            store_failure: None,
            action_error: None,
            notice: None,
            feedback: options.feedback,
            has_pre_import_backup: false,
            pane: Pane::Home,
            show_onboarding_wizard: false,
            onboarding_step: preferences.integer(WIZARD_STEP_KEY).unwrap_or(0),
            chrome_status: BTreeMap::new(),
            extension_id: preferences
                .string(EXTENSION_ID_KEY)
                .unwrap_or_else(|| ChromeConnector::DEFAULT_EXTENSION_ID.to_owned()),
            allow_unpacked_chrome_extension: preferences.bool(ALLOW_UNPACKED_KEY).unwrap_or(false),
            agent_answers: None,
            // Shown as a set up computer shows it.
            demo_schedule_on: true,
            schedule: Schedule {
                unit: options.schedule,
                copy: ScheduleAgentBundleCopy::Ready,
                registration: ScheduleToggleRegistration::NotRegistered,
                error: None,
                is_busy: false,
                epoch: ScheduleToggleEpoch::new(),
            },
            draft_settings: DraftSettings::default(),
            draft_settings_problem: None,
            active_bookmark_scopes: SecurityScopedBookmarksActiveScopes::new(),
            settings_writer: SettingsWriter::new(preferences.clone()),
            preferences,
            vani: options.vani.unwrap_or_else(vani_binary),
            seams: options.seams,
            bank_stamp_seen: None,
            bank_generation: 0,
            reload_generation: 0,
            tick_reading: false,
            activity_stamp: None,
            activity_epoch: 0,
            _ticks: ticks,
        };
        drop(this.reload(cx));
        this.refresh_chrome(cx);
        this
    }

    // MARK: - What the views show

    pub fn store(&self) -> Option<&Arc<BankStore>> {
        self.store.as_ref()
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Newest first.
    pub fn activity(&self) -> &[ActivityEntry] {
        &self.activity
    }

    /// A problem reading the store (corrupt file, folder unavailable). Edits are blocked while there is one. Its
    /// `technical_detail` keeps the raw failure, bounded, for the store banner's Details.
    pub fn store_failure(&self) -> Option<&UserFacingError> {
        self.store_failure.as_ref()
    }

    /// The plain-language message of `store_failure`.
    pub fn store_error(&self) -> Option<&str> {
        self.store_failure.as_ref().map(|f| f.message.as_str())
    }

    /// The last failed action, until its alert is dismissed.
    pub fn action_error(&self) -> Option<&str> {
        self.action_error.as_deref()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// True when `bank.pre-import.json` is in the store folder for one-click restore.
    pub fn has_pre_import_backup(&self) -> bool {
        self.has_pre_import_backup
    }

    /// In key order.
    pub fn answers(&self) -> impl Iterator<Item = &Answer> {
        self.snapshot.bank.answers.values()
    }

    pub fn settings(&self) -> &Settings {
        &self.snapshot.bank.settings
    }

    /// The size of the stored bank, encoded once per snapshot rather than once per render.
    pub fn bank_bytes(&self) -> usize {
        *self
            .bank_bytes_cache
            .get_or_init(|| (self.seams.measure_bank)(&self.snapshot.bank))
    }

    pub fn feedback(&self) -> Option<&Entity<FeedbackCoordinator>> {
        self.feedback.as_ref()
    }

    /// The app's settings that are not in the bank (`UserDefaults` in the Swift app).
    pub fn preferences(&self) -> &Preferences {
        &self.preferences
    }

    fn set_snapshot(&mut self, snapshot: Snapshot) {
        self.snapshot = snapshot;
        self.bank_bytes_cache = OnceCell::new();
    }

    // MARK: - Panes and setup

    /// The sidebar's selection: Home at launch; a notification click sets it to Jobs.
    pub fn pane(&self) -> Pane {
        self.pane
    }

    pub fn set_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        if self.pane != pane {
            self.pane = pane;
            cx.notify();
        }
    }

    /// Guided first-run setup sheet (OnboardingWizardSheet): dismissible and resumable. The main window opens and
    /// closes it with this.
    pub fn show_onboarding_wizard(&self) -> bool {
        self.show_onboarding_wizard
    }

    pub fn open_onboarding_wizard(&mut self, step: Option<i64>, cx: &mut Context<Self>) {
        if let Some(step) = step {
            self.set_onboarding_step(step, cx);
        }
        self.show_onboarding_wizard = true;
        cx.notify();
    }

    pub fn close_onboarding_wizard(&mut self, cx: &mut Context<Self>) {
        self.show_onboarding_wizard = false;
        cx.notify();
    }

    pub fn onboarding_step(&self) -> i64 {
        self.onboarding_step
    }

    pub fn set_onboarding_step(&mut self, step: i64, cx: &mut Context<Self>) {
        self.onboarding_step = step;
        self.settings_writer
            .set(WIZARD_STEP_KEY, Some(json!(step)), cx);
        cx.notify();
    }

    // MARK: - Errors and notices

    /// Says a failed action in the window's alert. A message that is already up raises nothing.
    pub fn set_action_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        if self.action_error.as_ref() != Some(&message) {
            self.present_action_error(plain(&message), None, cx);
        }
    }

    pub fn set_notice(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        if self.notice.as_ref() == Some(&message) {
            return;
        }
        self.notice = Some(message.clone());
        cx.notify();
        if let Some(feedback) = &self.feedback {
            let this = cx.weak_entity();
            let shown = message.clone();
            let on_dismiss: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                // Nothing to clear once the model is gone.
                let _ = this.update(cx, |m, cx| {
                    if m.notice.as_ref() == Some(&shown) {
                        m.notice = None;
                        cx.notify();
                    }
                });
            });
            feedback.update(cx, |f, cx| {
                f.present_notice(message, APP_TITLE, Some(on_dismiss), cx)
            });
        }
    }

    pub fn present_action_error(
        &mut self,
        error: UserFacingError,
        on_retry: Option<Action>,
        cx: &mut Context<Self>,
    ) {
        let message = error.message.clone();
        self.action_error = Some(message.clone());
        cx.notify();
        if let Some(feedback) = &self.feedback {
            let this = cx.weak_entity();
            let on_dismiss: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                let _ = this.update(cx, |m, cx| {
                    if m.action_error.as_ref() == Some(&message) {
                        m.action_error = None;
                        cx.notify();
                    }
                });
            });
            feedback.update(cx, |f, cx| {
                f.present_error(error, APP_TITLE, on_retry, Some(on_dismiss), cx)
            });
        }
    }

    /// The sheet that is up shows it, else the window's alert. Called from work that has left the view's own
    /// update: a sheet takes it by changing itself.
    fn report_action_error(&mut self, error: UserFacingError, cx: &mut Context<Self>) {
        let taken = self
            .feedback
            .as_ref()
            .is_some_and(|f| f.update(cx, |f, cx| f.report_error(&error.message, cx)));
        if !taken {
            self.present_action_error(error, None, cx);
        }
    }

    /// `again` as an alert's Retry, when retrying `error` can help.
    fn retry(
        error: &UserFacingError,
        cx: &Context<Self>,
        again: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Option<Action> {
        let this = cx.weak_entity();
        error.can_retry.then(|| -> Action {
            Rc::new(move |cx| {
                let _ = this.update(cx, |m, cx| again(m, cx));
                Completion::ready(())
            })
        })
    }

    // MARK: - vani

    pub fn vani_binary(&self) -> &Path {
        &self.vani
    }

    /// The browser's native messaging host. A demo has no host in it. Its Chrome file, in the demo's own home, names
    /// the demo's vani, which is there.
    pub fn host_binary(&self) -> PathBuf {
        if demo_mode::root().is_some() {
            return self.vani.clone();
        }
        let name = format!("vani-apply-host{}", std::env::consts::EXE_SUFFIX);
        self.vani.parent().unwrap_or(Path::new("")).join(name)
    }

    /// `vani jobs` for the Jobs tab, with the same Vani config and state folder as drafting. It reads no key:
    /// listing and marking spend nothing. Its views go to the app's one resident `vani jobs serve`
    /// (JobsServeClient), which falls back to the command.
    pub fn jobs_client(&self) -> JobsClient {
        self.draft_settings.jobs_client(&self.vani, resident())
    }

    /// `vani config target-summary`, used by OnboardingWizardSheet. It writes the configured config, so it reads the
    /// saved settings now and refuses every call when they cannot be read, as `draft_runner` does: the displayed
    /// `draft_settings` are defaults then, and a write through them would land in the default config.
    pub fn target_summary_client(&self) -> TargetSummaryClient {
        match self.settings_for_write() {
            Ok(s) => s.target_summary_client(&self.vani),
            Err(e) => TargetSummaryClient::new(
                &self.vani,
                TargetSummaryClientOptions {
                    refusal: Some(e.to_string()),
                    ..Default::default()
                },
            ),
        }
    }

    /// The Jobs client for the wizard's board add and remove, which write the configured config: refused, with the
    /// reason, when the saved settings cannot be read, so no board lands in the default config.
    pub fn board_write_client(&self) -> anyhow::Result<JobsClient> {
        Ok(self
            .settings_for_write()?
            .jobs_client(&self.vani, resident()))
    }

    /// The saved draft settings read from disk now (a missing file is the defaults), for a client that writes.
    pub fn settings_for_write(&self) -> anyhow::Result<DraftSettings> {
        match &self.store {
            Some(store) => (self.seams.load_draft_settings)(&store.directory),
            None => Ok(DraftSettings::default()),
        }
    }

    /// `vani audit` for the Audit tab: the weekly blind draw and its answers. It reads no key.
    pub fn audit_client(&self) -> AuditClient {
        AuditClient::new(self.jobs_client())
    }

    /// `vani status --json` for the Pipeline tab: local files only, no key.
    pub fn pipeline_client(&self) -> PipelineClient {
        let (config, state) = self.draft_settings.jobs_paths();
        PipelineClient::new(self.vani.clone(), config, state, PipelineClient::TIMEOUT)
    }

    /// `vani run-once` for the Pipeline tab's Run Now: the pipeline calls decision models, so it gets the keys
    /// drafting gets.
    pub fn manual_run_launcher(&self) -> ManualRunLauncher {
        ManualRunLauncher::new(self.draft_runner())
    }

    /// `vani jobs retriage` for the Jobs tab's "Re-triage with Sonnet": it asks a model, so it runs through the
    /// draft runner and gets the keys drafting gets (never read here: on the anthropic path `anthropic-account`
    /// adds them). Its estimate and clear start `vani` with no key.
    pub fn retriage_client(&self) -> RetriageClient {
        RetriageClient::new(
            self.draft_runner(),
            RetriageClient::RUN_TIMEOUT,
            RetriageClient::QUICK_TIMEOUT,
        )
    }

    /// `vani jobs resume` for the Jobs tab's Resume card: a build asks Opus, so it runs through the draft runner and
    /// gets the keys drafting gets. Show, use, revalidate and render start `vani` with no key; each call has its own
    /// timeout.
    pub fn resume_studio_client(&self) -> ResumeStudioClient {
        ResumeStudioClient::new(self.draft_runner(), ResumeStudioClientTimeouts::STANDARD)
    }

    /// `vani doctor` for the Pipeline tab's doctor: a review asks Opus, so it runs through the draft runner like a
    /// re-triage. Its estimate and `--last` start `vani` with no key.
    pub fn doctor_client(&self) -> DoctorClient {
        DoctorClient::new(
            self.draft_runner(),
            DoctorClient::QUICK_TIMEOUT,
            DoctorClient::RUN_TIMEOUT,
        )
    }

    /// `vani jobs cover` for the Resume card's letter. Build spends the draft budget. Use does not.
    pub fn cover_client(&self) -> CoverLetterClient {
        CoverLetterClient::new(self.draft_runner(), CoverLetterClient::TIMEOUT)
    }

    // MARK: - Agent

    /// Whether the agent that runs drafts and suggestions for the browsers answers, or nothing before the first ask.
    pub fn agent_answers(&self) -> Option<bool> {
        self.agent_answers
    }

    /// Asks the agent whether it is there. This app never starts it: on Linux the browser host does when a page asks for a
    /// job, and on a Mac launchd would, for an app that registered it, which this one does not do yet.
    pub fn refresh_agent(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if demo_mode::root().is_some() {
            self.agent_answers = Some(true);
            return Completion::ready(());
        }
        if cfg!(windows) {
            self.agent_answers = Some(false);
            return Completion::ready(());
        }
        run(cx, async move |this, cx| {
            let ask =
                cx.update(|cx| blocking(cx, || XPCAgentClient::default().identity().is_some()));
            let answers = ask.await;
            let _ = this.update(cx, |m, cx| {
                m.agent_answers = Some(answers);
                cx.notify();
            });
        })
    }

    /// Whether browsers get drafts and suggestions with no agent running now: the host starts the one beside it.
    pub fn agent_starts_on_demand(&self) -> bool {
        cfg!(target_os = "linux") && self.vani.with_file_name(agent::HELPER_NAME).is_file()
    }

    pub fn agent_summary(&self) -> &'static str {
        match self.agent_answers {
            Some(true) if cfg!(target_os = "macos") => {
                "Running on demand: Safari and Chrome can ask for drafts and suggestions."
            }
            Some(true) => "Running on demand: Chrome can ask for drafts and suggestions.",
            Some(false) if self.agent_starts_on_demand() => {
                "Not running now. It starts when Chrome asks for a draft or a suggestion."
            }
            Some(false) if cfg!(target_os = "macos") => {
                "Not registered, and this version of the app cannot register it: browsers cannot ask for drafts and \
                 suggestions."
            }
            Some(false) if cfg!(windows) => {
                "Not available on Windows yet: browsers cannot ask for drafts and suggestions."
            }
            Some(false) => {
                "Not found in this copy of the app: browsers cannot ask for drafts and suggestions."
            }
            None => "Checking…",
        }
    }

    // MARK: - Schedule agent

    /// Reads whether the schedule agent is on. Nothing where this app cannot turn it on.
    pub fn refresh_schedule(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(unit) = self.schedule.unit.clone() else {
            return Completion::ready(());
        };
        let token = self.schedule.epoch.current();
        run(cx, async move |this, cx| {
            let read = cx.update(|cx| blocking(cx, move || unit.read()));
            let (copy, registration) = read.await;
            let _ = this.update(cx, |m, cx| {
                // A change that started after this read, or one still in flight, owns the screen.
                if m.schedule.epoch.is_current(token) && !m.schedule.is_busy {
                    (m.schedule.copy, m.schedule.registration) = (copy, registration);
                    cx.notify();
                }
            });
        })
    }

    /// The switch that keeps `vani daemon` running, or nothing where this app has no way to register the login item: a
    /// switch that does nothing is not offered. A demo's is an ordinary one that nothing stands behind, and the daemon
    /// follows it.
    pub fn schedule_toggle(&self, daemon: Option<&PipelineStatusDaemon>) -> Option<ScheduleToggle> {
        if demo_mode::root().is_some() {
            let registration = if self.demo_schedule_on {
                ScheduleToggleRegistration::Enabled
            } else {
                ScheduleToggleRegistration::NotRegistered
            };
            let daemon = PipelineStatusDaemon::new(self.demo_schedule_on);
            return Some(ScheduleToggle::make(
                registration,
                None,
                Some(&daemon),
                false,
                &ScheduleAgentBundleCopy::Ready,
            ));
        }
        let Schedule {
            unit,
            copy,
            registration,
            error,
            is_busy,
            ..
        } = &self.schedule;
        unit.as_ref()?;
        let toggle = ScheduleToggle::make(*registration, error.as_deref(), daemon, false, copy);
        Some(ScheduleToggle {
            is_enabled: toggle.is_enabled && !is_busy,
            ..toggle
        })
    }

    /// Registers the schedule agent, or unregisters it, which ends the daemon first.
    pub fn set_schedule_enabled(&mut self, on: bool, cx: &mut Context<Self>) -> Completion<()> {
        if demo_mode::root().is_some() {
            self.demo_schedule_on = on;
            cx.notify();
            return Completion::ready(());
        }
        let Some(unit) = self
            .schedule
            .unit
            .clone()
            .filter(|_| !self.schedule.is_busy)
        else {
            return Completion::ready(());
        };
        self.schedule.is_busy = true;
        self.schedule.error = None;
        // Drops a refresh that already read the old state.
        self.schedule.epoch.begin();
        cx.notify();
        run(cx, async move |this, cx| {
            let change = cx.update(|cx| {
                blocking(cx, move || {
                    let changed = if on {
                        unit.register()
                    } else {
                        unit.unregister()
                    };
                    (changed, unit.read())
                })
            });
            let (changed, (copy, registration)) = change.await;
            let _ = this.update(cx, |m, cx| {
                m.schedule.error = changed.err().map(|fault| fault.text().to_owned());
                (m.schedule.copy, m.schedule.registration) = (copy, registration);
                m.schedule.is_busy = false;
                cx.notify();
            });
        })
    }

    // MARK: - Drafting

    /// The settings for display and for the local read-only clients. A corrupt file shows as defaults here, and
    /// `draft_settings_problem` is what says so (Settings and `reload` raise it). Anything that launches vani with a
    /// model or an account (drafts, Run Now) goes through `draft_runner`, which refuses instead. Read from disk by
    /// `refresh_draft_settings` (at load, on a save, when the app comes forward, when Settings appears), not on every
    /// access: the views ask for it on every render.
    pub fn draft_settings(&self) -> &DraftSettings {
        &self.draft_settings
    }

    /// Why the saved draft settings cannot be used, or nothing when they load (a missing file is fine). As of the
    /// last `refresh_draft_settings`.
    pub fn draft_settings_problem(&self) -> Option<&str> {
        self.draft_settings_problem.as_deref()
    }

    /// Reads the file here and not in the background: it is one small file read without a lock, and every client made
    /// next must have its paths.
    pub fn refresh_draft_settings(&mut self, cx: &mut Context<Self>) {
        let loaded = self.settings_for_write();
        let (settings, problem) = match loaded {
            Ok(s) => (s, None),
            Err(e) => (DraftSettings::default(), Some(mapped(&e).message)),
        };
        let bookmarks = settings.security_scoped_bookmarks();
        if bookmarks.is_empty() {
            self.active_bookmark_scopes.stop_all();
        } else {
            self.active_bookmark_scopes.replace(&bookmarks);
        }
        if settings != self.draft_settings || problem != self.draft_settings_problem {
            self.draft_settings = settings;
            self.draft_settings_problem = problem;
            cx.notify();
        }
    }

    /// The runner for the saved settings; it refuses every launch when the file is unreadable.
    pub fn draft_runner(&self) -> DraftRunner {
        let keys =
            DraftRunnerKeySource::AnthropicAccount(drafting::locate(&drafting::candidates()));
        match &self.store {
            Some(store) => DraftSettings::runner_loading_from(&store.directory, &self.vani, keys),
            None => DraftSettings::default().runner(
                &self.vani,
                keys,
                DraftRunner::KEYCHAIN_TIMEOUT,
                None,
                JarvisLocationState::Absent,
            ),
        }
    }

    pub fn save_draft_settings(&mut self, settings: DraftSettings, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            let why = self
                .store_error()
                .unwrap_or("Vani Apply's folder is unavailable.");
            self.set_action_error(format!("Settings were not saved: {why}"), cx);
            return;
        };
        if let Err(e) = settings.save(&store.directory) {
            let error = mapped(&e.into());
            let retry = Self::retry(&error, cx, move |m, cx| {
                m.save_draft_settings(settings.clone(), cx)
            });
            self.present_action_error(error, retry, cx);
        }
        self.refresh_draft_settings(cx);
    }

    /// The accounts the account picker offers, from `anthropic-account list --json` in the background, or why there
    /// are none (the launcher not installed, no ~/.anthropic-accounts yet). Reads no secret.
    pub fn anthropic_accounts(&self, cx: &App) -> Task<Result<Vec<String>, String>> {
        if demo_mode::root().is_some() {
            return Task::ready(Ok(vec!["demo".to_owned()]));
        }
        blocking(cx, || {
            let candidates = drafting::candidates();
            let Some(launcher) = drafting::locate(&candidates) else {
                let folders: Vec<String> = candidates
                    .iter()
                    .filter_map(|p| Some(p.parent()?.display().to_string()))
                    .collect();
                return Err(format!(
                    "anthropic-account is not installed in {}.",
                    folders.join(" or ")
                ));
            };
            drafting::list(&launcher, drafting::LIST_TIMEOUT).map_err(|e| mapped(&e.into()).message)
        })
    }

    /// Runs one draft in the background. On the anthropic path the runner starts vani through anthropic-account,
    /// which reads the chosen account's key.
    pub fn draft(&self, request: DraftRequest, cx: &Context<Self>) -> Completion<DraftReply> {
        let runner = self.draft_runner();
        let store = self.store.clone();
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| blocking(cx, move || runner.run(&request)));
            let reply = work.await;
            if let Some(store) = store {
                let outcome = if reply.error.is_none() {
                    "drafted"
                } else {
                    "failed"
                };
                let entry = app_entry(ActivityEntryEvent::Draft, &[(outcome, 1)]);
                if let Ok(logged) = this.update(cx, |m, cx| m.append_activity(store, entry, cx)) {
                    logged.await;
                }
            }
            reply
        })
    }

    pub fn save_draft(
        &mut self,
        question: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Completion<bool> {
        let (question, text) = (question.to_owned(), text.to_owned());
        self.change(
            ActivityEntryEvent::Edit,
            &[("drafted", 1)],
            cx,
            move |bank| {
                let a = editing::saving_draft(&question, &text, bank, OffsetDateTime::now_utc())?;
                bank.answers.insert(a.key.clone(), a);
                Ok(())
            },
        )
    }

    // MARK: - Reading

    /// A read the user asked for (launch, Retry, after moving a corrupt bank aside). It takes the place of a tick's
    /// read that is under way.
    pub fn reload(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(store) = self.store.clone() else {
            return Completion::ready(());
        };
        self.bank_generation += 1;
        self.reload_generation += 1;
        self.refresh_draft_settings(cx);
        let (generation, reload) = (self.bank_generation, self.reload_generation);
        let read = Arc::clone(&self.seams.read_bank);
        run(cx, async move |this, cx| {
            let from = Arc::clone(&store);
            let work = cx.update(|cx| {
                blocking(cx, move || {
                    let stamp = from.bank_stamp();
                    let snapshot = read(&from);
                    (stamp, snapshot, from.has_pre_import_backup())
                })
            });
            let (stamp, snapshot, backup) = work.await;
            let next = this.update(cx, |m, cx| {
                if m.bank_generation != generation {
                    // A newer reload shows the store itself; an edit here did not read the backup and the log.
                    return if m.reload_generation == reload {
                        m.reload(cx)
                    } else {
                        Completion::ready(())
                    };
                }
                cx.notify();
                match snapshot {
                    Ok(snapshot) => {
                        m.set_snapshot(snapshot);
                        m.bank_stamp_seen = Some(stamp);
                        m.activity_stamp = None;
                        m.activity.clear();
                        m.store_failure = None;
                        m.has_pre_import_backup = backup;
                        if let Some(problem) = m.draft_settings_problem.clone() {
                            m.set_action_error(problem, cx);
                        }
                        m.refresh_activity(store, cx)
                    }
                    Err(e) => {
                        m.store_failure = Some(Self::store_failure_for(&e));
                        Completion::ready(())
                    }
                }
            });
            if let Ok(next) = next {
                next.await;
            }
        })
    }

    /// One timer tick. A stat of bank.json says whether anything changed; only then is the bank read, in the
    /// background (the read waits up to the lock timeout and parses and validates the whole file), and the result
    /// applied here. While the store is in error the read is retried every tick, since a lock timeout clears without
    /// the file changing.
    pub fn reload_if_changed(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(store) = self.store.clone().filter(|_| !self.tick_reading) else {
            return Completion::ready(());
        };
        let stamp = store.bank_stamp();
        if Some(&stamp) == self.bank_stamp_seen.as_ref() && self.store_failure.is_none() {
            return self.refresh_activity(store, cx);
        }
        self.tick_reading = true;
        let generation = self.bank_generation;
        let read = Arc::clone(&self.seams.read_bank);
        run(cx, async move |this, cx| {
            let from = Arc::clone(&store);
            let work = cx.update(|cx| blocking(cx, move || read(&from)));
            let result = work.await;
            let activity = this.update(cx, |m, cx| {
                m.tick_reading = false;
                if generation != m.bank_generation {
                    return Completion::ready(()); // a read or an edit here superseded this one
                }
                match result {
                    Ok(next) => {
                        m.bank_stamp_seen = Some(stamp);
                        if next.rev != m.snapshot.rev || m.store_failure.is_some() {
                            m.set_snapshot(next);
                            m.store_failure = None;
                            cx.notify();
                        }
                    }
                    Err(e) => {
                        m.store_failure = Some(Self::store_failure_for(&e));
                        cx.notify();
                    }
                }
                m.refresh_activity(store, cx)
            });
            if let Ok(activity) = activity {
                activity.await;
            }
        })
    }

    /// Re-read the log only when its files changed. The stamp is taken before the read, so an append landing in
    /// between is read again next tick rather than missed. A read that fails leaves the previous activity in place.
    fn refresh_activity(&self, store: Arc<BankStore>, cx: &Context<Self>) -> Completion<()> {
        let (generation, epoch, previous) = (
            self.bank_generation,
            self.activity_epoch,
            self.activity_stamp.clone(),
        );
        let read = Arc::clone(&self.seams.read_activity);
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| {
                blocking(cx, move || {
                    let stamp = store.activity_stamp();
                    let entries = if Some(&stamp) == previous.as_ref() {
                        None
                    } else {
                        read(&store).ok()
                    };
                    (stamp, entries)
                })
            });
            let (stamp, entries) = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation == m.bank_generation {
                    m.apply_activity(epoch, stamp, entries, cx);
                }
            });
        })
    }

    fn apply_activity(
        &mut self,
        epoch: u64,
        stamp: BankStoreActivityStamp,
        entries: Option<Vec<ActivityEntry>>,
        cx: &mut Context<Self>,
    ) {
        if epoch == self.activity_epoch
            && self.activity_stamp.as_ref() != Some(&stamp)
            && let Some(entries) = entries
        {
            self.activity_stamp = Some(stamp);
            self.activity = entries;
            cx.notify();
        }
    }

    /// Append one log line and refresh, both in the background. A log that fails is skipped, the same as the edit
    /// path.
    fn append_activity(
        &self,
        store: Arc<BankStore>,
        entry: ActivityEntry,
        cx: &Context<Self>,
    ) -> Completion<()> {
        run(cx, async move |this, cx| {
            let to = Arc::clone(&store);
            let work = cx.update(|cx| blocking(cx, move || drop(to.log(&entry))));
            work.await;
            if let Ok(refresh) = this.update(cx, |m, cx| m.refresh_activity(store, cx)) {
                refresh.await;
            }
        })
    }

    /// A store read failure for the banner: the mapper's plain message, and as technical detail the mapper's
    /// (bounded) detail, or the raw error text when the mapper kept none and its message is not already that text.
    /// So a failure worded generically ("Something went wrong") stays diagnosable.
    fn store_failure_for(error: &anyhow::Error) -> UserFacingError {
        let known = mapped(error);
        let raw = format!("{error:#}");
        let detail = known
            .technical_detail
            .clone()
            .or_else(|| (raw != known.message).then_some(raw));
        UserFacingError::new(
            &known.message,
            detail.as_deref(),
            known.can_retry,
            known.recovery_hint.as_deref(),
        )
    }

    // MARK: - Editing

    /// The bank write, its log line and the activity re-read take the bank lock in the background. The snapshot,
    /// activity, generation and action error are applied back here.
    fn change(
        &mut self,
        event: ActivityEntryEvent,
        counts: &[(&str, i64)],
        cx: &mut Context<Self>,
        body: impl FnOnce(&mut Bank) -> anyhow::Result<()> + Send + 'static,
    ) -> Completion<bool> {
        let store = self.store.clone().filter(|_| self.store_failure.is_none());
        let (previous, epoch) = (self.activity_stamp.clone(), self.activity_epoch);
        let entry = app_entry(event, counts);
        run(cx, async move |this, cx| {
            let Some(store) = store else {
                let _ = this.update(cx, |m, cx| {
                    let why = m.store_error().unwrap_or(BANK_UNAVAILABLE).to_owned();
                    m.report_action_error(plain(&why), cx);
                });
                return false;
            };
            let work = cx.update(|cx| {
                blocking(cx, move || {
                    let snapshot = store.update(body)?;
                    let _ = store.log(&entry); // the edit stands without its log line
                    anyhow::Ok(Written::after(&store, snapshot, previous.as_ref()))
                })
            });
            let result = work.await;
            this.update(cx, |m, cx| {
                m.bank_generation += 1;
                match result {
                    Ok(written) => {
                        m.apply(written, epoch, cx);
                        true
                    }
                    Err(e) => {
                        m.report_action_error(mapped(&e), cx);
                        false
                    }
                }
            })
            .unwrap_or(false)
        })
    }

    /// Two edits may end out of order; the later revision stays.
    fn apply(&mut self, written: Written, epoch: u64, cx: &mut Context<Self>) {
        if written.snapshot.rev >= self.snapshot.rev {
            self.set_snapshot(written.snapshot);
            self.apply_activity(epoch, written.stamp, written.entries, cx);
        }
        cx.notify();
    }

    pub fn add(
        &mut self,
        question: &str,
        kind: FieldKind,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Completion<bool> {
        let (question, text) = (question.to_owned(), text.to_owned());
        self.change(ActivityEntryEvent::Edit, &[("added", 1)], cx, move |bank| {
            let a = editing::new_answer(&question, kind, &text, bank, OffsetDateTime::now_utc())?;
            bank.answers.insert(a.key.clone(), a);
            Ok(())
        })
    }

    pub fn edit(&mut self, key: &str, text: &str, cx: &mut Context<Self>) -> Completion<bool> {
        let (key, text) = (key.to_owned(), text.to_owned());
        self.change(
            ActivityEntryEvent::Edit,
            &[("edited", 1)],
            cx,
            move |bank| {
                let a = bank
                    .answers
                    .get(&key)
                    .ok_or_else(|| refused("that answer was deleted elsewhere"))?;
                let edited = editing::edited(a, &text, OffsetDateTime::now_utc())?;
                bank.answers.insert(key, edited);
                Ok(())
            },
        )
    }

    /// Add `label` as another wording of the answer `key` (the duplicate an add would have hit).
    pub fn add_wording(
        &mut self,
        label: &str,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Completion<bool> {
        let (label, key) = (label.to_owned(), key.to_owned());
        self.change(
            ActivityEntryEvent::Edit,
            &[("wordings", 1)],
            cx,
            move |bank| {
                let a = dedup::adding_wording(&label, &key, bank, OffsetDateTime::now_utc())?;
                bank.answers.insert(key, a);
                Ok(())
            },
        )
    }

    // MARK: - Duplicates

    /// Clusters from the bank as it is now, with any similar-wording pairs already found.
    pub fn duplicate_clusters(&self, similar: Option<&SimilarResult>) -> Vec<DedupCluster> {
        let pairs = match similar {
            Some(SimilarResult::Available(found, _)) => found.as_slice(),
            _ => &[],
        };
        dedup::clusters(&self.snapshot.bank, pairs)
    }

    /// The similar-wording pass (`vani answers similar`), in the background, with Vani's config and state folder as
    /// drafting uses. The child is bounded by `SimilarLabels::TIMEOUT`.
    pub fn find_similar_wordings(&self, cx: &App) -> Task<SimilarResult> {
        let (config_path, state_dir) = self.draft_settings.jobs_paths();
        let client = SimilarLabels::new(
            self.vani.clone(),
            SimilarLabelsOptions {
                config_path,
                state_dir,
                ..Default::default()
            },
        );
        let bank = self.snapshot.bank.clone();
        blocking(cx, move || client.find(&bank))
    }

    /// Merge the plans in one validated write (one revision). Counts only reach the log.
    pub fn merge(
        &mut self,
        plans: Vec<DedupMergePlan>,
        cx: &mut Context<Self>,
    ) -> Completion<bool> {
        let removed = plans.iter().map(|p| p.merged.len()).sum();
        self.change(
            ActivityEntryEvent::Edit,
            &[("merged", count(removed)), ("clusters", count(plans.len()))],
            cx,
            move |bank| Ok(dedup::merge(bank, &plans, OffsetDateTime::now_utc())?),
        )
    }

    pub fn delete(&mut self, keys: HashSet<String>, cx: &mut Context<Self>) -> Completion<bool> {
        self.change(
            ActivityEntryEvent::Delete,
            &[("deleted", count(keys.len()))],
            cx,
            move |bank| {
                bank.answers.retain(|key, _| !keys.contains(key));
                Ok(())
            },
        )
    }

    pub fn set_capture_self_id(&mut self, on: bool, cx: &mut Context<Self>) -> Completion<bool> {
        self.change(ActivityEntryEvent::Settings, &[], cx, move |bank| {
            bank.settings.capture_self_id = on;
            Ok(())
        })
    }

    /// Stops filling and learning on a site.
    pub fn disable(&mut self, input: &str, cx: &mut Context<Self>) -> Completion<bool> {
        let Some(host) = editing::hostname(input) else {
            self.set_action_error(
                format!("“{input}” is not a hostname (for example jobs.lever.co)."),
                cx,
            );
            return Completion::ready(false);
        };
        self.change(ActivityEntryEvent::Settings, &[], cx, move |bank| {
            if !bank.settings.disabled_hosts.contains(&host) {
                bank.settings.disabled_hosts.push(host);
            }
            Ok(())
        })
    }

    pub fn enable(&mut self, host: &str, cx: &mut Context<Self>) -> Completion<bool> {
        let host = host.to_owned();
        self.change(ActivityEntryEvent::Settings, &[], cx, move |bank| {
            bank.settings.disabled_hosts.retain(|h| *h != host);
            Ok(())
        })
    }

    // MARK: - Import

    /// Reads and checks an import file in the background without changing the store. Nothing, with `action_error` set,
    /// when the file is unreadable, oversized, or invalid.
    pub fn prepare_import(
        &self,
        path: PathBuf,
        cx: &Context<Self>,
    ) -> Completion<Option<PendingImport>> {
        let current_answer_count = self.snapshot.bank.answers.len();
        let base_rev = self.snapshot.rev;
        let file_name = file_name(&path);
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| blocking(cx, move || read_import(&path)));
            match work.await {
                Ok(checked) => Some(PendingImport {
                    file_name,
                    current_answer_count,
                    incoming_answer_count: checked.bank.answers.len(),
                    dropped_secret_count: checked.dropped_secret,
                    base_rev,
                    bank: checked.bank,
                }),
                Err(e) => {
                    let error = prefixed(
                        "Import refused",
                        &UserFacingError {
                            can_retry: false,
                            ..mapped(&e)
                        },
                    );
                    let _ = this.update(cx, |m, cx| m.present_action_error(error, None, cx));
                    None
                }
            }
        })
    }

    /// Commits an import that was checked: saves a pre-import copy in the store folder, replaces `bank.json` under
    /// the store lock with revision checking, and logs the import.
    pub fn commit_import(
        &mut self,
        pending: PendingImport,
        cx: &mut Context<Self>,
    ) -> Completion<bool> {
        let Some(store) = self.usable_store(cx) else {
            return Completion::ready(false);
        };
        let (previous, epoch) = (self.activity_stamp.clone(), self.activity_epoch);
        run(cx, async move |this, cx| {
            let incoming = pending.clone();
            let work = cx.update(|cx| {
                blocking(cx, move || {
                    let replaced =
                        store.replace_with_backup(&incoming.bank, Some(incoming.base_rev))?;
                    let (snapshot, stored) = match replaced {
                        ReplaceResult::Stored { snapshot, .. } => {
                            let _ = store.log(&app_entry(
                                ActivityEntryEvent::Import,
                                &[
                                    ("answers", count(incoming.incoming_answer_count)),
                                    ("droppedSecret", count(incoming.dropped_secret_count)),
                                ],
                            ));
                            (snapshot, true)
                        }
                        ReplaceResult::Conflict(current) => (current, false),
                    };
                    anyhow::Ok((Written::after(&store, snapshot, previous.as_ref()), stored))
                })
            });
            let result = work.await;
            this.update(cx, |m, cx| {
                m.bank_generation += 1;
                match result {
                    Ok((written, true)) => {
                        m.apply(written, epoch, cx);
                        m.has_pre_import_backup = true;
                        let dropped = pending.dropped_secret_count;
                        let tail = if dropped > 0 {
                            format!("; dropped {dropped} secret-looking answers.")
                        } else {
                            ".".to_owned()
                        };
                        m.set_notice(format!("Imported {} answers{tail}", pending.incoming_answer_count), cx);
                        true
                    }
                    Ok((written, false)) => {
                        m.apply(written, epoch, cx);
                        m.set_action_error(
                            "The answer bank changed in another browser while you were confirming. Import again to review the updated count.",
                            cx,
                        );
                        false
                    }
                    Err(e) => {
                        let error = mapped(&e);
                        let retry = Self::retry(&error, cx, move |m, cx| drop(m.commit_import(pending.clone(), cx)));
                        m.present_action_error(error, retry, cx);
                        false
                    }
                }
            })
            .unwrap_or(false)
        })
    }

    /// Restores the answer bank saved immediately before the last import.
    pub fn restore_pre_import_backup(&mut self, cx: &mut Context<Self>) -> Completion<bool> {
        let Some(store) = self.usable_store(cx) else {
            return Completion::ready(false);
        };
        let (previous, epoch) = (self.activity_stamp.clone(), self.activity_epoch);
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| {
                blocking(cx, move || {
                    // A restore whose backup could not be removed afterwards restored the bank: it is reported, and
                    // the backup is still offered (restoring it again is harmless).
                    let (snapshot, leftover) = with_leftover(store.restore_pre_import_backup())?;
                    let answers = count(snapshot.bank.answers.len());
                    let _ = store.log(&app_entry(
                        ActivityEntryEvent::Import,
                        &[("answers", answers), ("restored", 1)],
                    ));
                    let backup = store.has_pre_import_backup();
                    anyhow::Ok((
                        Written::after(&store, snapshot, previous.as_ref()),
                        leftover,
                        backup,
                    ))
                })
            });
            let result = work.await;
            this.update(cx, |m, cx| {
                m.bank_generation += 1;
                match result {
                    Ok((written, leftover, backup)) => {
                        let n = written.snapshot.bank.answers.len();
                        let answers = format!("{n} answer{}", if n == 1 { "" } else { "s" });
                        m.apply(written, epoch, cx);
                        if let Some(leftover) = leftover {
                            m.has_pre_import_backup = backup;
                            m.set_action_error(format!("Restored {answers}, but {leftover}."), cx);
                        } else {
                            m.has_pre_import_backup = false;
                            m.set_notice(format!("Restored {answers} from the previous bank."), cx);
                        }
                        true
                    }
                    Err(e) => {
                        let error = prefixed("Restore failed", &mapped(&e));
                        let retry =
                            Self::retry(&error, cx, |m, cx| drop(m.restore_pre_import_backup(cx)));
                        m.present_action_error(error, retry, cx);
                        false
                    }
                }
            })
            .unwrap_or(false)
        })
    }

    /// The store for a write that is not an edit, or an alert that says why there is none.
    fn usable_store(&mut self, cx: &mut Context<Self>) -> Option<Arc<BankStore>> {
        let store = self.store.clone().filter(|_| self.store_failure.is_none());
        if store.is_none() {
            let why = self.store_error().unwrap_or(BANK_UNAVAILABLE).to_owned();
            self.set_action_error(why, cx);
        }
        store
    }

    // MARK: - Export

    /// The answer bank as an export file and a warning about what it lacks, or nothing, with `action_error` set. When
    /// `include_contacts` is set and the contacts were moved to Jarvis (`contacts::exists`), they are asked for and
    /// merged in.
    pub fn export_data(
        &self,
        include_contacts: bool,
        cx: &Context<Self>,
    ) -> Completion<Option<(Vec<u8>, Option<String>)>> {
        let bank = self.snapshot.bank.clone();
        let store = self.store.clone();
        // Until the first read ends the snapshot is only a stand-in: the bank is read here, never exported as empty.
        let first_read = self.bank_stamp_seen.is_none() && self.store_failure.is_none();
        let unread = store
            .clone()
            .filter(|_| first_read)
            .map(|store| (store, Arc::clone(&self.seams.read_bank)));
        // Making the runner reads the settings, so only an export that asks Jarvis has one.
        let runner = include_contacts.then(|| self.draft_runner());
        run(cx, async move |this, cx| {
            let folder = store.as_ref().map(|s| s.directory.clone());
            let work = cx.update(|cx| {
                blocking(cx, move || {
                    let bank = match unread {
                        Some((store, read)) => read(&store)?.bank,
                        None => bank,
                    };
                    let (bank, warning) = match folder.filter(|dir| contacts::exists(dir)) {
                        // The contacts are Jarvis's now: a contact answer still in the bank (an older import) is
                        // stale, so only what Jarvis returns is exported, and an unavailable contact is left out
                        // rather than filled from the bank.
                        Some(dir) => {
                            let bank = bank.omitting_contact_answers();
                            match runner {
                                Some(runner) => {
                                    let (found, warning) = fetch_contacts(runner, &dir);
                                    (
                                        bank.merging_contacts(
                                            &found,
                                            &iso_now(OffsetDateTime::now_utc()),
                                        ),
                                        warning,
                                    )
                                }
                                None => (bank, None),
                            }
                        }
                        None => (bank, None),
                    };
                    anyhow::Ok((editing::export_data(&bank)?, warning, bank.answers.len()))
                })
            });
            match work.await {
                Ok((data, warning, answers)) => {
                    if let Some(store) = store {
                        let entry =
                            app_entry(ActivityEntryEvent::Export, &[("answers", count(answers))]);
                        let _ = this.update(cx, |m, cx| drop(m.append_activity(store, entry, cx)));
                    }
                    Some((data, warning))
                }
                Err(e) => {
                    let error = prefixed("Export failed", &mapped(&e));
                    let _ = this.update(cx, |m, cx| m.present_action_error(error, None, cx));
                    None
                }
            }
        })
    }

    /// Runs `vani data export --out <path> --json` to package the personal stores.
    pub fn export_all_data(&self, path: PathBuf, cx: &Context<Self>) -> Completion<()> {
        let runner = self.draft_runner();
        let name = file_name(&path);
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| {
                blocking(cx, move || match path.to_str() {
                    Some(out) => runner.run_data_command(
                        &["export".into(), "--out".into(), out.into(), "--json".into()],
                        DraftRunner::DATA_COMMAND_TIMEOUT,
                    ),
                    None => (false, "the file's path is not readable text".to_owned()),
                })
            });
            let (ok, message) = work.await;
            let _ = this.update(cx, |m, cx| {
                if ok {
                    m.set_notice(format!("Exported all Vani data to {name}."), cx);
                } else {
                    m.set_action_error(format!("Export all data failed: {message}"), cx);
                }
            });
        })
    }

    /// Clears all saved answers under the store's lock.
    pub fn clear_bank(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(store) = self.store.clone() else {
            return Completion::ready(());
        };
        self.bank_generation += 1;
        let (previous, epoch) = (self.activity_stamp.clone(), self.activity_epoch);
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| {
                blocking(cx, move || {
                    // The answers can be cleared while the pre-import backup (the answers before the last import)
                    // survives: that is reported, never shown as a full clear.
                    let (snapshot, leftover) = with_leftover(store.clear_bank())?;
                    let _ = store.log(&app_entry(ActivityEntryEvent::Delete, &[("cleared", 1)]));
                    let backup = store.has_pre_import_backup();
                    anyhow::Ok((
                        Written::after(&store, snapshot, previous.as_ref()),
                        leftover,
                        backup,
                    ))
                })
            });
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                m.bank_generation += 1;
                match result {
                    Ok((written, leftover, backup)) => {
                        m.apply(written, epoch, cx);
                        if let Some(leftover) = leftover {
                            m.has_pre_import_backup = backup;
                            let message =
                                format!("Cleared the saved answers, but {leftover}. Clear the bank again to retry.");
                            m.set_action_error(message, cx);
                        } else {
                            m.has_pre_import_backup = false;
                            m.set_notice("Cleared all saved answers from the bank.", cx);
                        }
                    }
                    Err(e) => m.set_action_error(format!("Could not clear bank: {e:#}"), cx),
                }
            });
        })
    }

    // MARK: - The activity log

    /// The raw `activity.jsonl` for saving from the Activity toolbar, or nothing, with `action_error` set.
    pub fn export_activity_data(&self, cx: &Context<Self>) -> Completion<Option<Vec<u8>>> {
        let Some(store) = self.store.clone() else {
            return Completion::ready(None);
        };
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| blocking(cx, move || store.export_activity_data()));
            match work.await {
                Ok(data) => Some(data),
                Err(e) => {
                    let message = format!("Could not export activity log: {e:#}");
                    let _ = this.update(cx, |m, cx| m.set_action_error(message, cx));
                    None
                }
            }
        })
    }

    /// Clears `activity.jsonl` and the rotated `activity.1.jsonl` under lock.
    pub fn clear_activity(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(store) = self.store.clone() else {
            return Completion::ready(());
        };
        run(cx, async move |this, cx| {
            // The stamp is taken under the deletion lock: an entry a native host appends after the lock is released
            // changes the files' stamp, so the next refresh reads it instead of skipping it.
            let work = cx.update(|cx| blocking(cx, move || store.clear_activity()));
            let outcome = work.await;
            let _ = this.update(cx, |m, cx| match outcome {
                Ok(cleared) => {
                    m.activity_epoch += 1;
                    m.activity_stamp = Some(cleared);
                    m.activity.clear();
                    cx.notify();
                    m.set_notice("Cleared the activity log.", cx);
                }
                Err(e) => m.set_action_error(format!("Could not clear activity log: {e:#}"), cx),
            });
        })
    }

    pub fn quarantine_corrupt_bank(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        let Some(store) = self.store.clone() else {
            return Completion::ready(());
        };
        run(cx, async move |this, cx| {
            let work = cx.update(|cx| blocking(cx, move || store.quarantine_corrupt_bank()));
            let moved = work.await;
            let reload = this.update(cx, |m, cx| match moved {
                Ok(moved) => {
                    if let Some(moved) = moved {
                        let name = file_name(&moved);
                        m.set_notice(
                            format!("The unreadable bank was moved to {name} in the store folder; starting empty."),
                            cx,
                        );
                    }
                    m.reload(cx)
                }
                Err(e) => {
                    m.present_action_error(mapped(&e), None, cx);
                    Completion::ready(())
                }
            });
            if let Ok(reload) = reload {
                reload.await;
            }
        })
    }

    // MARK: - Browsers

    pub fn chrome_status(&self) -> &BTreeMap<ChromeConnectorBrowser, ChromeConnectorStatus> {
        &self.chrome_status
    }

    pub fn extension_id(&self) -> &str {
        &self.extension_id
    }

    pub fn set_extension_id(&mut self, id: impl Into<String>, cx: &mut Context<Self>) {
        self.extension_id = id.into();
        self.settings_writer
            .set(EXTENSION_ID_KEY, Some(json!(self.extension_id)), cx);
        self.refresh_chrome(cx);
    }

    pub fn allow_unpacked_chrome_extension(&self) -> bool {
        self.allow_unpacked_chrome_extension
    }

    pub fn set_allow_unpacked_chrome_extension(&mut self, on: bool, cx: &mut Context<Self>) {
        self.allow_unpacked_chrome_extension = on;
        self.settings_writer
            .set(ALLOW_UNPACKED_KEY, Some(json!(on)), cx);
        self.refresh_chrome(cx);
    }

    pub fn allowed_chrome_extension_ids(&self) -> Vec<String> {
        ChromeConnector::resolved_extension_ids(
            Some(&self.extension_id),
            self.allow_unpacked_chrome_extension,
        )
    }

    /// The unpacked extension that ships with the app, when it is there.
    pub fn chrome_extension_folder(&self) -> Option<PathBuf> {
        let beside = self.vani.parent()?;
        // An application bundle keeps it in Contents/Resources, next to the folder of the programs.
        [
            beside.join("chrome-extension"),
            beside.parent()?.join("Resources").join("chrome-extension"),
        ]
        .into_iter()
        .find(|folder| folder.is_dir())
    }

    pub fn connector(&self) -> ChromeConnector {
        ChromeConnector::for_current_user(
            self.host_binary(),
            DistributionChannel::current(),
            demo_mode::root(),
        )
    }

    pub fn refresh_chrome(&mut self, cx: &mut Context<Self>) {
        let ids = self.allowed_chrome_extension_ids();
        let connector = self.connector();
        self.chrome_status = ChromeConnectorBrowser::ALL_CASES
            .iter()
            .map(|b| (*b, connector.status(*b, &ids)))
            .collect();
        cx.notify();
    }

    pub fn connect(&mut self, browser: ChromeConnectorBrowser, cx: &mut Context<Self>) {
        let name = browser.raw_value();
        match self
            .connector()
            .connect(browser, &self.allowed_chrome_extension_ids())
        {
            Ok(()) => self.set_notice(
                format!(
                    "{name} can now reach Vani Apply. Reload the extension in chrome://extensions."
                ),
                cx,
            ),
            Err(e) => {
                let error = UserFacingError {
                    can_retry: true,
                    ..mapped(&e)
                };
                let error = prefixed(&format!("Could not connect {name}"), &error);
                let retry = Self::retry(&error, cx, move |m, cx| m.connect(browser, cx));
                self.present_action_error(error, retry, cx);
            }
        }
        self.refresh_chrome(cx);
    }

    pub fn disconnect(&mut self, browser: ChromeConnectorBrowser, cx: &mut Context<Self>) {
        if let Err(e) = self.connector().disconnect(browser) {
            let error = UserFacingError {
                can_retry: true,
                ..mapped(&e.into())
            };
            let error = prefixed(
                &format!("Could not disconnect {}", browser.raw_value()),
                &error,
            );
            let retry = Self::retry(&error, cx, move |m, cx| m.disconnect(browser, cx));
            self.present_action_error(error, retry, cx);
        }
        self.refresh_chrome(cx);
    }

    /// Whether to show Safari at all: it is on a Mac only.
    pub const SAFARI_IS_OFFERED: bool = cfg!(target_os = "macos");

    /// Whether Safari's extension is switched on. Nothing means not known, which is every case but a demo: reading it
    /// takes Apple's SafariServices, which this app does not link. `safari_state_error` says so.
    pub fn safari_enabled(&self) -> Option<bool> {
        (Self::SAFARI_IS_OFFERED && demo_mode::root().is_some()).then_some(true)
    }

    pub fn safari_state_error(&self) -> Option<&'static str> {
        (Self::SAFARI_IS_OFFERED && demo_mode::root().is_none())
            .then_some("this version cannot read it. Look in Safari > Settings > Extensions.")
    }
}

/// The `vani` this app runs: a demo's own, or the one it came with. In a development build `VANI_TEST_BINARY` names
/// another. With none there, the path it should be at, which a call then reports as missing.
fn vani_binary() -> PathBuf {
    if let Some(demo) = demo_mode::root() {
        return demo.vani();
    }
    #[cfg(debug_assertions)]
    if let Some(vani) = std::env::var_os("VANI_TEST_BINARY").filter(|v| !v.is_empty()) {
        return vani.into();
    }
    vani_process::own_vani().unwrap_or_else(|| {
        let this = std::env::current_exe().ok();
        let argv0 = std::env::args().next().unwrap_or_default();
        vani_process::helpers_directory(&argv0, this.as_deref())
            .join(format!("vani{}", std::env::consts::EXE_SUFFIX))
    })
}

fn resident() -> DraftSettingsJobsClientOptions {
    DraftSettingsJobsClientOptions {
        resident: true,
        ..Default::default()
    }
}

fn recent_activity(store: &BankStore) -> anyhow::Result<Vec<ActivityEntry>> {
    store.recent_activity(BankStore::DEFAULT_ACTIVITY_LIMIT)
}

fn app_entry(event: ActivityEntryEvent, counts: &[(&str, i64)]) -> ActivityEntry {
    let counts: BTreeMap<String, i64> = counts
        .iter()
        .map(|(name, n)| ((*name).to_owned(), *n))
        .collect();
    let counts = (!counts.is_empty()).then_some(counts);
    ActivityEntry::new(
        iso_now(OffsetDateTime::now_utc()),
        Source::App,
        event,
        None,
        counts,
    )
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn refused(why: &str) -> anyhow::Error {
    BankError::new(why, None).into()
}

fn plain(message: &str) -> UserFacingError {
    UserFacingError::new(message, None, false, None)
}

fn prefixed(what: &str, error: &UserFacingError) -> UserFacingError {
    UserFacingError {
        message: format!("{what}: {}", error.message),
        ..error.clone()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The bank a write left, and what of the old one is still on disk.
fn with_leftover(result: anyhow::Result<Snapshot>) -> anyhow::Result<(Snapshot, Option<String>)> {
    match result {
        Ok(snapshot) => Ok((snapshot, None)),
        Err(e) => match e.downcast::<BankStoreBackupNotRemoved>() {
            Ok(kept) => {
                let leftover = kept.to_string();
                Ok((kept.snapshot, Some(leftover)))
            }
            Err(e) => Err(e),
        },
    }
}

fn read_import(path: &Path) -> anyhow::Result<vani_kit::bank_validator::BankValidatorResult> {
    use std::io::Read as _;
    let too_large = || refused(&format!("bank file is larger than {MAX_BANK_BYTES} bytes"));
    match leaf(path) {
        PathProbeLeaf::Regular(bytes)
            if usize::try_from(bytes).is_ok_and(|b| b > MAX_BANK_BYTES) =>
        {
            return Err(too_large());
        }
        // A pipe or a device could block the read for ever.
        PathProbeLeaf::NotRegular => return Err(refused("bank file is unreadable")),
        _ => {}
    }
    let mut data = Vec::new();
    let limit = u64::try_from(MAX_BANK_BYTES)?
        .checked_add(1)
        .ok_or_else(|| anyhow!("no limit"))?;
    std::fs::File::open(path)?
        .take(limit)
        .read_to_end(&mut data)?;
    // It may have grown since it was looked at.
    if data.len() > MAX_BANK_BYTES {
        return Err(too_large());
    }
    Ok(validate_json(&data)?)
}

/// The contacts Jarvis holds, under their answer keys, and what to say when some could not be had.
fn fetch_contacts(
    runner: DraftRunner,
    folder: &Path,
) -> (BTreeMap<String, String>, Option<String>) {
    let mut found = BTreeMap::new();
    let location = JarvisLocation::load(
        folder,
        &vani_process::process_environment(),
        demo_mode::root(),
    );
    let JarvisLocationState::Configured(jarvis) = location else {
        let warning = "Jarvis is not configured or is unusable; migrated contact details could not be included in this export.";
        return (found, Some(warning.to_owned()));
    };
    let client = ContactsClient::new(runner, jarvis);
    let mut unreachable = false;
    for (answer_key, jarvis_key) in Bank::JARVIS_KEY_BY_ANSWER_KEY {
        let request = Map::from_iter([
            ("op".to_owned(), json!("get")),
            ("key".to_owned(), json!(jarvis_key)),
        ]);
        let reply = client.run(&request);
        match reply
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            Some(text) => {
                found.insert(answer_key.to_owned(), text.to_owned());
            }
            // Anything but a value or "that contact was never stored" is a reply that did not deliver.
            None => unreachable |= !Bank::contact_never_stored(&reply),
        }
    }
    let warning = unreachable.then(|| {
        "Jarvis was unreachable; some or all migrated contact details could not be included in this export.".to_owned()
    });
    (found, warning)
}

#[cfg(test)]
mod tests;
