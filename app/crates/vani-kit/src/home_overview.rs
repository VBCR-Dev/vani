//! The Home pane's logic, kept apart from its views so it can be tested: the
//! status line, the top-roles pick, the setup checklist and the recent-activity
//! rows. Everything here is a pure function of values the app already loaded
//! (the jobs page, the pipeline status, the bank, the browser states); nothing
//! reads a file, runs vani or asks for the time. A source that has not been read, or
//! could not be read, is its own case and never reads as zero.

use std::collections::HashSet;

use time::OffsetDateTime;

use crate::bank_store::{ActivityEntry, ActivityEntryEvent, Source};
use crate::chrome_connector::ChromeConnectorStatus;
use crate::jobs::{Job, JobReasonKind, JobView, JobsPage};
use crate::pipeline::{
    PipelineHealth, PipelineStatus, PipelineStatusLastRun, PipelineStatusLastRunState as State,
    plural, seconds_between,
};

/// Where one data source stands: not read yet, unreadable, or read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading<Value> {
    Pending,
    Failed(String),
    Ready(Value),
}

/// The panes Home can send you to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HomeTarget {
    Jobs,
    Pipeline,
    Answers,
    Activity,
    Browsers,
    Settings,
}

/// The counts the three KPI tiles show, from the jobs page's per-view counts
/// (which vani computes ignoring the query and the filters).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobCounts {
    pub new: i64,
    pub saved: i64,
    pub applied: i64,
    /// A writer was mid-append: the counts are complete up to it.
    pub torn: bool,
}

impl JobCounts {
    pub fn new(new: i64, saved: i64, applied: i64, torn: bool) -> Self {
        Self {
            new: new.max(0),
            saved: saved.max(0),
            applied: applied.max(0),
            torn,
        }
    }

    pub fn from_page(page: &JobsPage) -> Self {
        Self::new(
            page.count(JobView::New),
            page.count(JobView::Saved),
            page.count(JobView::Applied),
            page.torn == Some(true),
        )
    }
}

// MARK: - Header

/// By the hour only: Home never reads a name from the bank.
pub fn greeting(hour: i64) -> &'static str {
    match hour {
        5..12 => "Good morning",
        12..17 => "Good afternoon",
        17..22 => "Good evening",
        _ => "Welcome back",
    }
}

/// "12 new roles · pipeline healthy · last run 6:02 AM". A source that is
/// loading, unreadable and empty each print differently.
pub fn status_line(
    jobs: &Reading<JobCounts>,
    pipeline: &Reading<PipelineStatus>,
    now: OffsetDateTime,
    time_text: &dyn Fn(OffsetDateTime) -> String,
) -> String {
    let roles = match jobs {
        Reading::Pending => "Loading roles…".to_owned(),
        Reading::Failed(_) => "Roles unavailable".to_owned(),
        Reading::Ready(c) if c.new == 0 => "No new roles".to_owned(),
        Reading::Ready(c) => format!("{} new role{}", count(c.new), plural(c.new)),
    };
    let mut parts = vec![roles];
    match pipeline {
        Reading::Pending => parts.push("pipeline not checked yet".to_owned()),
        Reading::Failed(_) => parts.push("pipeline status unavailable".to_owned()),
        Reading::Ready(status) => {
            parts.push(health_phrase(status.health(now)).to_owned());
            parts.extend(run_phrase(&status.last_run, time_text));
        }
    }
    parts.join(" · ")
}

fn run_phrase(
    run: &PipelineStatusLastRun,
    time_text: &dyn Fn(OffsetDateTime) -> String,
) -> Option<String> {
    if !run.ok {
        return Some("last run unreadable".to_owned());
    }
    match run.state {
        State::Never => Some("no run recorded".to_owned()),
        State::Running => Some(live_headline(run).unwrap_or_else(|| "run in progress".to_owned())),
        State::Unknown => Some("last run unreadable".to_owned()),
        State::Ok | State::Failed | State::Cancelled | State::Interrupted => run
            .finished_at
            .or(run.started_at)
            .map(|at| format!("last run {}", time_text(at))),
    }
}

/// An error message or other untrusted text fit for one line of a card.
pub fn one_line(s: &str, max: usize) -> String {
    PipelineStatus::bounded(s, max)
}

// MARK: - Numbers

/// 1234567 → "1,234,567"; a negative count reads as 0.
pub fn count(n: i64) -> String {
    crate::jobs::formatted(n.max(0))
}

