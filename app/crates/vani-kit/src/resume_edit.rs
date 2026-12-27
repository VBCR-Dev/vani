//! The Resume Studio editor's data, as pure types so the rules are tested without a window or a vani.
//!
//! ```text
//! ResumePool    what `jobs resume show` says the owner may place (its `pool`)
//! ResumeDraft   the owner's working copy of a version's `selection`: sections, entries, bullets, overrides
//! ResumeDraft::issues(pool)   the page-safety rules that are cheap to check here; the row they name is marked
//! ResumeDraft::edit_json()    the draft in the shape `jobs resume render` reads on stdin
//! ```
//!
//! Go owns every rule (internal/rkbresume: checkSafe, checkOverrides, continuations.check); what is
//! checked here only lets the editor mark a row before a round trip. A rule this file cannot check
//! (a family of two framings of one piece of work, a bullet whose figure the validator does not back) is Go's
//! to refuse, and its refusal is shown as it comes. Which sections reorder and where a heading may stay bare
//! are Go's too, and the pool says them (`reorderable_sections`, `headings`): nothing here infers them.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use serde::Serialize;

use crate::resume_studio::ResumeJSON;

// MARK: - Pool

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumePoolFigureKind {
    Impact,
    Count,
    None,
}

impl ResumePoolFigureKind {
    pub fn from_raw_value(s: &str) -> Option<Self> {
        match s {
            "impact" => Some(Self::Impact),
            "count" => Some(Self::Count),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Impact => "impact",
            Self::Count => "count",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePoolBullet {
    pub id: String,
    pub text: String,
    pub text_hash: String,
    /// The bullet this one must directly follow, under the same entry.
    pub follows: Option<String>,
    /// How rkb classifies the bullet's figures (`impact`, `count`, or `none`), when the pool reports it.
    pub figure_kind: Option<ResumePoolFigureKind>,
    /// Whether the bank explicitly permits this bullet to carry no figure (`unquantified_ok`).
    pub unquantified_ok: bool,
}

impl ResumePoolBullet {
    pub fn new(
        id: impl Into<String>,
        text: impl Into<String>,
        text_hash: impl Into<String>,
        follows: Option<String>,
        figure_kind: Option<ResumePoolFigureKind>,
        unquantified_ok: bool,
    ) -> Self {
        Self { id: id.into(), text: text.into(), text_hash: text_hash.into(), follows, figure_kind, unquantified_ok }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePoolEntry {
    pub id: String,
    pub title: String,
    pub org: String,
    pub dates: String,
    /// The titles of the sections it may be placed in.
    pub sections: Vec<String>,
    pub bullets: Vec<ResumePoolBullet>,
}

/// A place an entry may stay on the page with no bullets: every job, and an entry in a section whose base
/// lists it bare (`keepsHeading`, the rule a build applies).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResumePoolHeading {
    pub section: String,
    pub entry: String,
}

/// What the owner may place: the eligible bullets by entry and where an entry may go (`show`'s `pool`,
/// rkbresume.PoolView). Built only from a reply that has the whole shape: a pool this app cannot read is
/// no pool, never an empty one.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumePool {
    pub summary: Vec<ResumePoolBullet>,
    pub summary_sections: Vec<String>,
    pub entries: Vec<ResumePoolEntry>,
    /// The base selection's choice in the edit shape: "Reset to base" and a job's first draft.
    pub base: Option<ResumeJSON>,
    /// Bullet id -> the bullet it continues, over every entry and the summary.
    pub follows: HashMap<String, String>,
    /// The sections whose order may change: the base's run of project sections (`reorderable_sections`). Go
    /// ignores the order of any other section, so none is offered.
    pub reorderable_sections: HashSet<String>,
    /// The same sections, in the base's order.
    pub reorderable_order: Vec<String>,
    /// Where an entry may stay as a heading with no bullets (`headings`). Go refuses it anywhere else.
    pub headings: HashSet<ResumePoolHeading>,
}

impl ResumePool {
    /// A pool needs `reorderable_sections` and `headings` as well as its bullets and entries: a pool from a vani
    /// that does not say which sections reorder or where a heading may stay is no pool, never one that guesses.
    pub fn new(json: Option<&ResumeJSON>) -> Option<Self> {
        todo!()
    }

    pub fn entry(&self, id: &str) -> Option<&ResumePoolEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Whether `entry` may stay in `section` with no bullets, as the pool says.
    pub fn may_stay_as_heading(&self, entry: &str, section: &str) -> bool {
        self.headings.contains(&ResumePoolHeading { section: section.into(), entry: entry.into() })
    }

    /// The wording of a pool bullet by id (the summary or any entry), none when the pool does not offer it.
    pub fn bullet_text(&self, id: &str) -> Option<&str> {
        self.summary.iter().chain(self.entries.iter().flat_map(|e| &e.bullets)).find(|b| b.id == id).map(|b| b.text.as_str())
    }

    /// Every section title the pool can fill, summary first, in the order the pool lists them.
    pub fn section_titles(&self) -> Vec<String> {
        todo!()
    }

    /// The pool bullet `id` of `place`, wherever it is listed.
    pub fn bullet(&self, id: &str, place: &ResumeDraftPlace) -> Option<&ResumePoolBullet> {
        match place {
            ResumeDraftPlace::Summary(_) => self.summary.iter().find(|b| b.id == id),
            ResumeDraftPlace::Entry(e) => self.entry(e)?.bullets.iter().find(|b| b.id == id),
        }
    }

    /// Whether every bullet in the pool carries rkb figure metadata and holds unquantified bullets to `unquantified_ok`.
    pub fn enforces_figure_shares(&self) -> bool {
        todo!()
    }
}

// MARK: - Overrides

/// The five fields of an entry an owner's edit may override (rkb's own selection keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResumeOverrideField {
    Title,
    Org,
    Stack,
    Lead,
    Dates,
}

impl ResumeOverrideField {
    /// Swift's `allCases`, in its order.
    pub const ALL_CASES: [Self; 5] = [Self::Title, Self::Org, Self::Stack, Self::Lead, Self::Dates];

    pub fn from_raw_value(s: &str) -> Option<Self> {
        Self::ALL_CASES.into_iter().find(|f| f.raw_value() == s)
    }

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Org => "org",
            Self::Stack => "stack",
            Self::Lead => "lead",
            Self::Dates => "dates",
        }
    }

