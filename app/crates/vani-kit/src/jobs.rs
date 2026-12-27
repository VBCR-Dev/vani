//! The Jobs tab is a client of `vani jobs … --json` (cmd/vani/jobscmd.go): the Go side owns the ledger and
//! the marks store; this side only lists, shows and asks for marks. Posting text is untrusted board content:
//! it is shown as plain text, never as Markdown, and only http(s) links are opened.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset};
use unicode_segmentation::UnicodeSegmentation;
use url::Url;

use crate::bank_validator::BankError;
use crate::contacts::JarvisLocationState;
use crate::job_applied::{RepeatApply, RepostNote};
use crate::job_list_presentation::{fold, fold_case};
use crate::job_row::JobRow;
use crate::jobs_serve::{JobsServeClient, JobsServeClientAnswer};
use crate::labels;
use crate::resume_card::ResumeSummary;
use crate::retriage::ManualTriage;
use crate::vani_process::{self, CancelFlag};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobView {
    New,
    Saved,
    Applied,
    Hidden,
    All,
    /// `pending` is the postings no run has triaged yet (jobview.ViewPending):
    /// listed apart from the ranked views, and without fit, relevance or priority.
    Pending,
}

impl JobView {
    pub const ALL_CASES: [JobView; 6] = [
        JobView::New,
        JobView::Saved,
        JobView::Applied,
        JobView::Hidden,
        JobView::All,
        JobView::Pending,
    ];

    /// vani's `jobview.KeptStatus` (internal/jobview/job.go): the statuses of postings that passed
    /// triage and are still listed. Unmarked, only these are in New and All.
    pub const KEPT_STATUSES: [&'static str; 5] =
        ["triaged", "unsure", "scored", "explained", "digested"];

    pub fn raw_value(self) -> &'static str {
        match self {
            JobView::New => "new",
            JobView::Saved => "saved",
            JobView::Applied => "applied",
            JobView::Hidden => "hidden",
            JobView::All => "all",
            JobView::Pending => "pending",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<JobView> {
        Self::ALL_CASES.into_iter().find(|v| v.raw_value() == raw)
    }

    pub fn id(self) -> &'static str {
        self.raw_value()
    }

    pub fn title(self) -> &'static str {
        match self {
            JobView::New => "New",
            JobView::Saved => "Saved",
            JobView::Applied => "Applied",
            JobView::Hidden => "Hidden",
            JobView::All => "All",
            JobView::Pending => "Awaiting triage",
        }
    }

    /// The tab's words with its count, "Awaiting triage (8,525)"; the bare title
    /// when vani sent no count (unknown is not zero).
    pub fn label(self, count: Option<i64>) -> String {
        match count {
            Some(count) => format!("{} ({})", self.title(), formatted(count)),
            None => self.title().to_owned(),
        }
    }

    /// The view's roles have a fit, relevance and priority to show, to chart and
    /// to count as seen. Postings awaiting triage have none, so the app asks no
    /// stats or gaps of them (vani refuses) and reports no impressions for them:
    /// a role the owner never had ranked was not "seen and passed".
    pub fn is_ranked(self) -> bool {
        self != JobView::Pending
    }

