//! Port of `macos/Sources/VaniApplyKit/FillReports.swift`.
//!
//! The app's copy of extension/src/fillreportwire.ts: validate what the page's fill report and the background's
//! stamp say, clean the page text in them, and write one line of fill-reports.jsonl (BankStore::log_fill_report).
//! Every copy is held to extension/test/vectors/fill-report.json. A report never holds a value: a row is the
//! field's own page text, its kind and widget, and why it was left. Page text is untrusted data.
//! validate returns None for anything a builder does not send (an unknown key at any level, a value outside its
//! set or bounds); one bad row refuses the whole report, never a silent skip.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::bank::iso_now;
use crate::bank_store::{Source, sorted_json};
use crate::bank_validator::{self, BankError};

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
pub(crate) const SIMILAR_VIAS: &[&str] = &[
    "oneshot", "resident", "fallback", "cache", "untimed", "pending",
];

pub(crate) const TRIGGERS: &[&str] = &[
    "fill",
    "step",
    "submit",
    "review",
    "apply",
    "suggest",
    "correction",
    "undo",
    "frames",
    "capture",
    "reconcile",
];
pub(crate) const EXITS: &[&str] = &["done", "no_bank", "busy", "threw", "no_fields", "timeout"];
pub(crate) const ROW_REASONS_V1: &[&str] = &[
    "no_match",
    "no_option",
    "untouchable",
    "manual",
    "detached",
    "not_run",
    "no_resume",
    "resume_unavailable",
    "refused",
    "no_cover",
    "cover_unavailable",
    "too_long",
    "check",
    "empty_required",
    "invalid",
    "unattached_file",
    "manual_action",
    "challenge_gate",
    "rejected_value",
    "review_flag",
    "review_unused",
    "apply_failed",
    "corrected",
    "undone",
    "learned",
    "frame_no_answer",
];
/// What a v2 row may give besides ROW_REASONS_V1.
pub(crate) const ROW_REASONS_V2_ONLY: &[&str] = &[
    "filled",
    "has_value",
    "wiped_recovered",
    "wiped_lost",
    "late_filled",
];
pub(crate) const ROUND_STOPS: &[&str] = &["max_rounds", "budget", "quiet", "nothing_new"];
pub(crate) const DETAILS: &[&str] = &[
    "kept_not",
    "type_to_search",
    "not_run",
    "none_chosen",
    "no_pdf",
    "no_text",
    "page_refused",
    "no_option_matched",
    "only_categories",
    "prompt_slow",
    "prompt_stuck",
    "prompt_gone",
    "list_empty",
    "fill_error",
    "search_slow",
];
pub(crate) const WIDGETS: &[&str] = &[
    "native",
    "combobox",
    "aria-radio",
    "aria-checkbox",
    "contenteditable",
    "split-date",
    "split-phone",
    "",
];
pub(crate) const CLASSES: &[&str] = &["standard", "self_id", "secret"];
pub(crate) const BANDS: &[&str] = &["high", "mid", "low"];
pub(crate) const MEANING_STATES: &[&str] = &["none", "ran", "down", "timeout"];
pub(crate) const VIAS: &[&str] = &["signature", "autocomplete", "label", "intent", "fuzzy"];
pub(crate) const SUBMIT_OUTCOMES: &[&str] =
    &["confirmed", "blocked", "unconfirmed", "aborted", "error"];
pub(crate) const SUBMIT_GATES: &[&str] = &[
    "off",
    "audit",
    "controls",
    "readback",
    "cover",
    "unconfirmed",
    "pending",
    "challenge",
];
pub(crate) const CONFIRM_VIAS: &[&str] = &["mutation", "poll", "url", "redirect", "none"];

