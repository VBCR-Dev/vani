//! The Pipeline tab is a client of `vani status --json` (cmd/vani/statuscmd.go):
//! whether the daily run happened and how it ended, what the ledger holds, what
//! each paid backend has spent today against its cap, and how the decision
//! models are configured. Every section is a facet with its own `ok`; a facet
//! vani could not read is not ok and says why, and its numbers are absent, never
//! zero. Nothing here reads the state folder itself.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use time::OffsetDateTime;

use crate::manual_run::ManualRunOptions;
use crate::run_notice::NoticeWire;
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

// MARK: - Status

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatus {
    pub version: i64,
    pub generated_at: OffsetDateTime,
    pub state_dir: String,
    pub config: PipelineStatusConfigFacet,
    pub ledger: PipelineStatusLedgerFacet,
    pub last_run: PipelineStatusLastRun,
    pub schedule: PipelineStatusSchedule,
    pub backends: PipelineStatusBackends,
    pub decide: PipelineStatusDecide,
    /// Whether a daemon holds the ledger; `None` from a vani that does not report it.
    pub daemon: Option<PipelineStatusDaemon>,
    /// The manual run asked of the daemon; `None` from a vani that does not report it.
    pub run_request: Option<PipelineStatusRunRequest>,
    /// A daily slot the daemon woke too late to run, when it is later than the
    /// last real run. `None` when there is nothing to say, including from an older vani.
    pub last_skip: Option<PipelineStatusSkip>,
    /// The last extension-spool poll. `None` when none has been recorded.
    pub inbox: Option<PipelineStatusInbox>,
    /// Whether config.target_summary may enter a model prompt. `None` from a vani that predates the field.
    pub target_summary: Option<PipelineStatusTargetSummaryStatus>,
}

impl PipelineStatus {
    /// The contract version this app reads.
    pub const SUPPORTED_VERSION: i64 = 1;

    /// A finished run older than this, with no newer one, means the daily run
    /// did not happen (one day plus margin for a late or skipped start).
    pub const STALE_AFTER: Duration = Duration::from_secs(36 * 3600);

    /// A skipped daily slot later than the last real run. A run still marked
    /// running hides it. A facet that did not decode is not a skip.
    pub fn skipped_slot(&self) -> Option<PipelineStatusSkip> {
        todo!()
    }

    /// Everything the user should look at, worst first. An empty list is a
    /// pipeline whose every section was read and is fine.
    pub fn issues(&self, now: OffsetDateTime) -> Vec<PipelineIssue> {
        todo!()
    }

    pub fn health(&self, now: OffsetDateTime) -> PipelineHealth {
        todo!()
    }

    /// "5 min", "3 h", "2 days": the coarsest unit that is not zero.
    pub fn age(seconds: f64) -> String {
        todo!()
    }

    /// "1 eligible posting", "2639 eligible postings": plain numbers, as the
    /// Ledger section and the Jobs tab print them.
    pub(crate) fn postings(n: i64, adjective: &str) -> String {
        todo!()
    }

    /// Untrusted text made fit for one line: whitespace, control and format
    /// characters (newlines, bidi overrides) become single spaces, and anything
    /// past `max` characters is cut with an ellipsis.
    pub fn bounded(s: &str, max: usize) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatus {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            version: c.required("version")?,
            generated_at: c.required_date("generated_at")?,
            state_dir: c.required("state_dir")?,
            config: c.required("config")?,
            ledger: c.required("ledger")?,
            last_run: c.required("last_run")?,
            schedule: c.required("schedule")?,
            backends: c.required("backends")?,
            decide: c.required("decide")?,
            daemon: c.optional("daemon")?,
            run_request: c.optional("run_request")?,
            last_skip: c.optional("last_skip")?,
            inbox: c.optional("inbox")?,
            target_summary: c.optional("target_summary")?,
        })
    }
}
wire_struct!(PipelineStatus);

/// `target_summary`: whether config.target_summary may enter a model prompt.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusTargetSummaryStatus {
    pub ok: bool,
    pub reason: Option<String>,
    pub generic_default: bool,
}

impl Default for PipelineStatusTargetSummaryStatus {
    fn default() -> Self {
        Self {
            ok: true,
            reason: None,
            generic_default: false,
        }
    }
}

impl PipelineStatusTargetSummaryStatus {
    pub fn new(ok: bool, reason: Option<String>, generic_default: bool) -> Self {
        Self {
            ok,
            reason,
            generic_default,
        }
    }
}

impl WireStruct for PipelineStatusTargetSummaryStatus {
    fn not_an_object() -> Option<Self> {
        Some(Self {
            ok: false,
            reason: Some("vani's target_summary section did not decode".to_owned()),
            ..Self::default()
        })
    }

    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.lenient("ok").unwrap_or(false),
            reason: c.lenient("reason"),
            generic_default: c.lenient("generic_default").unwrap_or(false),
        })
    }
}
wire_struct!(PipelineStatusTargetSummaryStatus);

/// The daemon as daemon.json and the process table show it. A facet that
/// does not decode reads as not ok, never fails the status read.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusDaemon {
    pub ok: bool,
    pub reason: Option<String>,
    /// A daemon is running: a manual run goes through `vani run-request`.
    pub running: bool,
    pub pid: Option<i64>,
    pub since: Option<OffsetDateTime>,
    /// Whether the decision model can answer in the running daemon; `None` when the daemon
    /// did not say (it predates the field, or the config names no OpenRouter model).
    pub model: Option<PipelineStatusDaemonModel>,
}

impl PipelineStatusDaemon {
    /// Every other field takes its default; set one by struct update.
    pub fn new(running: bool) -> Self {
        Self {
            ok: true,
            reason: None,
            running,
            pid: None,
            since: None,
            model: None,
        }
    }
}

impl WireStruct for PipelineStatusDaemon {
    fn not_an_object() -> Option<Self> {
        Some(Self {
            ok: false,
            reason: Some("vani's daemon section did not decode".to_owned()),
            ..Self::new(false)
        })
    }

    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.lenient("ok").unwrap_or(false),
            reason: c.lenient("reason"),
            running: c.lenient("running").unwrap_or(false),
            pid: c.lenient("pid"),
            since: c.lenient_date("since"),
            model: c.lenient("model"),
        })
    }
}
wire_struct!(PipelineStatusDaemon);

/// `daemon.model`: the key's variable was set (`enabled`) when the daemon started, or why
/// not (`reason`, vani's words). Never a key.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusDaemonModel {
    pub enabled: bool,
    pub key_env: Option<String>,
    pub reason: Option<String>,
    /// The login Keychain item holding the configured provider's key; `None` from a
    /// daemon that predates the field (it was always openrouter-api-key).
    pub service: Option<String>,
}

impl PipelineStatusDaemonModel {
    pub fn new(
        enabled: bool,
        key_env: Option<String>,
        reason: Option<String>,
        service: Option<String>,
    ) -> Self {
        Self {
            enabled,
            key_env,
            reason,
            service,
        }
    }
}

impl WireStruct for PipelineStatusDaemonModel {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            enabled: c.required("enabled")?,
            key_env: c.optional("key_env")?,
            reason: c.optional("reason")?,
            service: c.optional("service")?,
        })
    }
}
wire_struct!(PipelineStatusDaemonModel);

/// A manual run waiting for the daemon (`pending`) or being made by it
/// (`claimed`, while the run record shows its progress).
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusRunRequest {
    pub ok: bool,
    pub reason: Option<String>,
    pub pending: bool,
    /// A pending request past its hour: the daemon will drop it unrun.
    pub stale: bool,
    pub requested_at: Option<OffsetDateTime>,
    pub options: Option<ManualRunOptions>,
    pub claimed: bool,
    pub claimed_requested_at: Option<OffsetDateTime>,
}

impl Default for PipelineStatusRunRequest {
    fn default() -> Self {
        Self {
            ok: true,
            reason: None,
            pending: false,
            stale: false,
            requested_at: None,
            options: None,
            claimed: false,
            claimed_requested_at: None,
        }
    }
}

