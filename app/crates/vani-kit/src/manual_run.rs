//! A run started from the Pipeline tab is `vani run-once` (cmd/vani/main.go)
//! with the overrides chosen in the app, started as a long job whose output goes
//! to <state dir>/runs/manual.log (the previous run's log is kept in runs/history). Its progress and outcome are the run record,
//! read through `vani status --json` like every other run: the app parses no
//! output of the run itself.
//!
//! While the daemon runs it holds the ledger and run-once is refused, so the app
//! asks the daemon instead: `vani run-request --json` (cmd/vani/runrequest.go)
//! with the same flags. The daemon makes the run with its own keys and records
//! it like any other; status's run_request facet says whether it is waiting.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::bank_validator::BankError;
use crate::drafting::{DraftRunner, DraftRunnerPrepared};
use crate::jobs::formatted;
use crate::pipeline::{PipelineStatus, plural};
use crate::run_logs;
use crate::vani_process::{self, LaunchedJob};
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

/// A manual run's overrides: `vani run-once`'s flags (cmd/vani/runoptions.go),
/// and how `vani status --json` reports them (`last_run.options`).
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize)]
pub struct ManualRunOptions {
    /// Cap on postings triaged, scored and explained this run; 0 keeps the
    /// config's advance_per_run.
    pub advance: i64,
    /// Concurrent triage/score/explain workers this run (`--workers`); 0 keeps
    /// the config's advance_concurrency.
    pub workers: i64,
    /// The watchlist boards to list, as "ats:token"; empty lists every board.
    pub boards: Vec<String>,
    /// List and reconcile boards only: no triage, scoring or explaining. No
    /// decision model is called, and none needs to be configured (a run that
    /// advances postings still needs one).
    pub list_only: bool,
    /// Write no digest: the run's roles wait for the next one.
    pub no_digest: bool,
    /// Triage postings located in the United States before the rest
    /// (`--us-first`). It only orders; nothing is dropped. A list-only run has
    /// no advance phase to order, so vani refuses the pair.
    pub us_first: bool,
    /// The run's scope (cmd/vani/runscope.go): triage, score and explain only
    /// the postings at these companies and places, read as `vani jobs list`
    /// reads its flags of the same names. Vani reports them folded (company
    /// keys, USPS codes, areas); empty and false take every posting.
    pub companies: Vec<String>,
    pub states: Vec<String>,
    pub areas: Vec<String>,
    pub remote: bool,
    pub or_remote: bool,
}

impl ManualRunOptions {
    /// config.MaxAdvancePerRun.
    pub const MAX_ADVANCE: i64 = 5000;

    /// config.MaxAdvanceConcurrency.
    pub const MAX_WORKERS: i64 = 16;

    /// maxRunBoards: at most this many --board flags.
    pub const MAX_BOARDS: usize = 500;

    /// One on-demand pass over the backlog: advance (triage, score, explain) at
    /// the config's `advance_per_run`, every board, no digest. The cap stays 0
    /// on purpose. Eligible postings include ones already triaged and waiting
    /// to be scored or explained, so a cap of the awaiting-triage count would
    /// stop short of them. A shorter pass is the sheet's own cap.
    pub const BACKLOG: Self = Self {
        advance: 0,
        workers: 0,
        boards: Vec::new(),
        list_only: false,
        no_digest: true,
        us_first: false,
        companies: Vec::new(),
        states: Vec::new(),
        areas: Vec::new(),
        remote: false,
        or_remote: false,
    };

    /// Shown in the Run Now sheet when Triage now opened it.
    pub const TRIAGE_NOW_BANNER: &'static str = "Triage now prefilled this sheet: every board, advance at advance_per_run (this also scores and explains postings already triaged), and no digest. Changes here apply to this run only and are not kept for the next Run Now.";

