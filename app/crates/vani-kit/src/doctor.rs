//! Ports `Doctor.swift`.
//!
//! The pipeline doctor (cmd/vani/doctorcmd.go, internal/doctor): Claude, through the configured llm
//! model (Opus), reads the run history and run logs for boards that read nothing without failing, and a
//! seeded sample of dropped postings for drops made for the wrong reason. It is a report: no posting,
//! rule or board changes. Everything goes through vani, never the state folder: `--dry-run --json`
//! prices it and sends nothing, a real run spends at most `--budget-usd`, and `--last --json` is the
//! newest report written (here or from a shell). The reply's shape is pinned by a golden file Go writes
//! (macos/Tests/VaniApplyKitTests/Fixtures/doctor/reply.json, from cmd/vani/doctorwire_test.go).
//!
//! Every string in a report but the counts came from a board, a posting or the model: views show it
//! verbatim, never as Markdown.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use time::OffsetDateTime;

use crate::drafting::{DraftRunner, DraftRunnerInvocation, DraftRunnerInvokeOptions, refusal};
use crate::retriage::{RetriageFailure, RetriageOutcome, no_keychain};
use crate::retriage_batch::RetriageBatchClient;
use crate::vani_process::{self, CancelFlag, VaniProcessOutcome};
use crate::wire::{WireError, WireObject, read_object};

type FieldResult<T> = Result<T, WireError>;

/// A list Go may write as null or leave out, read as empty.
fn list<T: DeserializeOwned>(f: &WireObject, key: &str) -> FieldResult<Vec<T>> {
    Ok(f.optional_list(key)?.unwrap_or_default())
}

fn int(f: &WireObject, key: &str) -> FieldResult<i64> {
    Ok(f.optional(key)?.unwrap_or(0))
}

/// A text; an empty one is none.
fn text(f: &WireObject, key: &str) -> FieldResult<Option<String>> {
    Ok(f.optional::<String>(key)?.filter(|s| !s.is_empty()))
}

/// A text absent or null read as empty.
fn text_or_empty(f: &WireObject, key: &str) -> FieldResult<String> {
    Ok(f.optional(key)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorStratum {
    pub name: String,
    pub pool: i64,
    pub taken: i64,
}

impl<'de> Deserialize<'de> for DoctorStratum {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorStratum {
                name: f.required("name")?,
                pool: f.required("pool")?,
                taken: f.required("taken")?,
            })
        })
    }
}

/// A pattern the model saw across several boards or drops, with the fix it proposes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorPattern {
    pub title: String,
    pub detail: String,
    pub refs: Vec<String>,
    pub fix: String,
}

impl<'de> Deserialize<'de> for DoctorPattern {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorPattern {
                title: f.required("title")?,
                detail: text_or_empty(f, "detail")?,
                refs: list(f, "refs")?,
                fix: text_or_empty(f, "fix")?,
            })
        })
    }
}

/// One of the two requests: how many it was sent, how many it judged, and why it failed if it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorPart {
    pub asked: i64,
    pub answered: i64,
    pub error: Option<String>,
    pub patterns: Vec<DoctorPattern>,
    /// The reply as received, when it could not be read (kept so a paid answer is not lost).
    pub raw_reply: Option<String>,
}

impl DoctorPart {
    /// Everything sent was judged and nothing failed.
    pub fn complete(&self) -> bool {
        self.error.is_none() && self.answered >= self.asked
    }
}