    /// vani's `jobview.InView` (internal/jobview/job.go): whether a posting with this ledger status
    /// and mark belongs in the view, before any search or filter.
    pub fn contains(self, status: &str, mark: Option<JobMark>) -> bool {
        let kept = Self::KEPT_STATUSES.contains(&status);
        match self {
            JobView::New => mark.is_none() && kept,
            JobView::Pending => mark.is_none() && status == "live",
            JobView::All => mark.is_some() || kept,
            JobView::Saved => mark == Some(JobMark::Saved),
            JobView::Applied => mark == Some(JobMark::Applied),
            JobView::Hidden => mark == Some(JobMark::Hidden),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobMark {
    Saved,
    Applied,
    Hidden,
}

impl JobMark {
    pub const ALL_CASES: [JobMark; 3] = [JobMark::Saved, JobMark::Applied, JobMark::Hidden];

    pub fn raw_value(self) -> &'static str {
        match self {
            JobMark::Saved => "saved",
            JobMark::Applied => "applied",
            JobMark::Hidden => "hidden",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<JobMark> {
        Self::ALL_CASES.into_iter().find(|v| v.raw_value() == raw)
    }
}

/// What happened to an application after it was applied (vani's `stage`, internal/marks stages.go). The
/// mark stays `applied` at every stage, so JobMark above never changes; the stage is beside it. Declared
/// in the order a search moves through them, the two that end it last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStage {
    Screening,
    Interview,
    Offer,
    Rejected,
    Withdrawn,
}

impl JobStage {
    pub const ALL_CASES: [JobStage; 5] = [
        JobStage::Screening,
        JobStage::Interview,
        JobStage::Offer,
        JobStage::Rejected,
        JobStage::Withdrawn,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            JobStage::Screening => "screening",
            JobStage::Interview => "interview",
            JobStage::Offer => "offer",
            JobStage::Rejected => "rejected",
            JobStage::Withdrawn => "withdrawn",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<JobStage> {
        Self::ALL_CASES.into_iter().find(|v| v.raw_value() == raw)
    }

    /// Rejected and withdrawn end the application.
    pub fn is_terminal(self) -> bool {
        matches!(self, JobStage::Rejected | JobStage::Withdrawn)
    }

    pub fn title(self) -> &'static str {
        match self {
            JobStage::Screening => "Screening",
            JobStage::Interview => "Interview",
            JobStage::Offer => "Offer",
            JobStage::Rejected => "Rejected",
            JobStage::Withdrawn => "Withdrawn",
        }
    }
}

/// The `*_wire` fields hold what vani sent, decoded leniently (see `Lenient`); read and set them
/// through the accessors of the same name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub key: String,
    pub company: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_url: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lca: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub employer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triage: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(
        default,
        with = "crate::jobs::rfc3339_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub first_seen: Option<OffsetDateTime>,
    #[serde(
        default,
        with = "crate::jobs::rfc3339_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub posted_at: Option<OffsetDateTime>,
    #[serde(rename = "mark", skip_serializing_if = "Option::is_none")]
    pub(crate) mark_wire: Option<Lenient<JobMark>>,
    #[serde(
        default,
        with = "crate::jobs::rfc3339_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub marked_at: Option<OffsetDateTime>,
    #[serde(
        default,
        with = "crate::jobs::rfc3339_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub stage_at: Option<OffsetDateTime>,
    #[serde(rename = "stage", skip_serializing_if = "Option::is_none")]
    pub(crate) stage_wire: Option<Lenient<JobStage>>,
    #[serde(rename = "furthest_stage", skip_serializing_if = "Option::is_none")]
    pub(crate) furthest_stage_wire: Option<Lenient<JobStage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(
        default,
        with = "crate::jobs::rfc3339_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub note_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "untriaged", skip_serializing_if = "Option::is_none")]
    pub(crate) untriaged_wire: Option<Lenient<bool>>,
    #[serde(rename = "prefilter_drop", skip_serializing_if = "Option::is_none")]
    pub(crate) prefilter_drop_wire: Option<Lenient<String>>,
    #[serde(rename = "apply_form_note", skip_serializing_if = "Option::is_none")]
    pub(crate) apply_form_note_wire: Option<Lenient<String>>,
    #[serde(rename = "manual_triage", skip_serializing_if = "Option::is_none")]
    pub(crate) manual_triage_wire: Option<Lenient<ManualTriage>>,
    #[serde(rename = "resume", skip_serializing_if = "Option::is_none")]
    pub(crate) resume_wire: Option<Lenient<ResumeSummary>>,
    #[serde(rename = "repeat_apply", skip_serializing_if = "Option::is_none")]
    pub(crate) repeat_apply_wire: Option<Lenient<RepeatApply>>,
    #[serde(rename = "repost", skip_serializing_if = "Option::is_none")]
    pub(crate) repost_wire: Option<Lenient<RepostNote>>,

    // Display-only insight from `vani jobs` (cmd/vani/jobsinsight.go).
    /// The date the age is measured from: the board's posted date, or when
    /// Vani first saw the posting (`fresh_source() == Some(Seen)`, an upper bound).
    #[serde(
        default,
        with = "crate::jobs::rfc3339_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub fresh_at: Option<OffsetDateTime>,
    #[serde(rename = "fresh_src", skip_serializing_if = "Option::is_none")]
    pub(crate) fresh_source_wire: Option<Lenient<JobFreshSource>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_days: Option<i64>,
    /// 0-100: rank (or triage fit) plus overlap with the target summary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relevance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relevance_basis: Option<String>,
    /// Relevance discounted by age, at most halved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<JobKeyword>>,
    /// How `priority` was built, one entry per component (jobinsight.Score).
    /// Display only, and decoded leniently: see `ScoreFactors`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_factors: Option<ScoreFactors>,
    /// The cached match against your résumé knowledge base. Display only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticMatch>,
    /// The picked note split by Vani into its reasons.
    #[serde(rename = "reasons", skip_serializing_if = "Option::is_none")]
    pub reason_list: Option<Vec<JobReason>>,

    // What the board's location says, read by Vani (internal/location): the
    // places it names, and whether (and where) it lists the role as remote.
    // Not triage's work-mode reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub places: Option<Vec<JobPlace>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_listed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_scope: Option<String>,

    /// The pay the posting's text states, read by Vani (jobinsight.ParsePay):
    /// at most one range per currency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pay: Option<Vec<JobPay>>,

    /// How many exact company + title duplicates `jobs list` folded into this row (jobview.Diversify,
    /// ranked orders of the New view only). `None` when none were, and from a mark or show reply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub similar: Option<i64>,

    // Near-duplicate display (cmd/vani/jobscmd.go jobJSON): a value of the wrong type reads as absent and
    // never fails the list.
    #[serde(rename = "dup_of", skip_serializing_if = "Option::is_none")]
    pub(crate) dup_of_wire: Option<Lenient<String>>,
    #[serde(rename = "dup_candidate_of", skip_serializing_if = "Option::is_none")]
    pub(crate) dup_candidate_of_wire: Option<Lenient<String>>,
    #[serde(rename = "dup_sibling_of", skip_serializing_if = "Option::is_none")]
    pub(crate) dup_sibling_of_wire: Option<Lenient<String>>,
    #[serde(rename = "dup_score", skip_serializing_if = "Option::is_none")]
    pub(crate) dup_score_wire: Option<Lenient<f64>>,

    /// The company icon Vani cached for this job (internal/logo). Read it through `logo_path`.
    #[serde(rename = "logo", skip_serializing_if = "Option::is_none")]
    pub(crate) logo_wire: Option<Lenient<String>>,

    /// The versioned row contract (JobRow, owned by Go): Vani's own relevance,
    /// priority and display strings. `None` only for a vani that predates it; a
    /// row of an unknown version fails the whole decode, never half-renders.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<JobRow>,
}

/// The options of one triage slot, in the loaded vocabulary's order.
fn triage_options(slot: &str) -> Vec<String> {
    let table = labels::current();
    table
        .triage
        .get(slot)
        .map_or_else(Vec::new, |entries| table.values(entries))
}

/// `s` without spaces and tabs around it; line breaks stay (Swift's `.whitespaces`).
fn trim_spaces(s: &str) -> &str {
    const NEWLINES: [char; 7] = [
        '\n', '\u{b}', '\u{c}', '\r', '\u{85}', '\u{2028}', '\u{2029}',
    ];
    s.trim_matches(|c: char| c.is_whitespace() && !NEWLINES.contains(&c))
}

/// `s` cut to `max` characters, with an ellipsis when it was longer.
fn cut(s: &str, max: usize) -> String {
    match s.grapheme_indices(true).nth(max) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_owned(),
    }
}

/// Each word with a capital first letter and the rest in lower case (Swift's `capitalized`).
fn capitalized(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_word = false;
    for c in s.chars() {
        if in_word {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        in_word = c.is_alphanumeric() || (in_word && c == '\'');
    }
    out
}

/// C's `%g`: six significant digits, trailing zeros dropped.
fn general(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string().to_lowercase();
    }
    let scientific = format!("{v:.5e}");
    let (digits, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let trimmed = |s: &str| {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            s.to_owned()
        }
    };
    if (-4..6).contains(&exponent) {
        trimmed(&format!("{v:.*}", (5 - exponent) as usize))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trimmed(digits), exponent.abs())
    }
}

/// The last component of a file's path.
fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// The places one comma-separated flag can carry: a name with a comma would read as two.
fn sendable(names: &BTreeSet<String>) -> Vec<String> {
    names
        .iter()
        .filter(|n| !n.contains(',') && !trim_spaces(n).is_empty())
        .cloned()
        .collect()
}

pub(crate) fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

/// The value a lenient field holds, cloned.
fn wire_value<T: Clone>(wire: &Option<Lenient<T>>) -> Option<T> {
    wire.as_ref().and_then(|w| w.value.clone())
}

/// What a lenient field is set to: `None` leaves the key out.
fn wire<T>(value: Option<T>) -> Option<Lenient<T>> {
    value.map(|v| Lenient::new(Some(v)))
}

impl Job {
    /// The currencies Vani reads pay in (jobinsight.PayCurrencies; the Go test
    /// TestSwiftPayCurrenciesMatch fails when the Swift list drifts from it).
    pub const PAY_CURRENCIES: [&'static str; 21] = [
        "USD", "CAD", "EUR", "GBP", "AUD", "CHF", "SGD", "NZD", "INR", "JPY", "SEK", "NOK", "DKK",
        "PLN", "CNY", "TWD", "KRW", "MYR", "RON", "RSD", "SAR",
    ];

    /// What the owner is told about an untriaged posting.
    pub const UNTRIAGED_NOTE: &'static str =
        "Not triaged yet: no fit, relevance or priority until a run reads it.";

    pub fn new(
        key: impl Into<String>,
        company: impl Into<String>,
        title: impl Into<String>,
        status: impl Into<String>,
    ) -> Job {
        Job {
            key: key.into(),
            company: company.into(),
            title: title.into(),
            status: status.into(),
            ..Job::default()
        }
    }

    pub fn id(&self) -> &str {
        &self.key
    }

    /// Lenient: a mark this app does not know reads as `None` (no badge) and never fails the list.
    pub fn mark(&self) -> Option<JobMark> {
        wire_value(&self.mark_wire)
    }

    pub fn set_mark(&mut self, value: Option<JobMark>) {
        self.mark_wire = wire(value);
    }

    /// The stage of an applied job, its latest change (`stage_at`) and the furthest stage it reached
    /// (rejected and withdrawn leave that as it was). `None` for a job with no stage, and from a vani that
    /// predates stages. Lenient: a stage this app does not know reads as `None` and never fails the list.
    /// `marked_at` stays the date first applied.
    pub fn stage(&self) -> Option<JobStage> {
        wire_value(&self.stage_wire)
    }

    pub fn set_stage(&mut self, value: Option<JobStage>) {
        self.stage_wire = wire(value);
    }

    pub fn furthest_stage(&self) -> Option<JobStage> {
        wire_value(&self.furthest_stage_wire)
    }

    pub fn set_furthest_stage(&mut self, value: Option<JobStage>) {
        self.furthest_stage_wire = wire(value);
    }

    /// No run has triaged this posting (vani's `untriaged`, set from its status):
    /// it has no fit, relevance, priority, keywords or row, and none is shown.
    /// Absent from an older vani, which never sends such rows in a ranked view.
    /// Decoded leniently like the duplicate fields: a value that is not a
    /// bool reads as `None` (a triaged row) and never fails the list.
    pub fn untriaged(&self) -> Option<bool> {
        wire_value(&self.untriaged_wire)
    }

    pub fn set_untriaged(&mut self, value: Option<bool>) {
        self.untriaged_wire = wire(value);
    }

    /// The kind of rule ("excluded" or "title") by which the next run's
    /// prefilter would drop this untriaged posting before triage; never the rule.
    /// Lenient: a value that is not a string reads as `None`.
    pub fn prefilter_drop(&self) -> Option<String> {
        wire_value(&self.prefilter_drop_wire)
    }

    pub fn set_prefilter_drop(&mut self, value: Option<String>) {
        self.prefilter_drop_wire = wire(value);
    }

    /// One line about the posting's application form (`apply_form_note`, worded by vani): its flagged
    /// questions (sponsorship, work authorization, places you must be in), or that the form was not
    /// read. A note for a person, never a filter. `None` from a vani that predates it, and for an ATS whose
    /// form vani cannot read. Lenient: a value that is not a string reads as `None` and never fails the list.
    pub fn apply_form_note(&self) -> Option<String> {
        wire_value(&self.apply_form_note_wire)
    }

    pub fn set_apply_form_note(&mut self, value: Option<String>) {
        self.apply_form_note_wire = wire(value);
    }

    /// Sonnet's manual re-triage of this posting (`vani jobs retriage`), stored beside
    /// the ledger. Absent until one is made, and from an older vani. Lenient like the
    /// fields above: an object this app cannot read is `None` and never fails the list.
    pub fn manual_triage(&self) -> Option<ManualTriage> {
        wire_value(&self.manual_triage_wire)
    }

    pub fn set_manual_triage(&mut self, value: Option<ManualTriage>) {
        self.manual_triage_wire = wire(value);
    }

    /// The job's tailored resume versions (`vani jobs resume`, summarised by `jobs show`). `None` when the
    /// job has none, and from a vani that predates it. A `resume` value this app cannot read is
    /// `ResumeSummary::unreadable_reply()`, never `None`: absence would read as "no resume was ever built".
    pub fn resume(&self) -> Option<ResumeSummary> {
        self.resume_wire.as_ref().map(|w| {
            w.value
                .clone()
                .unwrap_or_else(ResumeSummary::unreadable_reply)
        })
    }

    pub fn set_resume(&mut self, value: Option<ResumeSummary>) {
        self.resume_wire = wire(value);
    }

    /// Other postings at this company were applied to lately (internal/samecompany, `jobs list|show`).
    /// A note only, never a filter. Lenient: a note this app cannot read is `None` and never fails the
    /// list; `None` also from a vani that predates them.
    pub fn repeat_apply(&self) -> Option<RepeatApply> {
        wire_value(&self.repeat_apply_wire)
    }

    pub fn set_repeat_apply(&mut self, value: Option<RepeatApply>) {
        self.repeat_apply_wire = wire(value);
    }

    /// This posting is likely an earlier role relisted. A note only, lenient as `repeat_apply` is.
    pub fn repost(&self) -> Option<RepostNote> {
        wire_value(&self.repost_wire)
    }

    pub fn set_repost(&mut self, value: Option<RepostNote>) {
        self.repost_wire = wire(value);
    }

    /// Lenient, like `mark`: a source this app does not know reads as `None`, an unknown age basis.
    pub fn fresh_source(&self) -> Option<JobFreshSource> {
        wire_value(&self.fresh_source_wire)
    }

    pub fn set_fresh_source(&mut self, value: Option<JobFreshSource>) {
        self.fresh_source_wire = wire(value);
    }

    /// The posting key this one repeats (status duplicate).
    pub fn dup_of(&self) -> Option<String> {
        wire_value(&self.dup_of_wire)
    }

    pub fn set_dup_of(&mut self, value: Option<String>) {
        self.dup_of_wire = wire(value);
    }

    /// The posting key this one may repeat (a candidate, not a certainty).
    pub fn dup_candidate_of(&self) -> Option<String> {
        wire_value(&self.dup_candidate_of_wire)
    }

    pub fn set_dup_candidate_of(&mut self, value: Option<String>) {
        self.dup_candidate_of_wire = wire(value);
    }

    /// The posting key of the same role in another location.
    pub fn dup_sibling_of(&self) -> Option<String> {
        wire_value(&self.dup_sibling_of_wire)
    }

    pub fn set_dup_sibling_of(&mut self, value: Option<String>) {
        self.dup_sibling_of_wire = wire(value);
    }

    /// The description overlap behind the duplicate reading, 0...1; `None` when
    /// absent, not a number or outside 0...1.
    pub fn dup_score(&self) -> Option<f64> {
        wire_value(&self.dup_score_wire).filter(|s| (0.0..=1.0).contains(s))
    }

    pub fn set_dup_score(&mut self, value: Option<f64>) {
        self.dup_score_wire = wire(value);
    }

    /// The cached icon's file, or `None` to draw the monogram: only an absolute,
    /// already-standardized path to a .png, .ico or .jpg file is used.
    pub fn logo_path(&self) -> Option<String> {
        wire_value(&self.logo_wire).and_then(|p| Self::usable_logo_path(&p))
    }

    pub fn set_logo_path(&mut self, value: Option<String>) {
        self.logo_wire = wire(value);
    }

    pub(crate) fn usable_logo_path(p: &str) -> Option<String> {
        if p.len() > 1024 && p.graphemes(true).count() > 1024 || p.contains('\0') {
            return None;
        }
        let path = Path::new(p);
        let standard: PathBuf = path.components().collect();
        let usable = path.is_absolute()
            && !path.components().any(|c| c == Component::ParentDir)
            && standard.as_os_str() == p
            && path
                .extension()
                .is_some_and(|e| e == "png" || e == "ico" || e == "jpg");
        usable.then(|| p.to_owned())
    }

    /// The stated pay in `currency`, else the first one stated.
    pub fn pay_label(&self, currency: &str) -> Option<String> {
        let pay = self.pay.as_deref()?;
        pay.iter()
            .find(|p| p.currency == currency)
            .or(pay.first())
            .map(JobPay::label)
    }

    /// The fixture's seniority options, most junior first.
    pub fn seniority_options() -> Vec<String> {
        triage_options("seniority")
    }

    /// "Remote (US)" when the board lists the role as remote, else `None`.
    pub fn remote_label(&self) -> Option<String> {
        if self.remote_listed != Some(true) && self.remote != Some(true) {
            return None;
        }
        Some(match self.remote_scope.as_deref() {
            Some(scope) if !scope.is_empty() => format!("Remote ({scope})"),
            _ => "Remote".to_owned(),
        })
    }

    /// The location as Vani read it ("El Paso, TX; Las Cruces, NM · Remote
    /// (US)"), or the board's own text when Vani recognised nothing in it.
    pub fn where_label(&self) -> Option<String> {
        let mut text = self
            .places
            .iter()
            .flatten()
            .map(JobPlace::label)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        let remote = self.remote_label();
        if text.is_empty() {
            // Nothing recognised (or an older vani that sends no places): the
            // board's own text, unless it only says remote, which the label says better.
            let board = trim_spaces(self.location.as_deref().unwrap_or_default());
            if remote.is_none() || !board.to_lowercase().contains("remote") {
                text = board.to_owned();
            }
        }
        if let Some(remote) = remote {
            text = if text.is_empty() {
                remote
            } else {
                format!("{text} · {remote}")
            };
        }
        (!text.is_empty()).then_some(text)
    }

    /// The posting's own page, when it is an http(s) URL.
    pub fn posting_link(&self) -> Option<String> {
        Self::http_url(self.url.as_deref())
    }

    /// The application form, when the board gives one.
    pub fn apply_link(&self) -> Option<String> {
        Self::http_url(self.apply_url.as_deref())
    }

    /// The best link for sharing: the posting URL, or the apply URL if no posting URL was given.
    pub fn share_link(&self) -> Option<String> {
        self.posting_link().or_else(|| self.apply_link())
    }

    /// A one-line summary for sharing (e.g. "Software Engineer at Acme").
    pub fn share_subject(&self) -> String {
        if self.company.is_empty() {
            self.title.clone()
        } else {
            format!("{} at {}", self.title, self.company)
        }
    }

    /// An absolute http(s) URL with a host, as it was given, or `None`. Vani already filters links;
    /// this is the second check, at the point a link becomes clickable.
    pub fn http_url(raw: Option<&str>) -> Option<String> {
        let raw = raw?;
        let start = ["https://", "http://"]
            .iter()
            .find(|s| {
                raw.get(..s.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(s))
            })?
            .len();
        // `url` reads a URL as a browser does: it skips extra slashes before the host, takes `\` for `/` and
        // drops tabs and newlines. Foundation does none of that, and a link must name the host it shows.
        let authority = &raw[start..];
        let end = start + authority.find(['/', '?', '#']).unwrap_or(authority.len());
        if raw.chars().any(char::is_control) || end == start || raw[start..end].contains('\\') {
            return None;
        }
        let parsed = Url::parse(&format!(
            "{}{}",
            &raw[..end],
            raw[end..].replace('\\', "%5C")
        ))
        .ok()?;
        parsed.host_str().filter(|h| !h.is_empty())?;
        // A character no URL may hold is written percent-encoded, as Foundation writes it.
        let legal = |b: u8| b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&b);
        Some(if raw.bytes().all(legal) {
            raw.to_owned()
        } else {
            parsed.into()
        })
    }

    /// Triage's role-fit label in words, when triage gave one. The string is
    /// Go's (`row.fit_label`); only a row-less job (a vani older than the row
    /// contract) reads the loaded vocabulary (`labels`) itself.
    pub fn fit_label(&self) -> Option<String> {
        if let Some(row) = &self.row {
            return row.fit_label.clone();
        }
        let fit = self.triage.as_ref()?.get("role_fit")?;
        let table = labels::current();
        table
            .fit
            .iter()
            .find(|e| e.value == *fit)
            .map(|e| e.label.clone())
    }

    /// Triage's other readings in words (seniority, work mode, sponsorship),
    /// leaving out "not stated".
    pub fn triage_labels(&self) -> Vec<String> {
        let Some(triage) = &self.triage else {
            return Vec::new();
        };
        let table = labels::current();
        ["seniority", "work_mode", "sponsorship"]
            .iter()
            .filter_map(|slot| triage.get(*slot))
            .filter(|v| *v != "not_stated")
            .filter_map(|v| table.label(v).map(str::to_owned))
            .collect()
    }

    /// Career track / category folder options, in vani's order.
    pub fn category_options() -> Vec<String> {
        let table = labels::current();
        table.values(&table.category)
    }

    /// Category folder / track name in words ("ai-engineer" → "AI Engineer").
    pub fn category_label(&self) -> Option<String> {
        let category = self.category.as_deref().filter(|c| !c.is_empty())?;
        let known = labels::current().label(category).map(str::to_owned);
        Some(known.unwrap_or_else(|| capitalized(&category.replace('-', " "))))
    }

    /// A jdtriage option value in words ("strong_fit" → "Strong fit"); "none"
    /// is no reading. The words are vani's (`labels`).
    pub fn label(option: &str) -> String {
        labels::label(option)
    }

    /// The fixture's role_fit options, best first, and the other slots' options.
    pub fn role_fit_order() -> Vec<String> {
        let table = labels::current();
        table.values(&table.fit)
    }

    pub fn work_mode_options() -> Vec<String> {
        triage_options("work_mode")
    }

    pub fn sponsorship_options() -> Vec<String> {
        triage_options("sponsorship")
    }

    /// The reasons Vani split the note into; a note with no split (an older
    /// vani) is shown whole.
    pub fn reasons(&self) -> Vec<JobReason> {
        if let Some(list) = self.reason_list.as_ref().filter(|l| !l.is_empty()) {
            return list.clone();
        }
        match trim_spaces(self.explanation.as_deref().unwrap_or_default()) {
            "" => Vec::new(),
            note => vec![JobReason::new(JobReasonKind::Other, note, None)],
        }
    }

    /// The job board this posting came from ("Dice"); `None` for an employer's own board or a row
    /// from an older vani.
    pub fn source(&self) -> Option<&str> {
        self.row.as_ref()?.source.as_deref()
    }

    /// The note the job board's terms ask to show beside its postings; `None` as for `source`.
    pub fn source_note(&self) -> Option<&str> {
        self.row.as_ref()?.source_note.as_deref()
    }

    /// "3d", "5w", "4mo": how old the posting is; "~" marks an age measured
    /// from when Vani first saw it, not a board date.
    pub fn age_label(&self) -> Option<String> {
        if let Some(row) = &self.row {
            return row.age_label.clone();
        }
        let days = self.age_days.filter(|d| *d >= 0)?;
        let prefix = if self.fresh_source() == Some(JobFreshSource::Seen) {
            "~"
        } else {
            ""
        };
        Some(match days {
            0 => format!("{prefix}today"),
            ..14 => format!("{prefix}{days}d"),
            14..60 => format!("{prefix}{}w", days / 7),
            _ => format!("{prefix}{}mo", days / 30),
        })
    }

    /// Keywords your target summary names, then gaps, then the rest (Vani's order).
    pub fn keyword_list(&self) -> &[JobKeyword] {
        self.keywords.as_deref().unwrap_or_default()
    }

    /// The posting waits for a run to triage it: show "Not triaged yet" where a
    /// fit and a score would be, and no score at all.
    pub fn is_untriaged(&self) -> bool {
        self.untriaged() == Some(true)
    }

    /// A note for an untriaged posting the next run's prefilter would drop
    /// before triage (so it is likely noise), or `None`. The rule is never named.
    pub fn prefilter_note(&self) -> Option<&'static str> {
        if !self.is_untriaged() {
            return None;
        }
        match self.prefilter_drop()?.as_str() {
            "" => None,
            "excluded" => Some("The next run would drop this: it matches your exclusions."),
            "title" => {
                Some("The next run would drop this: its title matches a rule that drops roles.")
            }
            _ => Some("The next run would drop this before triage."),
        }
    }

