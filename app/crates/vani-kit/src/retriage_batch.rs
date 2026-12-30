//! Ports `RetriageBatch.swift`.
//!
//! "Re-triage the selection with Sonnet": the owner selects several roles in the Jobs list and asks
//! Sonnet to read them all. This is a client of `vani jobs retriage --batch … --json` (cmd/vani,
//! jobsretriagebatch.go), which owns the question, the cap, the prices, the store and the order the
//! postings are asked in. Like `retriage`, nothing here asks a model or prices a call.
//!
//!   --batch --dry-run   one JSON object: each key's state and what asking would cost (spends nothing)
//!   --batch             one JSON object per line as it goes: start, an item per posting, done
//!
//! A batch that stops early (the cap, no key, the provider down, the owner's Stop) keeps every reading
//! it already made; `done` says what was not asked and why.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::drafting::{DraftRunner, DraftRunnerInvocation, DraftRunnerInvokeOptions, refusal};
use crate::jobs::{Job, formatted};
use crate::retriage::{
    self, RetriageClient, RetriageCost, RetriageEstimate, RetriageFailure, RetriageOutcome,
    RetriageResult, UNTRIAGED_REASON, no_keychain,
};
use crate::vani_process::{self, CancelFlag, VaniProcessOutcome};
use crate::wire::{WireError, read_object};

/// One key's state before anything is asked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RetriageBatchItem {
    pub key: String,
    /// Why it will not be asked: `unknown_key`, `text_gone`, `untriaged`, `already_read`; `None` when it will.
    pub skip: Option<String>,
    pub reason: Option<String>,
    /// "current" or "stale" when Sonnet has read it before.
    pub read: Option<String>,
}

impl RetriageBatchItem {
    pub fn is_eligible(&self) -> bool {
        self.skip.is_none()
    }

    pub fn already_read(&self) -> bool {
        self.read.as_deref() == Some("current")
    }
}

impl<'de> Deserialize<'de> for RetriageBatchItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            let text = |key: &str| f.lenient_text(key);
            Ok(RetriageBatchItem {
                key: f.required("key")?,
                skip: text("skip"),
                reason: text("reason"),
                read: text("read"),
            })
        })
    }
}

/// `jobs retriage --batch --dry-run`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageBatchPlan {
    pub model: Option<String>,
    pub items: Vec<RetriageBatchItem>,
    pub eligible: usize,
    pub already_read: usize,
    /// Asking every eligible posting.
    pub estimate: RetriageEstimate,
    /// Asking only those Sonnet has no current reading of; `None` when vani did not say.
    pub estimate_unread: Option<RetriageEstimate>,
    /// How many roles with no reading at all Vani's store of Sonnet readings can still take; `None` when
    /// vani did not say. A run stops, unasked and unpaid, at the first role past it.
    pub store_room: Option<i64>,
}

impl RetriageBatchPlan {
    /// The items that would be asked, in order.
    fn asked(&self, skip_read: bool) -> impl Iterator<Item = &RetriageBatchItem> {
        self.items
            .iter()
            .filter(move |i| i.is_eligible() && !(skip_read && i.already_read()))
    }

    /// The keys that would be asked, in order.
    pub fn keys_to_ask(&self, skip_read: bool) -> Vec<String> {
        self.asked(skip_read).map(|i| i.key.clone()).collect()
    }

    /// How many of the keys that would be asked Sonnet has no reading of at all, current or stale: each
    /// needs a place in the store.
    pub fn new_to_ask(&self, skip_read: bool) -> usize {
        self.asked(skip_read).filter(|i| i.read.is_none()).count()
    }

    /// The estimate for the choice; with `skip_read` and no separate estimate, `None` (unknown).
    pub fn estimate(&self, skip_read: bool) -> Option<&RetriageEstimate> {
        if skip_read && self.already_read > 0 {
            self.estimate_unread.as_ref()
        } else {
            Some(&self.estimate)
        }
    }
}

