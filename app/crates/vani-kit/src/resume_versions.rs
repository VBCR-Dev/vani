//! The Studio's redraft form, versions list, comparison and coverage view, as pure data: what to ask vani for,
//! and how its replies read in words. No window, no vani. Go owns every rule; what is checked here only lets
//! the sheet say so before a round trip, and only for what Go certainly refuses.

use std::collections::HashSet;

use time::OffsetDateTime;

use crate::resume_edit::ResumePool;
use crate::resume_studio::{ResumeBulletRef, ResumeJSON, ResumeVersion};
use crate::resume_studio_replies::{ResumeCoverage, ResumeDiff, ResumeRedraft};

// MARK: - Redraft rules

// The instruction and the names of a redraft, held to the bounds Go holds them to
// (internal/rkbresume/redraft.go: 500 characters, one printable line; a name is at most 120 characters;
// at most 16 locks). The phone and email screen is Go's alone: its refusal is shown as it comes.
pub const MAX_INSTRUCTION: usize = 500;
pub const MAX_NAME: usize = 120;
pub const MAX_LOCKS: usize = 16;

/// The characters Go counts: the trimmed text's Unicode scalars (`utf8.RuneCountInString` after `TrimSpace`).
pub fn instruction_count(text: &str) -> usize {
    text.trim().chars().count()
}

/// "62 / 500".
pub fn counter(text: &str) -> String {
    format!("{} / {MAX_INSTRUCTION}", instruction_count(text))
}

/// Why the instruction cannot be sent, or none. Whitespace only is no instruction (it is not sent).
pub fn instruction_problem(text: &str) -> Option<String> {
    todo!()
}

/// Why a scope or a lock name cannot be sent, or none.
pub fn name_problem(what: &str, name: &str) -> Option<String> {
    todo!()
}