const ROW_KEYS_V1: &[&str] = &[
    "reason",
    "kind",
    "widget",
    "cls",
    "label",
    "name",
    "automationId",
    "autocomplete",
    "required",
    "options",
    "via",
    "band",
    "detail",
    "round",
    "ms",
];
/// What a v2 row may hold besides ROW_KEYS_V1.
const ROW_KEYS_V2_ONLY: &[&str] = &["section", "entryIndex", "fieldIndex"];
const REPORT_KEYS_V1: &[&str] = &[
    "v",
    "trigger",
    "exit",
    "portal",
    "scan",
    "filled",
    "rowsDropped",
    "rows",
    "meaning",
    "ms",
    "calls",
    "slow",
    "error",
    "submit",
];
/// What a v2 report may hold besides REPORT_KEYS_V1.
const REPORT_KEYS_V2_ONLY: &[&str] = &["attemptId", "roundsDetail", "frameTopology"];
const SUBMIT_KEYS: &[&str] = &[
    "outcome",
    "gate",
    "controls",
    "confirmVia",
    "confirmMs",
    "postClickMissed",
];
const ROUND_DETAIL_KEYS: &[&str] = &[
    "scanned", "untried", "filled", "mutated", "stop", "fillMs", "settleMs",
];
const FRAME_TOPOLOGY_KEYS: &[&str] = &["frames", "crossOrigin", "shadowRoots"];

/// The reasons a row of a version `v` report may give.
pub(crate) fn is_row_reason(v: i64, reason: &str) -> bool {
    ROW_REASONS_V1.contains(&reason) || (v == 2 && ROW_REASONS_V2_ONLY.contains(&reason))
}

// Cleaning

fn stripped(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

fn blank(c: char) -> bool {
    matches!(
        c,
        ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn pattern(p: &str) -> Regex {
    Regex::new(p).expect("the pattern is fixed")
}

// ASCII classes, as the TypeScript patterns have them.
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"));
static NUMBERISH: LazyLock<Regex> = LazyLock::new(|| pattern(r"\+?[0-9][0-9 ().-]{5,}[0-9]"));
static IDENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Za-z0-9_.:\[\]-]*$"));
static KIND: LazyLock<Regex> = LazyLock::new(|| pattern("^[a-z-]{0,32}$"));
static PORTAL: LazyLock<Regex> = LazyLock::new(|| pattern("^[a-z0-9_-]{1,32}$"));
static FRAME: LazyLock<Regex> =
    LazyLock::new(|| pattern("^[A-Za-z0-9_.-]{1,80}:[0-9]{1,7}:[0-9]{1,7}$"));
static ERROR_NAME: LazyLock<Regex> = LazyLock::new(|| pattern("^[A-Za-z]{1,40}$"));
static HOST: LazyLock<Regex> = LazyLock::new(|| pattern("^[a-z0-9.-]{1,253}$"));
static VERSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[0-9]{1,5}(\.[0-9]{1,5}){0,3}$"));
static BUILD: LazyLock<Regex> = LazyLock::new(|| pattern("^[A-Za-z0-9._-]{0,40}$"));
static SIMILAR_VIA: LazyLock<Regex> = LazyLock::new(|| pattern("^[a-z_]{1,24}$"));
static ATTEMPT_ID: LazyLock<Regex> = LazyLock::new(|| pattern("^[A-Za-z0-9_-]{1,64}$"));

/// Page text made safe to keep: control, zero-width and bidi characters and every kind of space become one space
/// (runs collapse, ends trimmed), emails become "[email]", a run holding 7 or more digits becomes "[number]",
/// and the result is clipped to `max` Unicode scalars with trailing spaces trimmed.
pub(crate) fn clean(s: &str, max: usize) -> String {
    let mut text = String::with_capacity(s.len());
    let mut gap = false;
    for c in s.chars() {
        if stripped(c) || blank(c) {
            gap = true;
            continue;
        }
        if gap && !text.is_empty() {
            text.push(' ');
        }
        gap = false;
        text.push(c);
    }
    let text = EMAIL.replace_all(&text, "[email]");
    let text = NUMBERISH.replace_all(&text, |found: &Captures<'_>| {
        if found[0].bytes().filter(u8::is_ascii_digit).count() >= 7 {
            "[number]".to_owned()
        } else {
            found[0].to_owned()
        }
    });
    text.chars()
        .take(max)
        .collect::<String>()
        .trim_end_matches(' ')
        .to_owned()
}

/// A field attribute (name, automation id, autocomplete) cleaned, or "" when it holds anything an attribute id does not.
pub(crate) fn clean_ident(s: &str) -> String {
    let cleaned = clean(s, MAX_IDENT);
    if IDENT.is_match(&cleaned) {
        cleaned
    } else {
        String::new()
    }
}

// Checks. Each reads one key of a record and answers None for a value a builder does not send.

type Record = Map<String, Value>;

fn object(value: Value) -> Option<Record> {
    match value {
        Value::Object(o) => Some(o),
        _ => None,
    }
}

fn only_keys(o: &Record, allowed: &[&str], more: &[&str]) -> bool {
    o.keys()
        .all(|k| allowed.contains(&k.as_str()) || more.contains(&k.as_str()))
}

fn record<'a>(x: Option<&'a Value>, allowed: &[&str]) -> Option<&'a Record> {
    x?.as_object().filter(|o| only_keys(o, allowed, &[]))
}

