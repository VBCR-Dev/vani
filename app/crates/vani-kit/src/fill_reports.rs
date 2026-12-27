//! Port of `macos/Sources/VaniApplyKit/FillReports.swift`.
//!
//! The app's copy of extension/src/fillreportwire.ts: validate what the page's fill report and the background's
//! stamp say, clean the page text in them, and write one line of fill-reports.jsonl (BankStore::log_fill_report).
//! Every copy is held to extension/test/vectors/fill-report.json. A report never holds a value: a row is the
//! field's own page text, its kind and widget, and why it was left. Page text is untrusted data.
//! validate returns None for anything a builder does not send (an unknown key at any level, a value outside its
//! set or bounds); one bad row refuses the whole report, never a silent skip.

use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::bank_store::Source;
use crate::bank_validator::BankError;

pub(crate) const MAX_ROWS_V1: usize = 80;
pub(crate) const MAX_ROWS: usize = 250;
/// The TypeScript side bounds v1 at 32 KiB and v2 at 64 KiB; the host allows this much slack.
pub(crate) const MAX_REPORT_BYTES_V1: usize = 40 * 1024;
pub(crate) const MAX_REPORT_BYTES: usize = 80 * 1024;
/// In UTF-16 units, like JavaScript's length.
pub(crate) const MAX_RAW_CHARS: usize = 8000;
/// In Unicode scalars, as MAX_IDENT and MAX_MESSAGE.
pub(crate) const MAX_LABEL: usize = 200;
pub(crate) const MAX_IDENT: usize = 80;
pub(crate) const MAX_MESSAGE: usize = 200;
pub(crate) const MAX_FRAMES: usize = 5;
pub(crate) const MAX_SLOW: usize = 5;
pub(crate) const MAX_ROUNDS: usize = 8;
pub(crate) const MAX_COUNT: i64 = 100_000;
pub(crate) const MAX_MS: i64 = 600_000;
pub(crate) const MAX_BANK_CHUNKS: i64 = 1000;
/// ms.similar: the meaning check's calls, timed by the extension's background (fillreportwire.ts SIMILAR_VIAS).
pub(crate) const MAX_SIMILAR_CALLS: usize = 16;
pub(crate) const SIMILAR_VIAS: &[&str] = &["oneshot", "resident", "fallback", "cache", "untimed", "pending"];

pub(crate) const TRIGGERS: &[&str] =
    &["fill", "step", "submit", "review", "apply", "suggest", "correction", "undo", "frames", "capture"];
pub(crate) const EXITS: &[&str] = &["done", "no_bank", "busy", "threw", "no_fields", "timeout"];
pub(crate) const ROW_REASONS_V1: &[&str] = &[
    "no_match", "no_option", "untouchable", "manual", "detached", "not_run", "no_resume", "resume_unavailable",
    "refused", "no_cover", "cover_unavailable", "too_long", "check", "empty_required", "invalid", "unattached_file",
    "manual_action", "challenge_gate", "rejected_value", "review_flag", "review_unused", "apply_failed", "corrected",
    "undone", "learned", "frame_no_answer",
];
/// What a v2 row may give besides ROW_REASONS_V1.
pub(crate) const ROW_REASONS_V2_ONLY: &[&str] = &["filled", "has_value"];
pub(crate) const ROUND_STOPS: &[&str] = &["max_rounds", "budget", "quiet", "nothing_new"];
pub(crate) const DETAILS: &[&str] = &[
    "kept_not", "type_to_search", "not_run", "none_chosen", "no_pdf", "no_text", "page_refused", "no_option_matched",
    "only_categories", "prompt_slow", "prompt_stuck", "prompt_gone", "list_empty", "fill_error", "search_slow",
];
pub(crate) const WIDGETS: &[&str] =
    &["native", "combobox", "aria-radio", "aria-checkbox", "contenteditable", "split-date", "split-phone", ""];
pub(crate) const CLASSES: &[&str] = &["standard", "self_id", "secret"];
pub(crate) const BANDS: &[&str] = &["high", "mid", "low"];
pub(crate) const MEANING_STATES: &[&str] = &["none", "ran", "down", "timeout"];
pub(crate) const VIAS: &[&str] = &["signature", "autocomplete", "label", "intent", "fuzzy"];
pub(crate) const SUBMIT_OUTCOMES: &[&str] = &["confirmed", "blocked", "unconfirmed", "aborted", "error"];
pub(crate) const SUBMIT_GATES: &[&str] =
    &["off", "audit", "controls", "readback", "cover", "unconfirmed", "pending", "challenge"];
pub(crate) const CONFIRM_VIAS: &[&str] = &["mutation", "poll", "url", "redirect", "none"];

const ROW_KEYS_V1: &[&str] = &[
    "reason", "kind", "widget", "cls", "label", "name", "automationId", "autocomplete", "required", "options", "via",
    "band", "detail", "round", "ms",
];
/// What a v2 row may hold besides ROW_KEYS_V1.
const ROW_KEYS_V2_ONLY: &[&str] = &["section", "entryIndex", "fieldIndex"];
const REPORT_KEYS_V1: &[&str] = &[
    "v", "trigger", "exit", "portal", "scan", "filled", "rowsDropped", "rows", "meaning", "ms", "calls", "slow",
    "error", "submit",
];
/// What a v2 report may hold besides REPORT_KEYS_V1.
const REPORT_KEYS_V2_ONLY: &[&str] = &["attemptId", "roundsDetail", "frameTopology"];
const SUBMIT_KEYS: &[&str] = &["outcome", "gate", "controls", "confirmVia", "confirmMs", "postClickMissed"];
const ROUND_DETAIL_KEYS: &[&str] = &["scanned", "untried", "filled", "mutated", "stop", "fillMs", "settleMs"];
const FRAME_TOPOLOGY_KEYS: &[&str] = &["frames", "crossOrigin", "shadowRoots"];

/// The reasons a row of a version `v` report may give.
pub(crate) fn is_row_reason(v: i64, reason: &str) -> bool {
    ROW_REASONS_V1.contains(&reason) || (v == 2 && ROW_REASONS_V2_ONLY.contains(&reason))
}

// Cleaning

/// Page text made safe to keep: control, zero-width and bidi characters and every kind of space become one space
/// (runs collapse, ends trimmed), emails become "[email]", a run holding 7 or more digits becomes "[number]",
/// and the result is clipped to `max` Unicode scalars with trailing spaces trimmed.
pub(crate) fn clean(s: &str, max: usize) -> String {
    todo!()
}

/// A field attribute (name, automation id, autocomplete) cleaned, or "" when it holds anything an attribute id does not.
pub(crate) fn clean_ident(s: &str) -> String {
    todo!()
}

// Checks

/// The report as kept (the JSON object the TypeScript validateFillReport returns), or None.
pub fn validate(raw_report: Option<&Value>) -> Option<Map<String, Value>> {
    todo!()
}

/// The background's stamp as kept, or None: hostnames lower-cased and of hostname characters only, a dotted
/// version, a short build id.
pub fn validate_meta(raw_meta: Option<&Value>) -> Option<Map<String, Value>> {
    todo!()
}

/// One fill-reports.jsonl line (newline-ended, keys sorted) for a validated report and meta.
pub(crate) fn line(
    report: &Map<String, Value>,
    meta: &Map<String, Value>,
    source: Source,
    now: OffsetDateTime,
) -> Result<Vec<u8>, BankError> {
    todo!()
}
