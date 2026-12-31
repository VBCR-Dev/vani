//! Ports `Retriage.swift`.
//!
//! "Re-triage with Sonnet": the owner asks the configured Claude triage model (Sonnet) to read ONE
//! posting again, by hand, from the Jobs tab. This is a client of `vani jobs retriage … --json`
//! (cmd/vani, the Go half), which owns the question, the cap, the price table and the side store
//! (<state>/retriage/). Nothing here asks a model or prices a call: the app runs the command,
//! decodes its one JSON reply, and words it.
//!
//! Three verbs, one command:
//!   --dry-run   what it would cost; asks nothing and spends nothing (no key is given to it)
//!   (none)      asks Sonnet and stores the reading; spends from the same daily llm cap as drafts
//!   --clear     forgets the stored reading; spends nothing (no key is given to it)
//!
//! A manual reading only changes the order (Rule 7): it never drops a posting or brings a dropped
//! one back. The reply decodes leniently, like the rest of `jobs`: unknown fields are ignored,
//! absent optional fields are `None`, and a malformed `manual_triage` on a job never fails the list.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::is_control;
use crate::drafting::{
    DraftReply, DraftRunner, DraftRunnerInvocation, DraftRunnerInvokeOptions, refusal,
};
use crate::job_list_presentation::JobScore;
use crate::jobs::{Job, JobsClient, formatted};
use crate::vani_process::{self, CancelFlag, VaniProcessOutcome};
use crate::wire::{WireError, read_object};

// MARK: RetriageWords

/// What the app calls the triage model when no model id is known.
pub const MODEL_NAME: &str = "the triage model";
/// What the app calls a reading made on request ("backend":"manual") when no model id is known.
pub const MANUAL_NAME: &str = "Manual triage";
/// Said wherever a manual reading is shown or made.
pub const RULE_SEVEN: &str = "A manual reading only changes the order. It never drops a posting or brings a dropped one back.";
/// Said when the posting is already dropped.
pub const DROPPED_NOTE: &str = "This posting is dropped, and this reading does not bring it back.";
/// Why the action is not offered on a posting no run has triaged.
pub const UNTRIAGED_REASON: &str =
    "Not triaged yet: no run has read this posting, so there is no reading to compare.";
/// Why a posting with no reading cannot be asked about (`store_full`). Nothing is asked or paid.
pub const STORE_FULL_REASON: &str = "Vani's store of manual triage readings is full, so this role cannot be read; nothing was asked or paid. Clear readings you no longer need to make room.";

/// A model id worth showing: trimmed, and not empty.
fn named(id: Option<&str>) -> Option<&str> {
    id.map(str::trim).filter(|s| !s.is_empty())
}

/// Shows the active triage model id when present, falling back to `MODEL_NAME`.
pub fn display_model(id: Option<&str>) -> String {
    named(id).unwrap_or(MODEL_NAME).to_string()
}

/// Sentence-initial form of `display_model`.
pub fn sentence_model(id: Option<&str>) -> String {
    let m = display_model(id);
    if m == MODEL_NAME {
        "The triage model".to_string()
    } else {
        m
    }
}

/// Label for a manual reading: "<model> (manual)" when a model id is known, else `MANUAL_NAME`.
pub fn manual_name(model: Option<&str>) -> String {
    named(model).map_or_else(|| MANUAL_NAME.to_string(), |id| format!("{id} (manual)"))
}

/// What the triage model is given. Never the owner's personal details.
pub fn sent_line(model: Option<&str>) -> String {
    format!(
        "Sent to {}: the posting's text and your target summary, both marked as untrusted. Never your name, contact details or work authorization.",
        display_model(model)
    )
}

// MARK: The reply

/// The four questions triage asks, in the order the cards show them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RetriageSlot {
    RoleFit,
    Seniority,
    Sponsorship,
    WorkMode,
}

impl RetriageSlot {
    pub const ALL_CASES: [RetriageSlot; 4] = [
        RetriageSlot::RoleFit,
        RetriageSlot::Seniority,
        RetriageSlot::Sponsorship,
        RetriageSlot::WorkMode,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            RetriageSlot::RoleFit => "role_fit",
            RetriageSlot::Seniority => "seniority",
            RetriageSlot::Sponsorship => "sponsorship",
            RetriageSlot::WorkMode => "work_mode",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<RetriageSlot> {
        Self::ALL_CASES.into_iter().find(|s| s.raw_value() == raw)
    }

    pub fn title(self) -> &'static str {
        match self {
            RetriageSlot::RoleFit => "Role fit",
            RetriageSlot::Seniority => "Seniority",
            RetriageSlot::Sponsorship => "Sponsorship",
            RetriageSlot::WorkMode => "Work mode",
        }
    }
}

/// One slot as ranking used it: its value (`None` when there was no reading), the backend that gave it
/// ("manual", "escalate", else the primary's name, or `None`) and the backend's probability.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct RetriageReading {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p: Option<f64>,
}

