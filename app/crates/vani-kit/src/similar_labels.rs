//! Ports `SimilarLabels.swift`: which questions read alike, for the bank and for the `similar` op.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::XPCAgentClient;
use crate::bank::Bank;
use crate::similar_resident::{SimilarResident, SimilarResidentOutcome};
use crate::vani_process;
use crate::{classifier, dedup};

/// What an exit 2 from `vani answers similar` means.
const TOO_OLD: &str = "this vani predates similar-wording grouping";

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
        json!({ "texts": self.texts }).to_string().into_bytes()
    }
}

/// `vani answers similar --json`'s reply.
#[derive(Deserialize)]
struct SimilarLabelsReply {
    available: bool,
    reason: Option<String>,
    model: Option<String>,
    pairs: Option<Vec<SimilarLabelsReplyPair>>,
}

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
    pub(crate) fn request(bank: &Bank) -> SimilarLabelsRequest {
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut req = SimilarLabelsRequest::default();
        // By key: `answers` is sorted.
        for a in bank
            .answers
            .values()
            .filter(|a| dedup::offered(a, &bank.settings))
        {
            for raw in std::iter::once(&a.key).chain(&a.labels) {
                let text = classifier::prefix_utf16(raw, 300);
                if text.is_empty() {
                    continue;
                }
                if let Some(&i) = index.get(&text) {
                    if req.owners[i].last() != Some(&a.key) {
                        req.owners[i].push(a.key.clone());
                    }
                } else {
                    index.insert(text.clone(), req.texts.len());
                    req.texts.push(text);
                    req.owners.push(vec![a.key.clone()]);
                }
            }
        }
        req
    }

    /// Blocks until the child exits or the timeout passes; call it off the main thread.
    pub fn find(&self, bank: &Bank) -> SimilarResult {
        let req = Self::request(bank);
        if req.texts.len() < 2 {
            return SimilarResult::Available(vec![], None);
        }
        let reply = vani_process::call::<SimilarLabelsReply>(
            &self.vani_binary,
            &["answers", "similar", "--json"],
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            Some(&req.stdin()),
            self.timeout,
            Self::MAX_OUTPUT_BYTES,
            TOO_OLD,
            None,
        );
        match reply {
            Ok(reply) => Self::pairs(&req, reply).unwrap_or_else(SimilarResult::Unavailable),
            Err(e) => SimilarResult::Unavailable(e.to_string()),
        }
    }

    /// The reply's pairs by key, or why it cannot be trusted.
    fn pairs(
        req: &SimilarLabelsRequest,
        reply: SimilarLabelsReply,
    ) -> Result<SimilarResult, String> {
        if !reply.available {
            return Err(reply
                .reason
                .filter(|r| !r.is_empty())
                .map_or_else(|| "vani reported no reason".to_owned(), |r| cut(&r, 200)));
        }
        let owners = |i: i64| usize::try_from(i).ok().and_then(|i| req.owners.get(i));
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for p in reply.pairs.ok_or("vani's reply had no pairs")? {
            let (Some(a), Some(b)) = (owners(p.a), owners(p.b)) else {
                return Err("vani's reply named a wording that was not sent".to_owned());
            };
            if p.a == p.b || !p.cos.is_finite() {
                return Err("vani's reply named a wording that was not sent".to_owned());
            }
            for ka in a {
                for kb in b.iter().filter(|kb| *kb != ka) {
                    let key = if ka < kb { (ka, kb) } else { (kb, ka) };
                    if !seen.insert(key) {
                        continue;
                    }
                    if out.len() >= Self::MAX_PAIRS {
                        return Err(format!(
                            "vani returned more than {} similar pairs",
                            Self::MAX_PAIRS
                        ));
                    }
                    out.push(SimilarPair::new(
                        key.0.clone(),
                        key.1.clone(),
                        p.cos,
                        p.tier.clone(),
                    ));
                }
            }
        }
        let model = reply.model.filter(|m| !m.is_empty()).map(|m| cut(&m, 100));
        Ok(SimilarResult::Available(out, model))
    }

    /// `vani answers similar` as a process of its own: `vani_seconds` is vani's own deadline, `timeout` when it is killed.
    pub(crate) fn one_shot(
        &self,
        request: &SimilarOpRequest,
        timeout: Duration,
        vani_seconds: i64,
    ) -> Map<String, Value> {
        let raw = vani_process::call_raw(
            &self.vani_binary,
            &[
                "answers",
                "similar",
                "--json",
                "--timeout",
                &format!("{vani_seconds}s"),
            ],
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            Some(&data(request)),
            timeout,
            MAX_OUTPUT_BYTES,
            TOO_OLD,
            &BTreeMap::new(),
        );
        match raw.map(|raw| serde_json::from_slice(&raw)) {
            Ok(Ok(Value::Object(object))) => checked(&object, request),
            Ok(_) => unavailable("vani's similar reply was not an object"),
            Err(e) => unavailable(&e.to_string()),
        }
    }
}

