//! What the Pipeline tab's progress board draws, decided from one run.

use time::OffsetDateTime;

use crate::home_overview;
use crate::pipeline::{
    PipelineStatus, PipelineStatusLastRun, PipelineStatusLastRunBoards as Boards,
    PipelineStatusLastRunBoardsItemOutcome as Outcome, PipelineStatusLastRunProgress as Progress,
    PipelineStatusLastRunState as State, plural,
};

/// The Pipeline progress board: the state mark, the four-step rail, the
/// fraction, the outcome bar and the count tiles. Views lay this out; they
/// do not decide which number is which. A count that was not reported is
/// `Unavailable`, never 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBoard {
    pub mark: PipelineBoardMark,
    pub steps: Vec<PipelineBoardStep>,
    pub stage_line: String,
    /// Set only while the run is going and the step has a real fraction.
    /// A stopped run keeps `place_caption` and does not draw this.
    pub fraction: Option<PipelineBoardFraction>,
    pub place_caption: String,
    pub segments: Vec<PipelineBoardSegment>,
    pub counts: Vec<PipelineBoardCount>,
    pub shows_counts: bool,
    pub current: Option<PipelineBoardBoardRow>,
    pub rows: Vec<PipelineBoardBoardRow>,
    /// Problems is the list's default when any recorded board was not read.
    pub problems_default: bool,
    pub footer: String,
    /// Said when the run stopped before each board was written down.
    /// An empty list is not "no boards", so this is empty then too.
    pub list_note: String,
    /// False when the snapshot could not be read: the mark stays, the rest does not.
    pub shows_visuals: bool,
    pub updated_at: Option<OffsetDateTime>,
    /// The ledger's size change. `None` unless both ends were recorded.
    pub ledger_line: Option<String>,
    /// Live concurrent board fetches ("6 boards in flight") or parallel triage
    /// workers ("4 parallel workers"), when more than one is active or ran.
    pub parallel_badge: Option<String>,
}