/// `batch` must be true and the estimate present: a single posting's reply, or one with no cost,
/// is not a plan to confirm. The counts are recomputed from the items, which are what is shown.
impl<'de> Deserialize<'de> for RetriageBatchPlan {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            if f.lenient::<bool>("batch") != Some(true) {
                return Err(WireError::refused("not a batch plan"));
            }
            let items: Vec<RetriageBatchItem> = f.required_list("items")?;
            Ok(RetriageBatchPlan {
                model: f.lenient("model"),
                eligible: items.iter().filter(|i| i.is_eligible()).count(),
                already_read: items
                    .iter()
                    .filter(|i| i.is_eligible() && i.already_read())
                    .count(),
                items,
                estimate: f.required("estimate")?,
                estimate_unread: f.lenient("estimate_unread"),
                store_room: f.lenient_count("store_room"),
            })
        })
    }
}

/// A batch's totals, from its `done` line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetriageBatchSummary {
    pub kept: i64,
    pub failed: i64,
    pub not_asked: i64,
    pub skipped: i64,
    /// Kept readings whose role fit differs from what ranking used before.
    pub changed: i64,
    pub usd: Option<f64>,
    /// The code that ended it early (`cap_reached`, `no_key`, `provider`, `cancelled`, …); `None` when every
    /// posting was asked.
    pub stopped: Option<String>,
    pub message: Option<String>,
    pub not_asked_keys: Vec<String>,
}

impl<'de> Deserialize<'de> for RetriageBatchSummary {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            let count = |key: &str| f.lenient_count(key).unwrap_or(0);
            Ok(RetriageBatchSummary {
                kept: count("kept"),
                failed: count("failed"),
                not_asked: count("not_asked"),
                skipped: count("skipped"),
                changed: count("changed"),
                usd: f.lenient_money("usd"),
                stopped: f.lenient_text("stopped"),
                message: f.lenient("message"),
                not_asked_keys: f.lenient("not_asked_keys").unwrap_or_default(),
            })
        })
    }
}

/// One line of a batch run.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum RetriageBatchEvent {
    Start {
        model: Option<String>,
        total: i64,
        skipped: Vec<RetriageBatchItem>,
    },
    Item {
        key: String,
        outcome: Result<RetriageResult, RetriageFailure>,
    },
    Done(RetriageBatchSummary),
}

impl RetriageBatchEvent {
    /// One line, or `None` for a line that is not an event this app reads (a newer kind is skipped, not
    /// fatal). An item must name its key, and a result for a different key is refused.
    pub fn decode(line: &[u8]) -> Option<RetriageBatchEvent> {
        let w: Wire = serde_json::from_slice(line).ok()?;
        match w.event.as_str() {
            "start" => Some(RetriageBatchEvent::Start {
                model: w.model,
                total: w.total.unwrap_or(0).max(0),
                skipped: w.skipped.unwrap_or_default(),
            }),
            "item" => {
                let key = w.key.filter(|k| !k.is_empty())?;
                if let Some(result) = w.result {
                    if result.key.as_ref().is_some_and(|named| *named != key) {
                        return None;
                    }
                    return Some(RetriageBatchEvent::Item {
                        key,
                        outcome: Ok(result),
                    });
                }
                let failure = coded_failure(w.error?, w.code, w.cost);
                Some(RetriageBatchEvent::Item {
                    key,
                    outcome: Err(failure),
                })
            }
            "done" => w.summary.map(RetriageBatchEvent::Done),
            _ => None,
        }
    }
}

/// Every kind's fields; one of the wrong type reads as absent.
struct Wire {
    event: String,
    model: Option<String>,
    total: Option<i64>,
    skipped: Option<Vec<RetriageBatchItem>>,
    key: Option<String>,
    result: Option<RetriageResult>,
    error: Option<String>,
    code: Option<String>,
    cost: Option<RetriageCost>,
    summary: Option<RetriageBatchSummary>,
}

impl<'de> Deserialize<'de> for Wire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(Wire {
                event: f.required("event")?,
                model: f.lenient("model"),
                total: f.lenient("total"),
                skipped: f.lenient("skipped"),
                key: f.lenient("key"),
                result: f.lenient("result"),
                error: f.lenient("error"),
                code: f.lenient("code"),
                cost: f.lenient("cost"),
                summary: f.lenient("summary"),
            })
        })
    }
}

/// vani's own failure; a missing or empty code is "unknown".
fn coded_failure(
    message: String,
    code: Option<String>,
    cost: Option<RetriageCost>,
) -> RetriageFailure {
    let code = code
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    RetriageFailure {
        code,
        message,
        cost,
    }
}