    /// The ranking breakdown for the detail view, or `None` when Vani sent none
    /// (an older vani, or a posting it did not score).
    pub fn ranking_breakdown(&self) -> Option<RankingBreakdown> {
        let factors = self
            .score_factors
            .as_ref()
            .map_or_else(Vec::new, |f| f.items.clone());
        let evidence = self
            .semantic
            .as_ref()
            .map_or_else(Vec::new, SemanticMatch::top_evidence);
        let semantic_score = self.semantic.as_ref().and_then(|s| s.score);
        if factors.is_empty() && evidence.is_empty() && semantic_score.is_none() {
            return None;
        }
        Some(RankingBreakdown {
            factors,
            semantic_score,
            evidence,
            age_known: self.age_days.is_some(),
        })
    }

    /// The target's "company — title" when it is among `loaded`, else the key text.
    pub(crate) fn duplicate_target(key: &str, loaded: &HashMap<String, Arc<Job>>) -> String {
        if let Some(target) = loaded.get(key) {
            let parts = [target.company.trim(), target.title.trim()];
            let parts: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
            if !parts.is_empty() {
                return parts.join(" — ");
            }
        }
        cut(key, 80)
    }

    /// Candidate first, then sibling. `loaded` maps posting key to job, to name the target.
    pub fn duplicate_badges(&self, loaded: &HashMap<String, Arc<Job>>) -> Vec<DuplicateBadge> {
        let mut out = Vec::new();
        if let Some(key) = self.dup_candidate_of().filter(|k| !k.is_empty()) {
            let score = self.dup_score().map_or_else(String::new, |s| {
                format!(" ({}%)", (s * 100.0).round() as i64)
            });
            let target = Self::duplicate_target(&key, loaded);
            out.push(DuplicateBadge {
                kind: DuplicateBadgeKind::Candidate,
                text: format!("Possible duplicate of {target}{score}"),
                help: format!(
                    "Its description overlaps {target}. Vani keeps both; check before applying twice."
                ),
            });
        }
        if let Some(key) = self.dup_sibling_of().filter(|k| !k.is_empty()) {
            out.push(DuplicateBadge {
                kind: DuplicateBadgeKind::Sibling,
                text: "Same role, other location".to_owned(),
                help: format!(
                    "The same role is also listed at {}.",
                    Self::duplicate_target(&key, loaded)
                ),
            });
        }
        out
    }

    /// The repeat-apply and repost sentences vani worded, repeat-apply first, for the detail view. Text is
    /// untrusted posting content (a title is quoted in it): bounded, and a blank sentence is no note.
    pub fn same_company_notes(&self) -> Vec<SameCompanyNote> {
        let note = |kind, raw: Option<String>| {
            SameCompanyNote::clean(raw.as_deref()).map(|text| SameCompanyNote { kind, text })
        };
        [
            note(
                SameCompanyNoteKind::RepeatApply,
                self.repeat_apply().map(|n| n.text),
            ),
            note(SameCompanyNoteKind::Repost, self.repost().map(|n| n.text)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Vani flags this row as a possible duplicate of another.
    pub(crate) fn is_possible_duplicate(&self) -> bool {
        self.dup_candidate_of().is_some_and(|k| !k.is_empty())
    }

    /// `jobs` without the rows Vani flags as possible duplicates of another.
    pub fn hiding_possible_duplicates(jobs: &[Job]) -> Vec<Job> {
        jobs.iter()
            .filter(|j| !j.is_possible_duplicate())
            .cloned()
            .collect()
    }

    /// This row with what a `jobs mark` or `jobs note` reply owns copied in from `reply`: the mark, the
    /// stage and the note, with their times. Every other field stays as the list showed it. The reply is
    /// enriched for `jobs show` (vani's default half-life, 30 keywords), not for the list (the app's
    /// half-life, 8 keywords), so its ranking and keyword fields are not the list's.
    pub fn with_write(&self, reply: &Job) -> Job {
        Job {
            mark_wire: wire(reply.mark()),
            marked_at: reply.marked_at,
            stage_wire: reply.stage_wire.clone(),
            furthest_stage_wire: reply.furthest_stage_wire.clone(),
            stage_at: reply.stage_at,
            note: reply.note.clone(),
            note_at: reply.note_at,
            ..self.clone()
        }
    }

    /// vani's `jobview.MatchesQuery` (internal/jobview/job.go): the search, lower-cased and trimmed,
    /// is found in the title, company, location, department or note. `None` when this app cannot say
    /// exactly as vani would: Go lower-cases rune by rune and this app by full Unicode mapping, which
    /// agree on ASCII only.
    pub(crate) fn matches(&self, raw: &str) -> Option<bool> {
        let query = raw.trim();
        if query.is_empty() {
            return Some(true);
        }
        let text = |t: &Option<String>| t.clone().unwrap_or_default();
        let hay = [
            self.title.clone(),
            self.company.clone(),
            text(&self.location),
            text(&self.department),
            text(&self.note),
        ]
        .join("\n");
        (query.is_ascii() && hay.is_ascii()).then(|| {
            hay.to_ascii_lowercase()
                .contains(&query.to_ascii_lowercase())
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobFreshSource {
    Posted,
    Seen,
}

impl JobFreshSource {
    pub fn raw_value(self) -> &'static str {
        match self {
            JobFreshSource::Posted => "posted",
            JobFreshSource::Seen => "seen",
        }
    }
}

/// A pay range as stated: min and max per period, and over a year.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobPay {
    pub currency: String,
    pub period: String,
    pub min: f64,
    pub max: f64,
    pub annual_min: f64,
    pub annual_max: f64,
    /// The span of posting text it was read from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl JobPay {
    /// "USD 120k–160k/yr", "USD 70–90/hr": the same short form `vani jobs list` prints.
    pub fn label(&self) -> String {
        let per = match self.period.as_str() {
            "hour" => "/hr",
            "day" => "/day",
            "week" => "/wk",
            "month" => "/mo",
            "year" => "/yr",
            _ => "",
        };
        let amount = if self.min == self.max {
            Self::short(self.min)
        } else {
            format!("{}–{}", Self::short(self.min), Self::short(self.max))
        };
        format!("{} {amount}{per}", self.currency)
    }

    /// 150000 → "150k", 2500000 → "2.5M", 52.5 → "52.5".
    pub fn short(v: f64) -> String {
        fn trim(x: f64) -> String {
            if x == x.round() {
                (x as i64).to_string()
            } else {
                general(x)
            }
        }
        if v >= 1_000_000.0 {
            trim((v / 100_000.0).round() / 10.0) + "M"
        } else if v >= 1_000.0 {
            trim((v / 100.0).round() / 10.0) + "k"
        } else {
            trim((v * 100.0).round() / 100.0)
        }
    }
}

/// One place a posting names: an area and a US state code, or an area and
/// what followed it (a country or province) as the board wrote it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobPlace {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
}

impl JobPlace {
    pub fn new(area: Option<String>, state: Option<String>, region: Option<String>) -> JobPlace {
        JobPlace {
            area,
            state,
            region,
        }
    }

    /// "El Paso, TX", "London, United Kingdom", "TX".
    pub fn label(&self) -> String {
        [
            self.area.as_ref(),
            self.state.as_ref().or(self.region.as_ref()),
        ]
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// A skill or technology term the posting mentions. `target`: your target
/// summary names it; `gap`: DevPrism listed it missing or weak.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobKeyword {
    pub term: String,
    pub cat: String,
    pub n: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<bool>,
}

impl JobKeyword {
    pub fn new(
        term: impl Into<String>,
        cat: impl Into<String>,
        n: i64,
        target: Option<bool>,
        gap: Option<bool>,
    ) -> JobKeyword {
        JobKeyword {
            term: term.into(),
            cat: cat.into(),
            n,
            target,
            gap,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobReasonKind {
    Fits,
    Gap,
    Check,
    #[default]
    Other,
}

impl JobReasonKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            JobReasonKind::Fits => "fits",
            JobReasonKind::Gap => "gap",
            JobReasonKind::Check => "check",
            JobReasonKind::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            JobReasonKind::Fits => "Fits",
            JobReasonKind::Gap => "Gap",
            JobReasonKind::Check => "Check",
            JobReasonKind::Other => "",
        }
    }

    /// A kind this app does not know reads as plain text, never as a decode failure.
    fn lenient<'de, D: Deserializer<'de>>(deserializer: D) -> Result<JobReasonKind, D::Error> {
        Ok(Lenient::<JobReasonKind>::deserialize(deserializer)?
            .value
            .unwrap_or_default())
    }
}

/// One picked reason. Vani splits the note (cmd/vani/jobsinsight.go
/// parseReasons); a note it cannot split arrives whole as `Other`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobReason {
    #[serde(default, deserialize_with = "JobReasonKind::lenient")]
    pub kind: JobReasonKind,
    pub text: String,
    /// The backend's probability for this pick, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<i64>,
}

impl JobReason {
    pub fn new(kind: JobReasonKind, text: impl Into<String>, pct: Option<i64>) -> JobReason {
        JobReason {
            kind,
            text: text.into(),
            pct,
        }
    }
}

/// A display-only field that decodes to `None` when it is not a `T`, so one odd
/// value never fails the whole list. `Some` with no value writes `null`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Lenient<T> {
    pub(crate) value: Option<T>,
}

impl<T> Lenient<T> {
    pub(crate) fn new(value: Option<T>) -> Lenient<T> {
        Lenient { value }
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Lenient<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Lenient {
            value: serde_json::from_value(Value::deserialize(deserializer)?).ok(),
        })
    }
}

impl<T: Serialize> Serialize for Lenient<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(serializer)
    }
}