impl WireStruct for PipelineStatusRunRequest {
    fn not_an_object() -> Option<Self> {
        Some(Self {
            ok: false,
            reason: Some("vani's run request section did not decode".to_owned()),
            ..Self::default()
        })
    }

    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.lenient("ok").unwrap_or(false),
            reason: c.lenient("reason"),
            pending: c.lenient("pending").unwrap_or(false),
            stale: c.lenient("stale").unwrap_or(false),
            requested_at: c.lenient_date("requested_at"),
            options: c.lenient("options"),
            claimed: c.lenient("claimed").unwrap_or(false),
            claimed_requested_at: c.lenient_date("claimed_requested_at"),
        })
    }
}
wire_struct!(PipelineStatusRunRequest);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusConfigFacet {
    pub ok: bool,
    pub reason: Option<String>,
    pub boards: Option<i64>,
}

impl WireStruct for PipelineStatusConfigFacet {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.required("ok")?,
            reason: c.optional("reason")?,
            boards: c.optional("boards")?,
        })
    }
}
wire_struct!(PipelineStatusConfigFacet);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLedgerFacet {
    pub ok: bool,
    pub reason: Option<String>,
    /// False before the first run created the ledger.
    pub exists: bool,
    pub path: String,
    pub total: i64,
    pub by_status: BTreeMap<String, i64>,
    /// A writer was mid-append: the counts are complete up to it.
    pub torn: Option<bool>,
}

impl WireStruct for PipelineStatusLedgerFacet {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.required("ok")?,
            reason: c.optional("reason")?,
            exists: c.required("exists")?,
            path: c.required("path")?,
            total: c.required("total")?,
            by_status: c.required("by_status")?,
            torn: c.optional("torn")?,
        })
    }
}
wire_struct!(PipelineStatusLedgerFacet);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRun {
    pub ok: bool,
    pub reason: Option<String>,
    /// A state a newer vani adds decodes as `Unknown`, never fails the read.
    pub state: PipelineStatusLastRunState,
    /// `None` from a vani that does not record it.
    pub trigger: Option<PipelineStatusLastRunTrigger>,
    /// A manual run's overrides; `None` when it had none, or from an older vani.
    /// Display only, so one that does not decode is dropped, never fails the read.
    pub options: Option<ManualRunOptions>,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
    pub duration_sec: Option<f64>,
    /// Where a failed run stopped: pipeline or digest.
    pub stage: Option<String>,
    pub error: Option<String>,
    /// A failed run's cause code; `None` when the run had none of the known
    /// ones, or from a vani that does not record it.
    pub cause: Option<PipelineStatusLastRunCause>,
    /// How many roles the run's digest listed; `None` when no digest was
    /// written, or from a vani that does not record it.
    pub digest_roles: Option<i64>,
    pub postings_before: Option<i64>,
    pub postings_after: Option<i64>,
    pub counts_before: Option<BTreeMap<String, i64>>,
    pub counts_after: Option<BTreeMap<String, i64>>,
    /// The listing phase, board by board; `None` when the run ended before it,
    /// or from a vani that does not report it.
    pub boards: Option<PipelineStatusLastRunBoards>,
    /// The triage/score/explain phase; `None` when the run ended before it,
    /// or from a vani that does not report it.
    pub advance: Option<PipelineStatusLastRunAdvance>,
    /// The decision backends' failed calls by cause; `None` when none failed,
    /// or from a vani that does not report them.
    pub backend_errors: Option<PipelineStatusLastRunBackendErrors>,
    /// What vani says to announce for this run (cmd/vani/runnotice.go
    /// decideNotice); `None` from a vani that sends none.
    pub notice: Option<NoticeWire>,
    /// The digest was written but what it showed was not recorded. Empty when
    /// there is nothing to say.
    pub impressions_error: Option<String>,
    /// Lines the per-run log dropped after its cap. Zero when none were, or
    /// from a vani that does not record it.
    pub log_dropped: i64,
    /// Near-duplicate counts. `None` when the stage did not run; a value, even
    /// of zeros, means it did. No posting key or description.
    pub near_dup: Option<PipelineStatusLastRunNearDup>,
    /// Exclusion counts. `None` when the stage did not run.
    pub exclusions: Option<PipelineStatusLastRunExclusions>,
    /// Logo counts. `None` when the stage did not run. Missing hosts is a count.
    pub logos: Option<PipelineStatusLastRunLogos>,
    /// Set when a configured shadow did not start, did not attach, or missed
    /// calls. `None` when there is nothing to say, including a list-only run.
    pub shadow: Option<PipelineStatusLastRunShadow>,
    /// The knowledge-base warm of live postings before the advance phase.
    /// `None` when it did not run.
    pub semantic_pre: Option<PipelineStatusLastRunSemanticReport>,
    /// The knowledge-base warm after the advance phase. `None` when it did not run.
    pub semantic: Option<PipelineStatusLastRunSemanticReport>,
    /// A digest ranking warning (missing weights, an unreadable knowledge base).
    /// Empty when the digest ranked as configured.
    pub digest_warning: Option<String>,
    /// Set when the digest's notes were off or paused. `None` when they ran,
    /// or the run was not going to ask a backend.
    pub explain: Option<PipelineStatusLastRunExplain>,
    /// The run that is going, as `runs/progress.json` reported it. `None` when
    /// vani sent none: the file is absent, or this run is not going. A value
    /// with `ok` false was present and could not be trusted.
    pub progress: Option<PipelineStatusLastRunProgress>,
}

impl PipelineStatusLastRun {
    /// Every other field takes its default; set one by struct update.
    pub fn new(state: PipelineStatusLastRunState) -> Self {
        Self {
            ok: true,
            reason: None,
            state,
            trigger: None,
            options: None,
            started_at: None,
            finished_at: None,
            duration_sec: None,
            stage: None,
            error: None,
            cause: None,
            digest_roles: None,
            postings_before: None,
            postings_after: None,
            counts_before: None,
            counts_after: None,
            boards: None,
            advance: None,
            backend_errors: None,
            notice: None,
            impressions_error: None,
            log_dropped: 0,
            near_dup: None,
            exclusions: None,
            logos: None,
            shadow: None,
            semantic_pre: None,
            semantic: None,
            digest_warning: None,
            explain: None,
            progress: None,
        }
    }

    /// Whether the run has anything to report. Same rule as
    /// cmd/vani/runscmd.go runHasFailures: a failed or interrupted run, a run
    /// error, a board that failed to list, a listing that
    /// aged nothing on events stamped ahead of the clock, postings that died at
    /// the end of a true mass hold (not one only a short listing held), a pay fetch that failed, a backend error, or a stage that could not finish its check. It decides
    /// whether Copy failures is offered. A last run vani could not read has
    /// none to report. Coverage unknown, a notes floor or budget, deferred
    /// or gone details, a skipped pay fetch, a spent warm budget, a new mass
    /// absence (attention), postings carried through a mass hold, deaths after
    /// a short listing's hold and deaths that wait a read are shown and are not
    /// failures.
    pub fn has_failures(&self) -> bool {
        todo!()
    }

    /// Postings the run added to the ledger (a ledger-derived difference, not
    /// an engine count). `None` when either end was not recorded.
    pub fn postings_added(&self) -> Option<i64> {
        Some(self.postings_after?.saturating_sub(self.postings_before?))
    }

    /// What the run changed, by status: only statuses whose count moved.
    pub fn status_changes(&self) -> Vec<(String, i64)> {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRun {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.required("ok")?,
            reason: c.optional("reason")?,
            state: c
                .lenient::<String>("state")
                .and_then(|s| PipelineStatusLastRunState::from_raw_value(&s))
                .unwrap_or(PipelineStatusLastRunState::Unknown),
            trigger: c
                .optional::<String>("trigger")?
                .filter(|s| !s.is_empty())
                .map(|s| PipelineStatusLastRunTrigger::from_raw_value(&s)),
            options: c.lenient("options"),
            started_at: c.optional_date("started_at")?,
            finished_at: c.optional_date("finished_at")?,
            duration_sec: c.optional("duration_sec")?,
            stage: c.optional("stage")?,
            error: c.optional("error")?,
            cause: c
                .optional::<String>("cause")?
                .filter(|s| !s.is_empty())
                .map(|s| PipelineStatusLastRunCause::from_raw_value(&s)),
            digest_roles: c.optional("digest_roles")?,
            postings_before: c.optional("postings_before")?,
            postings_after: c.optional("postings_after")?,
            counts_before: c.optional("counts_before")?,
            counts_after: c.optional("counts_after")?,
            boards: c.optional("boards")?,
            advance: c.optional("advance")?,
            backend_errors: c.optional("backend_errors")?,
            // Present but not readable is a notice this app cannot trust, not an absent one.
            notice: c.contains("notice").then(|| {
                c.lenient("notice")
                    .unwrap_or_else(|| NoticeWire::Unsupported("malformed".to_owned()))
            }),
            impressions_error: c.optional("impressions_error")?,
            log_dropped: c.optional("log_dropped")?.unwrap_or(0),
            near_dup: c.optional("near_dup")?,
            exclusions: c.optional("exclusions")?,
            logos: c.optional("logos")?,
            shadow: c.optional("shadow")?,
            semantic_pre: c.optional("semantic_pre")?,
            semantic: c.optional("semantic")?,
            digest_warning: c.optional("digest_warning")?,
            explain: c.optional("explain")?,
            // Present but unreadable is a failed check, not an absent snapshot,
            // and it must not fail the rest of the status. Null is absent.
            progress: c.contains_value("progress").then(|| {
                c.lenient("progress")
                    .unwrap_or_else(|| PipelineStatusLastRunProgress {
                        reason: Some("Live progress could not be read".to_owned()),
                        ..PipelineStatusLastRunProgress::new(false)
                    })
            }),
        })
    }
}
wire_struct!(PipelineStatusLastRun);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PipelineStatusLastRunState {
    /// Never recorded: a fresh install, or the record was removed.
    Never,
    Ok,
    Failed,
    Cancelled,
    Running,
    Interrupted,
    Unknown,
}

