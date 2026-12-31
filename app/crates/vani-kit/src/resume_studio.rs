//! Resume Studio's client: a job's tailored resume, kept as numbered versions by `vani jobs resume`
//! (cmd/vani/jobsresume*.go, the Go half; docs/RUNTIME.md "Resume Studio" is the contract). Nothing
//! here picks a bullet, asks a model, prices a call or checks a bullet against the knowledge base:
//! the app runs the command, decodes its one JSON reply, and words it.
//!
//! ```text
//! build [--dry-run] [--allow-base] KEY   Opus picks the bullets (spends); --dry-run only estimates
//! render [--fit] [--from vN] KEY         the owner's edit on stdin, no model
//! show [--no-check] KEY [vN]             every version, whether the bank still vouches for it
//! use KEY vN                             check a version afresh, then bind it for applying
//! revalidate KEY vN                      drop what went stale, rebuild, save (no model)
//! ```
//!
//! Replies decode strictly where a missing field would turn "did not run" into "passed" (a version's
//! four check states, `use`'s five fields, a dry run's estimate) and leniently everywhere else
//! (unknown fields are ignored). A reply this app cannot read is an error shown as such.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use time::OffsetDateTime;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::drafting::{self, DraftRunner, DraftRunnerInvocation, DraftRunnerInvokeOptions};
use crate::resume_studio_replies::{
    ResumeCoverage, ResumeCurrentSet, ResumeDiff, ResumeGaps, ResumeRedraft,
};
use crate::resume_versions::{instruction_problem, names_problem};
use crate::vani_process::{self, CancelFlag, VaniProcessOutcome};
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

wire_struct!(ResumeCost);
wire_struct!(ResumeChecks);
wire_struct!(ResumeBulletRef);
wire_struct!(ResumeEligibility);
wire_struct!(ResumeVersion);
wire_struct!(ResumeSaved);
wire_struct!(ResumeBudget);
wire_struct!(ResumeEstimate);
wire_struct!(ResumeDryRun);
wire_struct!(ResumeRendered);
wire_struct!(ResumeKeyword);
wire_struct!(ResumeShown);
wire_struct!(ResumeUsed);
wire_struct!(ErrorReply);
wire_struct!(Named);

// MARK: - Replies

/// Any JSON value, for the parts of a reply the editor (the Studio window) reads and this layer does not:
/// a version's `selection` and the editor's `pool`.
#[derive(Debug, Clone, PartialEq)]
pub enum ResumeJSON {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<ResumeJSON>),
    Object(BTreeMap<String, ResumeJSON>),
}

impl ResumeJSON {
    /// The member `key` of an object; none for any other value.
    pub fn get(&self, key: &str) -> Option<&ResumeJSON> {
        match self {
            Self::Object(o) => o.get(key),
            _ => None,
        }
    }

    pub fn string_value(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn bool_value(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn array_value(&self) -> Option<&[ResumeJSON]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }
}

impl From<Value> for ResumeJSON {
    fn from(v: Value) -> Self {
        match v {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(b),
            // Always finite: `arbitrary_precision` is off, so a number is an i64, a u64 or an f64.
            Value::Number(n) => n.as_f64().map_or(Self::Null, Self::Number),
            Value::String(s) => Self::String(s),
            Value::Array(a) => Self::Array(a.into_iter().map(Self::from).collect()),
            Value::Object(o) => {
                Self::Object(o.into_iter().map(|(k, v)| (k, Self::from(v))).collect())
            }
        }
    }
}

impl<'de> Deserialize<'de> for ResumeJSON {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Value::deserialize(d).map(Self::from)
    }
}

impl Serialize for ResumeJSON {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => s.serialize_unit(),
            Self::Bool(v) => s.serialize_bool(*v),
            Self::Number(v) if !v.is_finite() => Err(serde::ser::Error::custom(
                "a number that is not finite is not JSON",
            )),
            // A whole number is written without a fraction, as Swift writes it.
            Self::Number(v) if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 => {
                s.serialize_i64(*v as i64)
            }
            Self::Number(v) => s.serialize_f64(*v),
            Self::String(v) => s.serialize_str(v),
            Self::Array(v) => v.serialize(s),
            Self::Object(v) => v.serialize(s),
        }
    }
}

/// What a build's model turns cost. `complete` false means a turn's cost was unknown, so `usd` is a
/// lower bound; unknown is never zero.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResumeCost {
    pub usd: Option<f64>,
    pub complete: bool,
    pub turns: i64,
}

impl ResumeCost {
    pub fn new(usd: Option<f64>, complete: bool, turns: i64) -> Self {
        Self {
            usd,
            complete,
            turns,
        }
    }

    /// Whether any model turn was paid for. An incomplete cost is a lower bound, so it counts as charged.
    pub fn was_charged(&self) -> bool {
        self.usd.unwrap_or(0.0) > 0.0 || self.turns > 0
    }
}

impl WireStruct for ResumeCost {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            usd: c.lenient_money("usd"),
            complete: c.lenient("complete").unwrap_or(false),
            turns: c.lenient_count("turns").unwrap_or(0),
        })
    }
}

/// A version's four check states, as vani wrote them. Every one is a non-empty string (vani never
/// writes "", so a check that did not run never reads as one that passed); a value this app does not
/// know is kept as it is and worded as unrecognised, never as a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeChecks {
    pub eligibility: String,
    pub lint: String,
    pub fit: String,
    pub figures: String,
}

impl ResumeChecks {
    pub fn new(
        eligibility: impl Into<String>,
        lint: impl Into<String>,
        fit: impl Into<String>,
        figures: impl Into<String>,
    ) -> Self {
        Self {
            eligibility: eligibility.into(),
            lint: lint.into(),
            fit: fit.into(),
            figures: figures.into(),
        }
    }
}