/// Splits a byte stream into lines. A line longer than `max_line` is dropped whole (counted in
/// `dropped`), so one runaway line cannot grow the buffer without bound.
#[derive(Debug, Clone)]
pub struct LineSplitter {
    max_line: usize,
    buffer: Vec<u8>,
    overflowing: bool,
    dropped: usize,
}

impl LineSplitter {
    pub fn new(max_line: usize) -> LineSplitter {
        LineSplitter {
            max_line,
            buffer: Vec::new(),
            overflowing: false,
            dropped: 0,
        }
    }

    pub fn max_line(&self) -> usize {
        self.max_line
    }

    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// The complete lines `chunk` ends, without their newline; empty lines are left out.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let mut lines = Vec::new();
        let mut rest = chunk;
        while let Some(newline) = rest.iter().position(|b| *b == b'\n') {
            let part = &rest[..newline];
            let mut line = std::mem::take(&mut self.buffer);
            if self.overflowing {
                self.overflowing = false;
            } else if line.len() + part.len() > self.max_line {
                self.dropped += 1;
            } else {
                line.extend_from_slice(part);
                if !line.is_empty() {
                    lines.push(line);
                }
            }
            rest = &rest[newline + 1..];
        }
        if self.overflowing {
            return lines;
        }
        if self.buffer.len() + rest.len() > self.max_line {
            self.buffer = Vec::new();
            self.overflowing = true;
            self.dropped += 1;
        } else {
            self.buffer.extend_from_slice(rest);
        }
        lines
    }

    /// What is left after the stream ended with no newline: a torn last line. Never decoded as a line.
    pub fn tail(&self) -> &[u8] {
        &self.buffer
    }
}

/// Runs `vani jobs retriage --batch`. The key reaches the child as it does for one posting (the draft
/// runner, `VANI_NO_KEYCHAIN=1`); `plan` starts `vani` with no key.
#[derive(Clone)]
pub struct RetriageBatchClient {
    pub runner: DraftRunner,
    pub(crate) per_posting: Duration,
    pub(crate) quick_timeout: Duration,
}

impl RetriageBatchClient {
    /// Postings asked at once (vani's default).
    pub const PARALLEL: usize = 3;
    /// The most keys one batch takes (vani's maxRetriageBatch, which is the Jobs
    /// list's default of 1000 rows). ⌘A offers `TOP_SIZES`
    /// up to this, rather than selecting every row.
    pub const MAX_KEYS: usize = 1000;
    pub(crate) const MAX_LINE_BYTES: usize = 256 * 1024;
    pub(crate) const MAX_REPLY_BYTES: usize = 64 * 1024;
    /// The most a plan's reply may hold.
    pub(crate) const MAX_PLAN_BYTES: usize = 4 << 20;

    /// The app passes `RetriageClient::RUN_TIMEOUT` and `RetriageClient::QUICK_TIMEOUT`.
    pub fn new(
        runner: DraftRunner,
        per_posting: Duration,
        quick_timeout: Duration,
    ) -> RetriageBatchClient {
        RetriageBatchClient {
            runner,
            per_posting,
            quick_timeout,
        }
    }

    /// The ceiling on a run of `postings`: each one's own ceiling, `PARALLEL` at a time, plus a
    /// minute to read the ledger and start; never above five hours.
    pub fn run_timeout(&self, postings: usize) -> Duration {
        let waves = postings
            .max(1)
            .div_ceil(Self::PARALLEL)
            .min(u32::MAX as usize) as u32;
        let most = Duration::from_secs(5 * 3600);
        self.per_posting
            .saturating_mul(waves)
            .saturating_add(Duration::from_secs(60))
            .min(most)
    }

    pub(crate) fn arguments(keys: &[String], dry_run: bool, skip_read: bool) -> Vec<String> {
        let mut args: Vec<String> = ["jobs", "retriage", "--json", "--batch"]
            .map(String::from)
            .to_vec();
        if dry_run {
            args.push("--dry-run".to_string());
        }
        if skip_read {
            args.push("--skip-read".to_string());
        }
        args.extend_from_slice(keys);
        args
    }