// MARK: - Pipeline

pub fn health_title(h: PipelineHealth) -> &'static str {
    match h {
        PipelineHealth::Healthy => "Healthy",
        PipelineHealth::Warning => "Needs a look",
        PipelineHealth::Problem => "Needs attention",
    }
}

pub(crate) fn health_phrase(h: PipelineHealth) -> &'static str {
    match h {
        PipelineHealth::Healthy => "pipeline healthy",
        PipelineHealth::Warning => "pipeline needs a look",
        PipelineHealth::Problem => "pipeline needs attention",
    }
}

pub fn health_symbol(h: PipelineHealth) -> &'static str {
    match h {
        PipelineHealth::Healthy => "checkmark.circle.fill",
        PipelineHealth::Warning => "exclamationmark.triangle.fill",
        PipelineHealth::Problem => "xmark.octagon.fill",
    }
}

/// The portal and place while a run is going. `None` when there is nothing
/// trustworthy to name, so the card stays "Running now".
fn live_headline(run: &PipelineStatusLastRun) -> Option<String> {
    let progress = run.progress.as_ref()?;
    let headline = Some(progress.headline()).filter(|h| !h.is_empty())?;
    let place = progress.place_text();
    Some(if place.is_empty() {
        headline
    } else {
        format!("{headline} · {place}")
    })
}

/// The ledger's size change, only when both ends were recorded. `None` for a
/// kill: that run never wrote the end count. This is not jobs added.
pub fn ledger_delta(run: &PipelineStatusLastRun) -> Option<String> {
    let added = run.postings_added()?;
    let sign = if added < 0 { "-" } else { "+" };
    Some(format!("{sign}{} postings", count(added.saturating_abs())))
}

/// "Succeeded 3 h ago · +12 postings", "Failed 5 min ago (digest)": the
/// one line the Pipeline card leads with.
pub fn run_headline(run: &PipelineStatusLastRun, now: OffsetDateTime) -> String {
    if !run.ok {
        return match &run.reason {
            Some(why) => format!("Last run unreadable: {}", PipelineStatus::bounded(why, 80)),
            None => "Last run unreadable".to_owned(),
        };
    }
    let ago = |at: Option<OffsetDateTime>| {
        at.map(|at| format!(" {} ago", PipelineStatus::age(seconds_between(at, now))))
            .unwrap_or_default()
    };
    match run.state {
        State::Never => "No run recorded yet".to_owned(),
        State::Running => live_headline(run).unwrap_or_else(|| "Running now".to_owned()),
        State::Unknown => "Last run unreadable".to_owned(),
        State::Ok => {
            let delta = ledger_delta(run)
                .map(|d| format!(" · {d}"))
                .unwrap_or_default();
            format!("Succeeded{}{delta}", ago(run.finished_at))
        }
        State::Failed => {
            let stage = run
                .stage
                .as_ref()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            format!("Failed{}{stage}", ago(run.finished_at))
        }
        State::Cancelled => format!("Cancelled{}", ago(run.finished_at)),
        State::Interrupted => format!("Did not finish{}", ago(run.started_at)),
    }
}

// MARK: - Top new roles

/// The best `limit` roles to look at first: unmarked, not closed, one per
/// key (the first copy wins), by priority (else relevance) highest first.
/// A role with no finite score goes after every scored one; ties keep
/// vani's own order.
pub fn top_roles(jobs: &[Job], limit: usize) -> Vec<Job> {
    let mut seen = HashSet::new();
    let mut ranked: Vec<(f64, &Job)> = jobs
        .iter()
        .filter(|j| j.mark().is_none() && j.closed != Some(true) && seen.insert(&j.key))
        .map(|j| {
            let score = [j.priority, j.relevance]
                .into_iter()
                .flatten()
                .find(|s| s.is_finite());
            // Every score left is finite, so a role with none sorts last.
            (score.unwrap_or(f64::NEG_INFINITY), j)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, j)| j.clone())
        .collect()
}