impl WireStruct for ResumeChecks {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let state = |key: &str| -> Result<String, WireError> {
            let s: String = c.required(key)?;
            if s.is_empty() {
                Err(WireError::refused("a check state is empty"))
            } else {
                Ok(s)
            }
        };
        Ok(Self {
            eligibility: state("eligibility")?,
            lint: state("lint")?,
            fit: state("fit")?,
            figures: state("figures")?,
        })
    }
}

/// One bullet on a page and the text it was chosen for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeBulletRef {
    pub id: String,
    pub text_hash: String,
}

impl ResumeBulletRef {
    pub fn new(id: impl Into<String>, text_hash: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text_hash: text_hash.into(),
        }
    }
}

impl WireStruct for ResumeBulletRef {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            id: c.required("id")?,
            text_hash: c.required("text_hash")?,
        })
    }
}

/// A version's fresh verdict: is what it prints still vouched for by the knowledge base?
/// `unknown` means the check could not run, and is never `current`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumeEligibility {
    pub state: String,
    pub reworded: Vec<String>,
    pub gone: Vec<String>,
    pub ineligible: Vec<String>,
    /// Bullets whose figure rkb no longer double-verifies for this version's own choice. They make the
    /// version stale (Revalidate drops them).
    pub unverified: Vec<String>,
    pub inputs_changed: Vec<String>,
    pub why: Option<String>,
}

impl ResumeEligibility {
    /// "2 reworded, 1 gone, 1 with a figure no longer verified": the ids' counts, no text. None when no bullet is named.
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.reworded.len(), "reworded"),
            (self.gone.len(), "gone"),
            (self.ineligible.len(), "no longer eligible"),
            (self.unverified.len(), "with a figure no longer verified"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    pub fn stale_ids(&self) -> Vec<String> {
        [
            &self.reworded,
            &self.gone,
            &self.ineligible,
            &self.unverified,
        ]
        .into_iter()
        .flatten()
        .cloned()
        .collect()
    }
}

impl WireStruct for ResumeEligibility {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            state: c.required("state")?,
            reworded: c.lenient("reworded").unwrap_or_default(),
            gone: c.lenient("gone").unwrap_or_default(),
            ineligible: c.lenient("ineligible").unwrap_or_default(),
            unverified: c.lenient("unverified").unwrap_or_default(),
            inputs_changed: c.lenient("inputs_changed").unwrap_or_default(),
            why: c.lenient("why"),
        })
    }
}

/// One version of a job's resume (`resumestore.Meta` plus what `show` adds). `selection` and the
/// per-version `eligibility` are present only in `show`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeVersion {
    pub version: i64,
    pub parent: i64,
    /// "tailored", "base", "edited" or "revalidated".
    pub source: String,
    pub reason: Option<String>,
    /// The owner's one-line preference a tailored version was asked with (never on the page). Absent for a
    /// base or edited page and for a version no model shaped: those do not copy their parent's.
    pub instruction: Option<String>,
    /// What a redraft kept: the section title or entry id re-picked alone, and the section titles locked.
    /// Names only. Both empty for a build that kept nothing and for a version no model shaped.
    pub scope: Option<String>,
    pub lock: Vec<String>,
    pub model: Option<String>,
    pub cost: Option<ResumeCost>,
    pub checks: ResumeChecks,
    /// 0: not fitted, so unknown.
    pub pages: i64,
    pub notes: Vec<String>,
    pub unverified_dropped: Vec<String>,
    /// `jd_keywords` on the wire.
    pub keywords: Vec<String>,
    pub bullets: Vec<ResumeBulletRef>,
    pub pdf_sha256: Option<String>,
    pub created: OffsetDateTime,
    pub selection: Option<ResumeJSON>,
    pub current: bool,
    pub used: bool,
    pub eligibility: Option<ResumeEligibility>,
    /// Absolute path of the version's PDF (0600), when it has one: `show` names it for every version
    /// that has a PDF, and so does a reply that saved one.
    pub pdf_path: Option<String>,
    /// Bullet id -> rendered lines, from rkb's fit report: present only for a version that was fitted.
    pub fit_lines: HashMap<String, i64>,
}

impl ResumeVersion {
    /// The version has a PDF (a render without `--fit` has none).
    pub fn has_pdf(&self) -> bool {
        self.pdf_sha256.as_deref().is_some_and(|s| !s.is_empty())
    }
}

impl WireStruct for ResumeVersion {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let version: i64 = c.required("version")?;
        if version < 1 {
            return Err(WireError::refused("version: a version is numbered from 1"));
        }
        let source: String = c.required("source")?;
        if source.is_empty() {
            return Err(WireError::refused("source: a version has a source"));
        }
        // A count outside what rkb can report is not a measurement: left out, never clamped.
        let mut fit_lines: HashMap<String, i64> = c.lenient("fit_lines").unwrap_or_default();
        fit_lines.retain(|_, n| (1..=50).contains(n));
        // A verdict this app cannot read is "unknown", never a pass and never absent.
        let eligibility = c.contains_value("eligibility").then(|| {
            c.lenient("eligibility")
                .unwrap_or_else(|| ResumeEligibility {
                    state: "unknown".into(),
                    why: Some("this app could not read the verdict".into()),
                    ..Default::default()
                })
        });
        Ok(Self {
            version,
            parent: c.lenient("parent").unwrap_or(0),
            source,
            reason: c.lenient("reason"),
            instruction: c.lenient_text("instruction"),
            scope: c.lenient_text("scope"),
            lock: c.lenient("lock").unwrap_or_default(),
            model: c.lenient("model"),
            cost: c.lenient("cost"),
            checks: c.required("checks")?,
            pages: c.lenient_count("pages").unwrap_or(0),
            notes: c.lenient("notes").unwrap_or_default(),
            unverified_dropped: c.lenient("unverified_dropped").unwrap_or_default(),
            keywords: c.lenient("jd_keywords").unwrap_or_default(),
            bullets: c.lenient("bullets").unwrap_or_default(),
            pdf_sha256: c.lenient("pdf_sha256"),
            created: c.required_date("created")?,
            selection: c.value("selection").cloned().map(ResumeJSON::from),
            current: c.lenient("current").unwrap_or(false),
            used: c.lenient("used").unwrap_or(false),
            eligibility,
            pdf_path: c.lenient_text("pdf_path"),
            fit_lines,
        })
    }
}