    /// The keys as passed: none refused by `RetriageClient::refuse`, at least one, at most `MAX_KEYS`.
    pub(crate) fn refuse(keys: &[String]) -> Option<RetriageFailure> {
        if keys.is_empty() {
            return Some(RetriageFailure::new("bad_request", "no roles are selected"));
        }
        if keys.len() > Self::MAX_KEYS {
            let message = format!(
                "{} roles are selected; one batch takes at most {}",
                keys.len(),
                Self::MAX_KEYS
            );
            return Some(RetriageFailure::new("bad_request", message));
        }
        keys.iter().find_map(|k| RetriageClient::refuse(k))
    }

    /// What reading `keys` would cost and which can be read. Spends nothing. Blocks.
    pub fn plan(
        &self,
        keys: &[String],
        cancellation: Option<Arc<CancelFlag>>,
    ) -> RetriageOutcome<RetriageBatchPlan> {
        if let Some(refusal) = Self::refuse(keys) {
            return RetriageOutcome::Failure(refusal);
        }
        let options = DraftRunnerInvokeOptions {
            timeout: Some(self.quick_timeout),
            uses_model: false,
            max_output_bytes: Self::MAX_PLAN_BYTES,
            extra_environment: no_keychain(),
            cancellation,
            ..Default::default()
        };
        let out = match self
            .runner
            .invoke(&Self::arguments(keys, true, false), options)
        {
            DraftRunnerInvocation::Failure(reply) if reply.code.as_deref() == Some("cancelled") => {
                return RetriageOutcome::Cancelled;
            }
            DraftRunnerInvocation::Failure(reply) => {
                return RetriageOutcome::Failure(RetriageFailure::not_started(reply));
            }
            DraftRunnerInvocation::Output(out) => out,
        };
        if out.truncated {
            let message = "vani's estimate was larger than 4 MB";
            return RetriageOutcome::Failure(RetriageFailure::new("too_large", message));
        }
        if let Some(f) = Self::failure(&out.stdout) {
            // A dry run asks no model, so a cancelled reply here has no cost to carry.
            return if f.code == "cancelled" {
                RetriageOutcome::Cancelled
            } else {
                RetriageOutcome::Failure(f)
            };
        }
        if out.status == Some(0)
            && let Ok(plan) = serde_json::from_slice::<RetriageBatchPlan>(&out.stdout)
        {
            let asked: HashSet<&String> = keys.iter().collect();
            if !plan.items.iter().all(|i| asked.contains(&i.key)) {
                let message = "vani's estimate names a role that was not asked about";
                return RetriageOutcome::Failure(RetriageFailure::new("unreadable_reply", message));
            }
            return RetriageOutcome::Success(plan);
        }
        RetriageOutcome::Failure(Self::no_reply(&out, "without an estimate"))
    }

    /// Ask Sonnet about `keys` and keep its readings; `on_event` is called, off the main thread and in
    /// order, with each line as it arrives (an item for a key not asked is dropped). Spends. Blocks for
    /// up to `run_timeout`. The outcome is the `done` summary, which may say it stopped early;
    /// `Cancelled` when the owner stopped it (the items already delivered were kept by vani).
    pub fn run(
        &self,
        keys: &[String],
        skip_read: bool,
        cancellation: Option<Arc<CancelFlag>>,
        on_event: Arc<dyn Fn(RetriageBatchEvent) + Send + Sync>,
    ) -> RetriageOutcome<RetriageBatchSummary> {
        if let Some(refusal) = Self::refuse(keys) {
            return RetriageOutcome::Failure(refusal);
        }
        let stream = Arc::new(EventStream {
            state: Mutex::new((LineSplitter::new(Self::MAX_LINE_BYTES), None)),
            asked: keys.iter().cloned().collect(),
            on_event,
        });
        let reader = stream.clone();
        let options = DraftRunnerInvokeOptions {
            timeout: Some(self.run_timeout(keys.len())),
            uses_model: true,
            max_output_bytes: Self::MAX_REPLY_BYTES,
            extra_environment: no_keychain(),
            cancellation,
            keep_cancelled_output: Some(Arc::new(Self::ends_with_summary)),
            on_stdout: Some(Arc::new(move |chunk: &[u8]| reader.feed(chunk))),
            ..Default::default()
        };
        let out = match self
            .runner
            .invoke(&Self::arguments(keys, false, skip_read), options)
        {
            DraftRunnerInvocation::Failure(reply) if reply.code.as_deref() == Some("cancelled") => {
                return RetriageOutcome::Cancelled;
            }
            DraftRunnerInvocation::Failure(reply) => {
                return RetriageOutcome::Failure(RetriageFailure::not_started(reply));
            }
            DraftRunnerInvocation::Output(out) => out,
        };
        // A batch that stopped itself (or ended on a TERM it was not sent by this app) still
        // reports what it kept and why it stopped.
        if let Some(summary) = stream.summary() {
            return RetriageOutcome::Success(summary);
        }
        if let Some(f) = Self::failure(&out.stdout) {
            if f.code == "cancelled" {
                return RetriageOutcome::stopped(Some(f.message), f.cost);
            }
            return RetriageOutcome::Failure(f);
        }
        RetriageOutcome::Failure(match refusal(&out.stderr) {
            Some(refusal) => RetriageFailure::new("account", refusal),
            None => Self::no_reply(&out, "before it finished"),
        })
    }