impl<'de> Deserialize<'de> for DoctorPart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorPart {
                asked: int(f, "asked")?,
                answered: int(f, "answered")?,
                error: text(f, "error")?,
                patterns: list(f, "patterns")?,
                raw_reply: text(f, "raw_reply")?,
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorBoardFinding {
    pub board: String,
    pub verdict: String,
    pub confidence: String,
    pub evidence: String,
    pub next_step: String,
}

impl DoctorBoardFinding {
    pub fn id(&self) -> &str {
        &self.board
    }
}

impl<'de> Deserialize<'de> for DoctorBoardFinding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorBoardFinding {
                board: f.required("board")?,
                verdict: f.required("verdict")?,
                confidence: f.required("confidence")?,
                evidence: f.required("evidence")?,
                next_step: f.required("next_step")?,
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorDropFinding {
    pub key: String,
    pub verdict: String,
    pub cause: String,
    pub why: String,
}

impl DoctorDropFinding {
    pub fn id(&self) -> &str {
        &self.key
    }
}

impl<'de> Deserialize<'de> for DoctorDropFinding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorDropFinding {
                key: f.required("key")?,
                verdict: f.required("verdict")?,
                cause: f.required("cause")?,
                why: f.required("why")?,
            })
        })
    }
}

/// A posting the drop review was sent: its title and stratum, not its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorSampledDrop {
    pub key: String,
    pub stratum: String,
    pub company: String,
    pub title: String,
    pub body_missing: bool,
}

impl<'de> Deserialize<'de> for DoctorSampledDrop {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorSampledDrop {
                key: f.required("key")?,
                stratum: text_or_empty(f, "stratum")?,
                company: text_or_empty(f, "company")?,
                title: text_or_empty(f, "title")?,
                body_missing: f.optional("body_missing")?.unwrap_or(false),
            })
        })
    }
}

/// What the run history says about one board, computed by vani before any model reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorSignal {
    pub board: String,
    pub company: Option<String>,
    pub signals: Vec<String>,
    pub runs: i64,
    pub runs_from_log: i64,
    pub reads: i64,
    pub zero_reads: i64,
    pub failures: i64,
    pub median_listed: i64,
    pub latest_listed: Option<i64>,
    /// Oldest first; -1 is a run that did not read the board.
    pub listed_series: Vec<i64>,
    pub max_missed: i64,
    pub last_error: Option<String>,
    pub raw_details: Vec<String>,
}

impl DoctorSignal {
    pub fn id(&self) -> &str {
        &self.board
    }
}

impl<'de> Deserialize<'de> for DoctorSignal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorSignal {
                board: f.required("board")?,
                company: text(f, "company")?,
                signals: list(f, "signals")?,
                runs: int(f, "runs")?,
                runs_from_log: int(f, "runs_from_log")?,
                reads: int(f, "reads")?,
                zero_reads: int(f, "zero_reads")?,
                failures: int(f, "failures")?,
                median_listed: int(f, "median_listed")?,
                latest_listed: f.optional("latest_listed")?,
                listed_series: list(f, "listed_series")?,
                max_missed: int(f, "max_missed_in_one_run")?,
                last_error: text(f, "last_error")?,
                raw_details: list(f, "raw_details")?,
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorLogLine {
    pub text: String,
    pub count: i64,
    pub logs: i64,
}

impl<'de> Deserialize<'de> for DoctorLogLine {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorLogLine {
                text: f.required("text")?,
                count: f.required("count")?,
                logs: f.required("logs")?,
            })
        })
    }
}

/// The run logs' distinct trouble lines, and how much of the logs could not be read or was held back.
/// The default is the empty digest, for a report that carries none.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DoctorLogDigest {
    pub lines: Vec<DoctorLogLine>,
    pub logs_read: i64,
    pub lines_seen: i64,
    pub distinct: i64,
    pub left_out: i64,
    /// Trouble lines withheld for an identifying word (never sent).
    pub withheld: i64,
    pub too_long: i64,
    pub unreadable: Vec<String>,
    pub tail_only_for: Vec<String>,
}

impl<'de> Deserialize<'de> for DoctorLogDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorLogDigest {
                lines: list(f, "lines")?,
                logs_read: int(f, "logs_read")?,
                lines_seen: int(f, "lines_seen")?,
                distinct: int(f, "distinct")?,
                left_out: int(f, "left_out")?,
                withheld: int(f, "withheld")?,
                too_long: int(f, "too_long")?,
                unreadable: list(f, "unreadable")?,
                tail_only_for: list(f, "tail_only_for")?,
            })
        })
    }
}