/// The reply of a command that saved a version: `build`, `render --fit` and `revalidate`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeSaved {
    /// The same object's fields, not a nested one.
    pub version: ResumeVersion,
    /// The saved version is now the one the Studio shows. When it is not, `current_note` says why.
    pub current_moved: bool,
    pub current_note: Option<String>,
    /// Absolute path of the version's PDF (0600), when it has one.
    pub pdf_path: Option<String>,
    /// The bullets a revalidation took off the page.
    pub dropped_stale: Vec<String>,
}

impl WireStruct for ResumeSaved {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let version = ResumeVersion::from_wire(c)?;
        Ok(Self {
            version,
            current_moved: c.required("current_moved")?,
            current_note: c.lenient("current_note"),
            pdf_path: c.lenient("pdf_path"),
            dropped_stale: c.lenient("dropped_stale").unwrap_or_default(),
        })
    }
}

/// Today's llm cap. `spent_usd` and `remaining_usd` are none when the spend could not be read: unknown
/// is never shown as zero.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResumeBudget {
    pub daily_cap_usd: Option<f64>,
    pub spent_usd: Option<f64>,
    pub remaining_usd: Option<f64>,
}

impl ResumeBudget {
    pub fn new(
        daily_cap_usd: Option<f64>,
        spent_usd: Option<f64>,
        remaining_usd: Option<f64>,
    ) -> Self {
        Self {
            daily_cap_usd,
            spent_usd,
            remaining_usd,
        }
    }
}

impl WireStruct for ResumeBudget {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            daily_cap_usd: c.lenient_money("daily_cap_usd"),
            spent_usd: c.lenient_money("spent_usd"),
            remaining_usd: c.lenient_money("remaining_usd"),
        })
    }
}

/// What a build would cost at most: up to `turns` model turns.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeEstimate {
    pub turns: i64,
    pub input_tokens: i64,
    pub max_output_tokens: i64,
    pub max_usd: f64,
    pub price_source: Option<String>,
    /// What is left of today's cap is less than the first turn reserves at most. Advice only.
    pub cap_reached: bool,
}

impl ResumeEstimate {
    pub fn new(
        turns: i64,
        input_tokens: i64,
        max_output_tokens: i64,
        max_usd: f64,
        price_source: Option<String>,
        cap_reached: bool,
    ) -> Self {
        Self {
            turns,
            input_tokens,
            max_output_tokens,
            max_usd,
            price_source,
            cap_reached,
        }
    }
}

/// The cost and the turns are required: without them there is nothing to confirm.
impl WireStruct for ResumeEstimate {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let e = Self {
            turns: c.required("turns")?,
            input_tokens: c.required("input_tokens")?,
            max_output_tokens: c.required("max_output_tokens")?,
            max_usd: c.required("max_usd")?,
            price_source: c.lenient("price_source"),
            cap_reached: c.lenient("cap_reached").unwrap_or(false),
        };
        if e.turns >= 1
            && e.input_tokens >= 0
            && e.max_output_tokens >= 0
            && e.max_usd.is_finite()
            && e.max_usd >= 0.0
        {
            Ok(e)
        } else {
            Err(WireError::refused("max_usd: the estimate is not a cost"))
        }
    }
}

/// `build --dry-run`: whether Opus can run and what a build would cost at most. Spends nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResumeDryRun {
    pub key: Option<String>,
    pub model: Option<String>,
    /// A build would run its model turn. When not, `no_model` says why and a build is refused
    /// (`no_model`) unless `--allow-base`.
    pub opus_usable: bool,
    pub no_model: Option<String>,
    pub current: i64,
    pub budget: ResumeBudget,
    pub estimate: Option<ResumeEstimate>,
    /// What the redraft flags asked for, echoed (all none or empty for a plain build): the version it starts
    /// from, the scope and locks as given, and the instruction's length in characters, never its text.
    pub from: Option<i64>,
    pub scope: Option<String>,
    pub lock: Vec<String>,
    pub instruction_runes: Option<i64>,
}

/// `opus_usable` is required, and a usable Opus must come with its estimate: a cost this app
/// cannot read is not a cost to confirm.
impl WireStruct for ResumeDryRun {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let opus_usable: bool = c.required("opus_usable")?;
        let estimate = if c.contains("estimate") {
            Some(c.required("estimate")?)
        } else if opus_usable {
            return Err(WireError::refused(
                "estimate: a usable model has no estimate",
            ));
        } else {
            None
        };
        Ok(Self {
            key: c.lenient("key"),
            model: c.lenient("model"),
            opus_usable,
            no_model: c.lenient("no_model"),
            current: c.lenient_count("current").unwrap_or(0),
            budget: c.lenient("budget").unwrap_or_default(),
            estimate,
            from: c.lenient_count("from").filter(|n| *n >= 1),
            scope: c.lenient_text("scope"),
            lock: c.lenient("lock").unwrap_or_default(),
            instruction_runes: c.lenient_count("instruction_runes").filter(|n| *n >= 1),
        })
    }
}