    /// "gh:acme": how run-once names a watchlist board.
    pub fn r#ref(ats: &str, token: &str) -> String {
        format!("{ats}:{token}")
    }

    /// The run as the config describes it, which is what the daemon runs.
    pub fn is_default(&self) -> bool {
        self.advance == 0
            && self.workers == 0
            && self.boards.is_empty()
            && !self.list_only
            && !self.no_digest
            && !self.us_first
            && !self.scoped()
    }

    /// Whether the run triages only some companies or places.
    pub fn scoped(&self) -> bool {
        !self.companies.is_empty()
            || !self.states.is_empty()
            || !self.areas.is_empty()
            || self.remote
            || self.or_remote
    }

    /// `vani run-once`'s argv after the command, or the reason vani would
    /// refuse it (the bounds checkRunOptions applies), so a bad choice is
    /// caught before anything starts. `run-request` takes the same flags.
    pub fn arguments(&self, command: &str) -> Result<Vec<String>, BankError> {
        let refuse = |why: String| Err(BankError::new(why, None));
        if !(0..=Self::MAX_ADVANCE).contains(&self.advance) {
            return refuse(format!(
                "the advance cap must be within 1…{}, or 0 for advance_per_run",
                Self::MAX_ADVANCE
            ));
        }
        if !(0..=Self::MAX_WORKERS).contains(&self.workers) {
            return refuse(format!(
                "parallel workers must be within 1…{}, or 0 for advance_concurrency",
                Self::MAX_WORKERS
            ));
        }
        if self.list_only && self.advance != 0 {
            return refuse("a list-only run has no advance phase to cap".to_owned());
        }
        if self.list_only && self.workers != 0 {
            return refuse("a list-only run has no advance phase for parallel workers".to_owned());
        }
        if self.list_only && self.us_first {
            return refuse("a list-only run has no advance phase for US first to order".to_owned());
        }
        if self.boards.len() > Self::MAX_BOARDS {
            return refuse(format!(
                "choose at most {} boards, or all of them",
                Self::MAX_BOARDS
            ));
        }
        let mut args = vec![command.to_owned()];
        if self.advance > 0 {
            args.extend(["--advance".to_owned(), self.advance.to_string()]);
        }
        if self.workers > 0 {
            args.extend(["--workers".to_owned(), self.workers.to_string()]);
        }
        for board in &self.boards {
            let named = board
                .split_once(':')
                .is_some_and(|(ats, token)| !ats.is_empty() && !token.is_empty());
            if !named || board.starts_with('-') {
                return refuse(format!(
                    "board {} is not ats:token",
                    PipelineStatus::bounded(board, 80)
                ));
            }
            args.extend(["--board".to_owned(), board.clone()]);
        }
        if self.scoped() {
            if self.list_only {
                return refuse(
                    "a list-only run has no advance phase to limit to companies or places"
                        .to_owned(),
                );
            }
            if self.remote && self.or_remote {
                return refuse(
                    "only remote and remote-or-these-places exclude each other".to_owned(),
                );
            }
            if self.or_remote && self.states.is_empty() && self.areas.is_empty() {
                return refuse("remote-or-these-places needs a state or an area".to_owned());
            }
            for (flag, items) in [
                ("--company", &self.companies),
                ("--state", &self.states),
                ("--area", &self.areas),
            ] {
                if items.is_empty() {
                    continue;
                }
                // vani splits each list on commas, so an item holding one would become two.
                if items.iter().any(|i| i.trim().is_empty() || i.contains(',')) {
                    return refuse(format!("{flag} needs names without commas"));
                }
                args.extend([flag.to_owned(), items.join(",")]);
            }
            if self.remote {
                args.push("--remote".to_owned());
            }
            if self.or_remote {
                args.push("--or-remote".to_owned());
            }
        }
        if self.list_only {
            args.push("--list-only".to_owned());
        }
        if self.us_first {
            args.push("--us-first".to_owned());
        }
        if self.no_digest {
            args.push("--no-digest".to_owned());
        }
        Ok(args)
    }

    /// The sheet's footer. While the daemon holds the ledger it makes the run;
    /// otherwise another vani holding the ledger is why a run is refused.
    pub fn run_footnote(daemon_running: bool) -> String {
        if daemon_running {
            "The daemon is running and holds the ledger, so it will make this run with its own keys.".to_owned()
        } else {
            "A run is refused while another vani holds the ledger.".to_owned()
        }
    }

    /// What Triage now tells the person before they confirm.
    /// `waiting` is the awaiting-triage count. `advance_per_run` is
    /// `schedule.unkept.advance_per_run` when that facet carries it. The two
    /// numbers are separate sentences: the cap also scores and explains
    /// postings already past triage, and a kept schedule omits the number.
    pub fn backlog_help(waiting: i64, advance_per_run: Option<i64>) -> String {
        let waiting_sentence = match waiting {
            ..1 => "Nothing is awaiting triage.".to_owned(),
            1 => "1 posting is awaiting triage.".to_owned(),
            _ => format!("{} postings are awaiting triage.", formatted(waiting)),
        };
        let cap_sentence = match advance_per_run.filter(|cap| *cap > 0) {
            Some(cap) if waiting > cap => {
                // Slots also go to scoring and explaining, so more of this list can
                // stay than waiting minus the cap. The count is a floor.
                let rest = match waiting - cap {
                    1 => "At least 1 awaiting triage stays for a later run.".to_owned(),
                    rest => format!(
                        "At least {} awaiting triage stay for a later run.",
                        formatted(rest)
                    ),
                };
                format!(
                    "This pass advances at most {} postings (advance_per_run). That cap also covers scoring and explaining postings already past triage. {rest}",
                    formatted(cap)
                )
            }
            Some(cap) => format!(
                "The cap is advance_per_run of {}. It is not the awaiting-triage count, because this pass also scores and explains postings already past triage.",
                formatted(cap)
            ),
            None => "The cap is advance_per_run. It is not the awaiting-triage count, because this pass also scores and explains postings already past triage. This status does not say what advance_per_run is.".to_owned(),
        };
        format!(
            "{waiting_sentence} {cap_sentence} Every board is listed first. No digest is written. A cap set in the sheet is a shorter pass. Start Run is what spends. These choices are not kept for the next Run Now."
        )
    }

    /// Help for the Triage now button. `kept` is `schedule.kept` and
    /// `advance_per_run` is `schedule.unkept.advance_per_run`. Go reports that
    /// number only while the schedule is unkept, so a kept or unknown schedule
    /// is not given a cap from a stray value.
    pub fn backlog_help_for_schedule(
        waiting: i64,
        kept: Option<bool>,
        advance_per_run: Option<i64>,
    ) -> String {
        Self::backlog_help(waiting, advance_per_run.filter(|_| kept == Some(false)))
    }

    /// "3 boards; advance cap 50; US first; advancing only postings at acme in
    /// TX; no digest", as `vani runs show` words it (optionsSummary). `None` for a
    /// run with no overrides.
    pub fn summary(&self) -> Option<String> {
        if self.is_default() {
            return None;
        }
        let mut parts = Vec::new();
        let counted = |n: i64, noun: &str| format!("{n} {noun}{}", plural(n));
        if !self.boards.is_empty() {
            parts.push(counted(self.boards.len() as i64, "board"));
        }
        if self.list_only {
            parts.push("list only".to_owned());
        } else if self.advance > 0 {
            parts.push(format!("advance cap {}", self.advance));
        }
        if self.workers > 0 {
            parts.push(counted(self.workers, "worker"));
        }
        if self.us_first {
            parts.push("US first".to_owned());
        }
        if let Some(scope) = self.scope_words() {
            parts.push(format!("advancing only {scope}"));
        }
        if self.no_digest {
            parts.push("no digest".to_owned());
        }
        Some(parts.join("; "))
    }

    /// The scope as vani's scopeWords says it: "postings at acme, initech in
    /// TX or remote", "remote postings". `None` for no scope.
    pub fn scope_words(&self) -> Option<String> {
        if !self.scoped() {
            return None;
        }
        let mut words = if self.remote {
            "remote postings"
        } else {
            "postings"
        }
        .to_owned();
        if !self.companies.is_empty() {
            let shown = &self.companies[..self.companies.len().min(5)];
            words += &format!(" at {}", shown.join(", "));
            let more = self.companies.len() - shown.len();
            if more > 0 {
                words += &format!(" and {more} more companies");
            }
        }
        let places = [self.states.as_slice(), self.areas.as_slice()]
            .concat()
            .join(", ");
        if !places.is_empty() {
            words += &format!(" in {places}");
            if self.or_remote {
                words += " or remote";
            }
        }
        Some(words)
    }
}