/// "Strong fit · Matches the platform work you listed", bounded: the
/// posting text behind it is untrusted. `None` when Vani read nothing.
pub fn fit_note(job: &Job, max_length: usize) -> Option<String> {
    let reasons = job.reasons();
    let text = |kind| reasons.iter().find(|r| r.kind == kind).map(|r| &r.text);
    let reason = text(JobReasonKind::Fits)
        .or_else(|| text(JobReasonKind::Other))
        .map(|t| PipelineStatus::bounded(t, max_length));
    let parts: Vec<String> = [job.fit_label(), reason]
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

// MARK: - Setup

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeOverviewSetupItem {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub state: HomeOverviewSetupItemState,
    pub target: HomeTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HomeOverviewSetupItemState {
    Done,
    /// Not done, and the user can do it.
    Todo,
    /// Broken: something is wrong, not merely unfinished.
    Problem,
    /// The check could not run: neither done nor missing.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HomeOverviewBrowserLink {
    Connected,
    NotConnected,
    Unknown,
}

/// Connected if either Chrome-family browser is connected or Safari's
/// extension is on. Safari's state not read yet is unknown, not "off".
pub fn browser_link(
    chrome: &[ChromeConnectorStatus],
    safari_enabled: Option<bool>,
) -> HomeOverviewBrowserLink {
    if chrome.contains(&ChromeConnectorStatus::Connected) || safari_enabled == Some(true) {
        return HomeOverviewBrowserLink::Connected;
    }
    if safari_enabled.is_none() {
        HomeOverviewBrowserLink::Unknown
    } else {
        HomeOverviewBrowserLink::NotConnected
    }
}

#[derive(Clone, Debug)]
pub struct HomeOverviewSetupInputs {
    pub store_error: Option<String>,
    pub answer_count: usize,
    pub pipeline: Reading<PipelineStatus>,
    pub browsers: HomeOverviewBrowserLink,
    pub agent_enabled: bool,
}

impl HomeOverviewSetupInputs {
    pub fn new(
        store_error: Option<String>,
        answer_count: usize,
        pipeline: Reading<PipelineStatus>,
        browsers: HomeOverviewBrowserLink,
        agent_enabled: bool,
    ) -> Self {
        Self {
            store_error,
            answer_count,
            pipeline,
            browsers,
            agent_enabled,
        }
    }
}

pub fn setup_items(i: &HomeOverviewSetupInputs) -> Vec<HomeOverviewSetupItem> {
    use HomeOverviewSetupItemState::{Done, Problem, Todo, Unknown};
    let mut out = Vec::new();
    let mut add = |id: &str, title: &str, detail: String, state, target| {
        out.push(HomeOverviewSetupItem {
            id: id.to_owned(),
            title: title.to_owned(),
            detail,
            state,
            target,
        });
    };
    let unreadable = |reason: Option<&String>| match reason {
        Some(why) => format!("Could not be read: {}", PipelineStatus::bounded(why, 120)),
        None => "Could not be read".to_owned(),
    };

    let bank = "Answer bank";
    if let Some(e) = &i.store_error {
        add(
            "bank",
            bank,
            unreadable(Some(e)),
            Problem,
            HomeTarget::Answers,
        );
    } else if i.answer_count == 0 {
        let empty = "Empty. Save answers from a form, or add them by hand.";
        add("bank", bank, empty.to_owned(), Todo, HomeTarget::Answers);
    } else {
        let n = i64::try_from(i.answer_count).unwrap_or(i64::MAX);
        let saved = format!("{} answer{} saved", count(n), plural(n));
        add("bank", bank, saved, Done, HomeTarget::Answers);
    }

    let (config, ledger, run) = ("Vani config", "Job ledger", "Daily run");
    let mut unchecked = |detail: String| {
        for (id, title) in [("config", config), ("ledger", ledger), ("run", run)] {
            add(id, title, detail.clone(), Unknown, HomeTarget::Pipeline);
        }
    };
    match &i.pipeline {
        Reading::Pending => unchecked("Not checked yet".to_owned()),
        Reading::Failed(why) => unchecked(format!(
            "vani did not answer: {}",
            PipelineStatus::bounded(why, 120)
        )),
        Reading::Ready(status) => {
            let boards = status.config.boards.unwrap_or(0);
            let (detail, state) = if !status.config.ok {
                (unreadable(status.config.reason.as_ref()), Problem)
            } else if boards == 0 {
                (
                    "No boards configured yet. Add at least one board to start fetching roles."
                        .to_owned(),
                    Todo,
                )
            } else {
                (
                    format!("{} board{} configured", count(boards), plural(boards)),
                    Done,
                )
            };
            add("config", config, detail, state, HomeTarget::Settings);

            let (detail, state) = if !status.ledger.ok {
                (unreadable(status.ledger.reason.as_ref()), Problem)
            } else if !status.ledger.exists || status.ledger.total <= 0 {
                (
                    "No postings yet. The first run creates them.".to_owned(),
                    Todo,
                )
            } else {
                (format!("{} postings", count(status.ledger.total)), Done)
            };
            add("ledger", ledger, detail, state, HomeTarget::Pipeline);

            let (detail, state) = match status.last_run.state {
                _ if !status.last_run.ok => ("The last run could not be read", Unknown),
                State::Unknown => ("The last run could not be read", Unknown),
                State::Never => ("No run recorded yet", Todo),
                State::Failed | State::Interrupted => {
                    ("The last run did not finish cleanly", Problem)
                }
                State::Ok | State::Running | State::Cancelled => ("Has run", Done),
            };
            add("run", run, detail.to_owned(), state, HomeTarget::Pipeline);
        }
    }

    let (detail, state) = match i.browsers {
        HomeOverviewBrowserLink::Connected => ("Connected", Done),
        // Safari is on a Mac only.
        HomeOverviewBrowserLink::NotConnected if cfg!(target_os = "macos") => {
            ("Not connected to Safari or Chrome", Todo)
        }
        HomeOverviewBrowserLink::NotConnected => ("Not connected to Chrome", Todo),
        HomeOverviewBrowserLink::Unknown => ("Safari's state could not be read", Unknown),
    };
    add(
        "browsers",
        "Browser extension",
        detail.to_owned(),
        state,
        HomeTarget::Browsers,
    );

    let (detail, state) = if i.agent_enabled {
        ("Registered", Done)
    } else {
        (
            "Not running. Browsers need it for drafts and suggestions.",
            Todo,
        )
    };
    add(
        "agent",
        "Drafting agent",
        detail.to_owned(),
        state,
        HomeTarget::Settings,
    );
    out
}

// MARK: - Recent activity

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeOverviewActivityRow {
    pub id: usize,
    pub symbol: String,
    pub title: String,
    pub detail: String,
    /// `None` when the entry's timestamp does not parse; the row says so rather than guessing.
    pub at: Option<OffsetDateTime>,
}

/// The first `limit` entries (the store lists newest first) as rows.
pub fn recent_activity(entries: &[ActivityEntry], limit: usize) -> Vec<HomeOverviewActivityRow> {
    entries
        .iter()
        .take(limit)
        .enumerate()
        .map(|(id, e)| {
            let verb = match e.event {
                ActivityEntryEvent::Capture => "Saved answers",
                ActivityEntryEvent::Fill => "Filled a form",
                ActivityEntryEvent::Edit => "Edited answers",
                ActivityEntryEvent::Delete => "Deleted answers",
                ActivityEntryEvent::Import => "Imported a bank",
                ActivityEntryEvent::Export => "Exported the bank",
                ActivityEntryEvent::Settings => "Changed settings",
                ActivityEntryEvent::Draft => "Drafted an answer",
                ActivityEntryEvent::Resume => "Chose a resume",
                ActivityEntryEvent::Cover => "Chose a cover letter",
            };
            let host = e
                .host
                .as_ref()
                .map(|h| PipelineStatus::bounded(h, 60))
                .filter(|h| !h.is_empty());
            let (source, symbol) = match e.source {
                Source::Chrome => ("Chrome", "globe"),
                Source::Safari => ("Safari", "safari"),
                Source::App => ("App", "macwindow"),
            };
            // Only counts that happened: a row of "skippedEmpty 0" says nothing at a glance.
            let counts = e
                .counts
                .iter()
                .flatten()
                .filter(|(_, n)| **n > 0)
                .map(|(name, n)| format!("{name} {}", count(*n)));
            HomeOverviewActivityRow {
                id,
                symbol: symbol.to_owned(),
                title: match host {
                    Some(host) => format!("{verb} on {host}"),
                    None => verb.to_owned(),
                },
                detail: std::iter::once(source.to_owned())
                    .chain(counts)
                    .collect::<Vec<_>>()
                    .join(" · "),
                at: parse_time(&e.at),
            }
        })
        .collect()
}

/// RFC 3339 with or without fractional seconds, as the browsers and the app write it.
pub(crate) fn parse_time(s: &str) -> Option<OffsetDateTime> {
    crate::jobs::rfc3339::parse(s)
}

#[cfg(test)]
mod tests;