/// `render` without `--fit`: a page to look at, never a version. The layout was not measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRendered {
    pub key: Option<String>,
    pub html_path: String,
    pub checks: ResumeChecks,
    pub notes: Vec<String>,
    pub keywords: Vec<String>,
    pub bullets: Vec<ResumeBulletRef>,
}

/// `saved` must be false and `fit` must be "not_run": anything else is not what an unfitted render
/// says, and is refused rather than shown as a fitted page.
impl WireStruct for ResumeRendered {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        if c.required::<bool>("saved")? {
            return Err(WireError::refused(
                "saved: an unfitted render saved a version",
            ));
        }
        let html_path = c.required("html_path")?;
        let checks: ResumeChecks = c.required("checks")?;
        if checks.fit != "not_run" {
            return Err(WireError::refused(
                "checks: an unfitted render claims a fit result",
            ));
        }
        Ok(Self {
            key: c.lenient("key"),
            html_path,
            checks,
            notes: c.lenient("notes").unwrap_or_default(),
            keywords: c.lenient("keywords").unwrap_or_default(),
            bullets: c.lenient("bullets").unwrap_or_default(),
        })
    }
}

/// A posting keyword, as `jobs show` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeKeyword {
    pub term: String,
    /// `cat` on the wire.
    pub category: Option<String>,
    /// `n` on the wire.
    pub count: i64,
    pub target: bool,
    pub gap: bool,
}

impl WireStruct for ResumeKeyword {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            term: c.required("term")?,
            category: c.lenient("cat"),
            count: c.lenient("n").unwrap_or(0),
            target: c.lenient("target").unwrap_or(false),
            gap: c.lenient("gap").unwrap_or(false),
        })
    }
}

/// `show`: every version of a job's resume. `versions_error` is set when the store could not be read
/// whole (the versions are then what read, never a claim that it is everything); `check_error` is why
/// the fresh check could not run (each version is then "unknown", and there is no pool).
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeShown {
    pub key: String,
    /// False under `--no-check`: eligibility on each version is then only what was true when it was built.
    pub eligibility_checked: bool,
    pub current: i64,
    pub used: i64,
    /// The version whose full `selection` is in `versions`.
    pub version: i64,
    pub versions: Vec<ResumeVersion>,
    pub versions_error: Option<String>,
    pub check_error: Option<String>,
    /// `Some(ResumeJSON::Null)` when vani wrote null, which no pool reads from.
    pub pool: Option<ResumeJSON>,
    pub keywords: Vec<ResumeKeyword>,
    pub keywords_error: Option<String>,
}

impl WireStruct for ResumeShown {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            key: c.required("key")?,
            eligibility_checked: c.required("eligibility_checked")?,
            current: c.lenient("current").unwrap_or(0),
            used: c.lenient("used").unwrap_or(0),
            version: c.lenient("version").unwrap_or(0),
            versions: c.required_list("versions")?,
            versions_error: c.lenient("versions_error"),
            check_error: c.lenient("check_error"),
            pool: c.value("pool").cloned().map(ResumeJSON::from),
            keywords: c.lenient("keywords").unwrap_or_default(),
            keywords_error: c.lenient("keywords_error"),
        })
    }
}

/// `use`: the version now bound for applying, and where its PDF is (0600), under the name the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeUsed {
    pub key: String,
    pub version: i64,
    pub pdf_path: String,
    pub name: String,
    pub pdf_sha256: String,
}

impl ResumeUsed {
    pub fn new(
        key: impl Into<String>,
        version: i64,
        pdf_path: impl Into<String>,
        name: impl Into<String>,
        pdf_sha256: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            version,
            pdf_path: pdf_path.into(),
            name: name.into(),
            pdf_sha256: pdf_sha256.into(),
        }
    }
}

impl WireStruct for ResumeUsed {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let u = Self {
            key: c.required("key")?,
            version: c.required("version")?,
            pdf_path: c.required("pdf_path")?,
            name: c.required("name")?,
            pdf_sha256: c.required("pdf_sha256")?,
        };
        if u.version >= 1 && !u.pdf_path.is_empty() && !u.pdf_sha256.is_empty() {
            Ok(u)
        } else {
            Err(WireError::refused(
                "pdf_path: use named no version or no PDF",
            ))
        }
    }
}

/// Why a step did not complete. `code` is vani's, or one of this app's own for what vani could not
/// say: `timeout`, `too_large`, `no_reply`, `unreadable_reply`, `bad_request` for a key or version the
/// app refuses to pass, and the runner's refusals (`account`, `keychain`, `settings`, `config`).
/// `cost` is set when model turns were paid for and nothing was saved; `attempt_recorded` says vani
/// wrote that down. `eligibility` is the verdict on a version a `stale` or `unchecked` refusal is about.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeFailure {
    pub code: String,
    pub message: String,
    pub cost: Option<ResumeCost>,
    pub attempt_recorded: bool,
    pub eligibility: Option<ResumeEligibility>,
}

impl ResumeFailure {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        cost: Option<ResumeCost>,
        attempt_recorded: bool,
        eligibility: Option<ResumeEligibility>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            cost,
            attempt_recorded,
            eligibility,
        }
    }
}

impl fmt::Display for ResumeFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.message.trim() {
            "" => write!(f, "Resume operation failed ({}).", self.code),
            m => f.write_str(m),
        }
    }
}

impl std::error::Error for ResumeFailure {}

