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

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::drafting::DraftRunner;
use crate::jobs::Job;
use crate::retriage::{RetriageEstimate, RetriageFailure, RetriageOutcome, RetriageResult};
use crate::vani_process::{CancelFlag, VaniProcessOutcome};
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
            Ok(RetriageBatchItem { key: f.required("key")?, skip: text("skip"), reason: text("reason"), read: text("read") })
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
        self.items.iter().filter(move |i| i.is_eligible() && !(skip_read && i.already_read()))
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
        if skip_read && self.already_read > 0 { self.estimate_unread.as_ref() } else { Some(&self.estimate) }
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
                already_read: items.iter().filter(|i| i.is_eligible() && i.already_read()).count(),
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
    Start { model: Option<String>, total: i64, skipped: Vec<RetriageBatchItem> },
    Item { key: String, outcome: Result<RetriageResult, RetriageFailure> },
    Done(RetriageBatchSummary),
}

impl RetriageBatchEvent {
    /// One line, or `None` for a line that is not an event this app reads (a newer kind is skipped, not
    /// fatal). An item must name its key, and a result for a different key is refused.
    pub fn decode(line: &[u8]) -> Option<RetriageBatchEvent> {
        let _ = line;
        todo!()
    }
}

/// Splits a byte stream into lines. A line longer than `max_line` is dropped whole (counted in
/// `dropped`), so one runaway line cannot grow the buffer without bound.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct LineSplitter {
    max_line: usize,
    buffer: Vec<u8>,
    overflowing: bool,
    dropped: usize,
}

impl LineSplitter {
    pub fn new(max_line: usize) -> LineSplitter {
        LineSplitter { max_line, buffer: Vec::new(), overflowing: false, dropped: 0 }
    }

    pub fn max_line(&self) -> usize {
        self.max_line
    }

    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// The complete lines `chunk` ends, without their newline; empty lines are left out.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let _ = chunk;
        todo!()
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
    pub fn new(runner: DraftRunner, per_posting: Duration, quick_timeout: Duration) -> RetriageBatchClient {
        RetriageBatchClient { runner, per_posting, quick_timeout }
    }

    /// The ceiling on a run of `postings`: each one's own ceiling, `PARALLEL` at a time, plus a
    /// minute to read the ledger and start; never above five hours.
    pub fn run_timeout(&self, postings: usize) -> Duration {
        let _ = postings;
        todo!()
    }

    pub(crate) fn arguments(keys: &[String], dry_run: bool, skip_read: bool) -> Vec<String> {
        let mut args: Vec<String> = ["jobs", "retriage", "--json", "--batch"].map(String::from).to_vec();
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
        let _ = keys;
        todo!()
    }

    /// What reading `keys` would cost and which can be read. Spends nothing. Blocks.
    pub fn plan(&self, keys: &[String], cancellation: Option<Arc<CancelFlag>>) -> RetriageOutcome<RetriageBatchPlan> {
        let _ = (keys, cancellation);
        todo!()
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
        let _ = (keys, skip_read, cancellation, on_event);
        todo!()
    }

    /// Whether a stopped batch's stdout is a complete NDJSON stream (every line newline-ended, none
    /// dropped as too long, output not truncated) whose last event is a `done` summary.
    pub(crate) fn ends_with_summary(out: &VaniProcessOutcome) -> bool {
        let _ = out;
        todo!()
    }

    /// vani's `{"error","code"}` reply, when the whole of stdout is one.
    pub(crate) fn failure(stdout: &[u8]) -> Option<RetriageFailure> {
        let _ = stdout;
        todo!()
    }
}

/// How a selected role stands in the batch, for its row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetriageRowState {
    /// Waiting its turn (or being asked).
    Queued,
    /// Sonnet's reading was kept; `changed` when its role fit differs from what ranking used.
    Done { changed: bool },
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
    let _ = shown;
    todo!()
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
    let _ = jobs;
    todo!()
}

/// Why the batch cannot start for these roles, or `None` when it can. `busy`: a re-triage is running.
pub fn blocked_reason(s: &RetriageBatchPresentationSelection, busy: bool) -> Option<String> {
    let _ = (s, busy);
    todo!()
}

/// "Re-triage 12 roles…" (or with the active model label when provided).
pub fn action_title(s: &RetriageBatchPresentationSelection, model: Option<&str>) -> String {
    let _ = (s, model);
    todo!()
}

/// "12 roles selected · 2 not triaged · 3 already re-triaged".
pub fn selection_line(s: &RetriageBatchPresentationSelection) -> String {
    let _ = s;
    todo!()
}

/// "1 role", "1,200 roles".
pub(crate) fn roles(n: i64) -> String {
    format!("{} {}", crate::jobs::formatted(n), if n == 1 { "role" } else { "roles" })
}

pub fn confirmation(plan: &RetriageBatchPlan, skip_read: bool) -> RetriageBatchConfirmation {
    let _ = (plan, skip_read);
    todo!()
}

/// "7 of 12 read · 1 failed · $0.03 so far".
pub fn progress_line(done: usize, failed: usize, total: usize, usd: f64) -> String {
    let _ = (done, failed, total, usd);
    todo!()
}

/// The headline of a finished batch: "The triage model read 11 of 12 roles · role fit changed on 4".
pub fn summary_line(s: &RetriageBatchSummary, model: Option<&str>) -> String {
    let _ = (s, model);
    todo!()
}

/// The details under the headline: failures, what was not asked, skipped, and the cost.
pub fn summary_details(s: &RetriageBatchSummary) -> Vec<String> {
    let _ = s;
    todo!()
}

/// Why a batch stopped, in words.
pub(crate) fn stop_words(code: &str, message: Option<&str>, model: Option<&str>) -> Option<String> {
    let _ = (code, message, model);
    todo!()
}

/// The row's state as a short label and its tooltip.
pub fn row_label(state: &RetriageRowState) -> (String, String) {
    let (text, help) = match state {
        RetriageRowState::Queued => ("Re-triaging…", "Waiting for the triage model's reading."),
        RetriageRowState::Done { changed: true } => ("Fit changed", "Manual triage changed this role's fit."),
        RetriageRowState::Done { changed: false } => ("Re-triaged ✓", "The triage model read this role; its fit did not change."),
        RetriageRowState::Failed(message) => ("Failed", message.as_str()),
        RetriageRowState::NotAsked => ("Not asked", "The batch stopped before this role was asked."),
    };
    (text.to_string(), help.to_string())
}
