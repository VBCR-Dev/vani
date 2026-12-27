//! Ports `SimilarLabels.swift`: which questions read alike, for the bank and for the `similar` op.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::agent::XPCAgentClient;
use crate::bank::Bank;
use crate::similar_resident::SimilarResident;

/// Two answers whose questions are worded alike, by key. `cos` is the score the
/// embedding model gave; `tier` is the model's own band for it, when it names one.
#[derive(Clone, Debug, PartialEq)]
pub struct SimilarPair {
    pub a: String,
    pub b: String,
    pub cos: f64,
    pub tier: Option<String>,
}

impl SimilarPair {
    pub fn new(a: String, b: String, cos: f64, tier: Option<String>) -> Self {
        Self { a, b, cos, tier }
    }
}

/// What the similar-wording pass found. `Unavailable` means the check did not run
/// (or its reply could not be trusted); it is never the same as "no duplicates".
#[derive(Clone, Debug, PartialEq)]
pub enum SimilarResult {
    /// The pairs, and the model that scored them.
    Available(Vec<SimilarPair>, Option<String>),
    Unavailable(String),
}

/// Asks `vani answers similar --json` which of the bank's questions read alike.
/// Only keys and wordings go to the child on stdin; answer values never do.
#[derive(Clone)]
pub struct SimilarLabels {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub(crate) timeout: Duration,
    /// The vani agent's resident `vani answers serve` (SimilarResident.swift), asked first by the `similar` op; `None`
    /// runs `vani answers similar` for each request (the Chrome host, the off switch, `find` always).
    pub resident: Option<Arc<SimilarResident>>,
}

/// `SimilarLabels::new`'s defaulted arguments.
#[derive(Clone)]
pub struct SimilarLabelsOptions {
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub timeout: Duration,
    pub resident: Option<Arc<SimilarResident>>,
}