/// `decodeIfPresent(...) ?? default` for a field: an absent key needs `#[serde(default)]` beside this,
/// and a `null` reads as the default too.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Go writes RFC 3339 times with optional fractional seconds and an offset. `JobsClient`'s decoder in the
/// Swift app: fields that use it take nothing else.
pub mod rfc3339 {
    use serde::{Deserialize, Deserializer, Serializer, de, ser};
    use time::OffsetDateTime;
    use time::format_description::well_known::Rfc3339;

    pub fn parse(s: &str) -> Option<OffsetDateTime> {
        // `time` takes any character between the date and the time; the Swift app takes only `T`.
        if s.as_bytes().get(10) != Some(&b'T') {
            return None;
        }
        OffsetDateTime::parse(s, &Rfc3339).ok()
    }

    pub fn serialize<S: Serializer>(
        value: &OffsetDateTime,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.format(&Rfc3339).map_err(ser::Error::custom)?)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<OffsetDateTime, D::Error> {
        let s = String::deserialize(deserializer)?;
        parse(&s).ok_or_else(|| {
            de::Error::custom(format!(
                "not an RFC 3339 time: {}",
                s.chars().take(40).collect::<String>()
            ))
        })
    }
}

/// `rfc3339` for an `Option` field, beside `#[serde(default)]`.
pub mod rfc3339_option {
    use serde::{Deserialize, Deserializer, Serializer};
    use time::OffsetDateTime;