fn int(o: &Record, key: &str, max: i64) -> Option<i64> {
    bank_validator::strict_int(o.get(key)).filter(|n| (0..=max).contains(n))
}

fn flag(o: &Record, key: &str) -> Option<bool> {
    o.get(key)?.as_bool()
}

fn one_of<'a>(set: &[&str], o: &'a Record, key: &str) -> Option<&'a str> {
    o.get(key)?.as_str().filter(|s| set.contains(s))
}

fn shaped<'a>(re: &Regex, o: &'a Record, key: &str) -> Option<&'a str> {
    o.get(key)?.as_str().filter(|s| re.is_match(s))
}

/// A string as sent, in UTF-16 units like JavaScript's length: a longer one is refused, not clipped.
fn raw(x: Option<&Value>) -> Option<&str> {
    x?.as_str()
        .filter(|s| s.encode_utf16().count() <= MAX_RAW_CHARS)
}

fn list<'a>(o: &'a Record, key: &str, max: usize) -> Option<&'a [Value]> {
    o.get(key)?
        .as_array()
        .filter(|l| l.len() <= max)
        .map(Vec::as_slice)
}

fn each(items: &[Value], read: impl Fn(&Value) -> Option<Value>) -> Option<Value> {
    items
        .iter()
        .map(read)
        .collect::<Option<Vec<Value>>>()
        .map(Value::from)
}

/// Keep `key` as `read` returns it when the record has it. None when it is there and is refused.
fn keep(
    out: &mut Record,
    from: &Record,
    key: &str,
    read: impl Fn(&Record, &str) -> Option<Value>,
) -> Option<()> {
    if from.contains_key(key) {
        out.insert(key.to_owned(), read(from, key)?);
    }
    Some(())
}

/// A record of exactly these counts.
fn counts(x: Option<&Value>, keys: &[&str], max: i64) -> Option<Value> {
    let o = record(x, keys)?;
    keys.iter()
        .map(|k| Some(((*k).to_owned(), int(o, k, max)?.into())))
        .collect::<Option<Record>>()
        .map(Value::from)
}