    /// Whether a stopped batch's stdout is a complete NDJSON stream (every line newline-ended, none
    /// dropped as too long, output not truncated) whose last event is a `done` summary.
    pub(crate) fn ends_with_summary(out: &VaniProcessOutcome) -> bool {
        if out.truncated {
            return false;
        }
        let mut splitter = LineSplitter::new(Self::MAX_LINE_BYTES);
        let lines = splitter.feed(&out.stdout);
        splitter.tail().is_empty()
            && splitter.dropped() == 0
            && lines.last().is_some_and(|last| {
                matches!(
                    RetriageBatchEvent::decode(last),
                    Some(RetriageBatchEvent::Done(_))
                )
            })
    }

    /// vani's `{"error","code"}` reply, when the whole of stdout is one.
    pub(crate) fn failure(stdout: &[u8]) -> Option<RetriageFailure> {
        let f: Failure = serde_json::from_slice(stdout).ok()?;
        Some(coded_failure(f.error, f.code, f.cost))
    }

    fn no_reply(out: &VaniProcessOutcome, what: &str) -> RetriageFailure {
        let too_old = "this vani cannot re-triage several roles at once; rebuild the app";
        let message =
            vani_process::no_reply("vani jobs retriage --batch", out, what, Some(too_old));
        RetriageFailure::new(vani_process::code(out), message)
    }
}

/// `{"error","code","cost"}`. A `code` or `cost` of the wrong type is not vani's reply.
struct Failure {
    error: String,
    code: Option<String>,
    cost: Option<RetriageCost>,
}

impl<'de> Deserialize<'de> for Failure {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(Failure {
                error: f.required("error")?,
                code: f.optional("code")?,
                cost: f.optional("cost")?,
            })
        })
    }
}

/// The reader thread's state: the splitter and the summary, behind a lock.
struct EventStream {
    state: Mutex<(LineSplitter, Option<RetriageBatchSummary>)>,
    asked: HashSet<String>,
    on_event: Arc<dyn Fn(RetriageBatchEvent) + Send + Sync>,
}

impl EventStream {
    fn state(&self) -> MutexGuard<'_, (LineSplitter, Option<RetriageBatchSummary>)> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn summary(&self) -> Option<RetriageBatchSummary> {
        self.state().1.clone()
    }

    /// `on_event` is called with the lock free, so it may take its time.
    fn feed(&self, chunk: &[u8]) {
        let lines = self.state().0.feed(chunk);
        for event in lines
            .iter()
            .filter_map(|line| RetriageBatchEvent::decode(line))
        {
            match &event {
                RetriageBatchEvent::Item { key, .. } if !self.asked.contains(key) => continue,
                RetriageBatchEvent::Done(summary) => self.state().1 = Some(summary.clone()),
                _ => {}
            }
            (self.on_event)(event);
        }
    }
}

/// How a selected role stands in the batch, for its row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetriageRowState {
    /// Waiting its turn (or being asked).
    Queued,
    /// Sonnet's reading was kept; `changed` when its role fit differs from what ranking used.
    Done {
        changed: bool,
    },
    Failed(String),
    /// The batch stopped before it was asked.
    NotAsked,
}