impl PipelineStatusLastRunState {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Never => "none",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Running => "running",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        Some(match raw {
            "none" => Self::Never,
            "ok" => Self::Ok,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "running" => Self::Running,
            "interrupted" => Self::Interrupted,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

/// Who started a run (runRecord.Trigger).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineStatusLastRunTrigger {
    /// The daemon's daily schedule.
    Schedule,
    /// `vani run-once`: from a shell, or this app's Run Now.
    Manual,
    /// A trigger a newer vani adds: shown as written.
    Unknown(String),
}

impl PipelineStatusLastRunTrigger {
    pub(crate) fn from_raw_value(raw: &str) -> Self {
        match raw {
            "schedule" => Self::Schedule,
            "manual" => Self::Manual,
            _ => Self::Unknown(raw.to_owned()),
        }
    }
}

/// Live progress of one run (cmd/vani/runprogress.go). Counts and bounded
/// names only. `headline` and `line` are what the Pipeline banner shows.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunProgress {
    pub ok: bool,
    pub reason: Option<String>,
    pub stage: String,
    pub phase: String,
    pub index: i64,
    pub total: i64,
    pub done: i64,
    pub read: i64,
    pub failed: i64,
    pub rate_limited: i64,
    pub skipped: i64,
    pub listed: i64,
    /// New ledger rows the boards already finished wrote. `None` when this
    /// snapshot did not report it; 0 is a real zero.
    pub added: Option<i64>,
    pub ats: String,
    pub token: String,
    pub company: String,
    /// How the board just finished: read, failed, rate_limited, skipped.
    /// Empty while it is still being read.
    pub outcome: String,
    pub attempted: i64,
    pub limit: i64,
    pub eligible: i64,
    /// Concurrent boards being fetched right now during the listing stage.
    pub in_flight: i64,
    /// Parallel triage/score/explain workers during the advance stage.
    pub workers: i64,
    pub updated_at: Option<OffsetDateTime>,
}

impl PipelineStatusLastRunProgress {
    /// Every other field takes its default; set one by struct update.
    pub fn new(ok: bool) -> Self {
        Self {
            ok,
            reason: None,
            stage: String::new(),
            phase: String::new(),
            index: 0,
            total: 0,
            done: 0,
            read: 0,
            failed: 0,
            rate_limited: 0,
            skipped: 0,
            listed: 0,
            added: None,
            ats: String::new(),
            token: String::new(),
            company: String::new(),
            outcome: String::new(),
            attempted: 0,
            limit: 0,
            eligible: 0,
            in_flight: 0,
            workers: 0,
            updated_at: None,
        }
    }

    /// Parallelism during board scraping or triage. Empty when sequential or unreported.
    pub fn parallel_note(&self) -> String {
        todo!()
    }

    /// The banner title while this snapshot can be trusted. Empty when it
    /// cannot, so the banner keeps "A run is going".
    pub fn headline(&self) -> String {
        todo!()
    }

    /// The banner's second line: place and counts. Empty when there is
    /// nothing to add under the title.
    pub fn line(&self) -> String {
        todo!()
    }

    /// One row for the last-run panel.
    pub fn now_text(&self) -> String {
        todo!()
    }

    pub fn meter(&self) -> Option<PipelineStatusLastRunProgressMeter> {
        todo!()
    }

    /// "2 of 5", "5 boards", or the triage fraction. Empty when this stage has no place.
    pub fn place_text(&self) -> String {
        todo!()
    }

    /// Counts only, so a bar can carry the fraction beside them.
    pub fn counts_text(&self) -> String {
        todo!()
    }

    /// The board id under a company title. Empty when the title already is that id.
    pub fn portal_id(&self) -> String {
        todo!()
    }

    /// Set while a board's listings are being saved, which can sit there a while.
    pub fn phase_note(&self) -> String {
        todo!()
    }

    pub fn attention(&self) -> PipelineStatusLastRunProgressAttention {
        todo!()
    }

    /// How long this snapshot has been the current one. Empty when it
    /// cannot be trusted or names no time. Under five seconds is "just
    /// now", so a clock that is a little ahead does not print a negative age.
    pub fn updated_text(&self, now: OffsetDateTime) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunProgress {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.optional("ok")?.unwrap_or(false),
            reason: c.optional("reason")?,
            stage: c.optional("stage")?.unwrap_or_default(),
            phase: c.optional("phase")?.unwrap_or_default(),
            index: c.optional("index")?.unwrap_or(0),
            total: c.optional("total")?.unwrap_or(0),
            done: c.optional("done")?.unwrap_or(0),
            read: c.optional("read")?.unwrap_or(0),
            failed: c.optional("failed")?.unwrap_or(0),
            rate_limited: c.optional("rate_limited")?.unwrap_or(0),
            skipped: c.optional("skipped")?.unwrap_or(0),
            listed: c.optional("listed")?.unwrap_or(0),
            added: c.optional("added")?,
            ats: c.optional("ats")?.unwrap_or_default(),
            token: c.optional("token")?.unwrap_or_default(),
            company: c.optional("company")?.unwrap_or_default(),
            outcome: c.optional("outcome")?.unwrap_or_default(),
            attempted: c.optional("attempted")?.unwrap_or(0),
            limit: c.optional("limit")?.unwrap_or(0),
            eligible: c.optional("eligible")?.unwrap_or(0),
            in_flight: c.optional("in_flight")?.unwrap_or(0),
            workers: c.optional("workers")?.unwrap_or(0),
            updated_at: c.optional_date("updated_at")?,
        })
    }
}
wire_struct!(PipelineStatusLastRunProgress);

/// How far this stage has got, when the snapshot names a fraction.
/// `None` for a stage with no count, and when the snapshot cannot be trusted.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunProgressMeter {
    pub done: i64,
    pub total: i64,
}

/// Whether the current step needs a calmer or a louder tint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PipelineStatusLastRunProgressAttention {
    /// The run is moving, and the board in hand was read or is still being read.
    Calm,
    /// The board in hand was rate-limited.
    Caution,
    /// The board in hand failed, or the snapshot could not be read.
    Problem,
}

/// Why a failed run failed, when vani names it (cmd/vani/runrecord.go
/// runCause): set from the error's identity, never its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineStatusLastRunCause {
    /// The ledger could not be written safely, so the daemon stopped.
    LedgerFatal,
    /// The Jobs marks could not be read, so the digest was held back.
    DigestHeldBack,
    /// The config could not be re-read; the run used the previous watchlist.
    ConfigStale,
    /// A cause a newer vani adds: worded as the stage's default.
    Unknown(String),
}

impl PipelineStatusLastRunCause {
    pub(crate) fn from_raw_value(raw: &str) -> Self {
        match raw {
            "ledger_fatal" => Self::LedgerFatal,
            "digest_held_back" => Self::DigestHeldBack,
            "config_stale" => Self::ConfigStale,
            _ => Self::Unknown(raw.to_owned()),
        }
    }
}

