//! The Jobs tab is a client of `vani jobs … --json` (cmd/vani/jobscmd.go): the Go side owns the ledger and
//! the marks store; this side only lists, shows and asks for marks. Posting text is untrusted board content:
//! it is shown as plain text, never as Markdown, and only http(s) links are opened.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset};

use crate::contacts::JarvisLocationState;
use crate::job_applied::{RepeatApply, RepostNote};
use crate::job_row::JobRow;
use crate::jobs_serve::{JobsServeClient, JobsServeClientAnswer};
use crate::labels;
use crate::resume_card::ResumeSummary;
use crate::retriage::ManualTriage;
use crate::vani_process::CancelFlag;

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
        let _ = (status, mark);
        todo!()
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
        let _ = p;
        todo!()
    }

    /// The stated pay in `currency`, else the first one stated.
    pub fn pay_label(&self, currency: &str) -> Option<String> {
        let _ = currency;
        todo!()
    }

    /// The fixture's seniority options, most junior first.
    pub fn seniority_options() -> Vec<String> {
        todo!()
    }

    /// "Remote (US)" when the board lists the role as remote, else `None`.
    pub fn remote_label(&self) -> Option<String> {
        todo!()
    }

    /// The location as Vani read it ("El Paso, TX; Las Cruces, NM · Remote
    /// (US)"), or the board's own text when Vani recognised nothing in it.
    pub fn where_label(&self) -> Option<String> {
        todo!()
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
        let _ = raw;
        todo!()
    }

    /// Triage's role-fit label in words, when triage gave one. The string is
    /// Go's (`row.fit_label`); only a row-less job (a vani older than the row
    /// contract) reads the loaded vocabulary (`labels`) itself.
    pub fn fit_label(&self) -> Option<String> {
        todo!()
    }

    /// Triage's other readings in words (seniority, work mode, sponsorship),
    /// leaving out "not stated".
    pub fn triage_labels(&self) -> Vec<String> {
        todo!()
    }

    /// Career track / category folder options, in vani's order.
    pub fn category_options() -> Vec<String> {
        todo!()
    }

    /// Category folder / track name in words ("ai-engineer" → "AI Engineer").
    pub fn category_label(&self) -> Option<String> {
        todo!()
    }

    /// A jdtriage option value in words ("strong_fit" → "Strong fit"); "none"
    /// is no reading. The words are vani's (`labels`).
    pub fn label(option: &str) -> String {
        labels::label(option)
    }

    /// The fixture's role_fit options, best first, and the other slots' options.
    pub fn role_fit_order() -> Vec<String> {
        todo!()
    }

    pub fn work_mode_options() -> Vec<String> {
        todo!()
    }

    pub fn sponsorship_options() -> Vec<String> {
        todo!()
    }

    /// The reasons Vani split the note into; a note with no split (an older
    /// vani) is shown whole.
    pub fn reasons(&self) -> Vec<JobReason> {
        todo!()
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
        todo!()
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
        todo!()
    }

    /// The ranking breakdown for the detail view, or `None` when Vani sent none
    /// (an older vani, or a posting it did not score).
    pub fn ranking_breakdown(&self) -> Option<RankingBreakdown> {
        todo!()
    }

    /// The target's "company — title" when it is among `loaded`, else the key text.
    pub(crate) fn duplicate_target(key: &str, loaded: &HashMap<String, Arc<Job>>) -> String {
        let _ = (key, loaded);
        todo!()
    }

    /// Candidate first, then sibling. `loaded` maps posting key to job, to name the target.
    pub fn duplicate_badges(&self, loaded: &HashMap<String, Arc<Job>>) -> Vec<DuplicateBadge> {
        let _ = loaded;
        todo!()
    }

    /// The repeat-apply and repost sentences vani worded, repeat-apply first, for the detail view. Text is
    /// untrusted posting content (a title is quoted in it): bounded, and a blank sentence is no note.
    pub fn same_company_notes(&self) -> Vec<SameCompanyNote> {
        todo!()
    }

    /// `jobs` without the rows Vani flags as possible duplicates of another.
    pub fn hiding_possible_duplicates(jobs: &[Job]) -> Vec<Job> {
        let _ = jobs;
        todo!()
    }

    /// This row with what a `jobs mark` or `jobs note` reply owns copied in from `reply`: the mark, the
    /// stage and the note, with their times. Every other field stays as the list showed it. The reply is
    /// enriched for `jobs show` (vani's default half-life, 30 keywords), not for the list (the app's
    /// half-life, 8 keywords), so its ranking and keyword fields are not the list's.
    pub fn with_write(&self, reply: &Job) -> Job {
        let _ = reply;
        todo!()
    }

    /// vani's `jobview.MatchesQuery` (internal/jobview/job.go): the search, lower-cased and trimmed,
    /// is found in the title, company, location, department or note. `None` when this app cannot say
    /// exactly as vani would: Go lower-cases rune by rune and this app by full Unicode mapping, which
    /// agree on ASCII only.
    pub(crate) fn matches(&self, raw: &str) -> Option<bool> {
        let _ = raw;
        todo!()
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
        todo!()
    }

    /// 150000 → "150k", 2500000 → "2.5M", 52.5 → "52.5".
    pub fn short(v: f64) -> String {
        let _ = v;
        todo!()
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
        todo!()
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
        if i > 0 && (digits.len() - i) % 3 == 0 {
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
        let _ = raw;
        todo!()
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
        todo!()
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
        todo!()
    }

    /// What the factor measures, in one line.
    pub fn explanation(&self) -> &'static str {
        todo!()
    }

    /// "not known", or the value out of 100 for an additive component, or
    /// "×0.85" for a multiplier.
    pub fn value_label(&self) -> String {
        todo!()
    }

    /// What an absent signal means for this factor, shown beside "not known".
    /// The knowledge-base match is absent until the posting has been embedded
    /// against the current knowledge base, which is a gap in what Vani has
    /// computed, not a reading of the job.
    pub fn unknown_note(&self) -> &'static str {
        todo!()
    }

    /// "25% of the blend", for an additive component that carries weight.
    pub fn weight_label(&self) -> Option<String> {
        todo!()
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
        todo!()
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
        todo!()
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
        let _ = (reply, min_relevance);
        todo!()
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
    let _ = counts;
    todo!()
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
    let _ = (ranked, selected, query, none_title, none_count);
    todo!()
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
        let _ = scope;
        todo!()
    }

    /// What to ask before exporting roles an earlier export wrote, read from a dry run's reply;
    /// `None` when there are none. `offset` is the local one at `last_exported_at`.
    pub fn repeat_prompt(
        &self,
        scope: &JobsExportScope,
        offset: UtcOffset,
    ) -> Option<JobsExportRepeatPrompt> {
        let _ = (scope, offset);
        todo!()
    }

    /// The name the save panel suggests: view, size and day, e.g. "Vani jobs (new, top 100) 2026-10-27.xlsx".
    pub fn suggested_name(
        view: JobView,
        scope: &JobsExportScope,
        day: OffsetDateTime,
        offset: UtcOffset,
    ) -> String {
        let _ = (view, scope, day, offset);
        todo!()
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
        let _ = (suggested, existing);
        todo!()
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
        todo!()
    }

    /// The footer note's help: who waits, where to see them, and that
    /// `advance_per_run` is the whole advance pass, not this list's length.
    pub fn footer_help(&self) -> String {
        todo!()
    }

    /// What an empty ranked view adds when postings wait: where to see them. `None`
    /// when nothing waits, and in the awaiting view itself.
    pub fn empty_list_note(&self, view: JobView) -> Option<String> {
        let _ = view;
        todo!()
    }

    /// What an empty search result adds when the search names postings that
    /// are still waiting, or `None` when it names none. Seen from the awaiting
    /// view itself, a waiting match would already be listed, so it says nothing.
    pub fn empty_search_note(&self, query: &str, view: JobView) -> Option<String> {
        let _ = (query, view);
        todo!()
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
        todo!()
    }

    /// How many filter groups are on, for a badge.
    pub fn active_count(&self) -> usize {
        todo!()
    }

    /// `or_remote` with a state, area or country to widen and no `remote_only`:
    /// the only case Vani accepts --or-remote, and the only one where it does anything.
    pub fn widens_to_remote(&self) -> bool {
        todo!()
    }

    /// Country names Vani can take on one `--country` flag. A comma would split
    /// into two countries, so it is left out instead.
    pub(crate) fn sendable_countries(&self) -> Vec<String> {
        todo!()
    }

    /// Countries export will write, in the order `--country` sends them.
    /// "none" is spoken as "no country listed". A name with a comma is left
    /// out, because the flag would split it into two countries.
    pub fn export_country_names(&self) -> Vec<String> {
        todo!()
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
        todo!()
    }
}

