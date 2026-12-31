//! The Resume card in a job's detail pane, and the line in the Apply kit's step 2, as data: what a job's
//! `resume` summary (`vani jobs show --json`, internal/jobview) says, in words, and what the owner may do.
//!
//! The summary describes the CURRENT version. Its fit and eligibility are what was recorded when the
//! version was built; `use` checks eligibility again before binding, so a "current" here is worded as
//! "vouched for when built" and a Use can still come back stale.

use serde::Serialize;

use crate::jobs::Job;
use crate::resume_studio::ResumeVersion;
use crate::resume_studio_words::{self as words, ResumeCheckLevel, ResumeCheckWord, ResumeOffer};
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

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
        Self {
            error: Some("unreadable_reply".into()),
            ..Default::default()
        }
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
        match (detail, job.resume()) {
            (Some(detail), _) => Self::Known(detail.resume()),
            (None, Some(carried)) => Self::Known(Some(carried)),
            (None, None) if detail_failed => Self::Failed,
            (None, None) => Self::Loading,
        }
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
    Blocked {
        version: i64,
        reason: String,
        offer: ResumeOffer,
    },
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
    let empty = |kind| ResumeCard {
        kind,
        headline: None,
        eligibility: None,
        fit: None,
        source_text: None,
        used_line: None,
        r#use: ResumeUseAction::None,
        versions: 0,
        used_version: 0,
        current_version: 0,
    };
    let Some(s) = summary else {
        return empty(ResumeCardKind::None);
    };
    if let Some(error) = s.error.as_deref() {
        let said = match error {
            "unsupported" => {
                "This job's saved resumes were written by a newer Vani than this one can read. Nothing was changed."
            }
            "unreadable" => {
                "This job's saved resumes could not be read; the folder may be damaged. Nothing was changed. This is not the same as having none."
            }
            _ => {
                "Vani's report of this job's saved resumes could not be read by this app. This is not the same as having none."
            }
        };
        return empty(ResumeCardKind::Unreadable(said.into()));
    }
    if s.versions <= 0 && s.current <= 0 && s.used <= 0 {
        return empty(ResumeCardKind::None);
    }
    let mut card = ResumeCard {
        versions: s.versions,
        used_version: s.used,
        current_version: s.current,
        ..empty(ResumeCardKind::Ready)
    };
    if s.current > 0 {
        card.headline = Some(format!("v{} · {}", s.current, words::pages_phrase(s.pages)));
        card.eligibility = Some(words::eligibility(s.eligibility.as_deref(), false));
        card.fit = Some(words::fit(s.fit.as_deref()));
        card.source_text = Some(words::source(s.source.as_deref()));
    }
    card.used_line = match (s.used, s.current) {
        (0, _) => None,
        (u, c) if u == c || c == 0 => Some(format!("v{u} is in use for this job.")),
        (u, c) => Some(format!("v{u} is in use; v{c} is the current version.")),
    };
    card.r#use = use_action(s);
    card
}

/// Whether the current version can be used, from what was recorded when it was built.
pub fn use_action(s: &ResumeSummary) -> ResumeUseAction {
    let version = s.current;
    if version <= 0 {
        return ResumeUseAction::None;
    }
    if s.used == version {
        return ResumeUseAction::InUse { version };
    }
    let blocked = |reason: String, offer| ResumeUseAction::Blocked {
        version,
        reason,
        offer,
    };
    let eligibility = words::eligibility(s.eligibility.as_deref(), false);
    if eligibility.level != ResumeCheckLevel::Ok {
        // Stale, not checked, or a state this app does not know: Revalidate re-checks it against the bank.
        return blocked(eligibility.long, ResumeOffer::Revalidate);
    }
    let fit = words::fit(s.fit.as_deref());
    if !matches!(fit.level, ResumeCheckLevel::Ok | ResumeCheckLevel::Caution) {
        return blocked(fit.long, ResumeOffer::BuildAgain);
    }
    if s.pages <= 0 {
        return blocked(
            "This version was never fitted to pages, so it has no PDF to use.".into(),
            ResumeOffer::BuildAgain,
        );
    }
    ResumeUseAction::Available { version }
}

/// Whether a version just saved (a build or a revalidation) can be used, from the states it was saved with.
/// Its `used` is whether it is the one in use now (false for a version just made).
pub fn use_action_for_saved(v: &ResumeVersion, in_use: bool) -> ResumeUseAction {
    use_action(&ResumeSummary {
        current: v.version,
        used: if in_use { v.version } else { 0 },
        versions: 1,
        pages: v.pages,
        fit: Some(v.checks.fit.clone()),
        eligibility: Some(v.checks.eligibility.clone()),
        source: Some(v.source.clone()),
        error: None,
    })
}

/// The Apply kit's step 2 line about the tailored resume; none when the job has none (the step then says
/// only what the browsers' own copy says).
pub fn apply_kit_line(summary: Option<&ResumeSummary>, browser_copy: bool) -> Option<String> {
    let s = summary.filter(|s| s.error.is_none())?;
    match (s.used, s.current) {
        (used, _) if used > 0 && browser_copy => Some(format!(
            "Tailored resume v{used} is the one attached for this job."
        )),
        (used, _) if used > 0 => Some(format!(
            "v{used} is marked in use, but the browsers have no saved copy of its PDF. Use it again to save one."
        )),
        (_, current) if current > 0 => Some(format!(
            "A tailored resume (v{current}) is built but not in use yet."
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