/// A written report (internal/doctor.Report).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub at: OffsetDateTime,
    pub model: String,
    pub through: Option<OffsetDateTime>,
    pub seed: Option<String>,
    pub boards: DoctorPart,
    pub board_findings: Vec<DoctorBoardFinding>,
    /// Boards that tripped a signal but were not judged.
    pub boards_not_examined: Vec<String>,
    pub drops: DoctorPart,
    pub drop_findings: Vec<DoctorDropFinding>,
    pub drops_not_examined: Vec<String>,
    pub drops_sent: Vec<DoctorSampledDrop>,
    pub strata: Vec<DoctorStratum>,
    pub signals: Vec<DoctorSignal>,
    pub logs: DoctorLogDigest,
    pub unrecorded_boards_newest_run: i64,
    pub recovered_from_logs: i64,
    pub run_problems: Vec<String>,
    pub runs_with_unnamed_boards_and_no_log: i64,
}

impl DoctorReport {
    /// Both parts judged everything they were sent.
    pub fn complete(&self) -> bool {
        self.boards.complete() && self.drops.complete()
    }

    pub fn signal(&self, board: &str) -> Option<&DoctorSignal> {
        self.signals.iter().find(|s| s.board == board)
    }

    pub fn sampled(&self, key: &str) -> Option<&DoctorSampledDrop> {
        self.drops_sent.iter().find(|d| d.key == key)
    }
}

impl<'de> Deserialize<'de> for DoctorReport {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorReport {
                at: f.required_date("at")?,
                model: f.required("model")?,
                through: f.optional_date("through")?,
                seed: text(f, "seed")?,
                boards: f.required("boards")?,
                board_findings: list(f, "board_findings")?,
                boards_not_examined: list(f, "boards_not_examined")?,
                drops: f.required("drops")?,
                drop_findings: list(f, "drop_findings")?,
                drops_not_examined: list(f, "drops_not_examined")?,
                drops_sent: list(f, "drops_sent")?,
                strata: list(f, "strata")?,
                signals: list(f, "signals")?,
                logs: f.optional("logs")?.unwrap_or_default(),
                unrecorded_boards_newest_run: int(f, "unrecorded_boards_newest_run")?,
                recovered_from_logs: int(f, "board_reads_recovered_from_logs")?,
                run_problems: list(f, "run_problems")?,
                runs_with_unnamed_boards_and_no_log: int(f, "runs_with_unnamed_boards_and_no_log")?,
            })
        })
    }
}

/// `vani doctor --json`: the plan (a dry run's whole reply) and, for a real run, the report.
#[derive(Debug, Clone, PartialEq)]
pub struct DoctorReply {
    pub model: String,
    pub runs_read: i64,
    pub run_problems: Vec<String>,
    pub boards_signaled: i64,
    pub recovered_from_logs: i64,
    pub runs_with_unnamed_boards_and_no_log: i64,
    pub drops_sampled: i64,
    /// The drop sample's seed; passed back so the run asks what was priced.
    pub seed: Option<String>,
    pub strata: Vec<DoctorStratum>,
    pub drops_left_out: BTreeMap<String, i64>,
    pub worst_case_usd: f64,
    /// Each request's size line, by part ("boards", "drops").
    pub requests: BTreeMap<String, String>,
    /// The written report's .md (real runs).
    pub report: Option<String>,
    /// Every refusal passed and the first request was about to go: false means nothing was spent.
    pub sent: bool,
    pub result: Option<DoctorReport>,
    pub error: Option<String>,
    pub code: Option<String>,
}

impl DoctorReply {
    /// A dry run that found nothing to ask: no board tripped a signal and no drop was sampled.
    pub fn nothing_to_ask(&self) -> bool {
        self.requests.is_empty()
    }
}