/// Near-duplicate counts (nearDupSummary). A value means the stage ran.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunNearDup {
    pub records: i64,
    pub examined: i64,
    pub compared: i64,
    pub duplicates: i64,
    pub siblings: i64,
    pub candidates: i64,
    pub partial: bool,
    pub similarity_errors: i64,
    pub similarity_skipped: i64,
    pub note: Option<String>,
    /// The cosine did not load, so the stage ran on shingles alone.
    /// Empty when the cosine ran, and when semantic matching is off.
    pub similarity_off: Option<String>,
    /// The vector cache could not be used or saved. The cosine still ran.
    pub similarity_note: Option<String>,
    /// The owner's-work stores (marks, labels, manual triage, resumes,
    /// letters) that could not be read: the digested job-board postings
    /// they guard were all kept. A check that did not run, so a failure.
    pub worked_on_unread: Option<String>,
}

impl PipelineStatusLastRunNearDup {
    /// A deadline cut the stage, a similarity reading failed, the
    /// cosine did not load, or the owner's work could not be read (as
    /// `vani runs failures` counts them). A cache note is not one of these.
    pub fn is_failure(&self) -> bool {
        self.partial
            || self.similarity_errors > 0
            || self
                .similarity_off
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            || self
                .worked_on_unread
                .as_deref()
                .is_some_and(|s| !s.is_empty())
    }

    pub fn summary(&self) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunNearDup {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            records: c.optional("records")?.unwrap_or(0),
            examined: c.optional("examined")?.unwrap_or(0),
            compared: c.optional("compared")?.unwrap_or(0),
            duplicates: c.optional("duplicates")?.unwrap_or(0),
            siblings: c.optional("siblings")?.unwrap_or(0),
            candidates: c.optional("candidates")?.unwrap_or(0),
            partial: c.optional("partial")?.unwrap_or(false),
            similarity_errors: c.optional("similarity_errors")?.unwrap_or(0),
            similarity_skipped: c.optional("similarity_skipped")?.unwrap_or(0),
            note: c.optional("note")?,
            similarity_off: c.optional("similarity_off")?,
            similarity_note: c.optional("similarity_note")?,
            worked_on_unread: c.optional("worked_on_unread")?,
        })
    }
}
wire_struct!(PipelineStatusLastRunNearDup);

/// Exclusion counts (exclusionSummary). Unread and a description that could
/// not be read back are checks that did not run, which is not a pass.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunExclusions {
    pub dropped: i64,
    pub reopened: i64,
    pub unread: i64,
    pub body_unavailable: i64,
}

impl PipelineStatusLastRunExclusions {
    pub fn is_failure(&self) -> bool {
        self.body_unavailable > 0 || self.unread > 0
    }

    pub fn summary(&self) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunExclusions {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            dropped: c.optional("dropped")?.unwrap_or(0),
            reopened: c.optional("reopened")?.unwrap_or(0),
            unread: c.optional("unread")?.unwrap_or(0),
            body_unavailable: c.optional("body_unavailable")?.unwrap_or(0),
        })
    }
}
wire_struct!(PipelineStatusLastRunExclusions);

/// Logo counts (logoSummary). Missing hosts is how many were not asked.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunLogos {
    pub fetched: i64,
    pub fresh: i64,
    pub waiting: i64,
    pub failed: i64,
    pub deferred: i64,
    pub missing_hosts: i64,
    pub state_reset: Option<String>,
    pub example: Option<String>,
}

impl PipelineStatusLastRunLogos {
    pub fn is_failure(&self) -> bool {
        self.failed > 0 || self.state_reset.as_deref().is_some_and(|s| !s.is_empty())
    }

    pub fn summary(&self) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunLogos {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            fetched: c.optional("fetched")?.unwrap_or(0),
            fresh: c.optional("fresh")?.unwrap_or(0),
            waiting: c.optional("waiting")?.unwrap_or(0),
            failed: c.optional("failed")?.unwrap_or(0),
            deferred: c.optional("deferred")?.unwrap_or(0),
            missing_hosts: c.optional("missing_hosts")?.unwrap_or(0),
            state_reset: c.optional("state_reset")?,
            example: c.optional("example")?,
        })
    }
}
wire_struct!(PipelineStatusLastRunLogos);

/// A configured shadow that did not do what the run asked (shadowNote).
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunShadow {
    pub local: Option<String>,
    /// Why a configured shadow never attached. One line.
    pub note: Option<String>,
    /// Calls or slots that failed, timed out, or came back unusable.
    pub errors: i64,
    /// Sampled postings skipped while the shadow was busy.
    pub busy_skips: i64,
}

impl PipelineStatusLastRunShadow {
    pub fn is_failure(&self) -> bool {
        self.local.as_deref().is_some_and(|s| !s.is_empty())
            || self.note.as_deref().is_some_and(|s| !s.is_empty())
            || self.errors > 0
            || self.busy_skips > 0
    }

    pub fn summary(&self) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunShadow {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            local: c.optional("local")?,
            note: c.optional("note")?,
            errors: c.optional("errors")?.unwrap_or(0),
            busy_skips: c.optional("busy_skips")?.unwrap_or(0),
        })
    }
}
wire_struct!(PipelineStatusLastRunShadow);

/// One knowledge-base warm (semanticReport). A value means it ran.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunSemanticReport {
    pub ran: bool,
    pub scored: i64,
    pub cached: i64,
    pub failed: i64,
    pub skipped: i64,
    pub unavailable: bool,
    pub canceled: bool,
    pub rebuilt: bool,
    pub note: Option<String>,
}

impl PipelineStatusLastRunSemanticReport {
    /// A warm that did not do what it was asked. Spending the warm
    /// budget is not one of these.
    pub fn is_failure(&self) -> bool {
        todo!()
    }

    pub fn summary(&self) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunSemanticReport {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ran: c.optional("ran")?.unwrap_or(false),
            scored: c.optional("scored")?.unwrap_or(0),
            cached: c.optional("cached")?.unwrap_or(0),
            failed: c.optional("failed")?.unwrap_or(0),
            skipped: c.optional("skipped")?.unwrap_or(0),
            unavailable: c.optional("unavailable")?.unwrap_or(false),
            canceled: c.optional("canceled")?.unwrap_or(false),
            rebuilt: c.optional("cache_rebuilt")?.unwrap_or(false),
            note: c.optional("note")?,
        })
    }
}
wire_struct!(PipelineStatusLastRunSemanticReport);

/// The digest's notes did not run (explainNote).
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunExplain {
    pub mode: Option<String>,
    pub note: Option<String>,
}

impl PipelineStatusLastRunExplain {
    pub fn is_failure(&self) -> bool {
        matches!(self.mode.as_deref(), Some("off" | "paused"))
    }

    pub fn summary(&self) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunExplain {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            mode: c.optional("mode")?,
            note: c.optional("note")?,
        })
    }
}
wire_struct!(PipelineStatusLastRunExplain);

/// What one run's listing phase did, board by board (boardsReport in
/// cmd/vani/runrecord.go). The totals count every configured board;
/// `items` may be cut by vani's bounds, failed and skipped boards kept
/// before read ones, and the cut is `unrecorded`.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunBoards {
    pub configured: i64,
    pub read: i64,
    /// Every board whose listing failed, the rate-limited ones included.
    pub failed: i64,
    /// The part of `failed` the host rate limited (HTTP 429); 0 from a vani that
    /// does not report it.
    pub rate_limited: i64,
    pub skipped: i64,
    /// Boards never tried: the run ended before them.
    pub not_reached: i64,
    /// Postings the read boards listed, together.
    pub listed: i64,
    /// Detail and pay counts for the whole listing. They stay exact when
    /// `items` is cut. A pay failure leaves no pay line.
    pub deferred: i64,
    pub pay_failed: i64,
    pub pay_skipped: i64,
    pub gone: i64,
    pub pay_error: Option<String>,
    /// Rows the boards counted but did not list, together (`PipelineStatusLastRunBoardsItem::short`).
    pub short: i64,
    pub items: Vec<PipelineStatusLastRunBoardsItem>,
    /// Tried boards vani left out of `items`.
    pub unrecorded: i64,
    /// New ledger rows every tried board wrote, including ones `items`
    /// left out. `None` when this vani did not report it; 0 is a real zero.
    pub added: Option<i64>,
    /// Read boards whose listing newly mass-marked postings (an outage, a
    /// moved board, a renumbering): their absent postings were kept and are
    /// held before they can die. Counted in `read` too; 0 from a vani that
    /// does not report it.
    pub mass: i64,
    /// Postings those listings newly marked, and absent postings kept alive
    /// inside a hold. 0 from a vani that does not report them.
    pub mass_marked: i64,
    pub held: i64,
    /// Read boards whose listing aged nothing because the ledger holds events
    /// stamped ahead of the run's clock: nothing absent on them was aged
    /// until the clock passes those events.
    pub clock_behind: i64,
    /// Postings that died at the end of a mass hold (a failure), deaths that
    /// wait one more read after a long gap (not one), and postings still in
    /// a mass hold and the boards holding them (an attention line, not a
    /// failure). 0 from a vani that does not report them.
    pub mass_dead: i64,
    /// Postings that died after being held only because their board's
    /// short listing left them out: expected closures, shown, not a
    /// failure. 0 from a vani that does not report them.
    pub short_dead: i64,
    pub deaths_deferred: i64,
    pub mass_held_count: i64,
    pub mass_held_postings: i64,
    /// New listed rows the drop policy rejected before any detail request:
    /// never stored.
    pub prefiltered: i64,
    /// Watched boards with no good read for over 36 hours, and boards that
    /// read fine and list none though they listed before.
    pub stale_count: i64,
    pub empty_count: i64,
}

