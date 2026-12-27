//! The Resume card in a job's detail pane, and the line in the Apply kit's step 2, as data: what a job's
//! `resume` summary (`vani jobs show --json`, internal/jobview) says, in words, and what the owner may do.
//!
//! The summary describes the CURRENT version. Its fit and eligibility are what was recorded when the
//! version was built; `use` checks eligibility again before binding, so a "current" here is worded as
//! "vouched for when built" and a Use can still come back stale.

use serde::Serialize;

use crate::jobs::Job;
use crate::resume_studio::ResumeVersion;
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};
use crate::resume_studio_words::{ResumeCheckWord, ResumeOffer};

wire_struct!(ResumeSummary);

/// `resume` on a job: the version counts and the current version's checks. `error` is "unreadable" or
/// "unsupported" when the job's store could not be read; the numbers are then not known, and that is
/// never the same as having no resume.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ResumeSummary {
    pub current: i64,
    pub used: i64,
    pub versions: i64,
    pub pages: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eligibility: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ResumeSummary {
    /// What a `resume` value this app cannot read is shown as: never as "no resume".
    pub fn unreadable_reply() -> Self {
        Self { error: Some("unreadable_reply".into()), ..Default::default() }
    }
}

impl WireStruct for ResumeSummary {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            current: c.lenient_count("current").unwrap_or(0),
            used: c.lenient_count("used").unwrap_or(0),
            versions: c.lenient_count("versions").unwrap_or(0),
            pages: c.lenient_count("pages").unwrap_or(0),
            fit: c.lenient("fit"),
            eligibility: c.lenient("eligibility"),
            source: c.lenient("source"),
            error: c.lenient("error"),
        })
    }
}

/// Whether this app knows a job's resumes yet. A list row carries no `resume` (only `jobs show` does), so
/// until the job's detail has loaded, or after it failed to, the summary is not known, and an unknown must
/// never be drawn as "no resume".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeKnowledge {
    /// `jobs show` answered (or the job carried a summary): none is a job with no resume.
    Known(Option<ResumeSummary>),
    /// `jobs show` has not answered yet.
    Loading,
    /// `jobs show` failed for this job.
    Failed,
}

impl ResumeKnowledge {
    /// `detail` is the job as `jobs show` returned it, when it is this job's; `job` is what the pane was
    /// handed (the detail, or the list's row before it); `detail_failed` is that the detail read failed.
    pub fn of(detail: Option<&Job>, job: &Job, detail_failed: bool) -> Self {
        todo!()
    }

    pub fn summary(&self) -> Option<&ResumeSummary> {
        match self {
            Self::Known(s) => s.as_ref(),
            _ => None,
        }
    }
}

/// What "Use for this job" does for the current version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeUseAction {
    /// There is no current version to use.
    None,
    /// The current version is the one in use.
    InUse { version: i64 },
    /// It can be used: it fits, was vouched for when built and has a PDF. Use checks it again.
    Available { version: i64 },
    /// It cannot be used as it is. `offer` says what would help, as a choice.
    Blocked { version: i64, reason: String, offer: ResumeOffer },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeCardKind {
    /// The job has no resume version.
    None,
    /// The store could not be read: this is not "no resume".
    Unreadable(String),
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeCard {
    pub kind: ResumeCardKind,
    /// "v3 · 2 pages" for the current version.
    pub headline: Option<String>,
    pub eligibility: Option<ResumeCheckWord>,
    pub fit: Option<ResumeCheckWord>,
    pub source_text: Option<String>,
    /// "v2 is in use for this job.", "v2 is in use; v3 is the current version.", none when none is.
    pub used_line: Option<String>,
    pub r#use: ResumeUseAction,
    pub versions: i64,
    /// The version in use, 0 when none.
    pub used_version: i64,
    pub current_version: i64,
}

pub fn card(summary: Option<&ResumeSummary>) -> ResumeCard {
    todo!()
}

/// Whether the current version can be used, from what was recorded when it was built.
pub fn use_action(s: &ResumeSummary) -> ResumeUseAction {
    todo!()
}

/// Whether a version just saved (a build or a revalidation) can be used, from the states it was saved with.
/// Its `used` is whether it is the one in use now (false for a version just made).
pub fn use_action_for_saved(v: &ResumeVersion, in_use: bool) -> ResumeUseAction {
    todo!()
}

/// The Apply kit's step 2 line about the tailored resume; none when the job has none (the step then says
/// only what the browsers' own copy says).
pub fn apply_kit_line(summary: Option<&ResumeSummary>, browser_copy: bool) -> Option<String> {
    todo!()
}