impl<'de> Deserialize<'de> for DoctorReply {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorReply {
                model: f.required("model")?,
                runs_read: int(f, "runs_read")?,
                run_problems: list(f, "run_problems")?,
                boards_signaled: int(f, "boards_signaled")?,
                recovered_from_logs: int(f, "board_reads_recovered_from_logs")?,
                runs_with_unnamed_boards_and_no_log: int(f, "runs_with_unnamed_boards_and_no_log")?,
                drops_sampled: int(f, "drops_sampled")?,
                seed: text(f, "seed")?,
                strata: list(f, "strata")?,
                drops_left_out: f.optional("drops_left_out")?.unwrap_or_default(),
                worst_case_usd: f.required("worst_case_usd")?,
                requests: f.optional("requests")?.unwrap_or_default(),
                report: text(f, "report")?,
                // Required: a vani too old to say whether it sent anything is not trusted to say it did not.
                sent: f.required("sent")?,
                result: f.optional("result")?,
                error: text(f, "error")?,
                code: text(f, "code")?,
            })
        })
    }
}

/// `vani doctor --last --json`: the newest report written, or neither field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DoctorLast {
    pub report: Option<String>,
    pub result: Option<DoctorReport>,
}

impl<'de> Deserialize<'de> for DoctorLast {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(DoctorLast {
                report: text(f, "report")?,
                result: f.optional("result")?,
            })
        })
    }
}

/// How a real run ended.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum DoctorRunOutcome {
    /// vani exited 0: a complete review, or nothing to ask (`result` is `None`).
    Finished(DoctorReply),
    /// vani refused or failed. `reply` is vani's own when it wrote one: `sent` says whether anything
    /// may have been spent, and a partial review still carries `result` and `report`.
    Failed {
        failure: RetriageFailure,
        reply: Option<DoctorReply>,
    },
    /// The owner stopped it. A request already sent was paid for.
    Cancelled,
}

/// Runs `vani doctor`. The key reaches the child as it does for a re-triage (the draft runner, with
/// `VANI_NO_KEYCHAIN=1`); the estimate and `--last` start vani with no key.
#[derive(Clone)]
pub struct DoctorClient {
    pub runner: DraftRunner,
    pub(crate) quick_timeout: Duration,
    pub(crate) run_timeout: Duration,
}

impl DoctorClient {
    /// vani's doctorMaxBudgetUSD.
    pub const MAX_BUDGET_USD: f64 = 20.0;
    /// A dry run on the live state took 2.7 s (30 run logs, the ledger); this is the ceiling.
    pub const QUICK_TIMEOUT: Duration = Duration::from_secs(120);
    /// Two requests, each up to internal/doctor's ten-minute ceiling, plus reading the state.
    pub const RUN_TIMEOUT: Duration = Duration::from_secs(22 * 60);
    /// A reply carries the report: two raw replies of at most 64 KiB and bounded findings.
    pub(crate) const MAX_REPLY_BYTES: usize = 8 << 20;

    /// The app passes `QUICK_TIMEOUT` and `RUN_TIMEOUT`.
    pub fn new(
        runner: DraftRunner,
        quick_timeout: Duration,
        run_timeout: Duration,
    ) -> DoctorClient {
        DoctorClient {
            runner,
            quick_timeout,
            run_timeout,
        }
    }

    pub(crate) fn arguments(
        dry_run: bool,
        budget_usd: Option<f64>,
        seed: Option<&str>,
    ) -> Vec<String> {
        let mut args = vec!["doctor".to_string(), "--json".to_string()];
        if dry_run {
            args.push("--dry-run".to_string());
        }
        if let Some(budget) = budget_usd {
            args.extend(["--budget-usd".to_string(), format!("{budget:.2}")]);
        }
        if let Some(seed) = seed.filter(|s| !s.is_empty()) {
            args.extend(["--seed".to_string(), seed.to_string()]);
        }
        args
    }

    /// What a review would send and its worst case. Spends nothing. Blocks.
    pub fn plan(&self, cancellation: Option<Arc<CancelFlag>>) -> RetriageOutcome<DoctorReply> {
        let args = Self::arguments(true, None, None);
        match Self::read(self.invoke(&args, self.quick_timeout, false, cancellation)) {
            Ok((reply, 0)) => RetriageOutcome::Success(reply),
            Ok((reply, _)) => RetriageOutcome::Failure(Self::failure(&reply)),
            Err(f) if f.code == "cancelled" => RetriageOutcome::Cancelled,
            Err(f) => RetriageOutcome::Failure(f),
        }
    }