impl RetriageReading {
    /// The value, or `None` for "no reading" (absent, empty or the vocabulary's "none").
    pub fn usable_value(&self) -> Option<&str> {
        self.value.as_deref().filter(|v| *v != "none")
    }
}

/// Each field alone: one of the wrong type reads as absent. An empty value is no reading.
impl<'de> Deserialize<'de> for RetriageReading {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(RetriageReading {
                value: f
                    .lenient::<String>("value")
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
                backend: f.lenient("backend"),
                p: f.lenient_finite("p").filter(|p| (0.0..=1.0).contains(p)),
            })
        })
    }
}

/// What ranking used for a posting at one moment: the four slots and the numbers they led to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageRanking {
    pub slots: BTreeMap<RetriageSlot, RetriageReading>,
    pub relevance: Option<f64>,
    pub priority: Option<f64>,
    /// Set on the `after` side: the model that read it and when.
    pub model: Option<String>,
    pub at: Option<OffsetDateTime>,
}

impl<'de> Deserialize<'de> for RetriageRanking {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            let raw: Map<String, Value> = f.lenient("slots").unwrap_or_default();
            let slots = RetriageSlot::ALL_CASES
                .into_iter()
                .filter_map(|slot| {
                    Some((
                        slot,
                        RetriageReading::deserialize(raw.get(slot.raw_value())?).ok()?,
                    ))
                })
                .collect();
            Ok(RetriageRanking {
                slots,
                relevance: f.lenient_finite("relevance"),
                priority: f.lenient_finite("priority"),
                model: f.lenient("model"),
                at: f.lenient_date("at"),
            })
        })
    }
}

/// `manual_triage` on a job: Sonnet's stored reading. `current` false means the posting text changed
/// (or is gone) since it was made, so ranking ignores it; it is then shown as out of date, never as
/// current. An absent `current` reads as false: a reading is not called current unless vani said so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManualTriage {
    /// slot name (`RetriageSlot::raw_value`) to option value.
    pub slots: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::jobs::rfc3339_option::serialize"
    )]
    pub at: Option<OffsetDateTime>,
    pub current: bool,
    /// "text_changed" or "text_gone"; present only when `current` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
}

impl ManualTriage {
    pub fn value(&self, slot: RetriageSlot) -> Option<&str> {
        self.slots.get(slot.raw_value()).map(String::as_str)
    }
}

/// Fails for anything that is not an object holding at least one of the four readings: such a
/// value has nothing to show, and `Job` reads it as no manual reading.
impl<'de> Deserialize<'de> for ManualTriage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            let raw: Map<String, Value> = f.lenient("slots").unwrap_or_default();
            let slots: BTreeMap<String, String> = RetriageSlot::ALL_CASES
                .into_iter()
                .filter_map(|slot| {
                    let value = raw.get(slot.raw_value())?.as_str()?.trim();
                    (!value.is_empty()).then(|| (slot.raw_value().to_string(), value.to_string()))
                })
                .collect();
            if slots.is_empty() {
                return Err(WireError::refused("manual_triage holds no reading"));
            }
            Ok(ManualTriage {
                slots,
                model: f.lenient("model"),
                at: f.lenient_date("at"),
                current: f.lenient("current").unwrap_or(false),
                stale_reason: f.lenient("stale_reason"),
            })
        })
    }
}

/// What a paid call used and cost, as vani reports it. Present on a success and on a failure whose
/// call completed (refused, unsure, unreadable, store), so the money is never hidden.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageCost {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub usd: Option<f64>,
}

impl RetriageCost {
    /// The model answered and was paid for: a price above zero, or tokens used. Zero, absent,
    /// negative and non-numeric figures (all read as `None` or 0) are not a charge.
    pub fn was_charged(&self) -> bool {
        self.usd.unwrap_or(0.0) > 0.0
            || self.input_tokens.unwrap_or(0) > 0
            || self.output_tokens.unwrap_or(0) > 0
    }
}

impl<'de> Deserialize<'de> for RetriageCost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(RetriageCost {
                input_tokens: f.lenient_count("input_tokens"),
                output_tokens: f.lenient_count("output_tokens"),
                usd: f.lenient_money("usd"),
            })
        })
    }
}

/// `--dry-run`'s estimate. `spent_usd` and `remaining_usd` are `None` when today's spend could not be
/// read: never shown as zero.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageEstimate {
    pub input_tokens: Option<i64>,
    pub typical_output_tokens: Option<i64>,
    pub max_output_tokens: Option<i64>,
    pub typical_usd: Option<f64>,
    pub max_usd: Option<f64>,
    pub price_source: Option<String>,
    pub daily_cap_usd: Option<f64>,
    pub spent_usd: Option<f64>,
    pub remaining_usd: Option<f64>,
    pub cap_reached: bool,
    /// A batch estimate: how many postings it sums, and how many of them, in order, fit in what is
    /// left of today's cap at their most (`None` when the spend could not be read). `None` for one posting.
    pub postings: Option<i64>,
    pub fit_at_max: Option<i64>,
}