impl PipelineBoard {
    /// `None` when there is no run to draw (none recorded, or the record itself
    /// could not be read).
    pub fn present(run: &PipelineStatusLastRun) -> Option<PipelineBoard> {
        if !run.ok || matches!(run.state, State::Never | State::Unknown) {
            return None;
        }
        let ledger_line = home_overview::ledger_delta(run);
        if let Some(progress) = run.progress.as_ref().filter(|p| !p.ok) {
            let why = progress.reason.as_deref().unwrap_or("unreadable");
            return Some(PipelineBoard {
                mark: PipelineBoardMark {
                    symbol: "exclamationmark.triangle.fill".to_owned(),
                    title: "Live progress could not be read".to_owned(),
                    detail: PipelineStatus::bounded(why, 300),
                    tone: PipelineBoardMarkTone::Failed,
                },
                steps: Vec::new(),
                stage_line: String::new(),
                fraction: None,
                place_caption: String::new(),
                segments: Vec::new(),
                counts: Vec::new(),
                shows_counts: false,
                current: None,
                rows: Vec::new(),
                problems_default: false,
                footer: String::new(),
                list_note: String::new(),
                shows_visuals: false,
                updated_at: None,
                ledger_line,
                parallel_badge: None,
            });
        }
        // Readable from here on.
        let progress = run.progress.as_ref();
        let stage = progress.map_or("", |p| p.stage.as_str());
        let known = step_index(stage);
        let running = run.state == State::Running;
        let place = progress.and_then(place);
        let place_caption = place
            .as_ref()
            .map_or_else(String::new, |p| p.caption.clone());
        let fraction = place.filter(|_| running);
        let steps = steps(run, stage, known, fraction.is_some());
        let numbers = numbers(run, progress);
        let shows_counts = numbers.is_some();
        let (segments, counts) = numbers.unwrap_or_default();
        let rows = rows(run.boards.as_ref());
        let live_note = progress
            .filter(|_| running)
            .map(Progress::parallel_note)
            .filter(|note| !note.is_empty());
        let parallel_badge = live_note.or_else(|| {
            let workers = run.advance.as_ref()?.workers.filter(|w| *w > 1)?;
            Some(format!("{workers} parallel workers"))
        });
        Some(PipelineBoard {
            mark: mark(run.state, stage, known),
            steps,
            stage_line: progress
                .filter(|_| known.is_some())
                .map(Progress::headline)
                .unwrap_or_default(),
            fraction,
            place_caption,
            segments,
            counts,
            shows_counts,
            current: progress.filter(|_| running).and_then(current_board),
            problems_default: rows.iter().any(|r| r.problem),
            footer: footer(run.boards.as_ref()),
            list_note: list_note(run, shows_counts, &rows),
            rows,
            shows_visuals: true,
            updated_at: progress.and_then(|p| p.updated_at),
            ledger_line,
            parallel_badge,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBoardMark {
    pub symbol: String,
    pub title: String,
    pub detail: String,
    pub tone: PipelineBoardMarkTone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PipelineBoardMarkTone {
    Running,
    Succeeded,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBoardStep {
    pub kind: PipelineBoardStepKind,
    pub title: String,
    pub phase: PipelineBoardStepPhase,
    /// A spinner while this step is current and has no real fraction.
    /// A stopped run does not spin.
    pub spinner: bool,
}

impl PipelineBoardStep {
    pub fn id(&self) -> PipelineBoardStepKind {
        self.kind
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PipelineBoardStepKind {
    Start,
    Boards,
    Triage,
    Digest,
}

impl PipelineBoardStepKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Boards => "boards",
            Self::Triage => "triage",
            Self::Digest => "digest",
        }
    }
}

/// `Done` is a check. `Current` is the step in hand. `Failed` is
/// where a failed run stopped. `Later` is still ahead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PipelineBoardStepPhase {
    Done,
    Current,
    Later,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBoardFraction {
    pub done: i64,
    pub total: i64,
    pub caption: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBoardSegment {
    pub kind: PipelineBoardSegmentKind,
    pub count: i64,
    pub caption: String,
}

impl PipelineBoardSegment {
    pub fn id(&self) -> PipelineBoardSegmentKind {
        self.kind
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PipelineBoardSegmentKind {
    Scraped,
    Broken,
    Limited,
    Skipped,
    Left,
}

impl PipelineBoardSegmentKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Scraped => "scraped",
            Self::Broken => "broken",
            Self::Limited => "limited",
            Self::Skipped => "skipped",
            Self::Left => "left",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipelineBoardCountValue {
    Number(i64),
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBoardCount {
    pub id: String,
    pub title: String,
    pub symbol: String,
    pub value: PipelineBoardCountValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBoardBoardRow {
    pub id: String,
    pub symbol: String,
    pub title: String,
    pub token: String,
    pub listed: PipelineBoardCountValue,
    pub added: PipelineBoardCountValue,
    pub note: String,
    pub problem: bool,
}

// MARK: - Mark

/// The mark of a run whose live progress is absent or readable.
fn mark(state: State, stage: &str, known: Option<usize>) -> PipelineBoardMark {
    use PipelineBoardMarkTone as Tone;
    let mark = |symbol: &str, title: &str, detail: &str, tone| PipelineBoardMark {
        symbol: symbol.to_owned(),
        title: title.to_owned(),
        detail: detail.to_owned(),
        tone,
    };
    match state {
        State::Running => {
            let title = if known.is_none() && !stage.is_empty() {
                PipelineStatus::bounded(stage, 80)
            } else {
                "Running".to_owned()
            };
            mark("arrow.triangle.2.circlepath", &title, "", Tone::Running)
        }
        State::Ok => mark("checkmark.circle.fill", "Succeeded", "", Tone::Succeeded),
        State::Cancelled => mark("stop.circle.fill", "Cancelled", "", Tone::Cancelled),
        State::Failed => mark("xmark.octagon.fill", "Failed", "", Tone::Failed),
        State::Interrupted => mark(
            "xmark.octagon.fill",
            "Did not finish",
            "The process is gone: a crash, a shutdown, or a kill.",
            Tone::Failed,
        ),
        State::Never | State::Unknown => mark("questionmark.circle", "Unknown", "", Tone::Failed),
    }
}

// MARK: - Rail

const RAIL: [(PipelineBoardStepKind, &str, &[&str]); 4] = [
    (
        PipelineBoardStepKind::Start,
        "Start",
        &["starting", "preparing", "inbox"],
    ),
    (PipelineBoardStepKind::Boards, "Boards", &["listing"]),
    (
        PipelineBoardStepKind::Triage,
        "Triage",
        &[
            "near_dup",
            "exclusions",
            "logos",
            "warm",
            "advance",
            "backfill",
        ],
    ),
    (PipelineBoardStepKind::Digest, "Digest", &["digest"]),
];

fn step_index(stage: &str) -> Option<usize> {
    RAIL.iter()
        .position(|(_, _, stages)| stages.contains(&stage))
}

/// Where a finished run stopped, from what the record kept. Digest is the
/// record's stage. A pipeline failure is triage when a triage stage left
/// a report, boards when the listing did, and start otherwise.
fn stop_index(run: &PipelineStatusLastRun) -> usize {
    if run.stage.as_deref() == Some("digest") {
        3
    } else if run.advance.is_some()
        || run.near_dup.is_some()
        || run.exclusions.is_some()
        || run.logos.is_some()
        || run.semantic_pre.is_some()
    {
        2
    } else if run.boards.is_some() {
        1
    } else {
        0
    }
}

fn steps(
    run: &PipelineStatusLastRun,
    stage: &str,
    known: Option<usize>,
    has_fraction: bool,
) -> Vec<PipelineBoardStep> {
    use PipelineBoardStepPhase as Phase;
    let current = match run.state {
        State::Failed | State::Cancelled => known.or_else(|| Some(stop_index(run))),
        State::Interrupted => known,
        State::Running => known.or_else(|| stage.is_empty().then_some(0)),
        State::Ok | State::Never | State::Unknown => None,
    };
    RAIL.iter()
        .enumerate()
        .map(|(index, (kind, title, _))| {
            let phase = match current {
                _ if run.state == State::Ok => Phase::Done,
                Some(current) if index < current => Phase::Done,
                Some(current) if index == current && run.state == State::Failed => Phase::Failed,
                Some(current) if index == current => Phase::Current,
                _ => Phase::Later,
            };
            PipelineBoardStep {
                kind: *kind,
                title: (*title).to_owned(),
                phase,
                spinner: run.state == State::Running && phase == Phase::Current && !has_fraction,
            }
        })
        .collect()
}

// MARK: - Fraction

/// How far the stage in hand has got, when it is a real fraction.
fn place(progress: &Progress) -> Option<PipelineBoardFraction> {
    let (done, total, word) = match progress.stage.as_str() {
        "listing" => (progress.index, progress.total, "board "),
        "advance" => (progress.attempted, progress.limit, ""),
        _ => return None,
    };
    (1..=total).contains(&done).then(|| PipelineBoardFraction {
        done,
        total,
        caption: format!("{word}{done} of {total}"),
    })
}

// MARK: - Counts

type Numbers = (Vec<PipelineBoardSegment>, Vec<PipelineBoardCount>);

/// `None` when nothing has been listed to count.
fn numbers(run: &PipelineStatusLastRun, progress: Option<&Progress>) -> Option<Numbers> {
    if let Some(b) = &run.boards {
        let limited_part = b.rate_limited.max(0).min(b.failed.max(0));
        return Some((
            segments(
                b.configured,
                b.read,
                b.failed.saturating_sub(limited_part),
                b.rate_limited,
                b.skipped,
                b.not_reached,
            ),
            tiles(
                count(b.read),
                count(b.not_reached),
                count(b.listed),
                reported(b.added),
            ),
        ));
    }
    let p = progress.filter(|p| reports_listing(p))?;
    let left = (p.total >= p.done).then(|| p.total.saturating_sub(p.done));
    Some((
        segments(
            p.total,
            p.read,
            p.failed.saturating_sub(p.rate_limited),
            p.rate_limited,
            p.skipped,
            left.unwrap_or(0),
        ),
        tiles(
            count(p.read),
            reported(left),
            count(p.listed),
            reported(p.added),
        ),
    ))
}

/// Listing, and every later stage that carries listing totals. Before
/// listing there is nothing to tile.
fn reports_listing(p: &Progress) -> bool {
    step_index(&p.stage).is_some_and(|step| step > 0)
        && (p.added.is_some()
            || [p.total, p.done, p.read, p.listed, p.failed]
                .iter()
                .any(|n| *n > 0))
}

fn count(n: i64) -> PipelineBoardCountValue {
    if n < 0 {
        PipelineBoardCountValue::Unavailable
    } else {
        PipelineBoardCountValue::Number(n)
    }
}

/// `count`, for a number that may not have been reported.
fn reported(n: Option<i64>) -> PipelineBoardCountValue {
    n.map_or(PipelineBoardCountValue::Unavailable, count)
}

fn tiles(
    scraped: PipelineBoardCountValue,
    left: PipelineBoardCountValue,
    listed: PipelineBoardCountValue,
    added: PipelineBoardCountValue,
) -> Vec<PipelineBoardCount> {
    [
        ("scraped", "Scraped", "doc.text.magnifyingglass", scraped),
        ("left", "Left", "hourglass", left),
        ("listed", "Listed", "list.bullet", listed),
        ("added", "Added", "plus.circle", added),
    ]
    .into_iter()
    .map(|(id, title, symbol, value)| PipelineBoardCount {
        id: id.to_owned(),
        title: title.to_owned(),
        symbol: symbol.to_owned(),
        value,
    })
    .collect()
}

/// Drawn only when the total is known and above zero. A zero segment is
/// left out, so its caption is not a second row of tiles. Rate-limited is
/// its own segment; it is not added on top of failed.
fn segments(
    total: i64,
    scraped: i64,
    broken: i64,
    limited: i64,
    skipped: i64,
    left: i64,
) -> Vec<PipelineBoardSegment> {
    use PipelineBoardSegmentKind as Kind;
    if total <= 0 {
        return Vec::new();
    }
    [
        (Kind::Scraped, scraped, "scraped"),
        (Kind::Broken, broken, "broken"),
        (Kind::Limited, limited, "rate-limited"),
        (Kind::Skipped, skipped, "skipped"),
        (Kind::Left, left, "left"),
    ]
    .into_iter()
    .filter(|(_, n, _)| *n > 0)
    .map(|(kind, count, word)| PipelineBoardSegment {
        kind,
        count,
        caption: format!("{count} {word}"),
    })
    .collect()
}

// MARK: - Boards

fn current_board(p: &Progress) -> Option<PipelineBoardBoardRow> {
    if p.stage != "listing" || p.index <= 0 {
        return None;
    }
    let title = if p.company.is_empty() {
        "A board"
    } else {
        &p.company
    };
    let symbol = if p.phase == "done" {
        outcome_symbol(&p.outcome)
    } else {
        "arrow.down.circle"
    };
    Some(PipelineBoardBoardRow {
        id: "current".to_owned(),
        symbol: symbol.to_owned(),
        title: PipelineStatus::bounded(title, 120),
        token: p.portal_id(),
        listed: PipelineBoardCountValue::Unavailable,
        added: PipelineBoardCountValue::Unavailable,
        note: p.phase_note(),
        problem: false,
    })
}

fn rows(boards: Option<&Boards>) -> Vec<PipelineBoardBoardRow> {
    let items = boards.map_or(&[][..], |b| &b.items);
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let company = item.company.as_deref().unwrap_or_default().trim();
            let token = if item.token.is_empty() {
                item.ats.clone()
            } else {
                format!("{}:{}", item.ats, item.token)
            };
            let read = item.outcome == Outcome::Read;
            let symbol = outcome_symbol(match item.outcome {
                Outcome::Read => "read",
                Outcome::Failed => "failed",
                Outcome::RateLimited => "rate_limited",
                Outcome::Skipped => "skipped",
                Outcome::Unknown(_) => "unknown",
            });
            PipelineBoardBoardRow {
                id: format!("{index}-{token}"),
                symbol: symbol.to_owned(),
                title: PipelineStatus::bounded(
                    if company.is_empty() { &token } else { company },
                    120,
                ),
                token: if company.is_empty() {
                    String::new()
                } else {
                    token
                },
                listed: reported(item.listed),
                added: reported(read.then(|| item.reconcile_new.unwrap_or(0))),
                note: String::new(),
                problem: !read,
            }
        })
        .collect()
}

fn outcome_symbol(outcome: &str) -> &'static str {
    match outcome {
        "read" => "checkmark.circle.fill",
        "failed" => "xmark.circle.fill",
        "rate_limited" => "exclamationmark.triangle.fill",
        "skipped" => "minus.circle.fill",
        _ => "questionmark.circle",
    }
}

fn footer(boards: Option<&Boards>) -> String {
    let Some(b) = boards else {
        return String::new();
    };
    let unrecorded = (b.unrecorded > 0).then(|| {
        format!(
            "{} board{} not recorded",
            b.unrecorded,
            plural(b.unrecorded)
        )
    });
    [b.more_note(b.items.len()), unrecorded]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn list_note(
    run: &PipelineStatusLastRun,
    showing_counts: bool,
    rows: &[PipelineBoardBoardRow],
) -> String {
    if showing_counts && rows.is_empty() && run.state != State::Running && run.boards.is_none() {
        "The boards read before this run stopped were not written down.".to_owned()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests;
