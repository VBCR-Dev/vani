//! The Home pane's logic, kept apart from its views so it can be tested: the
//! status line, the top-roles pick, the setup checklist and the recent-activity
//! rows. Everything here is a pure function of values the app already loaded
//! (the jobs page, the pipeline status, the bank, the browser states); nothing
//! reads a file, runs vani or asks for the time. A source that has not been read, or
//! could not be read, is its own case and never reads as zero.

use time::OffsetDateTime;

use crate::bank_store::ActivityEntry;
use crate::chrome_connector::ChromeConnectorStatus;
use crate::jobs::{Job, JobView, JobsPage};
use crate::pipeline::{PipelineHealth, PipelineStatus, PipelineStatusLastRun};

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
    todo!()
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

/// The ledger's size change, only when both ends were recorded. `None` for a
/// kill: that run never wrote the end count. This is not jobs added.
pub fn ledger_delta(run: &PipelineStatusLastRun) -> Option<String> {
    todo!()
}

/// "Succeeded 3 h ago · +12 postings", "Failed 5 min ago (digest)": the
/// one line the Pipeline card leads with.
pub fn run_headline(run: &PipelineStatusLastRun, now: OffsetDateTime) -> String {
    todo!()
}

// MARK: - Top new roles

/// The best `limit` roles to look at first: unmarked, not closed, one per
/// key (the first copy wins), by priority (else relevance) highest first.
/// A role with no finite score goes after every scored one; ties keep
/// vani's own order.
pub fn top_roles(jobs: &[Job], limit: usize) -> Vec<Job> {
    todo!()
}

/// "Strong fit · Matches the platform work you listed", bounded: the
/// posting text behind it is untrusted. `None` when Vani read nothing.
pub fn fit_note(job: &Job, max_length: usize) -> Option<String> {
    todo!()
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
    todo!()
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
    todo!()
}

/// RFC 3339 with or without fractional seconds, as the browsers and the app write it.
pub(crate) fn parse_time(s: &str) -> Option<OffsetDateTime> {
    crate::jobs::rfc3339::parse(s)
}