/// A step's result. `Cancelled` is the owner stopping it: not a failure, and it has no message.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ResumeOutcome<Value> {
    Success(Value),
    Failure(ResumeFailure),
    Cancelled,
}

// MARK: - Client

/// The app's ceiling per call: Go's deadline (cmd/vani/jobsresume.go, docs/RUNTIME.md) + 15 s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeStudioClientTimeouts {
    pub build: Duration,
    pub estimate: Duration,
    pub render: Duration,
    pub render_fit: Duration,
    pub show: Duration,
    pub show_stored: Duration,
    pub r#use: Duration,
    pub revalidate: Duration,
    /// `diff` reads stored files (Go 5 s), `current` writes one pointer (10 s), `coverage` and `gaps` read
    /// the pool once (45 s each).
    pub diff: Duration,
    pub current: Duration,
    pub coverage: Duration,
    pub gaps: Duration,
}

impl ResumeStudioClientTimeouts {
    pub const STANDARD: Self = Self {
        build: Duration::from_secs(375),
        estimate: Duration::from_secs(60),
        render: Duration::from_secs(115),
        render_fit: Duration::from_secs(275),
        show: Duration::from_secs(60),
        show_stored: Duration::from_secs(20),
        r#use: Duration::from_secs(25),
        revalidate: Duration::from_secs(275),
        diff: Duration::from_secs(20),
        current: Duration::from_secs(25),
        coverage: Duration::from_secs(60),
        gaps: Duration::from_secs(60),
    };
}

impl Default for ResumeStudioClientTimeouts {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// One call: the argv after `vani`, its ceiling, whether it spends, and its reply cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumeStudioClientCall {
    pub(crate) arguments: Vec<String>,
    pub(crate) timeout: Duration,
    pub(crate) uses_model: bool,
    /// `ResumeStudioClient::MAX_REPLY_BYTES` unless the call says otherwise.
    pub(crate) max_bytes: usize,
    pub(crate) input: Option<Vec<u8>>,
}

impl ResumeStudioClientCall {
    /// `jobs resume VERB --json FLAGS KEY [vN]`, with the small reply cap and no stdin.
    fn new(
        verb: &str,
        flags: &[&str],
        more_flags: Vec<String>,
        key: &str,
        version: Option<i64>,
        timeout: Duration,
        uses_model: bool,
    ) -> Self {
        let mut arguments: Vec<String> = ["jobs", "resume", verb, "--json"]
            .iter()
            .chain(flags)
            .map(|s| (*s).to_owned())
            .collect();
        arguments.extend(more_flags);
        arguments.push(key.to_owned());
        arguments.extend(version.map(ResumeStudioClient::version_argument));
        Self {
            arguments,
            timeout,
            uses_model,
            max_bytes: ResumeStudioClient::MAX_REPLY_BYTES,
            input: None,
        }
    }
}

/// A failure with only a code and its words.
fn failure(code: impl Into<String>, message: impl Into<String>) -> ResumeFailure {
    ResumeFailure::new(code, message, None, false, None)
}

/// A reply that decoded but does not answer what was asked is unreadable, not a success.
fn checked<T>(
    outcome: ResumeOutcome<T>,
    problem: impl FnOnce(&T) -> Option<String>,
) -> ResumeOutcome<T> {
    match outcome {
        ResumeOutcome::Success(value) => match problem(&value) {
            Some(why) => ResumeOutcome::Failure(failure("unreadable_reply", why)),
            None => ResumeOutcome::Success(value),
        },
        other => other,
    }
}

/// Runs `vani jobs resume` for one posting through the draft runner, so a key reaches the child
/// exactly as it does for `vani draft` (through `anthropic-account` when the config names the
/// anthropic provider; this app reads, holds and passes none).
///
/// Model keys. `build` without `--dry-run` spends, so it takes keys. `build --dry-run` asks no model
/// either, but it decides whether Opus is usable by building the provider, which needs the credential
/// (vani takes keys from the environment only): without it every estimate would say `no_model`. So it
/// takes the same key path and still sends nothing. `render`, `show`, `use` and `revalidate` call no
/// model and read no key. `VANI_NO_KEYCHAIN=1` is set on every call.
///
/// Every call carries its own timeout, the Go deadline plus 15 s (`DraftRunner`'s default is 150 s,
/// which a build would hit).
#[derive(Clone)]
pub struct ResumeStudioClient {
    pub runner: DraftRunner,
    pub timeouts: ResumeStudioClientTimeouts,
}

impl ResumeStudioClient {
    /// `show` carries every version's bullets, the chosen version's selection and the editor's pool.
    pub(crate) const MAX_SHOW_BYTES: usize = 4 << 20;
    pub(crate) const MAX_REPLY_BYTES: usize = 512 * 1024;
    pub(crate) const MAX_KEY_BYTES: usize = 512;
    /// The edit on stdin is at most 64 KiB (resumestore.MaxSelectionBytes); the app does not send more.
    pub const MAX_EDIT_BYTES: usize = 64 * 1024;

    pub fn new(runner: DraftRunner, timeouts: ResumeStudioClientTimeouts) -> Self {
        Self { runner, timeouts }
    }

    pub(crate) fn version_argument(n: i64) -> String {
        format!("v{n}")
    }

    pub(crate) fn estimate_call(
        &self,
        key: &str,
        redraft: Option<&ResumeRedraft>,
    ) -> ResumeStudioClientCall {
        let flags = redraft.map(ResumeRedraft::arguments).unwrap_or_default();
        ResumeStudioClientCall::new(
            "build",
            &["--dry-run"],
            flags,
            key,
            None,
            self.timeouts.estimate,
            true,
        )
    }