    /// Ask the model. Spends at most `budget_usd` (vani refuses before sending when the worst case is
    /// over it, or over the daily llm cap's headroom). Blocks for up to `run_timeout`.
    pub fn run(
        &self,
        budget_usd: f64,
        seed: Option<&str>,
        cancellation: Option<Arc<CancelFlag>>,
    ) -> DoctorRunOutcome {
        if !(budget_usd > 0.0 && budget_usd <= Self::MAX_BUDGET_USD) {
            let message = format!(
                "the budget must be more than $0 and at most ${}",
                Self::MAX_BUDGET_USD as i64
            );
            return DoctorRunOutcome::Failed {
                failure: RetriageFailure::new("bad_request", message),
                reply: None,
            };
        }
        let args = Self::arguments(false, Some(budget_usd), seed);
        match Self::read(self.invoke(&args, self.run_timeout, true, cancellation)) {
            Ok((reply, 0)) => DoctorRunOutcome::Finished(reply),
            Ok((reply, _)) => DoctorRunOutcome::Failed {
                failure: Self::failure(&reply),
                reply: Some(reply),
            },
            Err(f) if f.code == "cancelled" => DoctorRunOutcome::Cancelled,
            Err(failure) => DoctorRunOutcome::Failed {
                failure,
                reply: None,
            },
        }
    }

    /// The newest report written. Spends nothing. Blocks.
    pub fn last(&self, cancellation: Option<Arc<CancelFlag>>) -> RetriageOutcome<DoctorLast> {
        let args = ["doctor", "--last", "--json"].map(String::from);
        let out = match self.invoke(&args, self.quick_timeout, false, cancellation) {
            DraftRunnerInvocation::Failure(reply) if reply.code.as_deref() == Some("cancelled") => {
                return RetriageOutcome::Cancelled;
            }
            DraftRunnerInvocation::Failure(reply) => {
                return RetriageOutcome::Failure(RetriageFailure::not_started(reply));
            }
            DraftRunnerInvocation::Output(out) => out,
        };
        if out.truncated {
            return RetriageOutcome::Failure(Self::too_large());
        }
        if out.status == Some(0)
            && let Ok(last) = serde_json::from_slice(&out.stdout)
        {
            return RetriageOutcome::Success(last);
        }
        RetriageOutcome::Failure(
            RetriageBatchClient::failure(&out.stdout)
                .unwrap_or_else(|| Self::no_reply(&out, "without the newest report")),
        )
    }

    fn invoke(
        &self,
        args: &[String],
        timeout: Duration,
        uses_model: bool,
        cancellation: Option<Arc<CancelFlag>>,
    ) -> DraftRunnerInvocation {
        let options = DraftRunnerInvokeOptions {
            timeout: Some(timeout),
            uses_model,
            max_output_bytes: Self::MAX_REPLY_BYTES,
            extra_environment: no_keychain(),
            cancellation,
            ..Default::default()
        };
        self.runner.invoke(args, options)
    }

    /// vani's reply and its exit status. The reply is read whole before any failure envelope, so a
    /// partial review's report is kept.
    fn read(invocation: DraftRunnerInvocation) -> Result<(DoctorReply, i32), RetriageFailure> {
        let out = match invocation {
            DraftRunnerInvocation::Failure(reply) => {
                return Err(RetriageFailure::not_started(reply));
            }
            DraftRunnerInvocation::Output(out) => out,
        };
        if out.truncated {
            return Err(Self::too_large());
        }
        let status = out.status.unwrap_or(1);
        if let Ok(mut reply) = serde_json::from_slice::<DoctorReply>(&out.stdout) {
            if status != 0
                && reply.error.is_none()
                && let Some(refusal) = refusal(&out.stderr)
            {
                reply.error = Some(refusal);
                reply.code = Some("account".to_string());
            }
            return Ok((reply, status));
        }
        if let Some(f) = RetriageBatchClient::failure(&out.stdout) {
            return Err(f);
        }
        Err(match refusal(&out.stderr) {
            Some(refusal) => RetriageFailure::new("account", refusal),
            None => Self::no_reply(&out, "without a reply"),
        })
    }

