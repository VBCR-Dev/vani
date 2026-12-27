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

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::drafting::DraftRunner;
use crate::jobs::{Job, JobsClient};
use crate::vani_process::CancelFlag;
use crate::wire::{WireError, read_object};

// MARK: RetriageWords

/// What the app calls the triage model when no model id is known.
pub const MODEL_NAME: &str = "the triage model";
/// What the app calls a reading made on request ("backend":"manual") when no model id is known.
pub const MANUAL_NAME: &str = "Manual triage";
/// Said wherever a manual reading is shown or made.
pub const RULE_SEVEN: &str =
    "A manual reading only changes the order. It never drops a posting or brings a dropped one back.";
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
    if m == MODEL_NAME { "The triage model".to_string() } else { m }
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
    pub const ALL_CASES: [RetriageSlot; 4] =
        [RetriageSlot::RoleFit, RetriageSlot::Seniority, RetriageSlot::Sponsorship, RetriageSlot::WorkMode];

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
                value: f.lenient::<String>("value").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()),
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
                .filter_map(|slot| Some((slot, RetriageReading::deserialize(raw.get(slot.raw_value())?).ok()?)))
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
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "crate::jobs::rfc3339_option::serialize")]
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
        self.usd.unwrap_or(0.0) > 0.0 || self.input_tokens.unwrap_or(0) > 0 || self.output_tokens.unwrap_or(0) > 0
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
        RetriageFailure { code: code.into(), message: message.into(), cost: None }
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
    pub(crate) fn stopped(message: Option<String>, cost: Option<RetriageCost>) -> RetriageOutcome<Value> {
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
    pub fn new(runner: DraftRunner, run_timeout: Duration, quick_timeout: Duration) -> RetriageClient {
        RetriageClient { runner, run_timeout, quick_timeout }
    }

    pub(crate) fn arguments(key: &str, mode: RetriageClientMode) -> Vec<String> {
        let mut args: Vec<String> = ["jobs", "retriage", "--json"].map(String::from).to_vec();
        args.extend(mode.flags().iter().map(|f| f.to_string()));
        args.push(key.to_string());
        args
    }

    /// A key vani could not have issued, or one that would read as a flag, is never passed.
    pub(crate) fn refuse(key: &str) -> Option<RetriageFailure> {
        let _ = key;
        todo!()
    }

    /// What it would cost. Asks nothing and spends nothing. Blocks: call it off the main thread.
    pub fn estimate(&self, key: &str, cancellation: Option<Arc<CancelFlag>>) -> RetriageOutcome<RetriageDryRun> {
        let _ = (key, cancellation);
        todo!()
    }

    /// Ask Sonnet and store its reading. Spends. Blocks for up to `run_timeout`: call it off the main
    /// thread. `cancellation` stops the child cleanly and returns `Cancelled`.
    pub fn run(&self, key: &str, cancellation: Option<Arc<CancelFlag>>) -> RetriageOutcome<RetriageResult> {
        let _ = (key, cancellation);
        todo!()
    }

    /// Forget the stored reading. Spends nothing.
    pub fn clear(&self, key: &str, cancellation: Option<Arc<CancelFlag>>) -> RetriageOutcome<RetriageCleared> {
        let _ = (key, cancellation);
        todo!()
    }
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
    let _ = (job, busy);
    todo!()
}

/// "$0.005", "$0.016", "$18.75", "$20", "<$0.001".
pub fn money(v: f64) -> String {
    let _ = v;
    todo!()
}

pub fn confirmation(dry: &RetriageDryRun) -> RetriageConfirmation {
    let _ = dry;
    todo!()
}

/// The cap clause: spent, how much is left, or that the spend could not be read.
pub(crate) fn cap_text(e: &RetriageEstimate) -> String {
    let _ = e;
    todo!()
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
    let _ = (at, now);
    todo!()
}

/// One row per slot, before and after, in the slots' own order. An absent reading is "no reading".
pub fn diff_rows(before: Option<&RetriageRanking>, after: &RetriageRanking) -> Vec<RetriageDiffRow> {
    let _ = (before, after);
    todo!()
}

/// The four values of a stored reading, in the slots' order; a slot it lacks reads "no reading".
pub fn value_rows(m: &ManualTriage) -> Vec<RetriageValueRow> {
    let _ = m;
    todo!()
}

/// "Relevance 71 → 74", "Relevance 74 (unchanged)", "Relevance 74" with no before; `None` with no number.
pub fn score_line(title: &str, before: Option<f64>, after: Option<f64>) -> Option<String> {
    let _ = (title, before, after);
    todo!()
}

/// What the refreshed list did, from the numbers the order rests on.
pub fn order_note(before: Option<&RetriageRanking>, after: &RetriageRanking) -> String {
    let _ = (before, after);
    todo!()
}

/// "Charged $0.007 · 1,790 input and 212 output tokens", from what vani reported.
pub fn cost_summary(cost: Option<&RetriageCost>) -> Option<String> {
    let _ = cost;
    todo!()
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
    if status == Some("dropped") { vec![RULE_SEVEN, DROPPED_NOTE] } else { vec![RULE_SEVEN] }
}

/// Plain words for a failure; `None` for a `cancelled` that cost nothing (the owner stopped it).
pub fn error_text(failure: &RetriageFailure, model: Option<&str>) -> Option<RetriageErrorText> {
    let _ = (failure, model);
    todo!()
}

/// "The triage model was asked and charged $0.007 but the reply could not be used." for a paid call that came
/// to nothing; `None` when no money was reported (or none was spent).
pub(crate) fn failed_cost_note(failure: &RetriageFailure, model: Option<&str>) -> Option<String> {
    let _ = (failure, model);
    todo!()
}

/// "The triage model was asked and charged $0.007 before you stopped it."; with tokens and no price, the
/// tokens; `None` when nothing was charged.
pub(crate) fn stopped_cost_note(cost: Option<&RetriageCost>, model: Option<&str>) -> Option<String> {
    let _ = (cost, model);
    todo!()
}