impl PipelineStatusLastRunBoards {
    /// Longest error shown, in characters.
    pub const MAX_ERROR: usize = 240;

    pub const MAX_SHORT_BOARDS: usize = 5;

    /// Every other field takes its default; set one by struct update.
    pub fn new(configured: i64, read: i64, listed: i64) -> Self {
        Self {
            configured,
            read,
            failed: 0,
            rate_limited: 0,
            skipped: 0,
            not_reached: 0,
            listed,
            deferred: 0,
            pay_failed: 0,
            pay_skipped: 0,
            gone: 0,
            pay_error: None,
            short: 0,
            items: Vec::new(),
            unrecorded: 0,
            added: None,
            mass: 0,
            mass_marked: 0,
            held: 0,
            clock_behind: 0,
            mass_dead: 0,
            short_dead: 0,
            deaths_deferred: 0,
            mass_held_count: 0,
            mass_held_postings: 0,
            prefiltered: 0,
            stale_count: 0,
            empty_count: 0,
        }
    }

    /// Boards tried but not read: failed and skipped.
    pub fn unread_count(&self) -> i64 {
        self.failed.saturating_add(self.skipped)
    }

    /// "17 of 18 boards read; 412 postings listed"
    pub fn summary(&self) -> String {
        todo!()
    }

    /// Detail and pay counts, or `None` when this listing fetched everything
    /// it listed. Pay failures are the only part that is a failure.
    pub fn fetch_summary(&self) -> Option<String> {
        todo!()
    }

    /// Boards that listed fewer jobs than they count, at most `MAX_SHORT_BOARDS`
    /// named, as vani's `runs show` names them ("wd:acme/External (Acme): 63");
    /// the rest, and short rows on boards `items` left out, are counted.
    /// `None` when no board listed short. Not a failure: the listing is kept,
    /// but stored postings it left out are held as a mass absence.
    pub fn short_summary(&self) -> Option<String> {
        todo!()
    }

    /// How the boards that were not read went, or `None` when every board was read.
    pub fn outcome(&self) -> Option<String> {
        todo!()
    }

    /// The first `limit` boards that were not read, in vani's order.
    pub fn problems(&self, limit: usize) -> Vec<PipelineStatusLastRunBoardsLine> {
        todo!()
    }

    /// What `problems` left out, or `None` when it shows every board not read.
    pub fn more_note(&self, limit: usize) -> Option<String> {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunBoards {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            configured: c.required("configured")?,
            read: c.required("read")?,
            failed: c.required("failed")?,
            rate_limited: c.optional("rate_limited")?.unwrap_or(0),
            skipped: c.required("skipped")?,
            not_reached: c.optional("not_reached")?.unwrap_or(0),
            listed: c.required("listed")?,
            deferred: c.optional("deferred")?.unwrap_or(0),
            pay_failed: c.optional("pay_failed")?.unwrap_or(0),
            pay_skipped: c.optional("pay_skipped")?.unwrap_or(0),
            gone: c.optional("gone")?.unwrap_or(0),
            pay_error: c.optional("pay_error")?,
            short: c.optional("short")?.unwrap_or(0),
            items: c.optional_list("items")?.unwrap_or_default(),
            unrecorded: c.optional("unrecorded")?.unwrap_or(0),
            added: c.optional("added")?,
            mass: c.optional("mass")?.unwrap_or(0),
            mass_marked: c.optional("mass_marked")?.unwrap_or(0),
            held: c.optional("held")?.unwrap_or(0),
            clock_behind: c.optional("clock_behind")?.unwrap_or(0),
            mass_dead: c.optional("mass_dead")?.unwrap_or(0),
            short_dead: c.optional("short_dead")?.unwrap_or(0),
            deaths_deferred: c.optional("deaths_deferred")?.unwrap_or(0),
            mass_held_count: c.optional("mass_held_count")?.unwrap_or(0),
            mass_held_postings: c.optional("mass_held_postings")?.unwrap_or(0),
            prefiltered: c.optional("prefiltered")?.unwrap_or(0),
            stale_count: c.optional("stale_count")?.unwrap_or(0),
            empty_count: c.optional("empty_count")?.unwrap_or(0),
        })
    }
}
wire_struct!(PipelineStatusLastRunBoards);

/// A board's `reconcile` object.
struct ReconcileWire {
    new: Option<i64>,
}

impl WireStruct for ReconcileWire {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            new: c.optional("new")?,
        })
    }
}
wire_struct!(ReconcileWire);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunBoardsItem {
    pub ats: String,
    pub token: String,
    pub company: Option<String>,
    pub outcome: PipelineStatusLastRunBoardsItemOutcome,
    /// Postings the board listed; `None` when it failed or was skipped.
    pub listed: Option<i64>,
    /// Why the board failed or was skipped: adapter text, untrusted.
    /// Show it through `problems`, which bounds it.
    pub error: Option<String>,
    /// New Workday rows past the detail cap: not stored.
    pub deferred: i64,
    /// Greenhouse pay requests that did not land.
    pub pay_failed: i64,
    pub pay_skipped: i64,
    pub pay_error: Option<String>,
    /// Details that answered 404 under a listing that succeeded.
    pub gone: i64,
    /// Rows the board counted but did not list (a Workday listing that
    /// ended short of its own total). Kept, not failed; stored postings it
    /// left out are held as a mass absence.
    pub short: i64,
    /// `reconcile.new`: new ledger rows this board wrote. `None` when the
    /// board was not read. A read board whose key was omitted wrote 0.
    pub reconcile_new: Option<i64>,
}

impl PipelineStatusLastRunBoardsItem {
    /// Every other field takes its default; set one by struct update.
    pub fn new(
        ats: impl Into<String>,
        token: impl Into<String>,
        outcome: PipelineStatusLastRunBoardsItemOutcome,
    ) -> Self {
        Self {
            ats: ats.into(),
            token: token.into(),
            company: None,
            outcome,
            listed: None,
            error: None,
            deferred: 0,
            pay_failed: 0,
            pay_skipped: 0,
            pay_error: None,
            gone: 0,
            short: 0,
            reconcile_new: None,
        }
    }

    /// The board and its error as one line, "ats:token (Company): error": what
    /// a row's Copy error puts on the pasteboard. It is the line vani's failure
    /// report (`vani runs failures`, cmd/vani/runscmd.go boardLine) prints for
    /// the board, and a contract test holds the two equal; the report itself is
    /// vani's, never worded here. The error is untrusted text, kept to one line
    /// of `FailureReport::MAX_LINE` characters.
    pub fn copy_line(&self) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunBoardsItem {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ats: c.required("ats")?,
            token: c.required("token")?,
            company: c.optional("company")?,
            outcome: PipelineStatusLastRunBoardsItemOutcome::from_raw_value(
                &c.required::<String>("outcome")?,
            ),
            listed: c.optional("listed")?,
            error: c.optional("error")?,
            deferred: c.optional("deferred")?.unwrap_or(0),
            pay_failed: c.optional("pay_failed")?.unwrap_or(0),
            pay_skipped: c.optional("pay_skipped")?.unwrap_or(0),
            pay_error: c.optional("pay_error")?,
            gone: c.optional("gone")?.unwrap_or(0),
            short: c.optional("short")?.unwrap_or(0),
            reconcile_new: match c.optional::<ReconcileWire>("reconcile")? {
                Some(wire) => Some(wire.new.unwrap_or(0)),
                None => None,
            },
        })
    }
}
wire_struct!(PipelineStatusLastRunBoardsItem);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineStatusLastRunBoardsItemOutcome {
    Read,
    /// Listing or reconciling failed; the board's postings were left as they were.
    Failed,
    /// The host kept answering HTTP 429 through vani's retries: not broken,
    /// the board's postings were left as they were and it is tried next run.
    RateLimited,
    /// No adapter, or the careers-page source was disabled this run.
    Skipped,
    /// An outcome a newer vani adds: shown as written, never as read.
    Unknown(String),
}