fn row(x: &Value, v: i64) -> Option<Value> {
    let r = x.as_object()?;
    if !only_keys(r, ROW_KEYS_V1, if v == 2 { ROW_KEYS_V2_ONLY } else { &[] }) {
        return None;
    }
    let cls = one_of(CLASSES, r, "cls")?;
    let mut out = object(json!({
        "reason": r.get("reason")?.as_str().filter(|reason| is_row_reason(v, reason))?,
        "kind": shaped(&KIND, r, "kind")?,
        "widget": one_of(WIDGETS, r, "widget")?,
        "cls": cls,
        "label": clean(raw(r.get("label"))?, MAX_LABEL),
        "name": clean_ident(raw(r.get("name"))?),
        "automationId": clean_ident(raw(r.get("automationId"))?),
        "autocomplete": clean_ident(raw(r.get("autocomplete"))?),
        "required": flag(r, "required")?,
        "options": int(r, "options", 10_000)?,
    }))?;
    keep(&mut out, r, "via", |r, k| {
        one_of(VIAS, r, k).map(Value::from)
    })?;
    keep(&mut out, r, "band", |r, k| {
        one_of(BANDS, r, k).map(Value::from)
    })?;
    // A detail this reader does not know (a newer build's) costs the row its detail, not the row or the report.
    if let Some(detail) = one_of(DETAILS, r, "detail") {
        out.insert("detail".to_owned(), detail.into());
    }
    keep(&mut out, r, "round", |r, k| {
        int(r, k, MAX_ROUNDS as i64)
            .filter(|n| *n != 0)
            .map(Value::from)
    })?;
    keep(&mut out, r, "ms", |r, k| int(r, k, MAX_MS).map(Value::from))?;
    if v == 2 {
        keep(&mut out, r, "section", |r, k| {
            Some(clean(raw(r.get(k))?, MAX_IDENT).into())
        })?;
        keep(&mut out, r, "entryIndex", |r, k| {
            int(r, k, MAX_COUNT).map(Value::from)
        })?;
        keep(&mut out, r, "fieldIndex", |r, k| {
            int(r, k, MAX_COUNT).map(Value::from)
        })?;
    }
    // A withheld row stays withheld: a self-ID or secret field's text and attributes are never kept.
    let page_text = ["label", "name", "automationId", "autocomplete", "section"];
    if cls != "standard"
        && page_text
            .iter()
            .any(|k| out.get(*k).is_some_and(|text| text != ""))
    {
        return None;
    }
    Some(out.into())
}

fn ms_block(report: &Record, key: &str) -> Option<Value> {
    const COUNTERS: &[&str] = &[
        "total",
        "firstWrite",
        "bank",
        "scan",
        "meaning",
        "contacts",
        "choose",
    ];
    let m = report.get(key)?.as_object()?;
    if !only_keys(
        m,
        COUNTERS,
        &["rounds", "bankNative", "bankChunks", "similar"],
    ) {
        return None;
    }
    let mut out = Record::new();
    for k in COUNTERS {
        out.insert((*k).to_owned(), int(m, k, MAX_MS)?.into());
    }
    let rounds = each(list(m, "rounds", MAX_ROUNDS)?, |x| {
        counts(Some(x), &["fill", "settle"], MAX_MS)
    })?;
    out.insert("rounds".to_owned(), rounds);
    // The two bank-read fields come together: native time without a chunk count (or the reverse) is not a timed read.
    if m.contains_key("bankNative") || m.contains_key("bankChunks") {
        out.insert(
            "bankNative".to_owned(),
            int(m, "bankNative", MAX_MS)?.into(),
        );
        out.insert(
            "bankChunks".to_owned(),
            int(m, "bankChunks", MAX_BANK_CHUNKS)
                .filter(|n| *n != 0)?
                .into(),
        );
    }
    keep(&mut out, m, "similar", |m, k| {
        each(
            list(m, k, MAX_SIMILAR_CALLS).filter(|calls| !calls.is_empty())?,
            similar_call,
        )
    })?;
    Some(out.into())
}

/// One ms.similar entry as kept, or None (fillreportwire.ts similarCall): a native time only where the app timed the
/// call, warm only for the resident process, and an unknown via of the right shape kept as untimed (wall only).
fn similar_call(x: &Value) -> Option<Value> {
    let c = record(Some(x), &["via", "wall", "native", "warm"])?;
    let via = shaped(&SIMILAR_VIA, c, "via")?;
    let wall = int(c, "wall", MAX_MS)?;
    if !SIMILAR_VIAS.contains(&via) {
        return Some(json!({ "via": "untimed", "wall": wall }));
    }
    let timed = matches!(via, "oneshot" | "resident" | "fallback");
    if (!timed && c.contains_key("native")) || (via != "resident" && c.contains_key("warm")) {
        return None;
    }
    Some(match via {
        "resident" => json!({
            "via": via, "wall": wall, "native": int(c, "native", MAX_MS)?, "warm": flag(c, "warm")?,
        }),
        _ if timed => json!({ "via": via, "wall": wall, "native": int(c, "native", MAX_MS)? }),
        _ => json!({ "via": via, "wall": wall }),
    })
}