/// `ChartHit.defaultRadius`.
pub const DEFAULT_RADIUS: f64 = 14.0;

/// Which plotted point a click picks (Swift's `ChartHit.nearest`): the nearest one strictly within
/// `radius` points, the earliest on a tie; `None` when none is that close or a
/// position is unknown (a point the chart could not place is never picked).
pub fn nearest(target: (f64, f64), points: &[Option<(f64, f64)>], radius: f64) -> Option<usize> {
    let _ = (target, points, radius);
    todo!()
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
        todo!()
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
        let _ = days;
        todo!()
    }

    /// Setting the options' `cancellation` stops the child at once and fails with `VaniCallCancelled`: a
    /// list a newer one superseded need not run on to its timeout (on a large ledger it takes many seconds
    /// of CPU and a gigabyte of memory).
    pub fn list(&self, view: JobView, options: JobsListOptions) -> anyhow::Result<JobsPage> {
        let _ = (view, options);
        todo!()
    }

    /// Distributions over the selection a list with the same arguments shows.
    pub fn stats(
        &self,
        view: JobView,
        query: &str,
        filter: &JobFilter,
        cancellation: Option<&CancelFlag>,
    ) -> anyhow::Result<JobsStats> {
        let _ = (view, query, filter, cancellation);
        todo!()
    }

    pub(crate) fn list_arguments(
        view: JobView,
        query: &str,
        sort: JobSort,
        filter: &JobFilter,
        limit: usize,
        half_life_days: Option<f64>,
    ) -> Vec<String> {
        let _ = (view, query, sort, filter, limit, half_life_days);
        todo!()
    }

    pub(crate) fn stats_arguments(
        view: JobView,
        query: &str,
        filter: &JobFilter,
        half_life_days: Option<f64>,
    ) -> Vec<String> {
        let _ = (view, query, filter, half_life_days);
        todo!()
    }

    pub(crate) fn selection(query: &str, filter: &JobFilter) -> Vec<String> {
        let _ = (query, filter);
        todo!()
    }

    pub fn show(&self, key: &str) -> anyhow::Result<Job> {
        let _ = key;
        todo!()
    }

    /// Set the mark, or clear it with `None`.
    pub fn mark(&self, key: &str, mark: Option<JobMark>) -> anyhow::Result<Job> {
        let _ = (key, mark);
        todo!()
    }

    /// Set the stage of an applied job, or set it back to plain applied with `None`. The mark stays applied.
    pub fn stage(&self, key: &str, stage: Option<JobStage>) -> anyhow::Result<Job> {
        let _ = (key, stage);
        todo!()
    }

    /// Save the note; an empty note clears it.
    pub fn note(&self, key: &str, text: &str) -> anyhow::Result<Job> {
        let _ = (key, text);
        todo!()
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
        let _ = (view, scope, to, options);
        todo!()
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
        let _ = (view, query, sort, filter, scope);
        todo!()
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
        let _ = (view, scope, out, options, half_life_days, dry_run);
        todo!()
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
        let _ = (args, options);
        todo!()
    }

    /// Runs `vani <args>` as a command, never through serve, and decodes its reply. `options.writes` has
    /// no meaning here.
    pub(crate) fn command<T: DeserializeOwned + 'static>(
        &self,
        args: &[String],
        options: JobsCallOptions<'_>,
    ) -> anyhow::Result<T> {
        let _ = (args, options);
        todo!()
    }

    /// Serve's answer read as the command's: its reply decoded, or its failure returned.
    pub(crate) fn decode<T: DeserializeOwned + 'static>(
        answer: JobsServeClientAnswer,
        name: &str,
        max_output_bytes: usize,
    ) -> anyhow::Result<T> {
        let _ = (answer, name, max_output_bytes);
        todo!()
    }
}