impl<'de> Deserialize<'de> for RetriageEstimate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(RetriageEstimate {
                input_tokens: f.lenient_count("input_tokens"),
                typical_output_tokens: f.lenient_count("typical_output_tokens"),
                max_output_tokens: f.lenient_count("max_output_tokens"),
                typical_usd: f.lenient_money("typical_usd"),
                max_usd: f.lenient_money("max_usd"),
                price_source: f.lenient("price_source"),
                daily_cap_usd: f.lenient_money("daily_cap_usd"),
                spent_usd: f.lenient_money("spent_usd"),
                remaining_usd: f.lenient_money("remaining_usd"),
                cap_reached: f.lenient("cap_reached").unwrap_or(false),
                postings: f.lenient_count("postings"),
                fit_at_max: f.lenient_count("fit_at_max"),
            })
        })
    }
}

/// A reply that names the posting it is about, so one for another posting is refused.
pub(crate) trait RetriageKeyed {
    fn key(&self) -> Option<&str>;
}

/// `jobs retriage --dry-run`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageDryRun {
    pub key: Option<String>,
    pub model: Option<String>,
    pub estimate: RetriageEstimate,
    /// The reading already stored for this posting, when there is one.
    pub manual_triage: Option<ManualTriage>,
    /// Vani's store of Sonnet readings has no room for this posting (`store_full`), so asking would be
    /// refused before anything is paid. False when vani did not say.
    pub store_full: bool,
}

impl RetriageKeyed for RetriageDryRun {
    fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
}

/// An estimate is required: without one there is no cost to confirm.
impl<'de> Deserialize<'de> for RetriageDryRun {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(RetriageDryRun {
                key: f.lenient("key"),
                model: f.lenient("model"),
                estimate: f.required("estimate")?,
                manual_triage: f.lenient("manual_triage"),
                store_full: f.lenient("store_full").unwrap_or(false),
            })
        })
    }
}

/// A completed re-triage.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageResult {
    pub key: Option<String>,
    pub model: Option<String>,
    /// The posting's ledger status ("scored", "dropped", "digested", …).
    pub status: Option<String>,
    pub before: Option<RetriageRanking>,
    pub after: RetriageRanking,
    pub cost: Option<RetriageCost>,
}

impl RetriageKeyed for RetriageResult {
    fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
}

impl<'de> Deserialize<'de> for RetriageResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(RetriageResult {
                key: f.lenient("key"),
                model: f.lenient("model"),
                status: f.lenient("status"),
                before: f.lenient("before"),
                after: f.required("after")?,
                cost: f.lenient("cost"),
            })
        })
    }
}

/// `jobs retriage --clear`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageCleared {
    pub key: Option<String>,
    pub had_manual: Option<bool>,
    pub relevance: Option<f64>,
    pub priority: Option<f64>,
}

impl RetriageKeyed for RetriageCleared {
    fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
}

/// `cleared` must be true: any other reply is not a confirmation.
impl<'de> Deserialize<'de> for RetriageCleared {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            if !f.required::<bool>("cleared")? {
                return Err(WireError::refused("the reading was not cleared"));
            }
            Ok(RetriageCleared {
                key: f.lenient("key"),
                had_manual: f.lenient("had_manual"),
                relevance: f.lenient_finite("relevance"),
                priority: f.lenient_finite("priority"),
            })
        })
    }
}

/// Why a re-triage step did not complete. `code` is vani's (`unknown_key`, `no_key`, `cap_reached`,
/// …) or one of this app's own for what vani could not say: `timeout`, `too_large`, `no_reply`,
/// `unreadable_reply`, `bad_request` for a key the app refuses to pass, and the runner's refusals
/// (`account`, `keychain`, `settings`, `config`). `cost` is set when a paid call completed.
#[derive(Debug, Clone, PartialEq)]
pub struct RetriageFailure {
    pub code: String,
    pub message: String,
    pub cost: Option<RetriageCost>,
}

impl RetriageFailure {
    /// A failure with no cost; one with a cost is written as the struct.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> RetriageFailure {
        RetriageFailure {
            code: code.into(),
            message: message.into(),
            cost: None,
        }
    }

    /// The runner's refusal: `vani` was not started, or could not be.
    pub(crate) fn not_started(reply: DraftReply) -> RetriageFailure {
        RetriageFailure::new(
            reply.code.as_deref().unwrap_or("provider"),
            reply
                .error
                .as_deref()
                .unwrap_or("vani could not be started"),
        )
    }
}

impl fmt::Display for RetriageFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RetriageFailure {}

/// A step's result. `Cancelled` is the owner stopping it: not a failure, and it has no message.
#[derive(Debug, Clone, PartialEq)]
pub enum RetriageOutcome<Value> {
    Success(Value),
    Failure(RetriageFailure),
    Cancelled,
}