    #[derive(Deserialize)]
    struct Stamp(#[serde(with = "super::rfc3339")] OffsetDateTime);

    pub fn serialize<S: Serializer>(
        value: &Option<OffsetDateTime>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(v) => super::rfc3339::serialize(v, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<OffsetDateTime>, D::Error> {
        Ok(Option::<Stamp>::deserialize(deserializer)?.map(|s| s.0))
    }
}

/// A count with its thousands grouped, "8,525" (Swift's `Int.formatted()` in English).
pub(crate) fn formatted(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if n < 0 {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A row's duplicate note: "Possible duplicate of Acme — Engineer (87%)" or
/// "Same role, other location". Keys are untrusted text, shown verbatim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateBadge {
    pub kind: DuplicateBadgeKind,
    pub text: String,
    pub help: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DuplicateBadgeKind {
    Candidate,
    Sibling,
}

/// A repeat-apply or repost note for the detail view (`Job::same_company_notes`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SameCompanyNote {
    pub kind: SameCompanyNoteKind,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SameCompanyNoteKind {
    RepeatApply,
    Repost,
}

impl SameCompanyNote {
    /// The most a note shows; vani's own sentences stay well under it.
    pub(crate) const MAX_RUNES: usize = 400;

    pub(crate) fn clean(raw: Option<&str>) -> Option<String> {
        let text = raw?.trim();
        (!text.is_empty()).then(|| cut(text, Self::MAX_RUNES))
    }
}

/// One component of `priority` as `vani jobs` reports it (jobinsight.Factor).
/// `value` is in 0...1; `known` false means the signal was absent and `value`
/// is only a neutral prior, so it is shown as "not known", never as a score.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScoreFactor {
    pub name: String,
    pub value: f64,
    /// Its share of the match for additive components, 0 for multipliers.
    pub weight: f64,
    pub known: bool,
    /// Why the value is what it is, for the few factors that say (`age_neutral`
    /// on a freshness held flat for an employer that closes by application cap).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Which reading a fit factor rests on when it is not the primary model's: "escalate"
    /// (the escalation tier) or "manual" (Sonnet, asked by hand). `None` for every other
    /// factor and for a primary reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// That reading's value (a role-fit option), when `backend` names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
}

impl ScoreFactor {
    /// The order Score builds them in; a name this app does not know sorts after.
    pub const KNOWN_NAMES: [&'static str; 10] = [
        "fit", "coverage", "semantic", "keyword", "title", "employer", "kb_match", "gate", "fresh",
        "company",
    ];
    /// The multipliers: they scale the blend rather than add to it.
    pub const MULTIPLIER_NAMES: [&'static str; 3] = ["gate", "fresh", "company"];

    /// A known factor with no weight, note, backend or reading; set those fields for one that has them.
    pub fn new(name: impl Into<String>, value: f64) -> ScoreFactor {
        ScoreFactor {
            name: name.into(),
            value,
            weight: 0.0,
            known: true,
            note: None,
            backend: None,
            reading: None,
        }
    }

    /// Who read the value, in words, for a factor that does not rest on the primary
    /// model; `None` otherwise (and for a backend this app has no words for).
    pub fn source_note(&self) -> Option<String> {
        match self.backend.as_deref() {
            Some("manual") => Some(format!("read by {}", crate::retriage::MANUAL_NAME)),
            Some("escalate") => Some("read by the escalation model".to_owned()),
            _ => None,
        }
    }

    pub fn is_multiplier(&self) -> bool {
        Self::MULTIPLIER_NAMES.contains(&self.name.as_str()) || self.weight <= 0.0
    }

    /// The value as a 0...1 fraction, whatever Vani sent.
    pub fn fraction(&self) -> f64 {
        if self.value.is_finite() {
            self.value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Words for the factor, or the name itself when it is a new one.
    pub fn title(&self) -> String {
        match self.name.as_str() {
            "fit" => "Role fit".to_owned(),
            "coverage" => "Résumé coverage".to_owned(),
            "semantic" => "Knowledge-base match".to_owned(),
            "keyword" => "Target keywords".to_owned(),
            "title" => "Title".to_owned(),
            "employer" => "Employer".to_owned(),
            "kb_match" => "Language-model read".to_owned(),
            "gate" => "Gate".to_owned(),
            "fresh" => "Freshness".to_owned(),
            "company" => "Company history".to_owned(),
            name => capitalized(&name.replace('_', " ")),
        }
    }

    /// What the factor measures, in one line.
    pub fn explanation(&self) -> &'static str {
        match self.name.as_str() {
            "fit" => "the decision model's role-fit reading, weighted by how sure it is",
            "coverage" => "how much of the posting's must-haves your résumé covers (DevPrism)",
            "semantic" => "how close the posting reads to your résumé roles (EmbeddingGemma)",
            "keyword" => "overlap with your target summary's terms",
            "title" => "signals in the job title",
            "employer" => "your employer preference",
            "kb_match" => {
                "a language model's read of whether the posting's work is the work in your knowledge base (asked only for the top postings: vani kbmatch run)"
            }
            "gate" => "1 unless a confident mismatch, an excluded title or a drop rule lowers it",
            "fresh" => {
                "newer postings score higher: the bonus halves every half-life of age (Settings), with a floor"
            }
            "company" => "a small nudge learned from the roles you saved and hid at this company",
            _ => "a ranking component this app has no description for",
        }
    }

    /// "not known", or the value out of 100 for an additive component, or
    /// "×0.85" for a multiplier.
    pub fn value_label(&self) -> String {
        if !self.known {
            "not known".to_owned()
        } else if self.is_multiplier() {
            format!("×{:.2}", self.fraction())
        } else {
            format!("{:.0}", (self.fraction() * 100.0).round())
        }
    }

    /// What an absent signal means for this factor, shown beside "not known".
    /// The knowledge-base match is absent until the posting has been embedded
    /// against the current knowledge base, which is a gap in what Vani has
    /// computed, not a reading of the job.
    pub fn unknown_note(&self) -> &'static str {
        if self.name == "semantic" {
            "not scored yet: this posting has not been compared with your knowledge base (`vani semantic warm`), so it is ranked on the other factors, held toward a cautious default until it is scored; it does not mean the job is a poor match"
        } else {
            "no signal: a neutral prior stands in"
        }
    }

    /// "25% of the blend", for an additive component that carries weight.
    pub fn weight_label(&self) -> Option<String> {
        (self.weight.is_finite() && self.weight > 0.0).then(|| {
            format!(
                "{:.0}% of the blend",
                (self.weight.min(1.0) * 100.0).round()
            )
        })
    }
}

/// `score_factors`. Decoding never fails: it is explanation, not data the
/// list depends on, so an element that is not a factor is skipped and a field
/// that is not a list reads as none. Unknown factor names are kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ScoreFactors {
    pub items: Vec<ScoreFactor>,
}

impl ScoreFactors {
    pub fn new(items: Vec<ScoreFactor>) -> ScoreFactors {
        ScoreFactors { items }
    }
}

#[derive(Deserialize)]
struct ScoreFactorsRaw {
    name: String,
    value: f64,
    weight: Option<f64>,
    known: Option<bool>,
    // Unlike the numbers, a note that is not a string is dropped, not fatal: it only explains.
    note: Option<Lenient<String>>,
    backend: Option<Lenient<String>>,
    reading: Option<Lenient<String>>,
}

impl<'de> Deserialize<'de> for ScoreFactors {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut items: Vec<ScoreFactor> = Vec::new();
        for raw in lenient_elements::<ScoreFactorsRaw>(Value::deserialize(deserializer)?) {
            if raw.name.is_empty()
                || !raw.value.is_finite()
                || items.iter().any(|f| f.name == raw.name)
            {
                continue;
            }
            items.push(ScoreFactor {
                name: raw.name,
                value: raw.value,
                weight: raw.weight.unwrap_or(0.0),
                // No `known` means the signal's presence was not stated: not known.
                known: raw.known.unwrap_or(false),
                note: wire_value(&raw.note),
                backend: wire_value(&raw.backend),
                reading: wire_value(&raw.reading),
            });
        }
        Ok(ScoreFactors { items })
    }
}

/// The elements of `list` that are objects reading as a `T`; none when it is not a list. An element that
/// is itself a list is no object, though serde would read a struct from it by position.
fn lenient_elements<T: DeserializeOwned>(list: Value) -> impl Iterator<Item = T> {
    let elements = match list {
        Value::Array(elements) => elements,
        _ => Vec::new(),
    };
    elements
        .into_iter()
        .filter(Value::is_object)
        .filter_map(|e| serde_json::from_value(e).ok())
}

/// `semantic`: the posting's match against the knowledge base, with the
/// posting lines that matched best. Decoding never fails (see `ScoreFactors`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SemanticMatch {
    /// 0...1, calibrated; `None` when Vani sent none or it is not a number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub evidence: Vec<SemanticMatchEvidence>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SemanticMatchEvidence {
    /// A posting line (at most 120 characters). Untrusted board text.
    pub snippet: String,
    /// The résumé chunk it matched: a role title or "skills".
    pub label: String,
    pub cosine: f64,
}

impl SemanticMatch {
    /// How many matched lines the detail view shows.
    pub const SHOWN_EVIDENCE: usize = 3;

    pub fn new(score: Option<f64>, evidence: Vec<SemanticMatchEvidence>) -> SemanticMatch {
        SemanticMatch { score, evidence }
    }

    /// The strongest matches first (ties keep Vani's order), at most `SHOWN_EVIDENCE`.
    pub fn top_evidence(&self) -> Vec<SemanticMatchEvidence> {
        let mut ranked = self.evidence.clone();
        ranked.sort_by(|a, b| b.cosine.partial_cmp(&a.cosine).unwrap_or(Ordering::Equal));
        ranked.truncate(Self::SHOWN_EVIDENCE);
        ranked
    }
}

impl<'de> Deserialize<'de> for SemanticMatch {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Value::Object(mut c) = Value::deserialize(deserializer)? else {
            return Ok(SemanticMatch::default());
        };
        let evidence =
            lenient_elements::<SemanticMatchEvidence>(c.remove("evidence").unwrap_or_default())
                .map(|e| SemanticMatchEvidence {
                    snippet: e.snippet.trim().to_owned(),
                    label: e.label.trim().to_owned(),
                    cosine: e.cosine,
                })
                .filter(|e| !e.snippet.is_empty() && e.cosine.is_finite())
                .collect();
        Ok(SemanticMatch {
            score: c
                .get("score")
                .and_then(Value::as_f64)
                .filter(|s| s.is_finite()),
            evidence,
        })
    }
}

/// What the detail view lists to explain a job's place in the order.
#[derive(Clone, Debug, PartialEq)]
pub struct RankingBreakdown {
    pub factors: Vec<ScoreFactor>,
    pub semantic_score: Option<f64>,
    pub evidence: Vec<SemanticMatchEvidence>,
    /// False when the posting has no age, so its freshness sits at the floor.
    pub age_known: bool,
}

impl RankingBreakdown {
    /// The blend's inputs in Score's order, then the multipliers, then any
    /// factor this app does not know, in the order Vani sent them.
    pub fn ordered(&self) -> Vec<ScoreFactor> {
        let mut out = self.factors.clone();
        out.sort_by_key(|f| {
            let known = ScoreFactor::KNOWN_NAMES;
            known
                .iter()
                .position(|n| *n == f.name)
                .unwrap_or(known.len())
        });
        out
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobsPage {
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    pub jobs: Vec<Job>,
    pub total: i64,
    pub shown: i64,
    pub counts: BTreeMap<String, i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub torn: Option<bool>,
    /// The ledger directory vani read, and how many postings it holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insight: Option<JobsInsight>,
    /// Postings read from a board but not triaged yet, which no view lists.
    /// Optional so a vani from before it still decodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingTriage>,
    /// Places in this selection before the location filters. The location picker
    /// reads it, so choosing a country does not hide the others. Optional so a
    /// vani from before it still decodes; Insights stats stay the fallback.
    #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
    pub place_choices: Option<PlaceChoices>,
}

impl JobsPage {
    /// The orders of the New view vani shapes with `jobview.Diversify`, and its bounds
    /// (jobinsight.DiversityWindow, DiversityPerCompany).
    pub(crate) const DIVERSIFIED_SORTS: [&'static str; 3] = ["default", "priority", "relevance"];
    pub(crate) const DIVERSITY_WINDOW: usize = 50;
    pub(crate) const DIVERSITY_PER_COMPANY: usize = 3;
    /// jobview.MaxPendingCompanies.
    pub(crate) const MAX_PENDING_COMPANIES: usize = 20;

    pub fn new(
        view: impl Into<String>,
        jobs: Vec<Job>,
        total: i64,
        shown: i64,
        counts: BTreeMap<String, i64>,
        torn: Option<bool>,
    ) -> JobsPage {
        JobsPage {
            view: view.into(),
            query: None,
            jobs,
            total,
            shown,
            counts,
            torn,
            ledger: None,
            records: None,
            sort: None,
            insight: None,
            pending: None,
            place_choices: None,
        }
    }

    pub fn count(&self, v: JobView) -> i64 {
        self.counts.get(v.raw_value()).copied().unwrap_or(0)
    }

    /// The page after a `jobs mark` or `jobs note` write changed one of its rows, as a re-list would
    /// show it, or `None` when this page cannot say that exactly and only a re-list can.
    ///
    /// Exact: the row's mark, stage and note; whether the row stays in this view (`JobView::contains`,
    /// the search, which reads the note, and the relevance floor); the per-view counts, `total` and
    /// `shown`; and the awaiting-triage summary's `total` and `matching` (its company list too, unless
    /// the company is not among the 20 vani lists).
    ///
    /// `None` (re-list): the key is not a row of this page, so where it would go is unknown; the search
    /// or the text it reads is not ASCII (see `Job::matches`); or the row leaves a New list that vani
    /// shaped (`jobview.Diversify`) in a way only it can redo: the row carried folded duplicates
    /// (`similar`), one of which a re-list shows in its place, or it was in the first
    /// `DIVERSITY_WINDOW` rows while some company already led `DIVERSITY_PER_COMPANY` of them, so rows
    /// vani moved below the window may move back up.
    ///
    /// Not redone until the next list, by design (they need rows this page does not hold): a row
    /// past the list's limit that a re-list would bring in when one leaves (`total` > `shown`), and
    /// the company factor a mark moves on the company's other postings, which can reorder them and
    /// move them across a relevance floor.
    pub fn patched(&self, reply: &Job, min_relevance: Option<i64>) -> Option<JobsPage> {
        let view = JobView::from_raw_value(&self.view)?;
        let i = self.jobs.iter().position(|j| j.key == reply.key)?;
        let old = &self.jobs[i];
        let new = old.with_write(reply);
        let query = self.query.as_deref().unwrap_or_default();
        let (old_matches, new_matches) = (old.matches(query)?, new.matches(query)?);
        // The status is vani's as listed (exclusions already applied); a write never changes it.
        let in_view = |v: JobView, j: &Job| v.contains(&old.status, j.mark());

        let mut out = self.clone();
        for v in JobView::ALL_CASES {
            let moved = i64::from(in_view(v, &new)) - i64::from(in_view(v, old));
            if moved == 0 {
                continue;
            }
            // vani writes a count only for a view that has a posting.
            match self.count(v).saturating_add(moved) {
                n @ 1.. => out.counts.insert(v.raw_value().to_owned(), n),
                _ => out.counts.remove(v.raw_value()),
            };
        }

        // The reply's relevance is the list's (it does not depend on the half-life; vani's
        // TestJobsMarkReportsTheListsPriority), company factor included, so the floor is checked on it.
        let floor = min_relevance.unwrap_or(0) as f64;
        let under_floor = floor > 0.0 && reply.relevance.unwrap_or(0.0) < floor;
        if in_view(view, &new) && new_matches && !under_floor {
            out.jobs[i] = new.clone();
        } else {
            if view == JobView::New
                && Self::DIVERSIFIED_SORTS.contains(&self.sort.as_deref().unwrap_or_default())
            {
                if old.similar.unwrap_or(0) > 0 {
                    return None;
                }
                if i < Self::DIVERSITY_WINDOW {
                    let mut per_company: HashMap<String, usize> = HashMap::new();
                    for j in self.jobs.iter().take(Self::DIVERSITY_WINDOW) {
                        let company = j.company.trim();
                        if !company.is_ascii() {
                            return None;
                        }
                        *per_company.entry(company.to_ascii_lowercase()).or_default() += 1;
                    }
                    if per_company
                        .values()
                        .any(|n| *n >= Self::DIVERSITY_PER_COMPANY)
                    {
                        return None;
                    }
                }
            }
            out.jobs.remove(i);
            out.total = out.total.saturating_sub(1);
            out.shown = out.shown.saturating_sub(1);
        }

        if let Some(p) = &mut out.pending {
            let was = in_view(JobView::Pending, old);
            let now = in_view(JobView::Pending, &new);
            if was != now {
                let moved = if now { 1 } else { -1 };
                p.total = p.total.saturating_add(moved);
                if let Some(c) = p.companies.iter().position(|c| c.company == old.company) {
                    p.companies[c].n = p.companies[c].n.saturating_add(moved);
                    if p.companies[c].n <= 0 {
                        p.companies.remove(c);
                    }
                } else if now && p.companies.len() < Self::MAX_PENDING_COMPANIES {
                    p.companies.push(PendingTriageCompany {
                        company: old.company.clone(),
                        n: 1,
                    });
                }
                // vani's order: most first, then company names by their bytes.
                p.companies
                    .sort_by(|a, b| b.n.cmp(&a.n).then_with(|| a.company.cmp(&b.company)));
            }
            p.matching = p
                .matching
                .saturating_add(i64::from(now && new_matches) - i64::from(was && old_matches));
        }
        Some(out)
    }
}

/// Places a `jobs list` selection names before `--state`, `--area`, `--country`
/// and `--remote`. "none" is a job that names no state, or no country.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceChoices {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<BTreeMap<String, i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<BTreeMap<String, i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Vec<JobsStatsAreaCount>>,
}

impl PlaceChoices {
    /// States by how many jobs name them, most first; "none" left out.
    pub fn states_by_count(&self) -> Vec<(String, i64)> {
        by_count(self.state.as_ref())
    }

    /// Countries by how many jobs name them, most first; "none" left out.
    pub fn countries_by_count(&self) -> Vec<(String, i64)> {
        by_count(self.country.as_ref())
    }
}

/// Most first, then by name; "none" left out.
fn by_count(counts: Option<&BTreeMap<String, i64>>) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = counts
        .into_iter()
        .flatten()
        .filter(|(name, _)| *name != "none")
        .map(|(name, n)| (name.clone(), *n))
        .collect();
    // Stable, and the map is already in name order.
    out.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    out
}

/// One checkbox in the Jobs location picker. `count` is how many roles in the
/// current search name the place, before the location filter. It is `None` when
/// the place is selected but this search does not count it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacePickerRow {
    pub token: String,
    pub title: String,
    pub count: Option<i64>,
}

impl PlacePickerRow {
    pub fn id(&self) -> &str {
        &self.token
    }
}

/// Which place checkboxes the location picker shows (Swift's `PlacePicker.rows`).
///
/// `ranked` is most-named first and does not include "none". A selected
/// token the census omitted stays, so a chosen country never disappears.
/// A search hides titles that do not contain it, except a selected row,
/// which stays at the top. An empty or blank query shows the whole list.
/// "none" is last when `none_title` is set.
pub fn rows(
    ranked: &[(String, i64)],
    selected: &BTreeSet<String>,
    query: &str,
    none_title: Option<&str>,
    none_count: Option<i64>,
) -> Vec<PlacePickerRow> {
    let mut seen = BTreeSet::new();
    let mut all: Vec<PlacePickerRow> = Vec::new();
    let census = ranked.iter().map(|(token, n)| (token, Some(*n)));
    for (token, count) in census.chain(selected.iter().map(|token| (token, None))) {
        if !token.is_empty() && token != "none" && seen.insert(token) {
            all.push(PlacePickerRow {
                token: token.clone(),
                title: token.clone(),
                count,
            });
        }
    }
    if let Some(title) = none_title {
        all.push(PlacePickerRow {
            token: "none".to_owned(),
            title: title.to_owned(),
            count: none_count,
        });
    }
    let query = fold(query.trim());
    if query.is_empty() {
        return all;
    }
    let (matching, rest): (Vec<_>, Vec<_>) = all
        .into_iter()
        .partition(|row| fold(&row.title).contains(&query) || fold(&row.token).contains(&query));
    rest.into_iter()
        .filter(|row| selected.contains(&row.token))
        .chain(matching)
        .collect()
}

/// Which roles an export writes: the first N of the list, or the selected ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobsExportScope {
    Top(usize),
    Keys(Vec<String>),
}

/// What an export does with roles an earlier export wrote (`--already-exported`). Without one,
/// vani refuses an export that holds any, writing nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobsAlreadyExported {
    /// Leave them out; a "Top N" export takes the next roles of the list not yet exported.
    Skip,
    /// Write them again.
    Include,
}

impl JobsAlreadyExported {
    pub fn raw_value(self) -> &'static str {
        match self {
            JobsAlreadyExported::Skip => "skip",
            JobsAlreadyExported::Include => "include",
        }
    }
}

/// What `vani jobs export --json` wrote, or with `--dry-run` would write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsExport {
    pub path: String,
    pub rows: i64,
    /// Roles that matched before the size limit, or roles asked for by key.
    pub total: i64,
    pub view: String,
    pub sort: String,
    /// Asked-for keys the list no longer holds (a run closed or dropped them); not in the file.
    pub missing: Vec<String>,
    /// Of the roles the export holds, or would hold if they were included, how many an earlier
    /// export wrote; the latest of those exports was at `last_exported_at`, to `last_file` (`None` when
    /// vani no longer names that file). 0 from a vani that keeps no record.
    #[serde(default, deserialize_with = "null_as_default")]
    pub already_exported: i64,
    #[serde(
        default,
        with = "crate::jobs::rfc3339_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_exported_at: Option<OffsetDateTime>,
    #[serde(
        default,
        deserialize_with = "empty_as_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_file: Option<String>,
    /// Roles exported before that a `skip` export left out.
    #[serde(default, deserialize_with = "null_as_default")]
    pub skipped: i64,
    /// Oldest exported keys the record dropped to stay under its cap (`exportlog.MaxJobs`).
    /// They read as never exported from now on. Zero when the reply omits the count or dropped none:
    /// Go omits zero (`forgotten,omitempty`); an older reply has no key.
    #[serde(default, deserialize_with = "null_as_default")]
    pub forgotten: i64,
}

fn empty_as_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.filter(|s| !s.is_empty()))
}

