//! What the Pipeline tab's progress board draws, decided from one run.

use time::OffsetDateTime;

use crate::pipeline::PipelineStatusLastRun;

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
        todo!()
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