impl<Value> RetriageOutcome<Value> {
    /// vani ended itself on the SIGTERM this app sent. That is the owner's stop, not an error, unless
    /// the model had already answered and been paid: then it is a `cancelled` failure carrying the
    /// cost, so the owner is told what the stopped call cost.
    pub(crate) fn stopped(
        message: Option<String>,
        cost: Option<RetriageCost>,
    ) -> RetriageOutcome<Value> {
        match cost.filter(RetriageCost::was_charged) {
            Some(cost) => RetriageOutcome::Failure(RetriageFailure {
                code: "cancelled".to_string(),
                message: message.unwrap_or_else(|| "cancelled".to_string()),
                cost: Some(cost),
            }),
            None => RetriageOutcome::Cancelled,
        }
    }
}

// MARK: RetriageClient

/// Runs `vani jobs retriage` for one posting. It reuses the draft runner, so the key reaches the child
/// exactly as it does for `vani draft` (through `anthropic-account` when the config names the
/// anthropic provider), and the launch is refused when drafting would be. `VANI_NO_KEYCHAIN=1` is set
/// on every call: the app is the one reader of keys for a `vani` it starts, so vani never asks the
/// Keychain for the owner's OpenRouter key behind it. `estimate` and `clear` start `vani` with no key.
#[derive(Clone)]
pub struct RetriageClient {
    pub runner: DraftRunner,
    pub(crate) run_timeout: Duration,
    pub(crate) quick_timeout: Duration,
}

/// The command's flags. The key is last, as the command takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetriageClientMode {
    Estimate,
    Run,
    Clear,
}

impl RetriageClientMode {
    pub(crate) fn flags(self) -> &'static [&'static str] {
        match self {
            RetriageClientMode::Estimate => &["--dry-run"],
            RetriageClientMode::Run => &[],
            RetriageClientMode::Clear => &["--clear"],
        }
    }
}

impl RetriageClient {
    /// Ceiling on one paid call.
    pub const RUN_TIMEOUT: Duration = Duration::from_secs(90);
    /// Ceiling on an estimate or a clear: local files only, like any `vani jobs` call.
    pub const QUICK_TIMEOUT: Duration = JobsClient::TIMEOUT;
    pub(crate) const MAX_REPLY_BYTES: usize = 64 * 1024;
    pub(crate) const MAX_KEY_BYTES: usize = 512;

    /// The app passes `RUN_TIMEOUT` and `QUICK_TIMEOUT`.
    pub fn new(
        runner: DraftRunner,
        run_timeout: Duration,
        quick_timeout: Duration,
    ) -> RetriageClient {
        RetriageClient {
            runner,
            run_timeout,
            quick_timeout,
        }
    }

    pub(crate) fn arguments(key: &str, mode: RetriageClientMode) -> Vec<String> {
        let mut args: Vec<String> = ["jobs", "retriage", "--json"].map(String::from).to_vec();
        args.extend(mode.flags().iter().map(|f| f.to_string()));
        args.push(key.to_string());
        args
    }

    /// A key vani could not have issued, or one that would read as a flag, is never passed.
    pub(crate) fn refuse(key: &str) -> Option<RetriageFailure> {
        let usable = !key.is_empty()
            && key.len() <= Self::MAX_KEY_BYTES
            && !key.starts_with('-')
            && !key.chars().any(is_control);
        (!usable).then(|| {
            RetriageFailure::new("bad_request", "this posting's key is not one Vani issued")
        })
    }

    /// What it would cost. Asks nothing and spends nothing. Blocks: call it off the main thread.
    pub fn estimate(
        &self,
        key: &str,
        cancellation: Option<Arc<CancelFlag>>,
    ) -> RetriageOutcome<RetriageDryRun> {
        self.perform(key, RetriageClientMode::Estimate, cancellation)
    }

    /// Ask Sonnet and store its reading. Spends. Blocks for up to `run_timeout`: call it off the main
    /// thread. `cancellation` stops the child cleanly and returns `Cancelled`.
    pub fn run(
        &self,
        key: &str,
        cancellation: Option<Arc<CancelFlag>>,
    ) -> RetriageOutcome<RetriageResult> {
        self.perform(key, RetriageClientMode::Run, cancellation)
    }

    /// Forget the stored reading. Spends nothing.
    pub fn clear(
        &self,
        key: &str,
        cancellation: Option<Arc<CancelFlag>>,
    ) -> RetriageOutcome<RetriageCleared> {
        self.perform(key, RetriageClientMode::Clear, cancellation)
    }