pub fn names_problem(scope: Option<&str>, lock: &[String]) -> Option<String> {
    todo!()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRedraftTargetsEntry {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRedraftTargetsSection {
    pub title: String,
    pub entries: Vec<ResumeRedraftTargetsEntry>,
}

impl ResumeRedraftTargetsSection {
    pub fn id(&self) -> &str {
        &self.title
    }
}

/// What a redraft may be scoped to or lock, from the shown version and the pool: the sections the model fills
/// (the pool's section titles, so a lines or education section is not offered) and the entries on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRedraftTargets {
    pub sections: Vec<ResumeRedraftTargetsSection>,
}

impl ResumeRedraftTargets {
    /// None without a pool or a readable selection: what the model fills is then not known, and a redraft is not offered.
    pub fn of(selection: Option<&ResumeJSON>, pool: Option<&ResumePool>) -> Option<Self> {
        todo!()
    }

    /// The title of the section that has entry `id`.
    pub fn section_containing_entry(&self, id: &str) -> Option<&str> {
        self.sections.iter().find(|s| s.entries.iter().any(|e| e.id == id)).map(|s| s.title.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum ResumeRedraftFormScope {
    #[default]
    Whole,
    Section(String),
    Entry(String),
}

/// The redraft sheet's fields. `request` is what is sent; `problems` is what stops it before a round trip.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumeRedraftForm {
    pub scope: ResumeRedraftFormScope,
    pub locked: HashSet<String>,
    pub instruction: String,
}

impl ResumeRedraftForm {
    pub fn new(scope: ResumeRedraftFormScope, locked: HashSet<String>, instruction: impl Into<String>) -> Self {
        Self { scope, locked, instruction: instruction.into() }
    }

    /// The section the scope is in, when there is a scope.
    pub fn scoped_section(&self, targets: &ResumeRedraftTargets) -> Option<String> {
        match &self.scope {
            ResumeRedraftFormScope::Whole => None,
            ResumeRedraftFormScope::Section(t) => Some(t.clone()),
            ResumeRedraftFormScope::Entry(id) => targets.section_containing_entry(id).map(str::to_owned),
        }
    }

    /// A scoped section is the one being re-picked: it cannot also be kept.
    pub fn is_lockable(&self, title: &str, targets: &ResumeRedraftTargets) -> bool {
        self.scoped_section(targets).as_deref() != Some(title)
    }

    /// The locks that are sent: in the page's order, without the scoped section.
    pub fn effective_locks(&self, targets: &ResumeRedraftTargets) -> Vec<String> {
        todo!()
    }

    pub fn request(&self, version: i64, targets: &ResumeRedraftTargets) -> ResumeRedraft {
        todo!()
    }

    /// Why the redraft cannot be asked for yet, each in a sentence.
    pub fn problems(&self, targets: &ResumeRedraftTargets) -> Vec<String> {
        todo!()
    }
}

// MARK: - Versions

/// One line of the versions list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeVersionRow {
    pub version: i64,
    /// "v3 · tailored · 2 pages".
    pub title: String,
    pub created: OffsetDateTime,
    /// "current", "in use".
    pub badges: Vec<String>,
    /// The version it was made from, 0 for none.
    pub parent: i64,
    /// "re-picked only GPU Systems · kept Summary, Experience"; none when it kept nothing.
    pub kept: Option<String>,
    pub instruction: Option<ResumeInstructionLine>,
}

impl ResumeVersionRow {
    pub fn id(&self) -> i64 {
        self.version
    }
}

/// The instruction a version shows: its own, or, for a page no model shaped (an edit or a revalidation), the one
/// of the version it came from, said as "from v3: ...". Never invented: a version that was asked with none shows none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeInstructionLine {
    pub text: String,
    /// The version the instruction was given to, when it is not this one.
    pub from: Option<i64>,
}

impl ResumeInstructionLine {
    /// "prefer the tracing work" or "from v3: prefer the tracing work".
    pub fn display(&self) -> String {
        match self.from {
            Some(v) => format!("from v{v}: {}", self.text),
            None => self.text.clone(),
        }
    }
}

/// A version no model shaped: its page is the owner's edit or a revalidation of another's, so it keeps no
/// instruction, scope or lock of its own (docs/RUNTIME.md).
pub(crate) fn is_derived(source: &str) -> bool {
    source == "edited" || source == "revalidated"
}

/// `v`'s instruction: its own, else for a derived page the nearest ancestor's (named). Bounded by the list.
pub fn instruction(v: &ResumeVersion, all: &[ResumeVersion]) -> Option<ResumeInstructionLine> {
    todo!()
}

/// "re-picked only GPU Systems · kept Summary, Experience", none when nothing was kept.
pub fn kept_line(scope: Option<&str>, lock: &[String]) -> Option<String> {
    todo!()
}

/// The versions, newest first.
pub fn rows(versions: &[ResumeVersion]) -> Vec<ResumeVersionRow> {
    todo!()
}

/// The versions a version can be compared with: every other one, newest first.
pub fn comparable(version: i64, versions: &[ResumeVersion]) -> Vec<i64> {
    let mut out: Vec<i64> = versions.iter().map(|v| v.version).filter(|n| *n != version).collect();
    out.sort_unstable_by(|a, b| b.cmp(a));
    out
}

// MARK: - Comparison

/// A bullet in a comparison: its text from the pool when the pool offers it, its id otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDiffBullet {
    pub id: String,
    /// The wording the pool offers now; none when it does not (the id is then all there is).
    pub text: Option<String>,
    /// "Experience · ML Engineer · #2".
    pub place: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDiffMoved {
    pub id: String,
    pub text: Option<String>,
    /// "Projects · Project A · #1 → Open Source · Project B · #3".
    pub change: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDiffView {
    pub title: String,
    /// One line a reader can stop at.
    pub headline: String,
    /// How each side was made: "v2 · edited by hand", "v5 · tailored · re-picked only ... · from v3: ...".
    pub from_line: String,
    pub to_line: String,
    pub same: bool,
    pub added: Vec<ResumeDiffBullet>,
    pub removed: Vec<ResumeDiffBullet>,
    pub moved: Vec<ResumeDiffMoved>,
    /// "ML Engineer · Title: (no override) → Principal Engineer".
    pub overrides: Vec<String>,
    /// "Summary, Experience, Open Source → Summary, Open Source, Experience".
    pub section_order: Option<String>,
    pub keywords_added: Vec<String>,
    pub keywords_removed: Vec<String>,
}

/// Swift's `ResumeDiffPresentation.make`.
pub fn make_diff(d: &ResumeDiff, pool: Option<&ResumePool>, versions: &[ResumeVersion]) -> ResumeDiffView {
    todo!()
}

// MARK: - Coverage

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeCoverageHitRowBullet {
    pub id: String,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeCoverageHitRow {
    pub term: String,
    pub count: i64,
    /// The bullets that cover it, at most 40 (`count` says how many in all).
    pub bullets: Vec<ResumeCoverageHitRowBullet>,
}

impl ResumeCoverageHitRow {
    pub fn id(&self) -> &str {
        &self.term
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeCoverageView {
    pub headline: String,
    /// What was measured: "v3 as saved: your unsaved edits are not counted.", or the base selection.
    pub scope_line: String,
    pub source_line: String,
    /// Notes that change how to read the numbers: the posting's keywords could not be read, terms past the cap.
    pub notes: Vec<String>,
    pub hits: Vec<ResumeCoverageHitRow>,
    /// Missed, but a swap could fix it.
    pub swappable: Vec<String>,
    /// Missed, and no eligible bullet says it: the bank lacks it.
    pub uncovered: Vec<String>,
    pub unjudged: Vec<String>,
    pub unresolved: Vec<String>,
    pub gap_missing: Vec<String>,
}

/// Swift's `ResumeCoveragePresentation.make`.
pub fn make_coverage(c: &ResumeCoverage, pool: Option<&ResumePool>, dirty: bool) -> ResumeCoverageView {
    todo!()
}

/// Whose terms were judged, in words.
pub fn source_line(source: &str) -> String {
    todo!()
}

// MARK: - Orphan last lines

/// The bullets rkb's fit report named with an orphan last line. They are not a structured field of the
/// version: vani writes them into a note as `... (orphan b1, orphan b2, long b3)` (cmd, internal/rkbresume
/// `fitIDs`, at most 8 of each kind), so they are read back from the note text and only ids that are on the
/// page count. A note that names more than 8 is cut by vani, so this can miss some, never invent one.
///
/// Swift's `ResumeOrphans.ids`.
pub fn orphan_ids(notes: &[String], bullets: &[ResumeBulletRef]) -> HashSet<String> {
    todo!()
}

/// What the owner is told on the bullet. Swift's `ResumeOrphans.words`.
pub const ORPHAN_WORDS: &str = "ends with a one-word line";

// MARK: - Quitting with unsaved edits

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeQuitPrompt {
    pub title: String,
    pub message: String,
    pub quit: String,
    pub stay: String,
}

/// What to ask when the app is asked to quit: none when no Studio window holds unsaved edits. One question
/// for all of them, naming the jobs. Swift's `ResumeQuit.prompt`.
pub fn quit_prompt(jobs: &[String]) -> Option<ResumeQuitPrompt> {
    todo!()
}