    pub(crate) fn build_call(
        &self,
        key: &str,
        allow_base: bool,
        redraft: Option<&ResumeRedraft>,
    ) -> ResumeStudioClientCall {
        let mut flags: Vec<String> = Vec::new();
        if allow_base {
            flags.push("--allow-base".into());
        }
        flags.extend(redraft.map(ResumeRedraft::arguments).unwrap_or_default());
        ResumeStudioClientCall::new("build", &[], flags, key, None, self.timeouts.build, true)
    }

    pub(crate) fn diff_call(&self, key: &str, from: i64, to: i64) -> ResumeStudioClientCall {
        let mut call = ResumeStudioClientCall::new(
            "diff",
            &[],
            vec![],
            key,
            Some(from),
            self.timeouts.diff,
            false,
        );
        call.arguments.push(Self::version_argument(to));
        call
    }

    pub(crate) fn current_call(&self, key: &str, version: i64) -> ResumeStudioClientCall {
        ResumeStudioClientCall::new(
            "current",
            &[],
            vec![],
            key,
            Some(version),
            self.timeouts.current,
            false,
        )
    }

    pub(crate) fn coverage_call(&self, key: &str, version: Option<i64>) -> ResumeStudioClientCall {
        ResumeStudioClientCall::new(
            "coverage",
            &[],
            vec![],
            key,
            version,
            self.timeouts.coverage,
            false,
        )
    }

    pub(crate) fn gaps_call(&self, key: &str, dry_run: bool) -> ResumeStudioClientCall {
        let flags: &[&str] = if dry_run { &["--dry-run"] } else { &[] };
        ResumeStudioClientCall::new("gaps", flags, vec![], key, None, self.timeouts.gaps, false)
    }

    pub(crate) fn render_preview_call(&self, key: &str, edit: &[u8]) -> ResumeStudioClientCall {
        let mut call = ResumeStudioClientCall::new(
            "render",
            &[],
            vec![],
            key,
            None,
            self.timeouts.render,
            false,
        );
        call.input = Some(edit.to_vec());
        call
    }

    pub(crate) fn render_fit_call(
        &self,
        key: &str,
        edit: &[u8],
        from: Option<i64>,
    ) -> ResumeStudioClientCall {
        let from = from
            .map(|n| vec!["--from".to_owned(), Self::version_argument(n)])
            .unwrap_or_default();
        let mut call = ResumeStudioClientCall::new(
            "render",
            &["--fit"],
            from,
            key,
            None,
            self.timeouts.render_fit,
            false,
        );
        call.input = Some(edit.to_vec());
        call
    }

    pub(crate) fn show_call(
        &self,
        key: &str,
        version: Option<i64>,
        check: bool,
    ) -> ResumeStudioClientCall {
        let (flags, timeout): (&[&str], _) = if check {
            (&[], self.timeouts.show)
        } else {
            (&["--no-check"], self.timeouts.show_stored)
        };
        let mut call =
            ResumeStudioClientCall::new("show", flags, vec![], key, version, timeout, false);
        call.max_bytes = Self::MAX_SHOW_BYTES;
        call
    }

    pub(crate) fn use_call(&self, key: &str, version: i64) -> ResumeStudioClientCall {
        ResumeStudioClientCall::new(
            "use",
            &[],
            vec![],
            key,
            Some(version),
            self.timeouts.r#use,
            false,
        )
    }

    pub(crate) fn revalidate_call(&self, key: &str, version: i64) -> ResumeStudioClientCall {
        ResumeStudioClientCall::new(
            "revalidate",
            &[],
            vec![],
            key,
            Some(version),
            self.timeouts.revalidate,
            false,
        )
    }

    /// A key vani could not have issued, or one that would read as a flag, is never passed; nor is a
    /// version that is not `v1` to `v9999`.
    pub(crate) fn refuse_key(key: &str, version: Option<i64>) -> Option<ResumeFailure> {
        let control = |c: char| {
            matches!(
                c.general_category(),
                GeneralCategory::Control | GeneralCategory::Format
            )
        };
        if key.is_empty()
            || key.len() > Self::MAX_KEY_BYTES
            || key.starts_with('-')
            || key.chars().any(control)
        {
            return Some(failure(
                "bad_request",
                "this posting's key is not one Vani issued",
            ));
        }
        match version {
            Some(v) if !(1..=9999).contains(&v) => Some(failure(
                "bad_request",
                format!("v{v} is not a version (v1 to v9999)"),
            )),
            _ => None,
        }
    }

    // MARK: Verbs