/// The confirmation sheet's content for a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetriageBatchConfirmation {
    /// "Ask Sonnet about 12 roles".
    pub title: String,
    /// "About $0.045 typically, at most $0.18 · 13,400 input tokens · daily cap $30, $14.68 left".
    pub cost_text: String,
    /// Said when not every posting fits in what is left at its most; `None` when they all do.
    pub cap_warning: Option<String>,
    /// "3 of the selected roles already have a current Sonnet reading." `None` when none do.
    pub already_read_text: Option<String>,
    /// One line per kind of skipped role: "2 not triaged yet".
    pub skipped_lines: Vec<String>,
    pub sent_text: String,
    pub price_source: Option<String>,
    pub can_confirm: bool,
    pub blocked_reason: Option<String>,
    /// The keys that would be asked, in order.
    pub keys: Vec<String>,
}

// MARK: RetriageBatchPresentation

// The words of the batch, as pure functions.

/// ⌘A offers these, the first that many roles of the list in its current order.
/// Each is at most one batch (`RetriageBatchClient::MAX_KEYS`).
pub const TOP_SIZES: [usize; 4] = [100, 250, 500, 1000];

/// One size ⌘A can offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetriageBatchPresentationTopChoice {
    pub count: usize,
    /// "Top 100", "Top 1,000", or "All 40" when the list is shorter than every standard size
    /// (or shorter than the next one, so the rest of the list is its own choice).
    pub label: String,
}

/// What ⌘A asks. `choices` is empty when the list is empty: nothing to offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetriageBatchPresentationTopPrompt {
    pub title: String,
    pub message: String,
    pub choices: Vec<RetriageBatchPresentationTopChoice>,
}

/// The sizes the list can fill, and the whole list when it is not one of those sizes.
/// Never a size past one batch, so a longer list still stops at `MAX_KEYS`.
pub fn top_prompt(shown: usize) -> RetriageBatchPresentationTopPrompt {
    RetriageBatchPresentationTopPrompt {
        title: "Re-triage the top roles".to_string(),
        message: "The first this many roles in the list, in its current order. The cost is shown next; nothing is spent until you confirm.".to_string(),
        choices: top_choices(shown),
    }
}

/// The first `limit` roles of `jobs`, in that order. Never more than one batch.
/// A `limit` of 0, or an empty list, yields nothing.
pub fn top_jobs(jobs: &[Job], limit: usize) -> &[Job] {
    &jobs[..jobs.len().min(limit).min(RetriageBatchClient::MAX_KEYS)]
}

pub(crate) fn top_choices(shown: usize) -> Vec<RetriageBatchPresentationTopChoice> {
    if shown == 0 {
        return Vec::new();
    }
    let cap = shown.min(RetriageBatchClient::MAX_KEYS);
    let mut counts: Vec<usize> = TOP_SIZES.into_iter().filter(|n| *n <= cap).collect();
    if counts.last() != Some(&cap) {
        counts.push(cap);
    }
    counts
        .into_iter()
        .map(|count| {
            let whole_list = count == shown && !TOP_SIZES.contains(&count);
            let label = format!(
                "{} {}",
                if whole_list { "All" } else { "Top" },
                formatted(count as i64)
            );
            RetriageBatchPresentationTopChoice { count, label }
        })
        .collect()
}

/// The roles of a selection, and how many of them could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RetriageBatchPresentationSelection {
    pub total: usize,
    pub untriaged: usize,
    /// Triaged roles with a current Sonnet reading.
    pub already_read: usize,
}

impl RetriageBatchPresentationSelection {
    pub fn readable(&self) -> usize {
        self.total.saturating_sub(self.untriaged)
    }
}

pub fn selection(jobs: &[Job]) -> RetriageBatchPresentationSelection {
    let untriaged = jobs.iter().filter(|j| j.is_untriaged()).count();
    let read = |j: &&Job| !j.is_untriaged() && j.manual_triage().is_some_and(|m| m.current);
    RetriageBatchPresentationSelection {
        total: jobs.len(),
        untriaged,
        already_read: jobs.iter().filter(read).count(),
    }
}

/// Why the batch cannot start for these roles, or `None` when it can. `busy`: a re-triage is running.
pub fn blocked_reason(s: &RetriageBatchPresentationSelection, busy: bool) -> Option<String> {
    let max = RetriageBatchClient::MAX_KEYS;
    if s.total == 0 {
        return Some("No roles are selected.".to_string());
    }
    if s.total > max {
        return Some(format!(
            "Select at most {max} roles; {} are selected.",
            s.total
        ));
    }
    if s.readable() == 0 {
        let several =
            "None of these roles has been triaged yet, so there is no reading to compare.";
        return Some(
            if s.total == 1 {
                UNTRIAGED_REASON
            } else {
                several
            }
            .to_string(),
        );
    }
    busy.then(|| "Another re-triage is running. Wait for it to finish, or stop it.".to_string())
}