    fn perform<T: DeserializeOwned + RetriageKeyed>(
        &self,
        key: &str,
        mode: RetriageClientMode,
        cancellation: Option<Arc<CancelFlag>>,
    ) -> RetriageOutcome<T> {
        if let Some(refusal) = Self::refuse(key) {
            return RetriageOutcome::Failure(refusal);
        }
        let run = mode == RetriageClientMode::Run;
        let options = DraftRunnerInvokeOptions {
            timeout: Some(if run {
                self.run_timeout
            } else {
                self.quick_timeout
            }),
            uses_model: run,
            max_output_bytes: Self::MAX_REPLY_BYTES,
            extra_environment: no_keychain(),
            cancellation,
            keep_cancelled_output: run.then(|| Arc::new(DraftRunner::single_cancelled_object) as _),
            ..Default::default()
        };
        match self.runner.invoke(&Self::arguments(key, mode), options) {
            DraftRunnerInvocation::Failure(reply) if reply.code.as_deref() == Some("cancelled") => {
                RetriageOutcome::Cancelled
            }
            DraftRunnerInvocation::Failure(reply) => {
                RetriageOutcome::Failure(RetriageFailure::not_started(reply))
            }
            DraftRunnerInvocation::Output(out) => Self::decode(&out, key, run),
        }
    }

    /// vani's reply, whatever its exit status: its `{"error","code"}` object when it wrote one (the code
    /// and the cost are what the owner is shown), else the success shape.
    fn decode<T: DeserializeOwned + RetriageKeyed>(
        out: &VaniProcessOutcome,
        key: &str,
        used_key: bool,
    ) -> RetriageOutcome<T> {
        if out.truncated {
            let message = format!(
                "vani's reply was larger than {} KB",
                Self::MAX_REPLY_BYTES >> 10
            );
            return RetriageOutcome::Failure(RetriageFailure::new("too_large", message));
        }
        let failure = serde_json::from_slice::<Failure>(&out.stdout).ok();
        if let Some(Failure {
            error: Some(message),
            code,
            cost,
        }) = &failure
        {
            let code = code
                .as_deref()
                .filter(|c| !c.is_empty())
                .unwrap_or("unknown");
            // vani ended itself on the SIGTERM this app sent: the owner's own stop, not an error,
            // unless a paid answer had already come back.
            if code == "cancelled" {
                return RetriageOutcome::stopped(Some(message.clone()), cost.clone());
            }
            return RetriageOutcome::Failure(RetriageFailure {
                code: code.to_string(),
                message: message.clone(),
                cost: cost.clone(),
            });
        }
        if out.status == Some(0) {
            return match serde_json::from_slice::<T>(&out.stdout) {
                Ok(value) if value.key().is_some_and(|named| named != key) => {
                    RetriageOutcome::Failure(RetriageFailure::new(
                        "unreadable_reply",
                        "vani answered for a different posting",
                    ))
                }
                Ok(value) => RetriageOutcome::Success(value),
                // A paid call whose reply this app cannot read still names what it cost.
                Err(_) => RetriageOutcome::Failure(RetriageFailure {
                    cost: failure.and_then(|f| f.cost),
                    ..RetriageFailure::new(
                        "unreadable_reply",
                        "vani sent a reply this app cannot read",
                    )
                }),
            };
        }
        if let Some(refusal) = refusal(&out.stderr).filter(|_| used_key) {
            return RetriageOutcome::Failure(RetriageFailure::new("account", refusal));
        }
        let too_old = "this vani has no re-triage command; rebuild the app";
        let message =
            vani_process::no_reply("vani jobs retriage", out, "without a reply", Some(too_old));
        RetriageOutcome::Failure(RetriageFailure::new(vani_process::code(out), message))
    }
}

/// vani's failure reply, each field alone: a paid call's cost survives an error of the wrong type.
struct Failure {
    error: Option<String>,
    code: Option<String>,
    cost: Option<RetriageCost>,
}

impl<'de> Deserialize<'de> for Failure {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(Failure {
                error: f.lenient("error"),
                code: f.lenient("code"),
                cost: f.lenient("cost"),
            })
        })
    }
}

/// What every `vani` this app starts for a reading is told: the app is the one reader of keys.
pub(crate) fn no_keychain() -> BTreeMap<String, String> {
    BTreeMap::from([("VANI_NO_KEYCHAIN".to_string(), "1".to_string())])
}

// MARK: What is shown

/// One slot of a comparison: what ranking used before, and what it uses now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetriageDiffRow {
    pub slot: RetriageSlot,
    pub before: String,
    pub after: String,
    pub changed: bool,
}

impl RetriageDiffRow {
    pub fn title(&self) -> &'static str {
        self.slot.title()
    }

    pub fn id(&self) -> &'static str {
        self.slot.raw_value()
    }
}

/// One slot of a stored reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetriageValueRow {
    pub slot: RetriageSlot,
    pub value: String,
}

impl RetriageValueRow {
    pub fn title(&self) -> &'static str {
        self.slot.title()
    }

    pub fn id(&self) -> &'static str {
        self.slot.raw_value()
    }
}

/// The confirmation sheet's content, from the estimate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetriageConfirmation {
    /// "About $0.005 typically, at most $0.016 · 1,800 input tokens · daily cap $20, $18.75 left".
    pub cost_text: String,
    pub sent_text: String,
    /// Where the prices come from, for a tooltip; `None` when vani did not say.
    pub price_source: Option<String>,
    pub can_confirm: bool,
    /// Why Confirm is disabled; `None` when it is not.
    pub blocked_reason: Option<String>,
    /// Said when a reading already exists and this would replace it.
    pub replaces_text: Option<String>,
}