impl JobsExport {
    /// An export with nothing missing, skipped or exported before; set those fields for one that has them.
    pub fn new(
        path: impl Into<String>,
        rows: i64,
        total: i64,
        view: impl Into<String>,
        sort: impl Into<String>,
    ) -> JobsExport {
        JobsExport {
            path: path.into(),
            rows,
            total,
            view: view.into(),
            sort: sort.into(),
            missing: Vec::new(),
            already_exported: 0,
            last_exported_at: None,
            last_file: None,
            skipped: 0,
            forgotten: 0,
        }
    }

    /// The one line the app shows once the file is written.
    pub fn summary(&self, scope: &JobsExportScope) -> String {
        let file = file_name(&self.path);
        let rows = formatted(self.rows);
        let noun = if self.rows == 1 { "role" } else { "roles" };
        let mut line = match scope {
            JobsExportScope::Top(_) if self.rows < self.total && self.skipped == 0 => format!(
                "Saved the first {rows} of {} roles to {file}.",
                formatted(self.total)
            ),
            JobsExportScope::Top(_) => format!("Saved {rows} {noun} to {file}."),
            JobsExportScope::Keys(_) => {
                let mut line = format!("Saved {rows} selected {noun} to {file}.");
                let missing = self.missing.len();
                if missing > 0 {
                    let (is, was) = if missing == 1 {
                        ("is", "was")
                    } else {
                        ("are", "were")
                    };
                    line += &format!(
                        " {} {is} no longer in this list and {was} left out.",
                        formatted(missing as i64)
                    );
                }
                line
            }
        };
        if self.skipped > 0 {
            let noun = if self.skipped == 1 { "role" } else { "roles" };
            line += &format!(
                " Left out {} {noun} exported before.",
                formatted(self.skipped)
            );
        }
        // Same fact as the CLI warning: past exportlog.MaxJobs the oldest keys read as never exported.
        // A zero, absent, or negative count is not that (omitempty, or a bad number).
        if self.forgotten > 0 {
            let (noun, verb) = if self.forgotten == 1 {
                ("role", "reads")
            } else {
                ("roles", "read")
            };
            line += &format!(
                " The export record keeps at most {} roles; the {} {noun} exported longest ago now {verb} as never exported.",
                formatted(50_000),
                formatted(self.forgotten)
            );
        }
        line
    }

    /// What to ask before exporting roles an earlier export wrote, read from a dry run's reply;
    /// `None` when there are none. `offset` is the local one at `last_exported_at`.
    pub fn repeat_prompt(
        &self,
        scope: &JobsExportScope,
        offset: UtcOffset,
    ) -> Option<JobsExportRepeatPrompt> {
        if self.already_exported <= 0 {
            return None;
        }
        let (rows, already) = (formatted(self.rows), formatted(self.already_exported));
        let title = if self.already_exported == self.rows {
            if self.rows == 1 {
                "This role was exported before".to_owned()
            } else {
                format!("All {rows} of these roles were exported before")
            }
        } else {
            let was = if self.already_exported == 1 {
                "was"
            } else {
                "were"
            };
            format!("{already} of these {rows} roles {was} exported before")
        };
        let mut message = String::new();
        if let Some(at) = self.last_exported_at {
            let at = at.to_offset(offset);
            let month = at.month().to_string();
            let (hour, half) = match at.hour() {
                h @ 0..12 => (h, "AM"),
                h => (h - 12, "PM"),
            };
            message = format!(
                "Last exported {} {}, {} at {}:{:02} {half}",
                &month[..3],
                at.day(),
                at.year(),
                if hour == 0 { 12 } else { hour },
                at.minute()
            );
            if let Some(file) = &self.last_file {
                message += &format!(" to {}", file_name(file));
            }
            message += ". ";
        }
        message += match scope {
            JobsExportScope::Top(_) => {
                "Skip them to export only roles not yet exported; the next roles in the list take their place."
            }
            JobsExportScope::Keys(_) => {
                "Skip them to export only the selected roles not yet exported."
            }
        };
        Some(JobsExportRepeatPrompt { title, message })
    }

    /// The name the save panel suggests: view, size and day, e.g. "Vani jobs (new, top 100) 2026-10-27.xlsx".
    pub fn suggested_name(
        view: JobView,
        scope: &JobsExportScope,
        day: OffsetDateTime,
        offset: UtcOffset,
    ) -> String {
        let size = match scope {
            JobsExportScope::Top(n) => format!("top {n}"),
            JobsExportScope::Keys(keys) => format!("{} selected", keys.len()),
        };
        let day = day.to_offset(offset);
        format!(
            "Vani jobs ({}, {size}) {:04}-{:02}-{:02}.xlsx",
            view.raw_value(),
            day.year(),
            u8::from(day.month()),
            day.day()
        )
    }

    /// The first of `suggested` or `suggested` with ` 2`, ` 3`, … before the extension that is not
    /// already in `existing`. Comparison is case-insensitive, as the save panel's directory is.
    ///
    /// The panel must be given a free name. When the name it is handed already exists, it inserts
    /// the counter in front of the first parenthesis (`Vani jobs 1(new, …).xlsx`) instead of before
    /// `.xlsx`. This function never does that: the counter is `stem N.ext`.
    pub fn available_name<S: AsRef<str>>(
        suggested: &str,
        existing: impl IntoIterator<Item = S>,
    ) -> String {
        let taken: HashSet<String> = existing
            .into_iter()
            .map(|n| fold_case(n.as_ref()))
            .collect();
        let free = |name: &str| !taken.contains(&fold_case(name));
        if free(suggested) {
            return suggested.to_owned();
        }
        // The extension is the substring from the last dot, unless the dot is the first character.
        let dot = suggested
            .rfind('.')
            .filter(|i| *i > 0)
            .unwrap_or(suggested.len());
        let (stem, extension) = suggested.split_at(dot);
        let numbered = |n: u32| format!("{stem} {n}{extension}");
        (2..10_000)
            .map(numbered)
            .find(|name| free(name))
            .unwrap_or_else(|| numbered(10_000))
    }
}

/// The question an export asks before writing roles again. The answers: skip them (the default),
/// export them again, or cancel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobsExportRepeatPrompt {
    pub title: String,
    pub message: String,
}

impl JobsExportRepeatPrompt {
    pub const SKIP: &'static str = "Skip Exported Roles";
    pub const INCLUDE: &'static str = "Export Them Again";
    pub const CANCEL: &'static str = "Cancel";
}

/// Postings vani has read from a board but not triaged (status live). The
/// Jobs views list only triaged roles, so without this a company whose
/// postings all wait for triage looks like a company with no jobs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTriage {
    /// Every posting awaiting triage.
    pub total: i64,
    /// Those the search names (`total` when there is no search).
    pub matching: i64,
    /// Companies with the most waiting, most first (vani keeps at most 20).
    pub companies: Vec<PendingTriageCompany>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTriageCompany {
    pub company: String,
    pub n: i64,
}

impl PendingTriage {
    pub fn new(total: i64, matching: i64, companies: Vec<PendingTriageCompany>) -> PendingTriage {
        PendingTriage {
            total,
            matching,
            companies,
        }
    }

    /// The footer note, or `None` when nothing waits.
    pub fn footer_note(&self) -> Option<String> {
        (self.total > 0).then(|| {
            format!(
                "· {} awaiting triage (see the {} view)",
                self.total,
                JobView::Pending.title()
            )
        })
    }

    /// The footer note's help: who waits, where to see them, and that
    /// `advance_per_run` is the whole advance pass, not this list's length.
    pub fn footer_help(&self) -> String {
        let title = JobView::Pending.title();
        let top = self
            .companies
            .iter()
            .take(5)
            .map(|c| format!("{} {}", c.company, c.n))
            .collect::<Vec<_>>()
            .join(", ");
        let top = if top.is_empty() {
            top
        } else {
            format!(" ({top})")
        };
        let (lead, seen) = if self.total == 1 {
            (
                "1 posting was read from its board but not triaged yet, so the ranked views do not list it".to_owned(),
                format!("The {title} view lists it, unranked."),
            )
        } else {
            (
                format!(
                    "{} postings were read from their boards but not triaged yet, so the ranked views do not list them",
                    self.total
                ),
                format!("The {title} view lists them, unranked."),
            )
        };
        format!(
            "{lead}{top}. {seen} Each run advances at most the config's advance_per_run postings. That cap also scores and explains postings already past triage."
        )
    }

    /// What an empty ranked view adds when postings wait: where to see them. `None`
    /// when nothing waits, and in the awaiting view itself.
    pub fn empty_list_note(&self, view: JobView) -> Option<String> {
        if view == JobView::Pending || self.total <= 0 {
            return None;
        }
        let (are, them) = if self.total == 1 {
            ("posting is", "it")
        } else {
            ("postings are", "them")
        };
        Some(format!(
            "{} {are} awaiting triage; see {them}, unranked, in the {} view.",
            self.total,
            JobView::Pending.title()
        ))
    }

    /// What an empty search result adds when the search names postings that
    /// are still waiting, or `None` when it names none. Seen from the awaiting
    /// view itself, a waiting match would already be listed, so it says nothing.
    pub fn empty_search_note(&self, query: &str, view: JobView) -> Option<String> {
        if view == JobView::Pending || self.matching <= 0 || query.trim().is_empty() {
            return None;
        }
        let (noun, are, them) = if self.matching == 1 {
            ("posting", "is", "it")
        } else {
            ("postings", "are", "them")
        };
        Some(format!(
            "{} {noun} matching “{query}” {are} awaiting triage; see {them}, unranked, in the {} view.",
            self.matching,
            JobView::Pending.title()
        ))
    }
}

/// What the scores rest on: without a target summary keywords are listed but
/// not marked, and `warning` says so.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JobsInsight {
    pub target: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_terms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub half_life_days: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vocab: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boilerplate: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// List orders `vani jobs list --sort` takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum JobSort {
    #[default]
    Standard,
    Priority,
    Relevance,
    Fresh,
    Company,
    Salary,
}

impl JobSort {
    pub const ALL_CASES: [JobSort; 6] = [
        JobSort::Standard,
        JobSort::Priority,
        JobSort::Relevance,
        JobSort::Fresh,
        JobSort::Company,
        JobSort::Salary,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            JobSort::Standard => "default",
            JobSort::Priority => "priority",
            JobSort::Relevance => "relevance",
            JobSort::Fresh => "fresh",
            JobSort::Company => "company",
            JobSort::Salary => "salary",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<JobSort> {
        Self::ALL_CASES.into_iter().find(|v| v.raw_value() == raw)
    }

    pub fn id(self) -> &'static str {
        self.raw_value()
    }

    /// The order a view opens in: New leads with the highest priority, the number each
    /// row's badge shows; the marked views keep the standard order, which lists them by
    /// when they were marked.
    pub fn default_sort(view: JobView) -> JobSort {
        match view {
            JobView::New => JobSort::Priority,
            // No scores to order by: newest first (vani falls back to it as well).
            JobView::Pending => JobSort::Fresh,
            _ => JobSort::Standard,
        }
    }

    /// The orders a view can be listed in. Awaiting-triage postings have no
    /// priority or relevance, so only the orders that need neither are offered.
    pub fn options(view: JobView) -> &'static [JobSort] {
        if view == JobView::Pending {
            &[JobSort::Fresh, JobSort::Company]
        } else {
            &Self::ALL_CASES
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            JobSort::Standard => "Rank, then fit",
            JobSort::Priority => "Priority (relevance × freshness)",
            JobSort::Relevance => "Relevance",
            JobSort::Fresh => "Newest first",
            JobSort::Company => "Company",
            JobSort::Salary => "Salary (highest stated first)",
        }
    }
}

/// The selection filters list and stats share. Values are the jdtriage
/// fixture's options; "none" means no reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobFilter {
    pub categories: BTreeSet<String>,
    pub fits: BTreeSet<String>,
    pub work_modes: BTreeSet<String>,
    pub sponsorships: BTreeSet<String>,
    /// At most this many days old; `None` is any age.
    pub max_age_days: Option<i64>,
    pub open_only: bool,
    /// US state codes ("none": no state listed), areas as the location names
    /// them, countries as Vani names them ("United States", "Germany"; "none":
    /// no country listed), and remote as the board lists it (not triage's work mode).
    pub states: BTreeSet<String>,
    pub areas: BTreeSet<String>,
    pub countries: BTreeSet<String>,
    pub remote_only: bool,
    /// Widens `states`/`areas`/`countries` to roles listed as remote too
    /// ("remote, or in Texas"). It filters nothing without a state, area or
    /// country, and `remote_only` overrides it, so it is sent to Vani only when
    /// it changes the selection.
    pub or_remote: bool,
    /// At least this much a year in `currency`, by the top of the stated
    /// range. A job stating no pay stays unless `salary_listed`; one stating
    /// pay only in another currency is left out (Vani has no exchange rates).
    pub min_salary: Option<i64>,
    /// The currency of `min_salary`, the salary sort and the pay stats.
    pub currency: String,
    pub salary_listed: bool,
    pub seniorities: BTreeSet<String>,
    /// At least this relevance (0-100); `None` is any.
    pub min_relevance: Option<i64>,
}