    /// What a build would cost at most, and whether Opus can run. Asks no model and spends nothing.
    /// Blocks: call it off the main thread.
    pub fn estimate(
        &self,
        key: &str,
        redraft: Option<&ResumeRedraft>,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeDryRun> {
        if let Some(refusal) = redraft.and_then(|r| Self::refuse_redraft(r, key)) {
            return ResumeOutcome::Failure(refusal);
        }
        self.perform(key, self.estimate_call(key, redraft), cancellation)
    }

    /// Build a tailored version with Opus and save it. Spends. Blocks for up to 375 s. With
    /// `allow_base`, a build that cannot run Opus saves the owner's base selection instead of being
    /// refused (it never displaces a job's current version); it is the owner's explicit choice. A `redraft`
    /// starts from a stored version and may keep parts of it: it cannot be combined with `allow_base` when it
    /// keeps something (vani says `config`; the base selection would not keep what was kept).
    pub fn build(
        &self,
        key: &str,
        allow_base: bool,
        redraft: Option<&ResumeRedraft>,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeSaved> {
        if let Some(redraft) = redraft {
            if let Some(refusal) = Self::refuse_redraft(redraft, key) {
                return ResumeOutcome::Failure(refusal);
            }
            if allow_base && redraft.keeps() {
                return ResumeOutcome::Failure(failure(
                    "config",
                    "a scope or a lock cannot be combined with the base fallback: the base selection would not keep what was kept",
                ));
            }
        }
        self.perform(key, self.build_call(key, allow_base, redraft), cancellation)
    }

    /// What differs between two stored versions (`to` against `from`). Stored files only: no rkb, no model.
    pub fn diff(
        &self,
        key: &str,
        from: i64,
        to: i64,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeDiff> {
        if let Some(refusal) =
            Self::refuse_key(key, Some(from)).or_else(|| Self::refuse_key(key, Some(to)))
        {
            return ResumeOutcome::Failure(refusal);
        }
        checked(
            self.perform(key, self.diff_call(key, from, to), cancellation),
            |d: &ResumeDiff| {
                let answers =
                    d.from.version == from && d.to.version == to && d.same == d.lists_are_empty();
                (!answers).then(|| format!("vani's comparison does not describe v{from} and v{to}, or contradicts itself"))
            },
        )
    }

    /// Make a stored version the current one: what the Studio shows and the next redraft starts from. Nothing
    /// is deleted and the version in use does not change.
    pub fn make_current(
        &self,
        key: &str,
        version: i64,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeCurrentSet> {
        if let Some(refusal) = Self::refuse_key(key, Some(version)) {
            return ResumeOutcome::Failure(refusal);
        }
        checked(
            self.perform(key, self.current_call(key, version), cancellation),
            |r: &ResumeCurrentSet| {
                (r.version != version)
                    .then(|| format!("vani answered for v{}, not v{version}", r.version))
            },
        )
    }

    /// Which of the posting's keywords a version's bullets cover (the job's base selection when `version` is
    /// none and it has none). Reads the pool once; no model, nothing spent.
    pub fn coverage(
        &self,
        key: &str,
        version: Option<i64>,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeCoverage> {
        if let Some(refusal) = Self::refuse_key(key, version) {
            return ResumeOutcome::Failure(refusal);
        }
        checked(
            self.perform(key, self.coverage_call(key, version), cancellation),
            |r: &ResumeCoverage| {
                version
                    .filter(|v| r.version != Some(*v))
                    .map(|v| format!("vani measured another version than v{v}"))
            },
        )
    }

    /// Hand the terms no eligible bullet covers to the career session. `dry_run` says which terms and writes
    /// nothing; without it a line is appended to the hand-off file. A real write that comes back as a dry run
    /// (or the reverse) is refused as unreadable: one must never pass for the other.
    pub fn gaps(
        &self,
        key: &str,
        dry_run: bool,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeGaps> {
        checked(
            self.perform(key, self.gaps_call(key, dry_run), cancellation),
            |r: &ResumeGaps| {
                let why = match (dry_run, r.dry_run) {
                    (true, false) => "vani's reply is not a dry run",
                    (false, true) => "vani's reply says it was a dry run",
                    (true, true) if r.written => "vani's dry run says it wrote",
                    _ => return None,
                };
                Some(why.into())
            },
        )
    }

    /// What Go certainly refuses, refused here so nothing odd is put in an argument list: an instruction over
    /// 500 characters or with a control, format or invisible character, a name that is empty, over 120
    /// characters or not one printable line, more than 16 locks, and a version outside v1 to v9999. Whether a
    /// name means a section or entry is Go's to say (`bad_scope`), as is the phone and email screen.
    pub(crate) fn refuse_redraft(redraft: &ResumeRedraft, key: &str) -> Option<ResumeFailure> {
        if let Some(refusal) = Self::refuse_key(key, Some(redraft.from)) {
            return Some(refusal);
        }
        if let Some(problem) = redraft.instruction.as_deref().and_then(instruction_problem) {
            return Some(failure("bad_instruction", problem));
        }
        names_problem(redraft.scope.as_deref(), &redraft.lock)
            .map(|problem| failure("bad_scope", problem))
    }

    /// Render the owner's edit (JSON, at most 64 KiB) without fitting it: a page to look at, nothing saved.
    pub fn render_preview(
        &self,
        key: &str,
        edit: &[u8],
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeRendered> {
        if let Some(refusal) = Self::refuse_edit(edit) {
            return ResumeOutcome::Failure(refusal);
        }
        self.perform(key, self.render_preview_call(key, edit), cancellation)
    }

    /// Render the owner's edit, fit it in Chrome and save it as a version made from `from` (default the
    /// current one). No model, so nothing is spent.
    pub fn render_fit(
        &self,
        key: &str,
        edit: &[u8],
        from: Option<i64>,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeSaved> {
        if let Some(refusal) = Self::refuse_edit(edit).or_else(|| Self::refuse_key(key, from)) {
            return ResumeOutcome::Failure(refusal);
        }
        self.perform(key, self.render_fit_call(key, edit, from), cancellation)
    }

    /// Every version of the job's resume. `check` false reads the stored files only (no fresh
    /// eligibility, no pool).
    pub fn show(
        &self,
        key: &str,
        version: Option<i64>,
        check: bool,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeShown> {
        if let Some(refusal) = Self::refuse_key(key, version) {
            return ResumeOutcome::Failure(refusal);
        }
        self.perform(key, self.show_call(key, version, check), cancellation)
    }

    /// Check version `version` afresh and bind it for applying; a stale or unchecked one is refused.
    pub fn r#use(
        &self,
        key: &str,
        version: i64,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeUsed> {
        if let Some(refusal) = Self::refuse_key(key, Some(version)) {
            return ResumeOutcome::Failure(refusal);
        }
        self.perform(key, self.use_call(key, version), cancellation)
    }

    /// Drop what went stale from `version`, rebuild it with fit and save a "revalidated" version. No model.
    pub fn revalidate(
        &self,
        key: &str,
        version: i64,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<ResumeSaved> {
        if let Some(refusal) = Self::refuse_key(key, Some(version)) {
            return ResumeOutcome::Failure(refusal);
        }
        self.perform(key, self.revalidate_call(key, version), cancellation)
    }

    pub(crate) fn refuse_edit(edit: &[u8]) -> Option<ResumeFailure> {
        match edit.len() {
            0 => Some(failure("bad_edit", "the edit is empty")),
            n if n > Self::MAX_EDIT_BYTES => Some(failure(
                "bad_edit",
                format!("the edit is over {} KiB", Self::MAX_EDIT_BYTES >> 10),
            )),
            _ => None,
        }
    }

    // MARK: Running and decoding

    fn perform<T: DeserializeOwned>(
        &self,
        key: &str,
        call: ResumeStudioClientCall,
        cancellation: Option<&Arc<CancelFlag>>,
    ) -> ResumeOutcome<T> {
        if let Some(refusal) = Self::refuse_key(key, None) {
            return ResumeOutcome::Failure(refusal);
        }
        let options = DraftRunnerInvokeOptions {
            input: call.input.clone(),
            timeout: Some(call.timeout),
            uses_model: call.uses_model,
            max_output_bytes: call.max_bytes,
            extra_environment: BTreeMap::from([("VANI_NO_KEYCHAIN".to_owned(), "1".to_owned())]),
            cancellation: cancellation.cloned(),
            keep_cancelled_output: Some(Arc::new(DraftRunner::single_cancelled_object)),
            ..Default::default()
        };
        match self.runner.invoke(&call.arguments, options) {
            DraftRunnerInvocation::Failure(reply) if reply.code.as_deref() == Some("cancelled") => {
                ResumeOutcome::Cancelled
            }
            DraftRunnerInvocation::Failure(reply) => ResumeOutcome::Failure(failure(
                reply.code.unwrap_or_else(|| "provider".into()),
                reply
                    .error
                    .unwrap_or_else(|| "vani could not be started".into()),
            )),
            DraftRunnerInvocation::Output(out) => Self::decode(&out, key, &call),
        }
    }

    /// vani's reply, whatever its exit status: its `{"error","code"}` object when it wrote one (the
    /// code, the cost of a paid failure and the verdict on a version are what the owner is shown),
    /// else the success shape.
    fn decode<T: DeserializeOwned>(
        out: &VaniProcessOutcome,
        key: &str,
        call: &ResumeStudioClientCall,
    ) -> ResumeOutcome<T> {
        if out.truncated {
            return ResumeOutcome::Failure(failure(
                "too_large",
                format!("vani's reply was larger than {} KB", call.max_bytes >> 10),
            ));
        }
        let reply: Option<Value> = serde_json::from_slice(&out.stdout).ok();
        let error = reply.as_ref().and_then(|v| ErrorReply::deserialize(v).ok());
        if let Some(ErrorReply {
            error: Some(message),
            code,
            cost,
            attempt_recorded,
            eligibility,
        }) = error
        {
            let code = code
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| "unknown".into());
            // vani ended itself on the SIGTERM this app sent: the owner's own stop, not an error...
            // unless model turns were paid for, which the owner is told (the attempt is on record).
            if code == "cancelled" && !cost.as_ref().is_some_and(ResumeCost::was_charged) {
                return ResumeOutcome::Cancelled;
            }
            return ResumeOutcome::Failure(ResumeFailure::new(
                code,
                message,
                cost,
                attempt_recorded,
                eligibility,
            ));
        }
        if out.status == Some(0) {
            return match reply.as_ref().and_then(|v| T::deserialize(v).ok()) {
                Some(value) => {
                    let named = reply
                        .as_ref()
                        .and_then(|v| Named::deserialize(v).ok())
                        .and_then(|n| n.key);
                    if named.is_some_and(|k| k != key) {
                        return ResumeOutcome::Failure(failure(
                            "unreadable_reply",
                            "vani answered for a different posting",
                        ));
                    }
                    ResumeOutcome::Success(value)
                }
                None => {
                    // Money spent is never hidden by a reply this app cannot read.
                    let cost = error.and_then(|e| e.cost);
                    ResumeOutcome::Failure(ResumeFailure::new(
                        "unreadable_reply",
                        "vani sent a reply this app cannot read",
                        cost,
                        false,
                        None,
                    ))
                }
            };
        }
        if call.uses_model
            && let Some(refusal) = drafting::refusal(&out.stderr)
        {
            return ResumeOutcome::Failure(failure("account", refusal));
        }
        ResumeOutcome::Failure(failure(
            vani_process::code(out),
            vani_process::no_reply(
                "vani jobs resume",
                out,
                "without a reply",
                Some("this vani has no resume command; rebuild the app"),
            ),
        ))
    }
}

/// vani's `{"error","code"}` reply, whatever its exit status.
struct ErrorReply {
    error: Option<String>,
    code: Option<String>,
    cost: Option<ResumeCost>,
    attempt_recorded: bool,
    eligibility: Option<ResumeEligibility>,
}

impl WireStruct for ErrorReply {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            error: c.lenient("error"),
            code: c.lenient("code"),
            cost: c.lenient("cost"),
            attempt_recorded: c.lenient("attempt_recorded").unwrap_or(false),
            eligibility: c.lenient("eligibility"),
        })
    }
}

/// The reply's key, when it names one: a reply about another posting is refused.
struct Named {
    key: Option<String>,
}

impl WireStruct for Named {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            key: c.optional("key")?,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