/// Lenient: Go omits each field at its zero value.
impl WireStruct for ManualRunOptions {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            advance: c.optional("advance")?.unwrap_or(0),
            workers: c.optional("workers")?.unwrap_or(0),
            boards: c.optional_list("boards")?.unwrap_or_default(),
            list_only: c.optional("list_only")?.unwrap_or(false),
            no_digest: c.optional("no_digest")?.unwrap_or(false),
            us_first: c.optional("us_first")?.unwrap_or(false),
            companies: c.optional_list("companies")?.unwrap_or_default(),
            states: c.optional_list("states")?.unwrap_or_default(),
            areas: c.optional_list("areas")?.unwrap_or_default(),
            remote: c.optional("remote")?.unwrap_or(false),
            or_remote: c.optional("or_remote")?.unwrap_or(false),
        })
    }
}
wire_struct!(ManualRunOptions);

/// The open Run Now sheet. `id` is its presentation identity and is left out
/// of equality, which compares the source and the options only.
#[derive(Clone, Debug)]
pub struct RunSheet {
    /// Unique among the sheets this process has opened.
    pub id: u64,
    pub options: ManualRunOptions,
    pub source: RunSheetSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunSheetSource {
    TriageNow,
    RunNow,
}

impl RunSheetSource {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::TriageNow => "triageNow",
            Self::RunNow => "runNow",
        }
    }
}