impl Default for JobFilter {
    fn default() -> JobFilter {
        JobFilter {
            categories: BTreeSet::new(),
            fits: BTreeSet::new(),
            work_modes: BTreeSet::new(),
            sponsorships: BTreeSet::new(),
            max_age_days: None,
            open_only: false,
            states: BTreeSet::new(),
            areas: BTreeSet::new(),
            countries: BTreeSet::new(),
            remote_only: false,
            or_remote: false,
            min_salary: None,
            currency: "USD".to_owned(),
            salary_listed: false,
            seniorities: BTreeSet::new(),
            min_relevance: None,
        }
    }
}

impl JobFilter {
    pub fn new() -> JobFilter {
        JobFilter::default()
    }

    /// No filter on. The currency alone filters nothing, nor does `or_remote`
    /// with nothing to widen.
    pub fn is_empty(&self) -> bool {
        let inert = JobFilter {
            currency: self.currency.clone(),
            or_remote: self.or_remote && !self.widens_to_remote(),
            ..JobFilter::default()
        };
        *self == inert
    }

    /// How many filter groups are on, for a badge.
    pub fn active_count(&self) -> usize {
        [
            !self.categories.is_empty(),
            !self.fits.is_empty(),
            !self.work_modes.is_empty(),
            !self.sponsorships.is_empty(),
            self.max_age_days.is_some(),
            self.open_only,
            !self.states.is_empty(),
            !self.areas.is_empty(),
            !self.countries.is_empty(),
            self.remote_only,
            self.widens_to_remote(),
            self.min_salary.is_some(),
            self.salary_listed,
            !self.seniorities.is_empty(),
            self.min_relevance.is_some(),
        ]
        .into_iter()
        .filter(|on| *on)
        .count()
    }

    /// `or_remote` with a state, area or country to widen and no `remote_only`:
    /// the only case Vani accepts --or-remote, and the only one where it does anything.
    pub fn widens_to_remote(&self) -> bool {
        self.or_remote
            && !self.remote_only
            && (!self.states.is_empty()
                || !self.sendable_countries().is_empty()
                || !sendable(&self.areas).is_empty())
    }

    /// Country names Vani can take on one `--country` flag. A comma would split
    /// into two countries, so it is left out instead.
    pub(crate) fn sendable_countries(&self) -> Vec<String> {
        sendable(&self.countries)
    }

    /// Countries export will write, in the order `--country` sends them.
    /// "none" is spoken as "no country listed". A name with a comma is left
    /// out, because the flag would split it into two countries.
    pub fn export_country_names(&self) -> Vec<String> {
        self.sendable_countries()
            .into_iter()
            .map(|c| {
                if c == "none" {
                    "no country listed".to_owned()
                } else {
                    c
                }
            })
            .collect()
    }

    /// "Only remote" and "or remote" exclude each other: turning one on turns
    /// the other off, so every control that sets them agrees.
    pub fn set_remote_only(&mut self, on: bool) {
        self.remote_only = on;
        if on {
            self.or_remote = false;
        }
    }

    pub fn set_or_remote(&mut self, on: bool) {
        self.or_remote = on;
        if on {
            self.remote_only = false;
        }
    }

    /// Turn every filter off, keeping the chosen currency.
    pub fn clear(&mut self) {
        *self = JobFilter {
            currency: std::mem::take(&mut self.currency),
            ..JobFilter::default()
        };
    }

    pub(crate) fn arguments(&self) -> Vec<String> {
        fn set(
            args: &mut Vec<String>,
            flag: &str,
            values: impl IntoIterator<Item = impl AsRef<str>>,
        ) {
            let joined = values
                .into_iter()
                .map(|v| v.as_ref().to_owned())
                .collect::<Vec<_>>();
            if !joined.is_empty() {
                args.extend([flag.to_owned(), joined.join(",")]);
            }
        }
        let positive = |n: Option<i64>| n.filter(|n| *n > 0).map(|n| n.to_string());
        let mut args: Vec<String> = Vec::new();
        set(&mut args, "--category", &self.categories);
        set(&mut args, "--fit", &self.fits);
        set(&mut args, "--work-mode", &self.work_modes);
        set(&mut args, "--sponsorship", &self.sponsorships);
        set(
            &mut args,
            "--max-age",
            self.max_age_days.map(|d| d.to_string()),
        );
        if self.open_only {
            args.push("--open".to_owned());
        }
        set(&mut args, "--state", &self.states);
        // An area never holds a comma (Vani splits locations on them), but one
        // that did would split into two filters, so it is left out instead.
        set(&mut args, "--area", sendable(&self.areas));
        set(&mut args, "--country", self.sendable_countries());
        if self.remote_only {
            args.push("--remote".to_owned());
        }
        if self.widens_to_remote() {
            args.push("--or-remote".to_owned());
        }
        set(&mut args, "--min-salary", positive(self.min_salary));
        if self.salary_listed {
            args.push("--salary-listed".to_owned());
        }
        if self.currency != JobFilter::default().currency {
            args.extend(["--currency".to_owned(), self.currency.clone()]);
        }
        set(&mut args, "--seniority", &self.seniorities);
        set(&mut args, "--min-relevance", positive(self.min_relevance));
        args
    }
}

/// `ChartHit.defaultRadius`.
pub const DEFAULT_RADIUS: f64 = 14.0;

/// Which plotted point a click picks (Swift's `ChartHit.nearest`): the nearest one strictly within
/// `radius` points, the earliest on a tie; `None` when none is that close or a
/// position is unknown (a point the chart could not place is never picked).
pub fn nearest(target: (f64, f64), points: &[Option<(f64, f64)>], radius: f64) -> Option<usize> {
    if radius.is_nan() || radius <= 0.0 || !target.0.is_finite() || !target.1.is_finite() {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for (i, point) in points.iter().enumerate() {
        let Some((x, y)) = point.filter(|(x, y)| x.is_finite() && y.is_finite()) else {
            continue;
        };
        let distance = (x - target.0).hypot(y - target.1);
        if distance < best.map_or(radius, |(_, d)| d) {
            best = Some((i, distance));
        }
    }
    best.map(|(i, _)| i)
}

/// `vani jobs stats --json`: distributions over the same selection a list shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobsStats {
    pub view: String,
    pub total: i64,
    pub fit: BTreeMap<String, i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<BTreeMap<String, i64>>,
    pub work_mode: BTreeMap<String, i64>,
    pub sponsorship: BTreeMap<String, i64>,
    pub seniority: BTreeMap<String, i64>,
    pub basis: BTreeMap<String, i64>,
    pub fresh_source: BTreeMap<String, i64>,
    pub age: Vec<JobsStatsAgeBucket>,
    pub relevance: Vec<i64>,
    pub priority: Vec<i64>,
    pub companies: Vec<JobsStatsCompany>,
    pub keywords: Vec<JobsStatsKeywordCount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insight: Option<JobsInsight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub torn: Option<bool>,
    /// Jobs per US state ("none": names no state), per country ("none": names
    /// no country), the most-named areas, and how many the board lists as
    /// remote, by where. Optional so a vani from before location parsing still decodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<BTreeMap<String, i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<BTreeMap<String, i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Vec<JobsStatsAreaCount>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_listed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_scope: Option<BTreeMap<String, i64>>,
    /// The pay the jobs state in the filter's currency. Optional so a vani
    /// from before pay reading still decodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub salary: Option<JobsStatsSalary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsStatsAgeBucket {
    pub label: String,
    pub max_days: i64,
    pub posted: i64,
    pub seen: i64,
}