    fn failure(r: &DoctorReply) -> RetriageFailure {
        RetriageFailure::new(
            r.code.as_deref().unwrap_or("unknown"),
            r.error
                .as_deref()
                .unwrap_or("vani doctor failed without saying why"),
        )
    }

    fn too_large() -> RetriageFailure {
        RetriageFailure::new("too_large", "vani doctor's reply was larger than 8 MB")
    }

    fn no_reply(out: &VaniProcessOutcome, what: &str) -> RetriageFailure {
        let too_old = "this vani has no doctor that answers the app; rebuild the app";
        RetriageFailure::new(
            vani_process::code(out),
            vani_process::no_reply("vani doctor", out, what, Some(too_old)),
        )
    }
}

// MARK: DoctorPresentation

// The doctor's words and judgements for the Pipeline tab, kept here so they are tested.

/// The order is the order findings are listed in: the ones to act on first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DoctorPresentationTone {
    Problem,
    Watch,
    Fine,
}

/// The budget offered for a worst case: a quarter over it, rounded up to the next quarter dollar,
/// and never under the worst case. `None` when even the worst case is over vani's ceiling.
pub fn suggested_budget(worst_usd: f64) -> Option<f64> {
    let ceiling = DoctorClient::MAX_BUDGET_USD;
    if !(0.0..=ceiling).contains(&worst_usd) {
        return None;
    }
    let padded = (worst_usd * 1.25 * 4.0).ceil() / 4.0;
    let at_least = (worst_usd * 100.0).ceil() / 100.0;
    Some(padded.max(at_least).max(0.25).min(ceiling))
}

/// Whether `budget` covers `worst_usd` as vani will check it (in cents, rounded as it is passed).
pub fn covers(budget: f64, worst_usd: f64) -> bool {
    let passed = (budget * 100.0).round() / 100.0;
    passed > 0.0 && passed <= DoctorClient::MAX_BUDGET_USD && passed >= worst_usd
}

/// The verdict's label and tone; one this app does not know is shown as is.
pub fn board_verdict(v: &str) -> (&str, DoctorPresentationTone) {
    use DoctorPresentationTone::*;
    match v {
        "silent_failure" => ("Failing silently", Problem),
        "loud_failure" => ("Failing (reported)", Problem),
        "transient_empty" => ("Empty for now", Watch),
        "unclear" => ("Unclear", Watch),
        "truly_empty" => ("Really empty", Fine),
        "healthy" => ("Healthy", Fine),
        _ => (v, Watch),
    }
}

pub fn drop_verdict(v: &str) -> (&str, DoctorPresentationTone) {
    use DoctorPresentationTone::*;
    match v {
        "wrong_drop" => ("Wrong drop", Problem),
        "correct_drop" => ("Right drop", Fine),
        "unclear" => ("Unclear", Watch),
        _ => (v, Watch),
    }
}

pub fn cause(c: &str) -> Option<&str> {
    match c {
        "title_rule_too_broad" => Some("a title rule too broad"),
        "seniority_rule" => Some("the seniority rule"),
        "model_misread" => Some("the model misread it"),
        "exclusion" => Some("an exclusion"),
        "thin_description" => Some("a thin description"),
        "other" => Some("another cause"),
        "none" | "" => None,
        _ => Some(c),
    }
}

pub fn signal(s: &str) -> &str {
    match s {
        "zero_every_run" => "0 every run",
        "zero_after_nonzero" => "0 after listing roles",
        "sharp_drop" => "sharp drop",
        "mass_missed" => "many roles missed at once",
        "chronic_failure" => "fails most runs",
        "failing_now" => "failing now",
        "never_recorded" => "no run reached it",
        _ => s,
    }
}