    /// Runes (Go counts `utf8.RuneCountInString`): title, org, stack 120; lead 300; dates 40.
    pub fn limit(self) -> usize {
        match self {
            Self::Title | Self::Org | Self::Stack => 120,
            Self::Lead => 300,
            Self::Dates => 40,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Org => "Organization",
            Self::Stack => "Stack",
            Self::Lead => "Lead line",
            Self::Dates => "Dates",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumeOverrides {
    pub title: String,
    pub org: String,
    pub stack: String,
    pub lead: String,
    pub dates: String,
}

impl ResumeOverrides {
    pub fn is_empty(&self) -> bool {
        ResumeOverrideField::ALL_CASES.into_iter().all(|f| self.get(f).is_empty())
    }

    pub fn get(&self, field: ResumeOverrideField) -> &str {
        match field {
            ResumeOverrideField::Title => &self.title,
            ResumeOverrideField::Org => &self.org,
            ResumeOverrideField::Stack => &self.stack,
            ResumeOverrideField::Lead => &self.lead,
            ResumeOverrideField::Dates => &self.dates,
        }
    }

    pub fn set(&mut self, field: ResumeOverrideField, value: impl Into<String>) {
        let slot = match field {
            ResumeOverrideField::Title => &mut self.title,
            ResumeOverrideField::Org => &mut self.org,
            ResumeOverrideField::Stack => &mut self.stack,
            ResumeOverrideField::Lead => &mut self.lead,
            ResumeOverrideField::Dates => &mut self.dates,
        };
        *slot = value.into();
    }
}

pub(crate) const FORBIDDEN: [&str; 7] = ["{{", "}}", "](", "*", "`", "<", ">"];

/// `checkOverride` (internal/rkbresume/overrides.go) for one field: one plain printable line of the field's
/// length. None is fine (an empty field overrides nothing, and a lead of exactly "-" suppresses the lead).
///
/// Swift's `ResumeOverrideRules.problem`.
pub fn override_problem(field: ResumeOverrideField, value: &str) -> Option<String> {
    todo!()
}

/// Go's `unicode.IsPrint`: a letter, mark, number, punctuation or symbol, or the ASCII space.
pub(crate) fn is_printable(c: char) -> bool {
    todo!()
}

/// General category L: not `char::is_alphabetic`, which also takes letter numbers and some marks.
pub(crate) fn is_letter(c: char) -> bool {
    todo!()
}

/// General category N.
pub(crate) fn is_number(c: char) -> bool {
    todo!()
}

/// General category Nd.
pub(crate) fn is_decimal_number(c: char) -> bool {
    todo!()
}

pub(crate) fn is_dates_scalar(c: char) -> bool {
    is_letter(c) || is_decimal_number(c) || " –-/,.".contains(c)
}

// MARK: - Draft

/// Where a bullet sits: a summary section, or an entry (an entry is on a page once, so its id is its place).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResumeDraftPlace {
    Summary(String),
    Entry(String),
}

/// A bullet in an entry or the summary. A row that is not `included` stays in its place, dimmed, so
/// turning it back on keeps its position; it is not written into the edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDraftBulletRow {
    pub id: String,
    pub included: bool,
}

impl ResumeDraftBulletRow {
    /// Swift's `included` defaults to true.
    pub fn new(id: impl Into<String>, included: bool) -> Self {
        Self { id: id.into(), included }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDraftEntryRow {
    pub id: String,
    pub bullets: Vec<ResumeDraftBulletRow>,
    pub overrides: ResumeOverrides,
}

impl ResumeDraftEntryRow {
    pub fn new(id: impl Into<String>, bullets: Vec<ResumeDraftBulletRow>, overrides: ResumeOverrides) -> Self {
        Self { id: id.into(), bullets, overrides }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeDraftKind {
    /// The summary: bullets only.
    Bullets,
    /// Entries, each with bullets.
    Entries,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDraftSection {
    pub title: String,
    pub kind: ResumeDraftKind,
    pub bullets: Vec<ResumeDraftBulletRow>,
    pub entries: Vec<ResumeDraftEntryRow>,
    /// The section was in the selection the draft was made from, so it is written even when emptied:
    /// Go keeps a listed section's place (a section the owner never touched stays off the page).
    pub listed: bool,
}

impl ResumeDraftSection {
    /// Swift's `listed` defaults to true.
    pub fn new(
        title: impl Into<String>,
        kind: ResumeDraftKind,
        bullets: Vec<ResumeDraftBulletRow>,
        entries: Vec<ResumeDraftEntryRow>,
        listed: bool,
    ) -> Self {
        Self { title: title.into(), kind, bullets, entries, listed }
    }

    pub fn id(&self) -> &str {
        &self.title
    }

    /// Nothing is on the page under this heading.
    pub fn is_empty(&self) -> bool {
        match self.kind {
            ResumeDraftKind::Bullets => !self.bullets.iter().any(|b| b.included),
            ResumeDraftKind::Entries => self.entries.is_empty(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResumeDraftIssueTarget {
    Page,
    Section(String),
    Entry(String),
    Bullet(String),
    Override { entry: String, field: ResumeOverrideField },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDraftIssue {
    pub target: ResumeDraftIssueTarget,
    pub message: String,
    /// False for a rule this file can only approximate: it is shown, and Go decides.
    pub blocking: bool,
}

impl ResumeDraftIssue {
    /// Swift's `blocking` defaults to true.
    pub fn new(target: ResumeDraftIssueTarget, message: impl Into<String>, blocking: bool) -> Self {
        Self { target, message: message.into(), blocking }
    }

    pub fn id(&self) -> String {
        format!("{:?}|{}", self.target, self.message)
    }
}

/// The owner's working copy of a version: what the outline shows and what Preview and Fit send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeDraft {
    pub sections: Vec<ResumeDraftSection>,
    /// `jd_keywords` of the selection the draft was made from, passed through as they were (never invented).
    pub keywords: Vec<String>,
}

impl ResumeDraft {
    pub fn new(sections: Vec<ResumeDraftSection>, keywords: Vec<String>) -> Self {
        Self { sections, keywords }
    }

    // MARK: Reading a selection

    /// The draft of an edit-shape selection (a version's `selection`, or the pool's `base`). With a pool,
    /// the sections it can fill that the selection leaves out follow the listed ones, empty, so an entry
    /// can be added to them; without one the draft has only what the selection lists. None when the value
    /// is not a selection (no `sections` list).
    pub fn parse(selection: Option<&ResumeJSON>, pool: Option<&ResumePool>) -> Option<Self> {
        todo!()
    }

    // MARK: Lookup

    pub fn section(&self, title: &str) -> Option<&ResumeDraftSection> {
        self.sections.iter().find(|s| s.title == title)
    }

    /// The section an entry is under.
    pub fn section_title(&self, entry_id: &str) -> Option<&str> {
        self.sections.iter().find(|s| s.entries.iter().any(|e| e.id == entry_id)).map(|s| s.title.as_str())
    }

    pub fn entry(&self, id: &str) -> Option<&ResumeDraftEntryRow> {
        self.sections.iter().flat_map(|s| &s.entries).find(|e| e.id == id)
    }

    pub fn rows(&self, place: &ResumeDraftPlace) -> Option<&[ResumeDraftBulletRow]> {
        match place {
            ResumeDraftPlace::Summary(title) => {
                self.section(title).filter(|s| s.kind == ResumeDraftKind::Bullets).map(|s| s.bullets.as_slice())
            }
            ResumeDraftPlace::Entry(id) => self.entry(id).map(|e| e.bullets.as_slice()),
        }
    }

    /// Every bullet id on the page (included rows only).
    pub fn included_bullet_ids(&self) -> Vec<String> {
        todo!()
    }

    // MARK: Groups (a lead and the continuations that must stay directly after it)

    /// Row ranges, each a bullet with the continuations attached to it. Moving or switching off a lead
    /// acts on its whole group.
    pub fn groups(rows: &[ResumeDraftBulletRow], follows: &HashMap<String, String>) -> Vec<Range<usize>> {
        todo!()
    }

    // MARK: Editing

    /// Switch a bullet on or off. Switching a lead off switches off the continuations after it; switching a
    /// continuation on needs its lead on. Returns why when it refuses.
    pub fn set_included(&mut self, id: &str, on: bool, place: &ResumeDraftPlace, pool: &ResumePool) -> Option<String> {
        todo!()
    }

    /// Move a group within its place: `from` and `to_offset` are group indices, the destination in the
    /// coordinates of the list before the move (as SwiftUI's `onMove` gives them).
    pub fn move_group(&mut self, place: &ResumeDraftPlace, from: usize, to_offset: usize, pool: &ResumePool) {
        todo!()
    }

    /// Put a pool bullet on the page under `place`. A bullet already switched off is switched on; a
    /// continuation goes directly after its lead, which must be on. Returns why when it refuses.
    pub fn add_bullet(&mut self, id: &str, place: &ResumeDraftPlace, pool: &ResumePool) -> Option<String> {
        todo!()
    }

    /// Replace a bullet (and the continuations attached to it) with another pool bullet, in the same spot.
    /// Returns why when it refuses.
    pub fn swap_bullet(&mut self, old: &str, new: &str, place: &ResumeDraftPlace, pool: &ResumePool) -> Option<String> {
        todo!()
    }

    /// Put a pool entry in a section, with its first bullet that is not a continuation (an entry with no
    /// bullet is only allowed for a job). Returns why when it refuses.
    pub fn add_entry(&mut self, id: &str, title: &str, pool: &ResumePool) -> Option<String> {
        todo!()
    }

    pub fn remove_entry(&mut self, id: &str) {
        for s in &mut self.sections {
            s.entries.retain(|e| e.id != id);
        }
    }

    /// Whether `move_entry` would move the entry within its section.
    pub fn can_move_entry(&self, id: &str, delta: i64) -> bool {
        todo!()
    }

    /// Move an entry one step up or down in its section.
    pub fn move_entry(&mut self, id: &str, delta: i64) {
        todo!()
    }

    /// Whether `move_section` would move the section among the reorderable ones.
    pub fn can_move_section(&self, title: &str, delta: i64, movable: &HashSet<String>) -> bool {
        todo!()
    }

    /// Move a section past the next reorderable one above or below it.
    pub fn move_section(&mut self, title: &str, delta: i64, movable: &HashSet<String>) {
        todo!()
    }

    pub fn set_override(&mut self, field: ResumeOverrideField, value: &str, entry_id: &str) {
        if let Some(e) = self.sections.iter_mut().flat_map(|s| &mut s.entries).find(|e| e.id == entry_id) {
            e.overrides.set(field, value);
        }
    }

    // MARK: What the pool still offers

    /// The pool's bullets for a place that have no row there yet (switched off ones are rows, and are
    /// switched back on in place), in the pool's order.
    pub fn candidates<'p>(&self, place: &ResumeDraftPlace, pool: &'p ResumePool) -> Vec<&'p ResumePoolBullet> {
        todo!()
    }

    /// The pool's entries that may go in the section and are not on the page yet.
    pub fn addable_entries<'p>(&self, title: &str, pool: &'p ResumePool) -> Vec<&'p ResumePoolEntry> {
        pool.entries.iter().filter(|e| e.sections.iter().any(|s| s == title) && self.entry(&e.id).is_none()).collect()
    }

    // MARK: Issues

    /// What Go would refuse that is cheap to see here, each on the row it is about. With no pool only the
    /// rules that need none are checked (an override, an id used twice, an empty page). A bullet or entry
    /// that is switched off is not on the page and is not checked.
    pub fn issues(&self, pool: Option<&ResumePool>) -> Vec<ResumeDraftIssue> {
        todo!()
    }

    // MARK: Writing the edit

    /// The edit as `jobs resume render` reads it: only `sections` (each `title` and its `bullets` or
    /// `entries`, each entry with its `bullets` and any override) and `jd_keywords`. A section is written
    /// when it was in the selection the draft came from or has something on it; an entry that stays as a
    /// heading lists no bullets.
    pub fn edit_json(&self) -> serde_json::Result<Vec<u8>> {
        todo!()
    }
}

// The fields of the three wire structs are in alphabetical order: Swift writes the edit with sorted keys.

#[derive(Serialize)]
struct WireEntry<'a> {
    bullets: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dates: Option<&'a str>,
    entry: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    lead: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    org: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stack: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
}

#[derive(Serialize)]
struct WireSection<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    bullets: Option<Vec<&'a str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    entries: Option<Vec<WireEntry<'a>>>,
    title: &'a str,
}

#[derive(Serialize)]
struct Wire<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    jd_keywords: Option<&'a [String]>,
    sections: Vec<WireSection<'a>>,
}

// MARK: - Keywords

/// `text` cut into runs, each marked when it is (part of) a keyword hit: every case-insensitive and
/// diacritic-insensitive occurrence of any term, overlaps merged. The runs joined are `text`.
pub fn segments(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    todo!()
}

/// The posting's keywords a bullet's text contains (case-insensitive substring, in the order given,
/// each once). Empty terms match nothing.
pub fn hits(text: &str, terms: &[String]) -> Vec<String> {
    todo!()
}
