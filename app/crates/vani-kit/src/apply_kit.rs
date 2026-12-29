//! The logic behind the Apply kit card in the Jobs detail pane (vani-apply's apply kit view):
//! what the card says about the saved answers, which application link it may offer, what a
//! draft is prefilled with, and where the four steps stand. No UI and no I/O.
//!
//! The per-job resume is stored under `resume_page_key::posting_key`, the same key the
//! extension uses. The card shows the resume saved for this job and can open it;
//! choosing a different file still happens in the browser popup (see `RESUME_NOTE`).

use unicode_segmentation::UnicodeSegmentation;

use crate::home_overview::Reading;
use crate::jobs::{Job, JobMark};

/// The longest posting text a draft is prefilled with. A scraped description can be
/// megabytes; a text editor holding that stalls the sheet, and Claude needs far less.
pub const MAX_POSTING_CHARS: usize = 20_000;

/// Where a resume is chosen, and that a saved one can be opened from this card.
pub const RESUME_NOTE: &str = "Choose the resume in the browser popup on the application page, or open a saved one with View. Vani Apply keeps it for that page.";

/// What the card knows about the resume saved for this job. `Unknown` is before the
/// store has been read. A store that could not be read is `Unavailable`, never "none".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ApplyKitResumePresence {
    #[default]
    Unknown,
    Unavailable(String),
    None,
    Saved(String),
}

/// "Resume_Acme.pdf · 12 KB · 2026-10-23". The date is omitted when it is not a day.
pub fn resume_detail(name: &str, bytes: i64, picked_at: &str) -> String {
    let kb = ((bytes.max(0) as f64 / 1024.0).round() as i64).max(1);
    let day: Vec<&str> = picked_at.graphemes(true).take(10).collect();
    let dated = day.len() == 10
        && day
            .iter()
            .all(|c| *c == "-" || c.starts_with(char::is_numeric));
    if dated {
        format!("{name} · {kb} KB · {}", day.concat())
    } else {
        format!("{name} · {kb} KB")
    }
}

/// What the draft sheet opens with: the job's own fields, the description cut to
/// `MAX_POSTING_CHARS`. Values are untrusted board text and are only ever set as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyKitDraftPrefill {
    pub company: String,
    pub title: String,
    pub posting: String,
}

/// `description` is the text the detail pane loaded, which a list row may not carry;
/// when `None` the row's own description is used.
pub fn draft_prefill(job: &Job, description: Option<&str>) -> ApplyKitDraftPrefill {
    ApplyKitDraftPrefill {
        company: job.company.clone(),
        title: job.title.clone(),
        posting: description
            .or(job.description.as_deref())
            .unwrap_or_default()
            .graphemes(true)
            .take(MAX_POSTING_CHARS)
            .collect(),
    }
}

/// "27 saved answers · 3 to review", "No saved answers yet", "1 saved answer".
pub fn readiness_line(total: i64, review: i64) -> String {
    let total = total.max(0);
    let review = review.clamp(0, total);
    if total == 0 {
        return "No saved answers yet".to_owned();
    }
    let noun = if total == 1 { "answer" } else { "answers" };
    let base = format!("{total} saved {noun}");
    if review > 0 {
        format!("{base} · {review} to review")
    } else {
        base
    }
}

/// The application form's link, only when it is a real http(s) link that is not the
/// posting itself (compared without the fragment and a trailing slash, and with scheme
/// and host in lower case), so the card never repeats the main Open Posting button.
pub fn distinct_apply_link(job: &Job) -> Option<String> {
    let apply = job.apply_link()?;
    match job.posting_link() {
        Some(posting) if comparable(&apply) == comparable(&posting) => None,
        _ => Some(apply),
    }
}

pub(crate) fn comparable(u: &str) -> String {
    let u = u.split_once('#').map_or(u, |(before, _)| before);
    let Some((scheme, rest)) = u.split_once("://") else {
        return u.to_owned();
    };
    let (authority, rest) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let (path, query) = rest.split_at(rest.find('?').unwrap_or(rest.len()));
    let host = authority.rfind('@').map_or(0, |at| at + 1);
    let path = if path.len() > 1 {
        path.strip_suffix('/').unwrap_or(path)
    } else {
        path
    };
    format!(
        "{}://{}{}{path}{query}",
        scheme.to_lowercase(),
        &authority[..host],
        authority[host..].to_lowercase()
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplyKitAnswerCounts {
    pub total: i64,
    pub review: i64,
}

impl ApplyKitAnswerCounts {
    pub fn new(total: i64, review: i64) -> ApplyKitAnswerCounts {
        ApplyKitAnswerCounts { total, review }
    }

    pub fn line(&self) -> String {
        readiness_line(self.total, self.review)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyKitStepState {
    Todo,
    /// Not measured yet, or no resume is saved for this job (it is chosen in the browser).
    Manual,
    Done,
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyKitStep {
    pub number: i64,
    pub title: String,
    pub state: ApplyKitStepState,
}

impl ApplyKitStep {
    pub fn id(&self) -> i64 {
        self.number
    }
}

/// The four steps. Drafting counts as done only once there are saved answers and none
/// waits for review; a bank that could not be read is unavailable, never "no answers".
/// The resume step is done only when one is saved for this job. `Unknown` and `None`
/// stay manual, which is what a caller that has not looked yet already showed.
pub fn steps(
    job: &Job,
    answers: &Reading<ApplyKitAnswerCounts>,
    resume: &ApplyKitResumePresence,
) -> Vec<ApplyKitStep> {
    let draft = match answers {
        Reading::Pending => ApplyKitStepState::Todo,
        Reading::Failed(why) => ApplyKitStepState::Unavailable(why.clone()),
        Reading::Ready(a) if a.total > 0 && a.review == 0 => ApplyKitStepState::Done,
        Reading::Ready(_) => ApplyKitStepState::Todo,
    };
    let attach = match resume {
        ApplyKitResumePresence::Unknown | ApplyKitResumePresence::None => ApplyKitStepState::Manual,
        ApplyKitResumePresence::Unavailable(why) => ApplyKitStepState::Unavailable(why.clone()),
        ApplyKitResumePresence::Saved(_) => ApplyKitStepState::Done,
    };
    let applied = if job.mark() == Some(JobMark::Applied) {
        ApplyKitStepState::Done
    } else {
        ApplyKitStepState::Todo
    };
    let step = |number, title: &str, state| ApplyKitStep {
        number,
        title: title.to_owned(),
        state,
    };
    vec![
        step(1, "Draft answers", draft),
        step(2, "Attach resume", attach),
        step(
            3,
            "Open posting & Fill with the extension",
            ApplyKitStepState::Todo,
        ),
        step(4, "Mark applied", applied),
    ]
}

#[cfg(test)]
mod tests;