/// Board findings, the ones to act on first.
pub fn ordered_boards(r: &DoctorReport) -> Vec<DoctorBoardFinding> {
    let mut out = r.board_findings.clone();
    out.sort_by_key(|f| board_verdict(&f.verdict).1);
    out
}

/// Drop findings, wrong drops first.
pub fn ordered_drops(r: &DoctorReport) -> Vec<DoctorDropFinding> {
    let mut out = r.drop_findings.clone();
    out.sort_by_key(|f| drop_verdict(&f.verdict).1);
    out
}

/// One line for a report: what was judged and what was found. Counts only; never "all clear"
/// for a part that did not judge everything.
pub fn headline(r: &DoctorReport) -> String {
    let mut parts = Vec::new();
    if r.boards.asked > 0 {
        let problem = DoctorPresentationTone::Problem;
        let bad = r
            .board_findings
            .iter()
            .filter(|f| board_verdict(&f.verdict).1 == problem)
            .count();
        parts.push(format!(
            "{} of {} boards judged, {bad} failing",
            r.boards.answered, r.boards.asked
        ));
    }
    if r.drops.asked > 0 {
        let wrong = r
            .drop_findings
            .iter()
            .filter(|f| f.verdict == "wrong_drop")
            .count();
        parts.push(format!(
            "{} of {} drops judged, {wrong} wrong",
            r.drops.answered, r.drops.asked
        ));
    }
    if parts.is_empty() {
        "Nothing was asked".to_string()
    } else {
        parts.join("; ")
    }
}

/// Why a report is not the whole answer, one line each. Empty means every part judged everything.
pub fn gaps(r: &DoctorReport) -> Vec<String> {
    let mut out = Vec::new();
    for (name, part) in [("board", &r.boards), ("drop", &r.drops)] {
        if let Some(error) = &part.error {
            out.push(format!("The {name} review did not complete: {error}"));
        } else if part.answered < part.asked {
            out.push(format!(
                "The {name} review judged {} of the {} it was sent; the rest are not examined.",
                part.answered, part.asked
            ));
        }
    }
    out
}

/// What the owner should know before paying for a review, one line each.
pub fn warnings(r: &DoctorReply) -> Vec<String> {
    let mut out = Vec::new();
    let problems = r.run_problems.len();
    if problems > 0 {
        let are = if problems == 1 { " is" } else { "s are" };
        out.push(format!(
            "{problems} run record{are} unreadable and left out."
        ));
    }
    let unnamed = r.runs_with_unnamed_boards_and_no_log;
    if unnamed > 0 {
        let s = if unnamed == 1 { "" } else { "s" };
        out.push(format!("{unnamed} run{s} left boards unnamed and had no whole log, so a board no run reached may be a reporting gap."));
    }
    let left = r
        .drops_left_out
        .values()
        .fold(0i64, |sum, n| sum.saturating_add(*n));
    if left > 0 {
        let are = if left == 1 { " is" } else { "s are" };
        out.push(format!(
            "{left} dropped posting{are} never sampled (sponsorship drops and your own exclusions)."
        ));
    }
    out
}

/// "$1.22", "$0.0123": two to four decimals.
pub fn usd(v: f64) -> String {
    if !v.is_finite() {
        return if v.is_nan() {
            "$NaN".to_string()
        } else {
            format!("{}$∞", if v < 0.0 { "-" } else { "" })
        };
    }
    let fixed = format!("{:.4}", v.abs());
    let (whole, fraction) = fixed.split_once('.').unwrap_or((&fixed, "0000"));
    let grouped: String = whole
        .char_indices()
        .flat_map(|(i, c)| {
            (i > 0 && (whole.len() - i) % 3 == 0)
                .then_some(',')
                .into_iter()
                .chain([c])
        })
        .collect();
    let kept = fraction.trim_end_matches('0').len().max(2);
    let sign = if v < 0.0 && fixed.bytes().any(|b| matches!(b, b'1'..=b'9')) {
        "-"
    } else {
        ""
    };
    format!("{sign}${grouped}.{}", &fraction[..kept])
}

#[cfg(test)]
mod tests;