impl JobsStatsAgeBucket {
    pub fn id(&self) -> &str {
        &self.label
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobsStatsCompany {
    pub company: String,
    pub n: i64,
    pub strong: i64,
    pub mean_relevance: f64,
}

impl JobsStatsCompany {
    pub fn id(&self) -> &str {
        &self.company
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsStatsKeywordCount {
    pub term: String,
    pub cat: String,
    pub n: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<bool>,
}

impl JobsStatsKeywordCount {
    pub fn id(&self) -> &str {
        &self.term
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobsStatsSalary {
    pub currency: String,
    /// Jobs stating pay in `currency`, only in another one, and none.
    pub listed: i64,
    pub other: i64,
    pub unlisted: i64,
    /// The median middle of the listed annual ranges; 0 with none listed.
    pub median: f64,
    /// By the middle of each job's annual range.
    pub buckets: Vec<JobsStatsSalaryBucket>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobsStatsSalaryBucket {
    pub label: String,
    pub min: f64,
    /// -1: no upper bound.
    pub max: f64,
    pub n: i64,
}

impl JobsStatsSalaryBucket {
    pub fn id(&self) -> &str {
        &self.label
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsStatsAreaCount {
    pub area: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub n: i64,
}

impl JobsStatsAreaCount {
    pub fn id(&self) -> String {
        self.label()
    }

    pub fn label(&self) -> String {
        [
            self.area.as_str(),
            self.state.as_deref().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
    }
}

impl JobsStats {
    /// States by how many jobs name them, most first; "none" left out.
    pub fn states_by_count(&self) -> Vec<(String, i64)> {
        by_count(self.state.as_ref())
    }

    /// Countries by how many jobs name them, most first; "none" left out.
    pub fn countries_by_count(&self) -> Vec<(String, i64)> {
        by_count(self.country.as_ref())
    }
}

#[derive(Clone)]
pub struct JobsClient {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    /// Days of age that halve a job's freshness bonus (`--half-life`); `None`
    /// leaves it to Vani's default. Sent only when set, so a vani from before
    /// the flag keeps working until the setting is used.
    pub half_life_days: Option<f64>,
    pub(crate) timeout: Duration,
    /// How long an export or its dry run may take; `timeout` unless the client was given one.
    pub(crate) export_timeout: Duration,
    /// The resident `vani jobs serve` (`JobsServeClient::shared`), which answers list, stats, gaps,
    /// show, export, mark, note and find without a process per call; `None` runs every command. The
    /// app's Jobs tab and the vani agent (find only) each hold one.
    pub serve: Option<Arc<JobsServeClient>>,
    /// Jarvis configuration for `vani jobs ingest`, which scrubs captured page text against
    /// Jarvis contacts before spooling to `inbox/`.
    pub jarvis: JarvisLocationState,
}

/// `JobsClient::new`'s defaulted arguments.
#[derive(Clone)]
pub struct JobsClientOptions {
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub half_life_days: Option<f64>,
    pub timeout: Duration,
    /// `None` is `timeout`.
    pub export_timeout: Option<Duration>,
    pub serve: Option<Arc<JobsServeClient>>,
    pub jarvis: JarvisLocationState,
}

impl Default for JobsClientOptions {
    fn default() -> JobsClientOptions {
        JobsClientOptions {
            config_path: None,
            state_dir: None,
            half_life_days: None,
            timeout: JobsClient::TIMEOUT,
            export_timeout: None,
            serve: None,
            jarvis: JarvisLocationState::Absent,
        }
    }
}

/// `JobsClient::list`'s defaulted arguments. Setting `cancellation` stops the child at once and fails the
/// call with `VaniCallCancelled`.
#[derive(Clone)]
pub struct JobsListOptions {
    pub query: String,
    pub sort: JobSort,
    pub filter: JobFilter,
    pub limit: usize,
    pub cancellation: Option<Arc<CancelFlag>>,
}

impl Default for JobsListOptions {
    fn default() -> JobsListOptions {
        JobsListOptions {
            query: String::new(),
            sort: JobSort::Standard,
            filter: JobFilter::default(),
            limit: 1000,
            cancellation: None,
        }
    }
}

/// `JobsClient::export`'s defaulted arguments. `already` says what to do with roles an earlier export
/// wrote; `None` refuses to write when there are any.
#[derive(Clone, Debug, Default)]
pub struct JobsExportOptions {
    pub query: String,
    pub sort: JobSort,
    pub filter: JobFilter,
    pub already: Option<JobsAlreadyExported>,
}

/// `JobsClient::call`'s defaulted arguments.
pub(crate) struct JobsCallOptions<'a> {
    pub(crate) max_output_bytes: usize,
    pub(crate) too_old: &'a str,
    pub(crate) input: Option<Vec<u8>>,
    pub(crate) writes: bool,
    /// `None` is the client's own.
    pub(crate) timeout: Option<Duration>,
    pub(crate) cancellation: Option<&'a CancelFlag>,
}

impl Default for JobsCallOptions<'_> {
    fn default() -> Self {
        JobsCallOptions {
            max_output_bytes: JobsClient::MAX_OUTPUT_BYTES,
            too_old: "this vani is too old for Jobs; rebuild the app",
            input: None,
            writes: false,
            timeout: None,
            cancellation: None,
        }
    }
}

impl JobsClient {
    pub const TIMEOUT: Duration = Duration::from_secs(30);
    /// How long an export or its dry run may take. Serve answers one within its own 30 s deadline
    /// unless it has begun writing (then the workbook and the record's 3 s lock wait); without
    /// serve, the command reads the whole ledger, about 25 s at 130k records on a loaded machine.
    pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(120);
    /// A list of 5,000 jobs without descriptions is about 5 MB.
    pub(crate) const MAX_OUTPUT_BYTES: usize = 16 << 20;
    pub const MAX_NOTE_BYTES: usize = 2000;

    /// jobinsight.DefaultScoreHalfLifeDays and MaxHalfLifeDays: Vani refuses a
    /// half-life outside (0, 365].
    pub const DEFAULT_HALF_LIFE_DAYS: f64 = 10.0;
    pub const MAX_HALF_LIFE_DAYS: f64 = 365.0;

    /// The Export menu's sizes; the largest is the most `vani jobs export --top` takes.
    pub const EXPORT_SIZES: [usize; 5] = [100, 250, 500, 1000, 5000];
    pub const MAX_EXPORT_ROWS: usize = Self::EXPORT_SIZES[Self::EXPORT_SIZES.len() - 1];

    pub fn new(vani_binary: impl Into<PathBuf>, options: JobsClientOptions) -> JobsClient {
        JobsClient {
            vani_binary: vani_binary.into(),
            config_path: options.config_path,
            state_dir: options.state_dir,
            half_life_days: options.half_life_days,
            timeout: options.timeout,
            export_timeout: options.export_timeout.unwrap_or(options.timeout),
            serve: options.serve,
            jarvis: options.jarvis,
        }
    }

    /// `--half-life` for a setting: nothing when it is unset, not usable, or
    /// already Vani's default.
    pub(crate) fn half_life_arguments(days: Option<f64>) -> Vec<String> {
        days.filter(|d| {
            d.is_finite()
                && *d > 0.0
                && *d <= Self::MAX_HALF_LIFE_DAYS
                && *d != Self::DEFAULT_HALF_LIFE_DAYS
        })
        .map_or_else(Vec::new, |d| vec!["--half-life".to_owned(), general(d)])
    }

    /// Setting the options' `cancellation` stops the child at once and fails with `VaniCallCancelled`: a
    /// list a newer one superseded need not run on to its timeout (on a large ledger it takes many seconds
    /// of CPU and a gigabyte of memory).
    pub fn list(&self, view: JobView, options: JobsListOptions) -> anyhow::Result<JobsPage> {
        let args = Self::list_arguments(
            view,
            &options.query,
            options.sort,
            &options.filter,
            options.limit,
            self.half_life_days,
        );
        self.call(
            &args,
            JobsCallOptions {
                cancellation: options.cancellation.as_deref(),
                ..JobsCallOptions::default()
            },
        )
    }

    /// Distributions over the selection a list with the same arguments shows.
    pub fn stats(
        &self,
        view: JobView,
        query: &str,
        filter: &JobFilter,
        cancellation: Option<&CancelFlag>,
    ) -> anyhow::Result<JobsStats> {
        self.call(
            &Self::stats_arguments(view, query, filter, self.half_life_days),
            JobsCallOptions {
                cancellation,
                ..JobsCallOptions::default()
            },
        )
    }

    pub(crate) fn list_arguments(
        view: JobView,
        query: &str,
        sort: JobSort,
        filter: &JobFilter,
        limit: usize,
        half_life_days: Option<f64>,
    ) -> Vec<String> {
        let mut args = strings(&[
            "jobs",
            "list",
            "--json",
            "--view",
            view.raw_value(),
            "--limit",
        ]);
        args.push(limit.to_string());
        if sort != JobSort::Standard {
            args.extend(strings(&["--sort", sort.raw_value()]));
        }
        args.extend(Self::half_life_arguments(half_life_days));
        args.extend(Self::selection(query, filter));
        args
    }

    pub(crate) fn stats_arguments(
        view: JobView,
        query: &str,
        filter: &JobFilter,
        half_life_days: Option<f64>,
    ) -> Vec<String> {
        let mut args = strings(&["jobs", "stats", "--json", "--view", view.raw_value()]);
        args.extend(Self::half_life_arguments(half_life_days));
        args.extend(Self::selection(query, filter));
        args
    }

    pub(crate) fn selection(query: &str, filter: &JobFilter) -> Vec<String> {
        let mut args = Vec::new();
        let query = query.trim();
        if !query.is_empty() {
            args.push("--q".to_owned());
            args.push(query.graphemes(true).take(200).collect());
        }
        args.extend(filter.arguments());
        args
    }

    pub fn show(&self, key: &str) -> anyhow::Result<Job> {
        self.call(
            &strings(&["jobs", "show", "--json", key]),
            JobsCallOptions::default(),
        )
    }

    /// Set the mark, or clear it with `None`.
    pub fn mark(&self, key: &str, mark: Option<JobMark>) -> anyhow::Result<Job> {
        self.write_mark(key, mark.map_or("clear", JobMark::raw_value))
    }

    /// Set the stage of an applied job, or set it back to plain applied with `None`. The mark stays applied.
    pub fn stage(&self, key: &str, stage: Option<JobStage>) -> anyhow::Result<Job> {
        self.write_mark(key, stage.map_or("unstage", JobStage::raw_value))
    }

    fn write_mark(&self, key: &str, word: &str) -> anyhow::Result<Job> {
        self.call(
            &strings(&["jobs", "mark", "--json", key, word]),
            JobsCallOptions {
                writes: true,
                ..JobsCallOptions::default()
            },
        )
    }

    /// Save the note; an empty note clears it.
    pub fn note(&self, key: &str, text: &str) -> anyhow::Result<Job> {
        if text.len() > Self::MAX_NOTE_BYTES {
            bail!(BankError::new(
                format!("A note can be at most {} bytes.", Self::MAX_NOTE_BYTES),
                None
            ));
        }
        self.call(
            &strings(&["jobs", "note", "--json", key, text]),
            JobsCallOptions {
                writes: true,
                ..JobsCallOptions::default()
            },
        )
    }

    /// Write roles to `to` as an Excel workbook (`vani jobs export`): the first N of the list these
    /// arguments show, in its order, or the roles `Keys` names, in their order. `options.already` says what
    /// to do with roles an earlier export wrote; `None` refuses to write when there are any (the
    /// error says how many), so pass what the owner chose after `export_check`.
    pub fn export(
        &self,
        view: JobView,
        scope: &JobsExportScope,
        to: &Path,
        options: &JobsExportOptions,
    ) -> anyhow::Result<JobsExport> {
        let Some(out) = to.to_str() else {
            // vani would be given another name than the one chosen.
            bail!(BankError::new(
                "That file name cannot be passed to vani.",
                None
            ));
        };
        let args =
            Self::export_arguments(view, scope, Some(out), options, self.half_life_days, false);
        self.run_export(&args, scope, true)
    }

    /// What `export` would write, without writing anything (`--dry-run`): above all, how many of
    /// those roles an earlier export wrote, to ask the owner about before saving.
    pub fn export_check(
        &self,
        view: JobView,
        query: &str,
        sort: JobSort,
        filter: &JobFilter,
        scope: &JobsExportScope,
    ) -> anyhow::Result<JobsExport> {
        let options = JobsExportOptions {
            query: query.to_owned(),
            sort,
            filter: filter.clone(),
            already: None,
        };
        let args = Self::export_arguments(view, scope, None, &options, self.half_life_days, true);
        self.run_export(&args, scope, false)
    }

    fn run_export(
        &self,
        args: &[String],
        scope: &JobsExportScope,
        writes: bool,
    ) -> anyhow::Result<JobsExport> {
        let input = match scope {
            JobsExportScope::Top(_) => None,
            JobsExportScope::Keys(keys) if keys.is_empty() => {
                bail!(BankError::new("Select at least one role to export.", None))
            }
            JobsExportScope::Keys(keys) if keys.len() > Self::MAX_EXPORT_ROWS => {
                bail!(BankError::new(
                    format!(
                        "At most {} roles can be exported at once.",
                        formatted(Self::MAX_EXPORT_ROWS as i64)
                    ),
                    None
                ))
            }
            JobsExportScope::Keys(keys) => Some((keys.join("\n") + "\n").into_bytes()),
        };
        // "missing" can name every asked-for key: the list's bound, not a small one.
        self.call(
            args,
            JobsCallOptions {
                too_old: "this vani is too old to export jobs; rebuild the app",
                input,
                writes,
                timeout: Some(self.export_timeout),
                ..JobsCallOptions::default()
            },
        )
    }

    /// `out` `None` is vani's default file, for a dry run that writes none.
    pub(crate) fn export_arguments(
        view: JobView,
        scope: &JobsExportScope,
        out: Option<&str>,
        options: &JobsExportOptions,
        half_life_days: Option<f64>,
        dry_run: bool,
    ) -> Vec<String> {
        let mut args = strings(&["jobs", "export", "--json", "--view", view.raw_value()]);
        // "--out=": a path is never read as a flag.
        args.extend(out.map(|out| format!("--out={out}")));
        match scope {
            JobsExportScope::Top(n) => args.extend(["--top".to_owned(), n.to_string()]),
            JobsExportScope::Keys(_) => args.push("--keys-stdin".to_owned()),
        }
        if let Some(already) = options.already {
            args.extend(strings(&["--already-exported", already.raw_value()]));
        }
        if dry_run {
            args.push("--dry-run".to_owned());
        }
        if options.sort != JobSort::Standard {
            args.extend(strings(&["--sort", options.sort.raw_value()]));
        }
        args.extend(Self::half_life_arguments(half_life_days));
        args.extend(Self::selection(&options.query, &options.filter));
        args
    }

    /// Runs `vani <args>` and decodes its reply, with `input` as its stdin. `jobs
    /// list|stats|gaps|show|export|mark|note --json` go to the resident serve when there is one
    /// and it can answer (its reply is the command's, read the same way); otherwise, and for every
    /// other command, the command runs. `find` takes its own route to serve (`JobsBackend::find`). `writes`
    /// marks a call that writes (mark, note, or an export that is not a dry run): once serve has
    /// taken it, it is never run a second time as the command. `timeout` replaces the client's for
    /// this call.
    pub(crate) fn call<T: DeserializeOwned + 'static>(
        &self,
        args: &[String],
        options: JobsCallOptions<'_>,
    ) -> anyhow::Result<T> {
        let timeout = options.timeout.unwrap_or(self.timeout);
        if let (Some(serve), [jobs, op, json, rest @ ..]) = (&self.serve, args)
            && jobs == "jobs"
            && json == "--json"
            && JobsServeClient::OPS.contains(&op.as_str())
        {
            let input = options.input.as_deref().map(String::from_utf8_lossy);
            let answer = serve.ask(
                op,
                rest,
                input.as_deref(),
                options.writes,
                timeout,
                options.cancellation,
            )?;
            if let Some(answer) = answer {
                return Self::decode(answer, &format!("vani jobs {op}"), options.max_output_bytes);
            }
        }
        self.command(
            args,
            JobsCallOptions {
                timeout: Some(timeout),
                ..options
            },
        )
    }

    /// Runs `vani <args>` as a command, never through serve, and decodes its reply. `options.writes` has
    /// no meaning here.
    pub(crate) fn command<T: DeserializeOwned + 'static>(
        &self,
        args: &[String],
        options: JobsCallOptions<'_>,
    ) -> anyhow::Result<T> {
        vani_process::call(
            &self.vani_binary,
            args,
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            options.input.as_deref(),
            options.timeout.unwrap_or(self.timeout),
            options.max_output_bytes,
            options.too_old,
            options.cancellation,
        )
    }

    /// Serve's answer read as the command's: its reply decoded, or its failure returned.
    pub(crate) fn decode<T: DeserializeOwned + 'static>(
        answer: JobsServeClientAnswer,
        name: &str,
        max_output_bytes: usize,
    ) -> anyhow::Result<T> {
        match answer {
            JobsServeClientAnswer::Failed { message } => Err(BankError::new(message, None).into()),
            JobsServeClientAnswer::Reply(reply) if reply.len() > max_output_bytes => {
                Err(vani_process::too_large(max_output_bytes).into())
            }
            JobsServeClientAnswer::Reply(reply) => {
                Ok(vani_process::decode_reply(&reply, name, || {
                    BankError::new(format!("{name} sent a reply this app cannot read"), None)
                })?)
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