impl PartialEq for RunSheet {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.options == other.options
    }
}

impl Eq for RunSheet {}

impl RunSheet {
    pub fn new(options: ManualRunOptions, source: RunSheetSource) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            options,
            source,
        }
    }

    /// Run Now keeps the confirmed choices. Triage now does not.
    pub fn remembers(&self) -> bool {
        self.source == RunSheetSource::RunNow
    }

    /// Present only when Triage now opened the sheet.
    pub fn banner(&self) -> Option<String> {
        (self.source == RunSheetSource::TriageNow)
            .then(|| ManualRunOptions::TRIAGE_NOW_BANNER.to_owned())
    }

    /// Banner, footer and whether Start Run keeps the choices. The sheet view
    /// shows this and passes `remembers` through; it does not decide them.
    pub fn presentation(&self, daemon_running: bool) -> RunSheetPresentation {
        RunSheetPresentation::new(
            self.options.clone(),
            self.banner(),
            ManualRunOptions::run_footnote(daemon_running),
            self.remembers(),
        )
    }
}

// Words the Run Now sheet shows beside each choice. Titles stay short; the
// detail says what the choice changes for this run. The bounds are those of
// `ManualRunOptions`, so the sentence and the flag vani accepts stay the same.

pub const EVERY_BOARD_DETAIL: &str =
    "Lists every board on the watchlist, then triages what they added.";
pub const CHOSEN_BOARD_DETAIL: &str =
    "Lists only the boards you tick. The others are left for the daily run.";

pub const ADVANCE_TITLE: &str = "Advance new postings";
pub const ADVANCE_DETAIL: &str = "Triage, score, and explain postings this run. Off only lists and reconciles the boards: new postings stay live, and no decision model is called.";

pub const CAP_TITLE: &str = "Cap how many postings advance";
pub const CAP_DETAIL: &str = "Stop after this many postings, from 1 to 5,000. Off uses the configured advance_per_run. Scoring and explaining postings already past triage counts toward the same cap.";
pub const CAP_LABEL: &str = "Postings this run";