fn slow_control(x: &Value, v: i64) -> Option<Value> {
    let x = record(Some(x), &["widget", "kind", "ms", "reason"])?;
    let reason = x
        .get("reason")?
        .as_str()
        .filter(|reason| *reason == "filled" || is_row_reason(v, reason))?;
    Some(json!({
        "widget": one_of(WIDGETS, x, "widget")?,
        "kind": shaped(&KIND, x, "kind")?,
        "ms": int(x, "ms", MAX_MS)?,
        "reason": reason,
    }))
}

fn error_block(report: &Record, key: &str) -> Option<Value> {
    let e = record(report.get(key), &["name", "message", "at"])?;
    let at = list(e, "at", 10)?
        .iter()
        .map(|a| raw(Some(a)))
        .collect::<Option<Vec<&str>>>()?;
    let frames: Vec<&str> = at
        .into_iter()
        .filter(|a| FRAME.is_match(a))
        .take(MAX_FRAMES)
        .collect();
    Some(json!({
        "name": shaped(&ERROR_NAME, e, "name").unwrap_or("Error"),
        "message": clean(raw(e.get("message"))?, MAX_MESSAGE),
        "at": frames,
    }))
}

fn submit_block(report: &Record, key: &str) -> Option<Value> {
    let s = record(report.get(key), SUBMIT_KEYS)?;
    let mut out = object(json!({ "outcome": one_of(SUBMIT_OUTCOMES, s, "outcome")? }))?;
    keep(&mut out, s, "gate", |s, k| {
        one_of(SUBMIT_GATES, s, k).map(Value::from)
    })?;
    keep(&mut out, s, "controls", |s, k| {
        int(s, k, MAX_COUNT).map(Value::from)
    })?;
    keep(&mut out, s, "confirmVia", |s, k| {
        one_of(CONFIRM_VIAS, s, k).map(Value::from)
    })?;
    keep(&mut out, s, "confirmMs", |s, k| {
        int(s, k, MAX_MS).map(Value::from)
    })?;
    keep(&mut out, s, "postClickMissed", |s, k| {
        int(s, k, MAX_COUNT).map(Value::from)
    })?;
    Some(out.into())
}

fn round_detail(x: &Value) -> Option<Value> {
    let r = record(Some(x), ROUND_DETAIL_KEYS)?;
    let mut out = object(json!({
        "scanned": int(r, "scanned", MAX_COUNT)?,
        "untried": int(r, "untried", MAX_COUNT)?,
        "filled": int(r, "filled", MAX_COUNT)?,
        "mutated": flag(r, "mutated")?,
        "fillMs": int(r, "fillMs", MAX_MS)?,
        "settleMs": int(r, "settleMs", MAX_MS)?,
    }))?;
    keep(&mut out, r, "stop", |r, k| {
        one_of(ROUND_STOPS, r, k).map(Value::from)
    })?;
    Some(out.into())
}