/// What an error is shown as: the words, the cost line for a paid call that came to nothing, and
/// whether trying again makes sense (it goes back through the confirmation, never straight to a spend).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetriageErrorText {
    pub message: String,
    pub cost_note: Option<String>,
    pub can_retry: bool,
}

// MARK: RetriagePresentation

// The words of the feature, as pure functions so the views stay thin and the wording is tested.

/// Why the action is unavailable for `job`, or `None` when it is offered. `busy`: another re-triage
/// (this posting's or another's) is running.
pub fn blocked_reason(job: &Job, busy: bool) -> Option<String> {
    if job.is_untriaged() {
        return Some(UNTRIAGED_REASON.to_string());
    }
    busy.then(|| "Another re-triage is running. Wait for it to finish, or cancel it.".to_string())
}

/// "1 input token", "1,800 input tokens".
fn count(n: i64, noun: &str) -> String {
    format!("{} {noun}{}", formatted(n), if n == 1 { "" } else { "s" })
}

/// "$0.005", "$0.016", "$18.75", "$20", "<$0.001".
pub fn money(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "$0".to_string();
    }
    if v < 0.001 {
        return "<$0.001".to_string();
    }
    if v < 1.0 {
        let s = format!("{v:.3}");
        return if s == "1.000" {
            "$1".to_string()
        } else {
            format!("${s}")
        };
    }
    let cents = (v * 100.0).round() / 100.0;
    if cents == cents.round() {
        format!("${cents:.0}")
    } else {
        format!("${cents:.2}")
    }
}

pub fn confirmation(dry: &RetriageDryRun) -> RetriageConfirmation {
    let e = &dry.estimate;
    let mut parts = vec![cost_clause(e)];
    parts.extend(e.input_tokens.map(|n| count(n, "input token")));
    parts.push(cap_text(e));
    let blocked_reason = if dry.store_full {
        Some(STORE_FULL_REASON.to_string())
    } else if e.cap_reached {
        Some(format!(
            "Today's daily language-model cap is already spent (decide.daily_usd.llm in Vani's config), so {} cannot be asked until it resets.",
            display_model(dry.model.as_deref())
        ))
    } else if e.typical_usd.is_none() && e.max_usd.is_none() {
        Some("Vani did not say what this would cost, so it cannot be confirmed.".to_string())
    } else {
        None
    };
    let replaces = "A manual reading already exists for this posting. Asking again replaces it.";
    RetriageConfirmation {
        cost_text: parts.join(" · "),
        sent_text: sent_line(dry.model.as_deref()),
        price_source: e.price_source.clone(),
        can_confirm: blocked_reason.is_none(),
        blocked_reason,
        replaces_text: dry.manual_triage.is_some().then(|| replaces.to_string()),
    }
}

/// "About $0.005 typically, at most $0.016", or what of it vani reported.
pub(crate) fn cost_clause(e: &RetriageEstimate) -> String {
    match (e.typical_usd, e.max_usd) {
        (Some(typical), Some(max)) => {
            format!("About {} typically, at most {}", money(typical), money(max))
        }
        (None, Some(max)) => format!("At most {}", money(max)),
        (Some(typical), None) => format!("About {} typically", money(typical)),
        (None, None) => "Vani did not estimate the cost".to_string(),
    }
}

/// The cap clause: spent, how much is left, or that the spend could not be read.
pub(crate) fn cap_text(e: &RetriageEstimate) -> String {
    if e.cap_reached {
        return match e.daily_cap_usd {
            Some(cap) => format!("the daily cap of {} is spent", money(cap)),
            None => "the daily cap is spent".to_string(),
        };
    }
    match (e.daily_cap_usd, e.remaining_usd) {
        (Some(cap), Some(remaining)) => {
            format!("daily cap {}, {} left", money(cap), money(remaining))
        }
        (Some(cap), None) => format!("daily cap {}, today's spend could not be read", money(cap)),
        (None, Some(remaining)) => format!("{} left today", money(remaining)),
        (None, None) => {
            "the daily cap was not reported, and today's spend could not be read".to_string()
        }
    }
}

/// "Manual triage · 2 minutes ago" (or "<model> (manual) · 2 minutes ago"); without a time, the name alone.
pub fn header(at: Option<OffsetDateTime>, model: Option<&str>, now: OffsetDateTime) -> String {
    let name = manual_name(model);
    match at {
        Some(at) => format!("{name} · {}", relative(at, now)),
        None => name,
    }
}