pub const WORKERS_TITLE: &str = "Use several workers";
pub const WORKERS_DETAIL: &str = "Triage, score, and explain this many postings at the same time, from 1 to 16. Off uses the configured advance_concurrency.";
pub const WORKERS_LABEL: &str = "Workers";

// CAP_DETAIL and WORKERS_DETAIL spell these bounds out.
const _: () = assert!(ManualRunOptions::MAX_ADVANCE == 5000 && ManualRunOptions::MAX_WORKERS == 16);

pub const US_TITLE: &str = "Triage US postings first";
pub const US_DETAIL: &str = "Advance postings located in the United States before the rest. It only changes the order; nothing is dropped.";

/// What the Run Now sheet shows for one `RunSheet`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSheetPresentation {
    pub options: ManualRunOptions,
    pub banner: Option<String>,
    pub footnote: String,
    pub remembers: bool,
}

impl RunSheetPresentation {
    pub fn new(
        options: ManualRunOptions,
        banner: Option<String>,
        footnote: String,
        remembers: bool,
    ) -> Self {
        Self {
            options,
            banner,
            footnote,
            remembers,
        }
    }
}

/// Starts `vani run-once` as a long job, with the keys drafting uses (the
/// pipeline calls decision models): through anthropic-account when Vani's
/// config names the anthropic provider, with the OpenRouter key from the Keychain.
pub struct ManualRunLauncher {
    pub runner: DraftRunner,
}

impl ManualRunLauncher {
    /// The variable that tells `vani run-once` where its output goes (cmd/vani/runlog.go
    /// runLogEnv); vani records the path, once it passes its own check that the
    /// path is a file under <state>/runs, in the run record's `log`.
    pub const LOG_ENVIRONMENT_KEY: &'static str = "VANI_RUN_LOG";

    pub fn new(runner: DraftRunner) -> Self {
        Self { runner }
    }

    /// Where a manual run's output goes: <state dir>/runs/manual.log, beside
    /// the run record. Each run replaces it, after moving the previous one to
    /// runs/history/manual-<run id>.log (`run_logs::rotate`, newest 20 within 8 MiB).
    pub fn log_url(state_dir: &str) -> PathBuf {
        Path::new(state_dir).join("runs").join("manual.log")
    }

    /// Start the run. It may wait on a Keychain prompt, so call it off the main
    /// thread. Fails when the options are refused or vani cannot start; a run
    /// vani refuses after starting (another vani holds the ledger) exits
    /// non-zero, and `vani_process::last_vani_line` reads why from the log.
    pub fn start(
        &self,
        options: &ManualRunOptions,
        state_dir: &str,
        on_exit: Arc<dyn Fn(i32) + Send + Sync>,
    ) -> anyhow::Result<Arc<LaunchedJob>> {
        if state_dir.is_empty() {
            return Err(BankError::new("vani has not reported its state folder yet", None).into());
        }
        let args = options.arguments("run-once")?;
        let launch = match self.runner.prepare(&args, true, true) {
            DraftRunnerPrepared::Launch(launch) => launch,
            DraftRunnerPrepared::Refused(reply) => {
                let why = reply
                    .error
                    .unwrap_or_else(|| "vani could not be started".to_owned());
                return Err(BankError::new(why, None).into());
            }
        };
        // The launch truncates manual.log: keep the previous run's first (run_logs).
        run_logs::rotate(state_dir, run_logs::MAX_KEPT, run_logs::MAX_KEPT_BYTES)?;
        let log = Self::log_url(state_dir);
        // vani records this path in the run's record, so `vani runs failures`
        // names this run's log. An environment variable, not a flag: a vani
        // that predates it ignores it and still runs.
        let mut environment = launch.environment;
        environment.insert(
            Self::LOG_ENVIRONMENT_KEY.to_owned(),
            log.to_string_lossy().into_owned(),
        );
        vani_process::launch(
            &launch.program,
            &launch.arguments,
            &environment,
            &log,
            false,
            on_exit,
        )
        .map(Arc::new)
    }
}

#[cfg(test)]
mod tests;