impl PipelineStatusLastRunBoardsItemOutcome {
    pub(crate) fn from_raw_value(raw: &str) -> Self {
        match raw {
            "read" => Self::Read,
            "failed" => Self::Failed,
            "rate_limited" => Self::RateLimited,
            "skipped" => Self::Skipped,
            _ => Self::Unknown(raw.to_owned()),
        }
    }
}

/// A board that was not read, ready to show: one bounded line each.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunBoardsLine {
    /// "Intel (wd intel/External)"
    pub board: String,
    /// "failed", "rate limited", "skipped", or a newer vani's outcome as written.
    pub outcome: String,
    pub error: String,
    /// What Copy error copies: the board's `copy_line`, its whole error.
    pub copy_text: String,
}

/// What one run's advance phase did (advanceReport in cmd/vani/runrecord.go).
/// Eligible is every posting waiting for a stage (live, triaged, unsure,
/// scored), so it is more than the Jobs tab's "awaiting triage" count.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunAdvance {
    pub eligible: i64,
    /// The per-run cap.
    pub limit: i64,
    pub attempted: i64,
    /// Attempted postings no decision backend could read; they stay live.
    pub unread: i64,
    /// Attempted postings that hit another stage error; they wait.
    pub failed: i64,
    /// Not attempted this run; they wait for the next one.
    pub deferred: i64,
    /// `None` when the phase worked through every eligible posting.
    pub stopped: Option<PipelineStatusLastRunAdvanceStop>,
    pub fail_open: PipelineStatusLastRunAdvanceFailOpen,
    pub notes: PipelineStatusLastRunAdvanceNotes,
    /// Concurrent workers when the advance phase ran with >1 worker.
    pub workers: Option<i64>,
}

impl PipelineStatusLastRunAdvance {
    /// Every other field takes its default; set one by struct update.
    pub fn new(eligible: i64, limit: i64, attempted: i64, deferred: i64) -> Self {
        Self {
            eligible,
            limit,
            attempted,
            unread: 0,
            failed: 0,
            deferred,
            stopped: None,
            fail_open: PipelineStatusLastRunAdvanceFailOpen::default(),
            notes: PipelineStatusLastRunAdvanceNotes::default(),
            workers: None,
        }
    }

    /// Parallel triage workers when more than one worker ran.
    pub fn parallel_note(&self) -> Option<String> {
        todo!()
    }

    /// Attempted postings that moved on: neither unread nor failed.
    pub fn advanced(&self) -> i64 {
        self.attempted
            .saturating_sub(self.unread)
            .saturating_sub(self.failed)
            .max(0)
    }

    /// "300 of 2639 eligible postings attempted this run; 2339 wait for the next run"
    pub fn summary(&self) -> String {
        todo!()
    }

    /// How the attempted postings went, or `None` when every one advanced.
    pub fn outcome(&self) -> Option<String> {
        todo!()
    }

    /// Why the phase ended early, or `None` when it worked through everything.
    pub fn stop_note(&self) -> Option<String> {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunAdvance {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            eligible: c.required("eligible")?,
            limit: c.required("limit")?,
            attempted: c.required("attempted")?,
            unread: c.required("unread")?,
            failed: c.required("failed")?,
            deferred: c.required("deferred")?,
            stopped: c
                .optional::<String>("stopped")?
                .filter(|s| !s.is_empty())
                .map(|s| PipelineStatusLastRunAdvanceStop::from_raw_value(&s)),
            fail_open: c.optional("fail_open")?.unwrap_or_default(),
            notes: c.optional("notes")?.unwrap_or_default(),
            workers: c.optional("workers")?,
        })
    }
}
wire_struct!(PipelineStatusLastRunAdvance);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineStatusLastRunAdvanceStop {
    /// The per-run cap (config advance_per_run) was reached.
    Cap,
    /// No decision backend read several postings in a row.
    UnreadStreak,
    /// No decision backend read any posting.
    NoneRead,
    /// Several postings in a row failed a stage other than triage.
    FailStreak,
    /// No attempted posting advanced: each failed or went unread.
    NoneAdvanced,
    Cancelled,
    /// A reason a newer vani adds: shown as written, never as finished.
    Unknown(String),
}

impl PipelineStatusLastRunAdvanceStop {
    pub(crate) fn from_raw_value(raw: &str) -> Self {
        match raw {
            "cap" => Self::Cap,
            "unread_streak" => Self::UnreadStreak,
            "none_read" => Self::NoneRead,
            "fail_streak" => Self::FailStreak,
            "none_advanced" => Self::NoneAdvanced,
            "cancelled" => Self::Cancelled,
            _ => Self::Unknown(raw.to_owned()),
        }
    }
}

/// Postings kept because a check could not run (FailOpenCounts).
/// Coverage unknown is a check that ran and found no must-haves.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PipelineStatusLastRunAdvanceFailOpen {
    pub empty_description: i64,
    pub title_unread: i64,
    pub location_unreadable: i64,
    pub prescore_failed: i64,
    pub coverage_unknown: i64,
    pub other: i64,
}

impl PipelineStatusLastRunAdvanceFailOpen {
    /// Checks that did not run. Coverage unknown is not one of them.
    pub fn unchecked(&self) -> i64 {
        [
            self.empty_description,
            self.title_unread,
            self.location_unreadable,
            self.prescore_failed,
            self.other,
        ]
        .into_iter()
        .fold(0, i64::saturating_add)
    }

    pub fn is_failure(&self) -> bool {
        self.unchecked() > 0
    }

    pub fn summary(&self) -> Option<String> {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunAdvanceFailOpen {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            empty_description: c.optional("empty_description")?.unwrap_or(0),
            title_unread: c.optional("title_unread")?.unwrap_or(0),
            location_unreadable: c.optional("location_unreadable")?.unwrap_or(0),
            prescore_failed: c.optional("prescore_failed")?.unwrap_or(0),
            coverage_unknown: c.optional("coverage_unknown")?.unwrap_or(0),
            other: c.optional("other")?.unwrap_or(0),
        })
    }
}
wire_struct!(PipelineStatusLastRunAdvanceFailOpen);

/// What the notes gate did (NotesCounts). Below the floor and a spent
/// budget are gates. Unknown relevance is a check that could not run.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PipelineStatusLastRunAdvanceNotes {
    pub below_floor: i64,
    pub unknown_relevance: i64,
    pub budget_spent: i64,
}

impl PipelineStatusLastRunAdvanceNotes {
    pub fn new(below_floor: i64, unknown_relevance: i64, budget_spent: i64) -> Self {
        Self {
            below_floor,
            unknown_relevance,
            budget_spent,
        }
    }

    pub fn is_failure(&self) -> bool {
        self.unknown_relevance > 0
    }

    pub fn summary(&self) -> Option<String> {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunAdvanceNotes {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            below_floor: c.optional("below_floor")?.unwrap_or(0),
            unknown_relevance: c.optional("unknown_relevance")?.unwrap_or(0),
            budget_spent: c.optional("budget_spent")?.unwrap_or(0),
        })
    }
}
wire_struct!(PipelineStatusLastRunAdvanceNotes);

/// The decision backends' failed calls in one run, most frequent cause
/// first (backendErrorReport in cmd/vani/backendlog.go).
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunBackendErrors {
    pub causes: Vec<PipelineStatusLastRunBackendErrorsCause>,
    /// Failed calls whose cause vani did not keep (it keeps at most 20).
    pub unrecorded: i64,
}

impl PipelineStatusLastRunBackendErrors {
    /// Longest example shown, in characters.
    pub const MAX_EXAMPLE: usize = 240;