/// The first `n` characters of `s`.
fn cut(s: &str, n: usize) -> String {
    s.graphemes(true).take(n).collect()
}

impl SimilarBackend for SimilarLabels {
    /// Blocks until vani answers or `PROCESS_SECONDS` pass; call it off the main thread. The reply carries the
    /// call's own time (`SimilarOpTiming`), whatever it says: via oneshot without a resident; resident (with warm) when
    /// the resident process answered; fallback when it failed and the one-shot ran once in what was left of the same
    /// budget, or could not (under `MIN_FALLBACK_SECONDS` left: the check did not run).
    fn similar(&self, request: &SimilarOpRequest) -> Map<String, Value> {
        use SimilarOpTimingVia::{Fallback, Oneshot, Resident};
        let start = Instant::now();
        let budget = self.timeout.min(PROCESS_SECONDS);
        let Some(resident) = &self.resident else {
            let reply = self.one_shot(request, budget, VANI_SECONDS);
            return timed(reply, SimilarOpTiming::from_start(start, Oneshot, None));
        };
        let hard_limit = start + budget;
        let why = match resident.ask(request, VANI_SECONDS, hard_limit) {
            SimilarResidentOutcome::Answered(object, warm) => {
                let timing = SimilarOpTiming::from_start(start, Resident, Some(warm));
                return timed(checked(&object, request), timing);
            }
            SimilarResidentOutcome::Failed(why) => why,
        };
        let left = hard_limit.saturating_duration_since(Instant::now());
        let reply = if left < Self::MIN_FALLBACK_SECONDS {
            unavailable(&format!(
                "{why}, and no time was left to run vani on its own"
            ))
        } else {
            // vani's own deadline keeps the one-shot's 2 s of slack under the kill where the budget allows it.
            let vani_seconds = (left.as_secs() as i64 - 2).clamp(1, VANI_SECONDS);
            self.one_shot(request, left, vani_seconds)
        };
        timed(reply, SimilarOpTiming::from_start(start, Fallback, None))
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
pub fn request(req: &Map<String, Value>) -> Option<SimilarOpRequest> {
    let raw = req.get("texts")?.as_array()?;
    if !(2..=MAX_TEXTS).contains(&raw.len()) {
        return None;
    }
    let readable = |s: &&str| {
        s.len() <= 4 * MAX_TEXT_SCALARS
            && s.chars().count() <= MAX_TEXT_SCALARS
            && !s.trim().is_empty()
    };
    let texts = raw
        .iter()
        .map(|t| t.as_str().filter(readable).map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    let split = usize::try_from(exact_int(req.get("split"))?).ok()?;
    let min_cos = req.get("min_cos")?.as_f64()?;
    ((1..texts.len()).contains(&split) && (0.0..=1.0).contains(&min_cos)).then_some(
        SimilarOpRequest {
            split,
            is_private: req.get("private")?.as_bool()?,
            min_cos,
            texts,
        },
    )
}

/// The request as JSON: vani's stdin, and the XPC payload the agent checks again.
pub fn data(r: &SimilarOpRequest) -> Vec<u8> {
    json!({ "min_cos": r.min_cos, "private": r.is_private, "split": r.split, "texts": r.texts })
        .to_string()
        .into_bytes()
}

/// The agent's reading of an XPC payload: the same checks as the page's request.
pub fn request_from_data(data: &[u8]) -> Option<SimilarOpRequest> {
    if data.len() > 1 << 20 {
        return None;
    }
    request(serde_json::from_slice::<Value>(data).ok()?.as_object()?)
}

/// The agent's answer to one XPC call: the request checked again, then the backend. An unreadable request is an
/// error string; a check that could not run is an `available:false` reply.
pub fn agent_reply(request: &[u8], backend: &dyn SimilarBackend) -> Result<Vec<u8>, String> {
    let r = request_from_data(request).ok_or("not a similar request (SimilarOp.request)")?;
    serde_json::to_vec(&backend.similar(&r))
        .map_err(|_| "the reply could not be encoded".to_owned())
}

/// The reply to a check that did not run; `reason` is cut at 200 characters.
pub fn unavailable(reason: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("available".to_owned(), false.into());
    out.insert("reason".to_owned(), cut(reason, 200).into());
    out
}

/// vani's reply (or the agent's) as the op's closed reply. Every pair must cross the split and name a sent text,
/// a private request must come back marked private, and the split must be the one asked for: anything else is
/// `available:false` with a reason, never a partial list.
pub fn checked(object: &Map<String, Value>, r: &SimilarOpRequest) -> Map<String, Value> {
    match object.get("available").and_then(Value::as_bool) {
        None => return unavailable("vani's similar reply had no availability"),
        Some(false) => {
            let reason = object
                .get("reason")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty());
            return unavailable(reason.unwrap_or("vani reported no reason"));
        }
        Some(true) => {}
    }
    let (split, count) = (r.split as i64, r.texts.len() as i64);
    if exact_int(object.get("split")) != Some(split) {
        return unavailable("this vani does not compare across a split; rebuild the app");
    }
    if r.is_private && object.get("private") != Some(&Value::Bool(true)) {
        return unavailable("this vani cannot embed a private request; rebuild the app");
    }
    let Some(raw) = object.get("pairs").and_then(Value::as_array) else {
        return unavailable("vani's similar reply had no pairs");
    };
    if raw.len() > MAX_PAIRS {
        return unavailable(&format!("vani returned more than {MAX_PAIRS} pairs"));
    }
    let pair = |p: &Value| {
        let a = exact_int(p.get("a")).filter(|a| (0..split).contains(a))?;
        let b = exact_int(p.get("b")).filter(|b| (split..count).contains(b))?;
        let cos = p
            .get("cos")?
            .as_f64()
            .filter(|c| (-1.0..=1.0).contains(c))?;
        let tier = p
            .get("tier")?
            .as_str()
            .filter(|t| matches!(*t, "likely" | "possible"))?;
        Some(json!({ "a": a, "b": b, "cos": cos, "tier": tier }))
    };
    let Some(pairs) = raw.iter().map(pair).collect::<Option<Vec<_>>>() else {
        return unavailable("vani's similar reply named a pair that was not asked for");
    };
    // The split and privacy go back with the pairs, so a reply relayed by the agent passes this same check again.
    let mut out = Map::new();
    out.insert("available".to_owned(), true.into());
    out.insert("split".to_owned(), split.into());
    out.insert("private".to_owned(), r.is_private.into());
    out.insert("pairs".to_owned(), pairs.into());
    out
}

/// An integer that JSON carried as one (not a Bool, not 1.5).
pub(crate) fn exact_int(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_i64)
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
    pub fn from_value(any: Option<&Value>) -> Option<Self> {
        let o = any?.as_object()?;
        if o.keys()
            .any(|k| !matches!(k.as_str(), "ms" | "via" | "warm"))
        {
            return None;
        }
        let ms = exact_int(o.get("ms")).filter(|ms| (0..=Self::MAX_MS).contains(ms))?;
        let via = SimilarOpTimingVia::from_raw_value(o.get("via")?.as_str()?)?;
        let warm = match (via, o.get("warm")) {
            (SimilarOpTimingVia::Resident, Some(Value::Bool(warm))) => Some(*warm),
            (SimilarOpTimingVia::Oneshot | SimilarOpTimingVia::Fallback, None) => None,
            _ => return None,
        };
        Some(Self::new(ms, via, warm))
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
    fn similar(&self, request: &SimilarOpRequest) -> Map<String, Value> {
        let payload = data(request);
        let answer = self.call::<Result<Vec<u8>, String>>(XPC_CALL_SECONDS, |agent, done| {
            agent.similar(
                &payload,
                Box::new(move |data, error| {
                    done.set(data.ok_or_else(|| {
                        error.unwrap_or_else(|| "the agent sent no result".to_owned())
                    }));
                }),
            );
        });
        let why = match answer {
            Some(Ok(data)) => match serde_json::from_slice(&data) {
                Ok(Value::Object(object)) => return relayed(&object, request),
                _ => return unavailable("the Vani Apply agent did not answer"),
            },
            Some(Err(why)) => why,
            None => match Self::unreachable().remove("error") {
                Some(Value::String(why)) => why,
                _ => return unavailable("the Vani Apply agent did not answer"),
            },
        };
        unavailable(&format!("the Vani Apply agent: {why}"))
    }
}

#[cfg(test)]
pub(crate) mod tests;