/// "Re-triage 12 roles…" (or with the active model label when provided).
pub fn action_title(s: &RetriageBatchPresentationSelection, model: Option<&str>) -> String {
    let count = roles(s.readable() as i64);
    match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(model) => format!("Re-triage {count} with {model}…"),
        None => format!("Re-triage {count}…"),
    }
}

/// "12 roles selected · 2 not triaged · 3 already re-triaged".
pub fn selection_line(s: &RetriageBatchPresentationSelection) -> String {
    let mut parts = vec![format!("{} selected", roles(s.total as i64))];
    if s.untriaged > 0 {
        parts.push(format!("{} not triaged", s.untriaged));
    }
    if s.already_read > 0 {
        parts.push(format!("{} already re-triaged", s.already_read));
    }
    parts.join(" · ")
}

/// "1 role", "1,200 roles".
pub(crate) fn roles(n: i64) -> String {
    format!("{} {}", formatted(n), if n == 1 { "role" } else { "roles" })
}

pub fn confirmation(plan: &RetriageBatchPlan, skip_read: bool) -> RetriageBatchConfirmation {
    let keys = plan.keys_to_ask(skip_read);
    let n = keys.len();
    let model = retriage::display_model(plan.model.as_deref());
    let estimate = plan.estimate(skip_read);
    let mut parts = Vec::new();
    match estimate {
        Some(e) => {
            parts.push(retriage::cost_clause(e));
            parts.extend(
                e.input_tokens
                    .filter(|t| *t > 0)
                    .map(|t| format!("{} input tokens", formatted(t))),
            );
            parts.push(retriage::cap_text(e));
        }
        None => parts.push("Vani did not estimate the cost of this choice".to_string()),
    }

    let unpriced =
        || Some("Vani did not say what this would cost, so it cannot be confirmed.".to_string());
    let mut cap_warning = None;
    let mut blocked_reason = match estimate {
        _ if n == 0 && plan.eligible == 0 => Some("None of the selected roles can be read.".to_string()),
        _ if n == 0 => Some(
            "Every role that can be read already has a current manual reading. Turn on “Read them again” to ask anyway."
                .to_string(),
        ),
        None => unpriced(),
        Some(e) if e.cap_reached => Some(format!(
            "Today's daily language-model cap is spent (decide.daily_usd.llm in Vani's config), so {model} cannot be asked until it resets."
        )),
        Some(e) if e.typical_usd.is_none() && e.max_usd.is_none() => unpriced(),
        Some(e) => {
            cap_warning = e.fit_at_max.filter(|fit| *fit < n as i64).map(|fit| {
                format!("At their most, only {fit} of {n} fit in what is left of today's cap. Typical readings cost far less, but if the cap is reached the batch stops there and keeps what {model} already read.")
            });
            None
        }
    };
    let fresh = plan.new_to_ask(skip_read);
    if let Some(room) = plan
        .store_room
        .filter(|room| blocked_reason.is_none() && *room < fresh as i64)
    {
        if room == 0 && fresh == n {
            blocked_reason = Some(retriage::STORE_FULL_REASON.to_string());
        } else {
            let full = format!(
                "Vani's store of manual triage readings has room for only {room} of the {} with no reading yet. The batch stops at the first that finds none, without asking or paying for it.",
                roles(fresh as i64)
            );
            cap_warning = Some(cap_warning.map_or(full.clone(), |w| format!("{w} {full}")));
        }
    }

    let skips = [
        ("untriaged", "not triaged yet"),
        ("text_gone", "no posting text left (the role closed)"),
        ("unknown_key", "no longer in Vani's ledger"),
    ];
    let skipped_lines = skips
        .into_iter()
        .filter_map(|(code, words)| {
            let count = plan
                .items
                .iter()
                .filter(|i| i.skip.as_deref() == Some(code))
                .count();
            (count > 0).then(|| format!("{} skipped: {words}", roles(count as i64)))
        })
        .collect();
    let read = plan.already_read;
    let already_read_text = (read > 0).then(|| {
        let have = if read == 1 { "has" } else { "have" };
        format!(
            "{} already {have} a current manual reading.",
            roles(read as i64)
        )
    });
    RetriageBatchConfirmation {
        title: match n {
            0 => format!("Nothing to ask {model}"),
            _ => format!("Ask {model} about {}", roles(n as i64)),
        },
        cost_text: parts.join(" · "),
        cap_warning,
        already_read_text,
        skipped_lines,
        sent_text: retriage::sent_line(plan.model.as_deref()),
        price_source: estimate.and_then(|e| e.price_source.clone()),
        can_confirm: blocked_reason.is_none(),
        blocked_reason,
        keys,
    }
}