    pub fn new(causes: Vec<PipelineStatusLastRunBackendErrorsCause>, unrecorded: i64) -> Self {
        Self { causes, unrecorded }
    }

    /// Every failed call, recorded cause or not.
    pub fn total_calls(&self) -> i64 {
        todo!()
    }

    /// "22 failed calls to decision backends"
    pub fn summary(&self) -> String {
        todo!()
    }

    /// The first `limit` causes, in vani's order (most frequent first).
    pub fn lines(&self, limit: usize) -> Vec<PipelineStatusLastRunBackendErrorsLine> {
        todo!()
    }

    /// What `lines` left out, or `None` when it shows everything.
    pub fn more_note(&self, limit: usize) -> Option<String> {
        todo!()
    }
}

impl WireStruct for PipelineStatusLastRunBackendErrors {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            causes: c.optional_list("causes")?.unwrap_or_default(),
            unrecorded: c.optional("unrecorded")?.unwrap_or(0),
        })
    }
}
wire_struct!(PipelineStatusLastRunBackendErrors);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunBackendErrorsCause {
    pub backend: String,
    /// Calls that failed this way in the run.
    pub count: i64,
    /// The first such error as the provider worded it: untrusted
    /// text. Show it through `lines`, which bounds it.
    pub example: String,
}

impl PipelineStatusLastRunBackendErrorsCause {
    pub fn new(backend: impl Into<String>, count: i64, example: impl Into<String>) -> Self {
        Self {
            backend: backend.into(),
            count,
            example: example.into(),
        }
    }
}

impl WireStruct for PipelineStatusLastRunBackendErrorsCause {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            backend: c.required("backend")?,
            count: c.required("count")?,
            example: c.required("example")?,
        })
    }
}
wire_struct!(PipelineStatusLastRunBackendErrorsCause);

/// A cause ready to show: names and example bounded, one line each.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusLastRunBackendErrorsLine {
    pub backend: String,
    pub count: i64,
    pub example: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusSchedule {
    pub ok: bool,
    pub reason: Option<String>,
    pub daily_at: Option<String>,
    pub timezone: Option<String>,
    pub next_run: Option<OffsetDateTime>,
    /// Whether a daemon is running to fire the schedule. `None` from a vani
    /// that does not report it, and when vani could not tell: never read
    /// `None` as kept or as not kept.
    pub kept: Option<bool>,
    /// What the schedule not being kept has cost; present only when `kept`
    /// is false.
    pub unkept: Option<PipelineStatusScheduleUnkept>,
}

impl PipelineStatusSchedule {
    /// The schedule is configured but nothing fires it.
    pub fn is_unkept(&self) -> bool {
        self.ok && self.kept == Some(false)
    }
}

impl WireStruct for PipelineStatusSchedule {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.required("ok")?,
            reason: c.optional("reason")?,
            daily_at: c.optional("daily_at")?,
            timezone: c.optional("timezone")?,
            next_run: c.optional_date("next_run")?,
            kept: c.optional("kept")?,
            unkept: c.optional("unkept")?,
        })
    }
}
wire_struct!(PipelineStatusSchedule);

/// `vani status --json`'s `schedule.unkept`. Decoded leniently: a field
/// that does not decode is absent, never a failed status read.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PipelineStatusScheduleUnkept {
    /// Why no daemon is keeping the schedule.
    pub why: Option<String>,
    pub last_run_at: Option<OffsetDateTime>,
    /// The most recent scheduled slot, the one a daemon would have run.
    pub due_at: Option<OffsetDateTime>,
    /// No run has started since `due_at`; `None` when the last run could not be read.
    pub overdue: Option<bool>,
    /// Live postings no run has triaged yet; `None` when they could not be counted.
    pub awaiting_triage: Option<i64>,
    pub advance_per_run: Option<i64>,
    pub runs_needed: Option<i64>,
    /// How to get the schedule kept, and what that needs (vani's words, written for
    /// the terminal: it names `vani launchd plist`). The app shows `APP_HINT` instead.
    pub hint: Option<String>,
}

impl PipelineStatusScheduleUnkept {
    /// What the Pipeline tab says to get the schedule kept: the Run on schedule switch
    /// on the same tab. vani's `hint` is not shown in the app, since its terminal
    /// route (a hand-installed launchd agent) is the wrong advice where the switch is.
    pub const APP_HINT: &'static str =
        "Turn on Run on schedule above. Until then, use Run Now with a higher advance cap.";

    /// "schedule not kept" in one sentence for the Pipeline warning: no
    /// daemon, how long since the last run, and the backlog in runs.
    pub fn summary(&self, daily_at: Option<&str>, now: OffsetDateTime) -> String {
        todo!()
    }
}

impl WireStruct for PipelineStatusScheduleUnkept {
    fn not_an_object() -> Option<Self> {
        Some(Self::default())
    }

    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            why: c.lenient("why"),
            last_run_at: c.lenient_date("last_run_at"),
            due_at: c.lenient_date("due_at"),
            overdue: c.lenient("overdue"),
            awaiting_triage: c.lenient("awaiting_triage"),
            advance_per_run: c.lenient("advance_per_run"),
            runs_needed: c.lenient("runs_needed"),
            hint: c.lenient("hint"),
        })
    }
}
wire_struct!(PipelineStatusScheduleUnkept);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusBackends {
    pub ok: bool,
    pub reason: Option<String>,
    /// The UTC day the spend is for: caps roll over at UTC midnight.
    pub day: String,
    pub items: Vec<PipelineStatusBackend>,
}

impl WireStruct for PipelineStatusBackends {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.required("ok")?,
            reason: c.optional("reason")?,
            day: c.required("day")?,
            items: c.required_list("items")?,
        })
    }
}
wire_struct!(PipelineStatusBackends);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusBackend {
    pub ok: bool,
    pub reason: Option<String>,
    pub name: String,
    /// "llm", or the decision provider ("openrouter", "subq", "gemini") with its "_notes" cap.
    pub kind: String,
    pub cap_usd: f64,
    /// Absent (with `ok` false) when the spend could not be read.
    pub spent_usd: Option<f64>,
    pub remaining_usd: Option<f64>,
    pub exhausted: Option<bool>,
}

impl PipelineStatusBackend {
    /// The kind as the Pipeline tab names it. An unknown kind is shown as itself, never as
    /// another provider's.
    pub fn kind_label(&self) -> String {
        todo!()
    }

    pub fn id(&self) -> String {
        format!("{}:{}", self.kind, self.name)
    }

    /// Fraction of the cap spent, 0...1, or `None` when the spend is unknown.
    pub fn fraction_spent(&self) -> Option<f64> {
        todo!()
    }
}

impl WireStruct for PipelineStatusBackend {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.required("ok")?,
            reason: c.optional("reason")?,
            name: c.required("name")?,
            kind: c.required("kind")?,
            cap_usd: c.required("cap_usd")?,
            spent_usd: c.optional("spent_usd")?,
            remaining_usd: c.optional("remaining_usd")?,
            exhausted: c.optional("exhausted")?,
        })
    }
}
wire_struct!(PipelineStatusBackend);

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineStatusDecide {
    pub ok: bool,
    pub reason: Option<String>,
    pub shadow: Option<String>,
    pub local_configured: bool,
    /// "server" (vani starts the local model's server for each run) or "endpoint".
    pub local_mode: Option<String>,
    pub local_model: Option<String>,
    pub lappi_configured: bool,
}

impl WireStruct for PipelineStatusDecide {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.required("ok")?,
            reason: c.optional("reason")?,
            shadow: c.optional("shadow")?,
            local_configured: c.required("local_configured")?,
            local_mode: c.optional("local_mode")?,
            local_model: c.optional("local_model")?,
            lappi_configured: c.required("lappi_configured")?,
        })
    }
}
wire_struct!(PipelineStatusDecide);

/// One skipped daily slot (skipFacet). A facet that does not decode reads as
/// not ok, never fails the status read, and is not a recorded skip.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PipelineStatusSkip {
    pub ok: bool,
    pub reason: Option<String>,
    pub slot: Option<OffsetDateTime>,
    pub observed_at: Option<OffsetDateTime>,
    pub late_sec: i64,
    pub error: Option<String>,
}

impl PipelineStatusSkip {
    /// Why the slot was skipped, as one line. The error vani stored, or how late it was.
    pub fn detail(&self) -> Option<String> {
        todo!()
    }
}