/// The report as kept (the JSON object the TypeScript validateFillReport returns), or None.
pub fn validate(raw_report: Option<&Value>) -> Option<Map<String, Value>> {
    let r = raw_report?.as_object()?;
    let v = int(r, "v", 2).filter(|v| *v != 0)?;
    let v2 = v == 2;
    let more_keys = if v2 { REPORT_KEYS_V2_ONLY } else { &[] };
    let max_bytes = if v2 {
        MAX_REPORT_BYTES
    } else {
        MAX_REPORT_BYTES_V1
    };
    if !only_keys(r, REPORT_KEYS_V1, more_keys) || serde_json::to_vec(r).ok()?.len() > max_bytes {
        return None;
    }
    let scan = record(
        r.get("scan"),
        &["fields", "capped", "nodesCapped", "unread"],
    )?;
    let raw_rows = list(r, "rows", if v2 { MAX_ROWS } else { MAX_ROWS_V1 })?;
    let rows = raw_rows
        .iter()
        .map(|x| row(x, v))
        .collect::<Option<Vec<Value>>>()?;
    let mut out = object(json!({
        "v": v,
        "trigger": one_of(TRIGGERS, r, "trigger")?,
        "exit": one_of(EXITS, r, "exit")?,
        "portal": shaped(&PORTAL, r, "portal")?,
        "scan": {
            "fields": int(scan, "fields", MAX_COUNT)?,
            "capped": flag(scan, "capped")?,
            "nodesCapped": flag(scan, "nodesCapped")?,
            "unread": int(scan, "unread", MAX_COUNT)?,
        },
        "filled": int(r, "filled", MAX_COUNT)?,
        "rowsDropped": int(r, "rowsDropped", MAX_COUNT)?,
        "rows": rows,
    }))?;
    keep(&mut out, r, "meaning", |r, k| {
        let m = record(r.get(k), &["state", "omitted"])?;
        Some(
            json!({ "state": one_of(MEANING_STATES, m, "state")?, "omitted": int(m, "omitted", MAX_COUNT)? }),
        )
    })?;
    keep(&mut out, r, "ms", ms_block)?;
    keep(&mut out, r, "calls", |r, k| {
        counts(r.get(k), &["contacts", "choose", "similar"], MAX_COUNT)
    })?;
    keep(&mut out, r, "slow", |r, k| {
        each(list(r, k, MAX_SLOW)?, |x| slow_control(x, v))
    })?;
    keep(&mut out, r, "error", error_block)?;
    keep(&mut out, r, "submit", submit_block)?;
    if v2 {
        keep(&mut out, r, "attemptId", |r, k| {
            shaped(&ATTEMPT_ID, r, k).map(Value::from)
        })?;
        keep(&mut out, r, "roundsDetail", |r, k| {
            each(list(r, k, MAX_ROUNDS)?, round_detail)
        })?;
        keep(&mut out, r, "frameTopology", |r, k| {
            counts(r.get(k), FRAME_TOPOLOGY_KEYS, MAX_COUNT)
        })?;
    }
    Some(out)
}

/// The background's stamp as kept, or None: hostnames lower-cased and of hostname characters only, a dotted
/// version, a short build id.
pub fn validate_meta(raw_meta: Option<&Value>) -> Option<Map<String, Value>> {
    let m = record(
        raw_meta,
        &["host", "topHost", "version", "build", "dropped"],
    )?;
    let host = |key: &str| {
        m.get(key)?
            .as_str()
            .map(str::to_lowercase)
            .filter(|h| HOST.is_match(h))
    };
    object(json!({
        "host": host("host")?,
        "topHost": host("topHost")?,
        "version": shaped(&VERSION, m, "version")?,
        "build": shaped(&BUILD, m, "build")?,
        "dropped": int(m, "dropped", 1_000_000)?,
    }))
}

/// One fill-reports.jsonl line (newline-ended, keys sorted) for a validated report and meta.
pub(crate) fn line(
    report: &Map<String, Value>,
    meta: &Map<String, Value>,
    source: Source,
    now: OffsetDateTime,
) -> Result<Vec<u8>, BankError> {
    let mut o = Map::new();
    o.insert("at".to_owned(), iso_now(now).into());
    o.insert("report".to_owned(), report.clone().into());
    o.insert("source".to_owned(), source.raw_value().into());
    for key in ["host", "topHost", "version", "build", "dropped"] {
        if let Some(value) = meta.get(key) {
            o.insert(key.to_owned(), value.clone());
        }
    }
    let mut data = sorted_json(&o).map_err(|_| BankError::new("fill report is not JSON", None))?;
    data.push(b'\n');
    Ok(data)
}

#[cfg(test)]
mod tests;