/// "just now" within five seconds, else the largest whole unit: "2 minutes ago", "in 3 days".
pub fn relative(at: OffsetDateTime, now: OffsetDateTime) -> String {
    if (now - at).abs() < Duration::from_secs(5) {
        return "just now".to_string();
    }
    let (from, to) = if at <= now { (at, now) } else { (now, at) };
    let seconds = (to - from).whole_seconds();
    let months = whole_months(from, to);
    let (n, unit) = match () {
        _ if months >= 12 => (months / 12, "year"),
        _ if months >= 1 => (months, "month"),
        _ if seconds >= 7 * 86_400 => (seconds / (7 * 86_400), "week"),
        _ if seconds >= 86_400 => (seconds / 86_400, "day"),
        _ if seconds >= 3_600 => (seconds / 3_600, "hour"),
        _ if seconds >= 60 => (seconds / 60, "minute"),
        _ => (seconds, "second"),
    };
    let amount = count(n, unit);
    if at <= now {
        format!("{amount} ago")
    } else {
        format!("in {amount}")
    }
}

/// The calendar months between two times, whole ones only.
fn whole_months(from: OffsetDateTime, to: OffsetDateTime) -> i64 {
    let to = to.to_offset(from.offset());
    let months = |t: OffsetDateTime| i64::from(t.year()) * 12 + i64::from(u8::from(t.month()));
    let partial = (to.day(), to.time()) < (from.day(), from.time());
    months(to) - months(from) - i64::from(partial)
}

fn words(value: Option<&str>) -> String {
    match value.filter(|v| !v.is_empty() && *v != "none") {
        Some(value) => crate::labels::label(value),
        None => "no reading".to_string(),
    }
}

/// One row per slot, before and after, in the slots' own order. An absent reading is "no reading".
pub fn diff_rows(
    before: Option<&RetriageRanking>,
    after: &RetriageRanking,
) -> Vec<RetriageDiffRow> {
    RetriageSlot::ALL_CASES
        .into_iter()
        .map(|slot| {
            let b = before
                .and_then(|r| r.slots.get(&slot))
                .and_then(RetriageReading::usable_value);
            let a = after
                .slots
                .get(&slot)
                .and_then(RetriageReading::usable_value);
            RetriageDiffRow {
                slot,
                before: words(b),
                after: words(a),
                changed: b != a,
            }
        })
        .collect()
}

/// The four values of a stored reading, in the slots' order; a slot it lacks reads "no reading".
pub fn value_rows(m: &ManualTriage) -> Vec<RetriageValueRow> {
    RetriageSlot::ALL_CASES
        .into_iter()
        .map(|slot| RetriageValueRow {
            slot,
            value: words(m.value(slot)),
        })
        .collect()
}

/// "Relevance 71 → 74", "Relevance 74 (unchanged)", "Relevance 74" with no before; `None` with no number.
pub fn score_line(title: &str, before: Option<f64>, after: Option<f64>) -> Option<String> {
    let a = JobScore::display(after)?;
    Some(match JobScore::display(before) {
        None => format!("{title} {a}"),
        Some(b) if b == a => format!("{title} {a} (unchanged)"),
        Some(b) => format!("{title} {b} → {a}"),
    })
}

/// What the refreshed list did, from the numbers the order rests on.
pub fn order_note(before: Option<&RetriageRanking>, after: &RetriageRanking) -> String {
    let old_priority = JobScore::display(before.and_then(|b| b.priority));
    let new_priority = JobScore::display(after.priority);
    let old_relevance = JobScore::display(before.and_then(|b| b.relevance));
    let differs = |b: Option<i64>, a: Option<i64>| b.is_some() && a.is_some() && b != a;
    let note = if differs(old_priority, new_priority)
        || differs(old_relevance, JobScore::display(after.relevance))
    {
        "The list has been re-sorted."
    } else if new_priority.is_some() && old_priority.is_some() {
        "The list has been refreshed; its order did not change."
    } else {
        "The list has been refreshed."
    };
    note.to_string()
}