impl WireStruct for PipelineStatusSkip {
    fn not_an_object() -> Option<Self> {
        Some(Self {
            ok: false,
            reason: Some("vani's skipped-slot section did not decode".to_owned()),
            ..Self::default()
        })
    }

    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.lenient("ok").unwrap_or(false),
            reason: c.lenient("reason"),
            slot: c.lenient_date("slot"),
            observed_at: c.lenient_date("observed_at"),
            late_sec: c.lenient("late_sec").unwrap_or(0),
            error: c.lenient("error"),
        })
    }
}
wire_struct!(PipelineStatusSkip);

/// The last inbox poll (inboxFacet). Counts only: a bad-file name can carry a posting.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PipelineStatusInbox {
    pub ok: bool,
    pub reason: Option<String>,
    pub at: Option<OffsetDateTime>,
    pub error: Option<String>,
    pub bad: i64,
    pub unreadable: i64,
    pub remaining: i64,
    pub folded: i64,
    pub new_count: i64,
    /// Listed duplicates and the other records the fold marked, together.
    pub duplicate: i64,
    pub live: i64,
    /// The folded batches' jobs, and how they split: new, a duplicate of a
    /// stored job, already known, invalid, repeated in a batch, and what no
    /// count names (negative when the counts overrun). Zero from a vani
    /// that does not write them.
    pub jobs: i64,
    pub listed_duplicate: i64,
    pub known: i64,
    pub invalid: i64,
    pub repeated: i64,
    pub unaccounted: i64,
}

impl PipelineStatusInbox {
    /// Counts and the last error, or why the poll could not be read.
    pub fn summary(&self) -> String {
        todo!()
    }

    /// A poll that failed, could not be read, or left files it could not take.
    pub fn needs_attention(&self) -> bool {
        !self.ok
            || self.error.as_deref().is_some_and(|s| !s.is_empty())
            || self.bad > 0
            || self.unreadable > 0
    }
}

impl WireStruct for PipelineStatusInbox {
    fn not_an_object() -> Option<Self> {
        Some(Self {
            ok: false,
            reason: Some("vani's inbox section did not decode".to_owned()),
            ..Self::default()
        })
    }

    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            ok: c.lenient("ok").unwrap_or(false),
            reason: c.lenient("reason"),
            at: c.lenient_date("at"),
            error: c.lenient("error"),
            bad: c.lenient("bad").unwrap_or(0),
            unreadable: c.lenient("unreadable").unwrap_or(0),
            remaining: c.lenient("remaining").unwrap_or(0),
            folded: c.lenient("folded").unwrap_or(0),
            new_count: c.lenient("new").unwrap_or(0),
            duplicate: c.lenient("duplicate").unwrap_or(0),
            live: c.lenient("live").unwrap_or(0),
            jobs: c.lenient("jobs").unwrap_or(0),
            listed_duplicate: c.lenient("listed_duplicate").unwrap_or(0),
            known: c.lenient("known").unwrap_or(0),
            invalid: c.lenient("invalid").unwrap_or(0),
            repeated: c.lenient("repeated").unwrap_or(0),
            unaccounted: c.lenient("unaccounted").unwrap_or(0),
        })
    }
}
wire_struct!(PipelineStatusInbox);

// MARK: - What needs attention

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineIssue {
    pub severity: PipelineIssueSeverity,
    pub title: String,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PipelineIssueSeverity {
    Warning,
    Problem,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PipelineHealth {
    Healthy,
    Warning,
    Problem,
}

// MARK: - Client

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineClient {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub(crate) timeout: Duration,
}

impl PipelineClient {
    /// vani bounds its own read at 8 s.
    pub const TIMEOUT: Duration = Duration::from_secs(15);

    pub const MAX_OUTPUT_BYTES: usize = 1 << 20;

    pub fn new(
        vani_binary: PathBuf,
        config_path: Option<String>,
        state_dir: Option<String>,
        timeout: Duration,
    ) -> Self {
        Self {
            vani_binary,
            config_path,
            state_dir,
            timeout,
        }
    }

    pub fn status(&self) -> anyhow::Result<PipelineStatus> {
        todo!()
    }

    /// Ask the running daemon for a manual run (`vani run-request --json`).
    /// No key is read: the daemon makes the run with its own.
    pub fn request_run(&self, options: &ManualRunOptions) -> anyhow::Result<RunRequestReply> {
        todo!()
    }

    /// The latest run's failure report (`vani runs failures --json`), the one text
    /// Copy failures puts on the pasteboard. vani words it (the failed boards, the
    /// backend errors, the run's error, the log files) and bounds it; this app only
    /// carries it. An older vani has no such command (exit 2) and says so; a reply
    /// with no text is an error, never an empty copy.
    pub fn failure_report(&self) -> anyhow::Result<FailureReport> {
        todo!()
    }

    /// Writes a free, local, redacted diagnostic bundle (`vani support bundle --json --out <path>`).
    pub fn support_bundle(&self, out_path: &str) -> anyhow::Result<SupportBundleReply> {
        todo!()
    }
}

/// `vani support bundle --json`'s reply (cmd/vani/supportcmd.go supportBundleReply).
#[derive(Clone, Debug, PartialEq)]
pub struct SupportBundleReply {
    pub version: i64,
    pub path: Option<String>,
    pub bytes: i64,
    pub warnings: Option<Vec<String>>,
}

impl SupportBundleReply {
    pub const MAX_REPLY_BYTES: usize = 512 << 10;
}

impl WireStruct for SupportBundleReply {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            version: c.required("version")?,
            path: c.optional("path")?,
            bytes: c.required("bytes")?,
            warnings: c.optional_list("warnings")?,
        })
    }
}
wire_struct!(SupportBundleReply);

/// `vani runs failures --json`'s reply (cmd/vani/runscmd.go runFailuresJSON).
#[derive(Clone, Debug, PartialEq)]
pub struct FailureReport {
    pub id: String,
    /// vani's own verdict (runHasFailures); the app's `has_failures` is the same rule.
    pub has_failures: bool,
    /// The report, plain text. When there are no failures it says so.
    pub text: String,
    /// Lines the report's bounds took out of `text`, and lines they shortened; both
    /// are also said in its last line. Zero from a vani that bounds nothing.
    pub cut_lines: i64,
    pub shortened_lines: i64,
}

impl FailureReport {
    /// The contract version this app reads.
    pub const SUPPORTED_VERSION: i64 = 1;

    /// vani cuts a report line at this many characters (maxReportLine).
    pub const MAX_LINE: usize = 600;

    /// vani bounds the report at 24 KiB (maxReportBytes); the reply is that and its JSON framing.
    pub const MAX_REPLY_BYTES: usize = 128 << 10;

    pub fn new(
        id: impl Into<String>,
        has_failures: bool,
        text: impl Into<String>,
        cut_lines: i64,
        shortened_lines: i64,
    ) -> Self {
        Self {
            id: id.into(),
            has_failures,
            text: text.into(),
            cut_lines,
            shortened_lines,
        }
    }
}

impl WireStruct for FailureReport {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            id: c.required("id")?,
            has_failures: c.required("has_failures")?,
            text: c.required("text")?,
            cut_lines: c.optional("cut_lines")?.unwrap_or(0),
            shortened_lines: c.optional("shortened_lines")?.unwrap_or(0),
        })
    }
}
wire_struct!(FailureReport);

/// `vani run-request --json`'s reply.
#[derive(Clone, Debug, PartialEq)]
pub struct RunRequestReply {
    pub requested_at: OffsetDateTime,
    pub options: ManualRunOptions,
    pub daemon_pid: i64,
}

impl WireStruct for RunRequestReply {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            requested_at: c.required_date("requested_at")?,
            options: c.required("options")?,
            daemon_pid: c.required("daemon_pid")?,
        })
    }
}
wire_struct!(RunRequestReply);

/// Canonical support, bug-report, and security policy links for Vani Apply.
pub const SUPPORT_GUIDE: &str = "https://github.com/bharathvbcr/vani/blob/main/SUPPORT.md";
pub const REPORT_BUG: &str =
    "https://github.com/bharathvbcr/vani/issues/new?template=bug_report.yml";
pub const SECURITY_POLICY: &str = "https://github.com/bharathvbcr/vani/blob/main/SECURITY.md";