/// "7 of 12 read · 1 failed · $0.03 so far".
pub fn progress_line(done: usize, failed: usize, total: usize, usd: f64) -> String {
    let mut parts = vec![format!("{} of {total} read", done + failed)];
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if usd > 0.0 {
        parts.push(format!("{} so far", retriage::money(usd)));
    }
    parts.join(" · ")
}

/// The headline of a finished batch: "The triage model read 11 of 12 roles · role fit changed on 4".
pub fn summary_line(s: &RetriageBatchSummary, model: Option<&str>) -> String {
    let asked = s.kept.saturating_add(s.failed).saturating_add(s.not_asked);
    let mut parts = vec![format!(
        "{} read {} of {}",
        retriage::sentence_model(model),
        s.kept,
        roles(asked)
    )];
    if s.kept > 0 {
        parts.push(match s.changed {
            0 => "no role fit changed".to_string(),
            changed => format!("role fit changed on {changed}"),
        });
    }
    parts.join(" · ")
}

/// The details under the headline: failures, what was not asked, skipped, and the cost.
pub fn summary_details(s: &RetriageBatchSummary) -> Vec<String> {
    let mut lines = Vec::new();
    if s.failed > 0 {
        let them = if s.failed == 1 { "it" } else { "them" };
        lines.push(format!(
            "{} could not be read; nothing was saved for {them}.",
            roles(s.failed)
        ));
    }
    if s.not_asked > 0 {
        let why = s
            .stopped
            .as_deref()
            .and_then(|code| stop_words(code, s.message.as_deref(), None));
        let why = why.unwrap_or_else(|| "the batch stopped early".to_string());
        lines.push(format!("{} not asked: {why}", roles(s.not_asked)));
    }
    if s.skipped > 0 {
        lines.push(format!("{} skipped before asking.", roles(s.skipped)));
    }
    lines.push(match s.usd {
        Some(usd) => format!("Charged about {} in all.", retriage::money(usd)),
        None => "Vani did not report the cost.".to_string(),
    });
    lines.push(retriage::RULE_SEVEN.to_string());
    lines
}

/// Why a batch stopped, in words.
pub(crate) fn stop_words(code: &str, message: Option<&str>, model: Option<&str>) -> Option<String> {
    Some(match code {
        "cancelled" => "you stopped it.".to_string(),
        "cap_reached" => {
            "today's daily language-model cap was reached (decide.daily_usd.llm).".to_string()
        }
        "no_key" => "no API key was available.".to_string(),
        "provider" => format!("{} could not be reached.", retriage::display_model(model)),
        _ => {
            let failure = RetriageFailure::new(code, message.unwrap_or_default());
            return retriage::error_text(&failure, model).map(|t| t.message);
        }
    })
}

/// The row's state as a short label and its tooltip.
pub fn row_label(state: &RetriageRowState) -> (String, String) {
    let (text, help) = match state {
        RetriageRowState::Queued => ("Re-triaging…", "Waiting for the triage model's reading."),
        RetriageRowState::Done { changed: true } => {
            ("Fit changed", "Manual triage changed this role's fit.")
        }
        RetriageRowState::Done { changed: false } => (
            "Re-triaged ✓",
            "The triage model read this role; its fit did not change.",
        ),
        RetriageRowState::Failed(message) => ("Failed", message.as_str()),
        RetriageRowState::NotAsked => {
            ("Not asked", "The batch stopped before this role was asked.")
        }
    };
    (text.to_string(), help.to_string())
}

#[cfg(test)]
mod tests;