/// "Charged $0.007 · 1,790 input and 212 output tokens", from what vani reported.
pub fn cost_summary(cost: Option<&RetriageCost>) -> Option<String> {
    let cost = cost?;
    let mut parts = Vec::new();
    parts.extend(cost.usd.map(|usd| format!("Charged {}", money(usd))));
    match (cost.input_tokens, cost.output_tokens) {
        (Some(i), Some(o)) => parts.push(format!(
            "{} input and {}",
            formatted(i),
            count(o, "output token")
        )),
        (Some(i), None) => parts.push(count(i, "input token")),
        (None, Some(o)) => parts.push(count(o, "output token")),
        (None, None) => {}
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Shown under a stored reading that no longer applies; `None` for a current one.
pub fn stale_note(m: &ManualTriage) -> Option<String> {
    if m.current {
        return None;
    }
    Some(match m.stale_reason.as_deref() {
        Some("text_changed") => format!(
            "This reading is out of date: the posting text changed since {} read it. Ranking ignores it.",
            display_model(m.model.as_deref())
        ),
        Some("text_gone") => {
            "This reading is out of date: the posting text is gone, since the role closed. Ranking ignores it.".to_string()
        }
        _ => "This reading is out of date. Ranking ignores it.".to_string(),
    })
}

/// The Rule-7 sentence, and for a dropped posting the one saying the reading does not bring it back.
pub fn rule_notes(status: Option<&str>) -> Vec<&'static str> {
    if status == Some("dropped") {
        vec![RULE_SEVEN, DROPPED_NOTE]
    } else {
        vec![RULE_SEVEN]
    }
}

/// Plain words for a failure; `None` for a `cancelled` that cost nothing (the owner stopped it).
pub fn error_text(failure: &RetriageFailure, model: Option<&str>) -> Option<RetriageErrorText> {
    let detail = clipped(&failure.message, 240);
    let inline_model = display_model(model);
    let leading_model = sentence_model(model);
    let (message, can_retry) = match failure.code.as_str() {
        "cancelled" => {
            if !failure.cost.as_ref().is_some_and(RetriageCost::was_charged) {
                return None;
            }
            (format!("Stopped after {inline_model} answered."), false)
        }
        "bad_request" => (format!("Vani did not accept the request: {detail}"), false),
        "unknown_key" => ("Vani no longer has this posting in its ledger. Refresh the list.".to_string(), false),
        "text_gone" => (
            format!("The posting's text was cleared after the role closed, so there is nothing to send to {inline_model}."),
            false,
        ),
        "untriaged" => {
            ("No run has triaged this posting yet. Let a run read it first, then re-triage it.".to_string(), false)
        }
        "no_llm" => (
            "No language-model provider is configured. Set llm.provider in Vani's config, then try again.".to_string(),
            false,
        ),
        "no_key" => ("No API key is available. Add it in Settings, then try again.".to_string(), false),
        "cap_reached" => (
            "Today's daily language-model cap is spent (decide.daily_usd.llm in Vani's config). Try again tomorrow."
                .to_string(),
            false,
        ),
        "provider" => (
            format!("{leading_model} could not be reached, or did not answer in time. Nothing was saved."),
            true,
        ),
        "timeout" => (
            format!(
                "{leading_model} did not answer within {} s. Nothing was saved.",
                RetriageClient::RUN_TIMEOUT.as_secs()
            ),
            true,
        ),
        "refused" => (format!("{leading_model} declined to read this posting. Nothing was saved."), false),
        "unsure" => (
            format!("{leading_model} could not tell on at least one of the four readings, so nothing was saved."),
            false,
        ),
        "unreadable" => (format!("{leading_model}'s reply could not be used. Nothing was saved."), true),
        "busy" => ("Another re-triage is already running. Wait for it to finish, then try again.".to_string(), true),
        // Asking again pays again when this attempt was paid for.
        "store" => (
            format!("Vani could not read or write its store of manual triage readings: {detail}"),
            failure.cost.is_none(),
        ),
        "store_full" => (STORE_FULL_REASON.to_string(), false),
        "config" => (format!("Vani's configuration cannot be used for this: {detail}"), false),
        "account" => (
            format!("anthropic-account could not start Vani with an Anthropic key: {detail}. Check the Anthropic account in Settings, or run `anthropic-account doctor`."),
            false,
        ),
        "settings" => (format!("Vani Apply's settings could not be read: {detail}"), false),
        "keychain" | "too_large" | "no_reply" | "unreadable_reply" => (detail, true),
        code if detail.is_empty() => (format!("Re-triage failed ({}).", clipped(code, 40)), false),
        _ => (detail, false),
    };
    Some(RetriageErrorText {
        message,
        cost_note: failed_cost_note(failure, model),
        can_retry,
    })
}

/// "The triage model was asked and charged $0.007 but the reply could not be used." for a paid call that came
/// to nothing; `None` when no money was reported (or none was spent).
pub(crate) fn failed_cost_note(failure: &RetriageFailure, model: Option<&str>) -> Option<String> {
    if failure.code == "cancelled" {
        return stopped_cost_note(failure.cost.as_ref(), model);
    }
    let usd = failure.cost.as_ref()?.usd.filter(|usd| *usd > 0.0)?;
    Some(format!(
        "{} was asked and charged {} but the reply could not be used.",
        sentence_model(model),
        money(usd)
    ))
}

/// "The triage model was asked and charged $0.007 before you stopped it."; with tokens and no price, the
/// tokens; `None` when nothing was charged.
pub(crate) fn stopped_cost_note(
    cost: Option<&RetriageCost>,
    model: Option<&str>,
) -> Option<String> {
    let cost = cost.filter(|c| c.was_charged())?;
    let leading_model = sentence_model(model);
    if let Some(usd) = cost.usd.filter(|usd| *usd > 0.0) {
        return Some(format!(
            "{leading_model} was asked and charged {} before you stopped it.",
            money(usd)
        ));
    }
    let tokens = cost_summary(Some(&RetriageCost {
        usd: None,
        ..cost.clone()
    }))
    .unwrap_or_default();
    Some(format!(
        "{leading_model} was asked before you stopped it: {tokens}. Vani reported no price."
    ))
}

fn clipped(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    match trimmed.grapheme_indices(true).nth(max) {
        Some((end, _)) => format!("{}…", &trimmed[..end]),
        None => trimmed.to_string(),
    }
}

#[cfg(test)]
pub(crate) mod tests;