impl Default for SimilarLabelsOptions {
    fn default() -> Self {
        Self {
            config_path: None,
            state_dir: None,
            timeout: SimilarLabels::TIMEOUT,
            resident: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SimilarLabelsRequest {
    /// Distinct wordings, in a stable order.
    pub(crate) texts: Vec<String>,
    /// The rows each wording belongs to.
    pub(crate) owners: Vec<Vec<String>>,
}

impl SimilarLabelsRequest {
    /// `{"texts":[...]}`.
    pub(crate) fn stdin(&self) -> Vec<u8> {
        todo!()
    }
}

/// `vani answers similar --json`'s reply.
#[allow(dead_code)]
#[derive(Deserialize)]
struct SimilarLabelsReply {
    available: bool,
    reason: Option<String>,
    model: Option<String>,
    pairs: Option<Vec<SimilarLabelsReplyPair>>,
}

#[allow(dead_code)]
#[derive(Deserialize)]
struct SimilarLabelsReplyPair {
    a: i64,
    b: i64,
    cos: f64,
    tier: Option<String>,
}

impl SimilarLabels {
    pub const TIMEOUT: Duration = Duration::from_secs(15);
    pub(crate) const MAX_OUTPUT_BYTES: usize = 8 << 20;
    /// Pairs kept before the pass is judged too noisy to trust.
    pub(crate) const MAX_PAIRS: usize = 200_000;
    /// The least time left in a request's budget for which the fallback one-shot is still started: vani's shortest
    /// deadline (`--timeout 1s`).
    pub(crate) const MIN_FALLBACK_SECONDS: Duration = Duration::from_secs(1);

    pub fn new(vani_binary: PathBuf, options: SimilarLabelsOptions) -> Self {
        let SimilarLabelsOptions {
            config_path,
            state_dir,
            timeout,
            resident,
        } = options;
        Self {
            vani_binary,
            config_path,
            state_dir,
            timeout,
            resident,
        }
    }

    /// The keys and wordings of the rows a merge may touch (see Dedup.offered), at most 300 characters each.
    pub(crate) fn request(_bank: &Bank) -> SimilarLabelsRequest {
        todo!()
    }

    /// Blocks until the child exits or the timeout passes; call it off the main thread.
    pub fn find(&self, _bank: &Bank) -> SimilarResult {
        todo!()
    }

    /// `vani answers similar` as a process of its own: `vani_seconds` is vani's own deadline, `timeout` when it is killed.
    pub(crate) fn one_shot(
        &self,
        _request: &SimilarOpRequest,
        _timeout: Duration,
        _vani_seconds: i64,
    ) -> Map<String, Value> {
        todo!()
    }
}

impl SimilarBackend for SimilarLabels {
    /// Blocks until vani answers or `PROCESS_SECONDS` pass; call it off the main thread. The reply carries the
    /// call's own time (`SimilarOpTiming`), whatever it says: via oneshot without a resident; resident (with warm) when
    /// the resident process answered; fallback when it failed and the one-shot ran once in what was left of the same
    /// budget, or could not (under `MIN_FALLBACK_SECONDS` left: the check did not run).
    fn similar(&self, _request: &SimilarOpRequest) -> Map<String, Value> {
        todo!()
    }
}

// SimilarOp, the `similar` native op: its members are this module's free functions and constants.
//
// The `similar` native op: Fill asks the bundled `vani answers similar` (Tessl EmbeddingGemma, on this Mac) which of
// its texts read alike, three ways (extension/src/similar.ts): a page's question labels against the saved wordings,
// a field's label against the one other wording its id names, and one saved value against a field's options.
//
//   {"op":"similar","texts":[...],"split":k,"private":bool,"min_cos":x}
//     -> {"available":true,"pairs":[{"a","b","cos","tier"}]}     every pair has a < k <= b
//      | {"available":false,"reason":"..."}                      the check did not run: never "no pairs"
//      | {"error":"...","code":"bad_request"}
//   either reply also carries "timing":{"ms","via"[,"warm"]}, the vani call's own time (`SimilarOpTiming`)
//
// Only pairs across `split` are compared. A `private` request (a saved value, never a label) is embedded without the
// vector cache, so nothing of it is written to disk; a vani that does not say it honoured that is not trusted. The texts
// go to vani's stdin and nowhere else, and nothing is logged. Safari's appex starts no process, so its
// `XPCAgentClient` asks the agent, which runs the same `SimilarLabels`.

/// Texts per request: a page's labels and the saved wordings, or one value and a field's options.
pub const MAX_TEXTS: usize = 600;
pub const MAX_TEXT_SCALARS: usize = 300;
/// A real reply holds a few dozen pairs (labels at min_cos 0.95) or one per option. Past this the reply is refused.
pub const MAX_PAIRS: usize = 5000;
/// vani's own deadline (--timeout); the child is killed at `PROCESS_SECONDS`, and Safari's XPC wait covers both.
pub const VANI_SECONDS: i64 = 5;
pub const PROCESS_SECONDS: Duration = Duration::from_secs(7);
pub const XPC_CALL_SECONDS: Duration = Duration::from_secs(9);
pub(crate) const MAX_OUTPUT_BYTES: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct SimilarOpRequest {
    pub texts: Vec<String>,
    pub split: usize,
    pub is_private: bool,
    pub min_cos: f64,
}

/// A request off the page: 2..maxTexts texts of 1..maxTextScalars characters (not blank), a split inside them,
/// a min_cos in 0...1, and a boolean `private`. `None` for anything else.
pub fn request(_req: &Map<String, Value>) -> Option<SimilarOpRequest> {
    todo!()
}

/// The request as JSON: vani's stdin, and the XPC payload the agent checks again.
pub fn data(_r: &SimilarOpRequest) -> Vec<u8> {
    todo!()
}

/// The agent's reading of an XPC payload: the same checks as the page's request.
pub fn request_from_data(_data: &[u8]) -> Option<SimilarOpRequest> {
    todo!()
}

/// The agent's answer to one XPC call: the request checked again, then the backend. An unreadable request is an
/// error string; a check that could not run is an `available:false` reply.
pub fn agent_reply(_request: &[u8], _backend: &dyn SimilarBackend) -> Result<Vec<u8>, String> {
    todo!()
}

/// The reply to a check that did not run; `reason` is cut at 200 characters.
pub fn unavailable(_reason: &str) -> Map<String, Value> {
    todo!()
}

/// vani's reply (or the agent's) as the op's closed reply. Every pair must cross the split and name a sent text,
/// a private request must come back marked private, and the split must be the one asked for: anything else is
/// `available:false` with a reason, never a partial list.
pub fn checked(_object: &Map<String, Value>, _r: &SimilarOpRequest) -> Map<String, Value> {
    todo!()
}

/// An integer that JSON carried as one (not a Bool, not 1.5).
pub(crate) fn exact_int(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_i64)
}

pub(crate) fn is_bool(v: Option<&Value>) -> bool {
    v.is_some_and(Value::is_boolean)
}

pub(crate) fn is_number(v: Option<&Value>) -> bool {
    v.is_some_and(Value::is_number)
}

/// How long one request spent in vani, as this process measured it, and what answered it. It rides on the op's reply
/// as `"timing":{"ms","via"[,"warm"]}`; the extension's background reads it into the fill report (ms.similar) and
/// strips it before the page sees the reply. Never in a log line.
///   oneshot   `vani answers similar` ran as a process of its own (it loads the model every time)
///   resident  the resident `vani answers serve` answered; `warm` is whether its model was already loaded
///   fallback  the resident process failed; the one-shot answered in what was left of the budget, or could not
///             (under `MIN_FALLBACK_SECONDS` left: the check did not run)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimilarOpTiming {
    pub ms: i64,
    pub via: SimilarOpTimingVia,
    /// Only for `Resident`.
    pub warm: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimilarOpTimingVia {
    Oneshot,
    Resident,
    Fallback,
}

impl SimilarOpTimingVia {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Oneshot => "oneshot",
            Self::Resident => "resident",
            Self::Fallback => "fallback",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<Self> {
        match raw {
            "oneshot" => Some(Self::Oneshot),
            "resident" => Some(Self::Resident),
            "fallback" => Some(Self::Fallback),
            _ => None,
        }
    }
}

impl SimilarOpTiming {
    /// The longest time a timing may carry (the fill report's MAX_MS).
    pub const MAX_MS: i64 = 600_000;

    pub fn new(ms: i64, via: SimilarOpTimingVia, warm: Option<bool>) -> Self {
        let warm = (via == SimilarOpTimingVia::Resident).then(|| warm.unwrap_or(false));
        Self {
            ms: ms.clamp(0, Self::MAX_MS),
            via,
            warm,
        }
    }

    /// The time from `start` to now, in whole milliseconds.
    pub fn from_start(start: Instant, via: SimilarOpTimingVia, warm: Option<bool>) -> Self {
        Self::new(
            i64::try_from(start.elapsed().as_millis()).unwrap_or(Self::MAX_MS),
            via,
            warm,
        )
    }

    /// A timing as a reply carries it, or `None` for any other shape: an integer ms in 0...maxMs, a known via, and a
    /// boolean warm for the resident process only.
    pub fn from_value(_any: Option<&Value>) -> Option<Self> {
        todo!()
    }

    pub fn object(&self) -> Map<String, Value> {
        let mut o = Map::new();
        o.insert("ms".to_owned(), Value::from(self.ms));
        o.insert("via".to_owned(), Value::from(self.via.raw_value()));
        if let Some(warm) = self.warm {
            o.insert("warm".to_owned(), Value::from(warm));
        }
        o
    }
}

/// The reply with its timing.
pub fn timed(mut reply: Map<String, Value>, t: SimilarOpTiming) -> Map<String, Value> {
    reply.insert("timing".to_owned(), Value::Object(t.object()));
    reply
}

/// A reply relayed from the agent (Safari's route): `checked` again, with its timing kept when it is well formed and
/// dropped otherwise. A refused reply keeps its timing too: the call still took that long.
pub fn relayed(object: &Map<String, Value>, r: &SimilarOpRequest) -> Map<String, Value> {
    let out = checked(object, r);
    match SimilarOpTiming::from_value(object.get("timing")) {
        Some(t) => timed(out, t),
        None => out,
    }
}

/// Whatever answers a `similar` request: `SimilarLabels` where a process may be started (the Chrome host, the agent),
/// `XPCAgentClient` for Safari. The request is already checked; the reply is the op's closed reply.
pub trait SimilarBackend: Send + Sync {
    fn similar(&self, request: &SimilarOpRequest) -> Map<String, Value>;
}

/// A `similar` backend for settings that could not be read: every request is unavailable, with the reason.
pub(crate) struct RefusingSimilarBackend {
    pub(crate) reason: String,
}

impl SimilarBackend for RefusingSimilarBackend {
    fn similar(&self, _request: &SimilarOpRequest) -> Map<String, Value> {
        unavailable(&self.reason)
    }
}

/// Safari's route: the agent runs vani. An agent that is not running, or predates this call, is
/// `available:false`, which the extension reads as "the check did not run".
impl SimilarBackend for XPCAgentClient {
    fn similar(&self, _request: &SimilarOpRequest) -> Map<String, Value> {
        todo!()
    }
}
