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

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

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
        Self {
            id: id.into(),
            text: text.into(),
            text_hash: text_hash.into(),
            follows,
            figure_kind,
            unquantified_ok,
        }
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

fn text<'j>(json: &'j ResumeJSON, key: &str) -> Option<&'j str> {
    json.get(key).and_then(ResumeJSON::string_value)
}

/// The strings of a list; none for anything else.
fn strings(json: Option<&ResumeJSON>) -> Vec<String> {
    let list = json.and_then(ResumeJSON::array_value).unwrap_or_default();
    list.iter()
        .filter_map(ResumeJSON::string_value)
        .map(str::to_owned)
        .collect()
}

/// A bullet with no id cannot be placed, so it is left out.
fn pool_bullets(list: &[ResumeJSON]) -> Vec<ResumePoolBullet> {
    let bullet = |b: &ResumeJSON| {
        Some(ResumePoolBullet {
            id: text(b, "id").filter(|id| !id.is_empty())?.into(),
            text: text(b, "text").unwrap_or_default().into(),
            text_hash: text(b, "text_hash").unwrap_or_default().into(),
            follows: text(b, "follows")
                .filter(|f| !f.is_empty())
                .map(str::to_owned),
            figure_kind: text(b, "figure_kind").and_then(ResumePoolFigureKind::from_raw_value),
            unquantified_ok: b
                .get("unquantified_ok")
                .and_then(ResumeJSON::bool_value)
                .unwrap_or(false),
        })
    };
    list.iter().filter_map(bullet).collect()
}

impl ResumePool {
    /// A pool needs `reorderable_sections` and `headings` as well as its bullets and entries: a pool from a vani
    /// that does not say which sections reorder or where a heading may stay is no pool, never one that guesses.
    pub fn new(json: Option<&ResumeJSON>) -> Option<Self> {
        let json = json?;
        let list = |key: &str| json.get(key).and_then(ResumeJSON::array_value);
        let (summary, entries) = (list("summary")?, list("entries")?);
        let (reorderable, headings) = (list("reorderable_sections")?, list("headings")?);
        let summary = pool_bullets(summary);
        let entries: Vec<ResumePoolEntry> = entries
            .iter()
            .filter_map(|e| {
                Some(ResumePoolEntry {
                    id: text(e, "id").filter(|id| !id.is_empty())?.into(),
                    title: text(e, "title").unwrap_or_default().into(),
                    org: text(e, "org").unwrap_or_default().into(),
                    dates: text(e, "dates").unwrap_or_default().into(),
                    sections: strings(e.get("sections")),
                    bullets: pool_bullets(
                        e.get("bullets")
                            .and_then(ResumeJSON::array_value)
                            .unwrap_or_default(),
                    ),
                })
            })
            .collect();
        let follows = summary
            .iter()
            .chain(entries.iter().flat_map(|e| &e.bullets))
            .filter_map(|b| Some((b.id.clone(), b.follows.clone()?)))
            .collect();
        let reorderable_order: Vec<String> = reorderable
            .iter()
            .filter_map(ResumeJSON::string_value)
            .map(str::to_owned)
            .collect();
        Some(Self {
            summary,
            summary_sections: strings(json.get("summary_sections")),
            entries,
            base: json.get("base").cloned(),
            follows,
            reorderable_sections: reorderable_order.iter().cloned().collect(),
            reorderable_order,
            headings: headings
                .iter()
                .filter_map(|h| {
                    let section = text(h, "section").filter(|s| !s.is_empty())?;
                    let entry = text(h, "entry").filter(|s| !s.is_empty())?;
                    Some(ResumePoolHeading {
                        section: section.into(),
                        entry: entry.into(),
                    })
                })
                .collect(),
        })
    }

    pub fn entry(&self, id: &str) -> Option<&ResumePoolEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Whether `entry` may stay in `section` with no bullets, as the pool says.
    pub fn may_stay_as_heading(&self, entry: &str, section: &str) -> bool {
        self.headings.contains(&ResumePoolHeading {
            section: section.into(),
            entry: entry.into(),
        })
    }

    /// Every bullet the pool offers, the summary's first.
    fn bullets(&self) -> impl Iterator<Item = &ResumePoolBullet> {
        self.summary
            .iter()
            .chain(self.entries.iter().flat_map(|e| &e.bullets))
    }

    /// What a section holds when its selection does not show it.
    fn section_kind(&self, title: &str) -> ResumeDraftKind {
        if self.summary_sections.iter().any(|t| t == title) {
            ResumeDraftKind::Bullets
        } else {
            ResumeDraftKind::Entries
        }
    }

    /// The wording of a pool bullet by id (the summary or any entry), none when the pool does not offer it.
    pub fn bullet_text(&self, id: &str) -> Option<&str> {
        self.bullets().find(|b| b.id == id).map(|b| b.text.as_str())
    }

    /// Every section title the pool can fill, summary first, in the order the pool lists them.
    pub fn section_titles(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for t in self
            .summary_sections
            .iter()
            .chain(self.entries.iter().flat_map(|e| &e.sections))
        {
            if !out.contains(t) {
                out.push(t.clone());
            }
        }
        out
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
        let backed = |b: &ResumePoolBullet| match b.figure_kind {
            None => false,
            Some(ResumePoolFigureKind::None) => b.unquantified_ok,
            Some(_) => true,
        };
        self.bullets().all(backed)
            && self
                .bullets()
                .any(|b| b.figure_kind == Some(ResumePoolFigureKind::Impact))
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeOverrides {
    pub title: String,
    pub org: String,
    pub stack: String,
    pub lead: String,
    pub dates: String,
}

impl ResumeOverrides {
    pub fn is_empty(&self) -> bool {
        ResumeOverrideField::ALL_CASES
            .into_iter()
            .all(|f| self.get(f).is_empty())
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
    if value.is_empty() || (field == ResumeOverrideField::Lead && value == "-") {
        return None;
    }
    let name = field.label();
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Some(format!(
            "{name} is only whitespace; leave it empty to override nothing."
        ));
    }
    if trimmed != value {
        return Some(format!("{name} has space around it."));
    }
    if value.chars().count() > field.limit() {
        return Some(format!("{name} is over {} characters.", field.limit()));
    }
    for c in value.chars() {
        if !is_printable(c) {
            return Some(format!(
                "{name} must be one printable line: it has a control, formatting or invisible character."
            ));
        }
        if field == ResumeOverrideField::Dates && !is_dates_scalar(c) {
            return Some("Dates may hold only letters, digits, spaces and – - / , .".into());
        }
        if field == ResumeOverrideField::Lead && is_number(c) {
            return Some("The lead may not hold a figure: figures on the page come only from verified claims.".into());
        }
    }
    FORBIDDEN
        .into_iter()
        .find(|bad| value.contains(bad))
        .map(|bad| format!("{name} may not contain {bad}: rkb would render it."))
}

/// Go's `unicode.IsPrint`: a letter, mark, number, punctuation or symbol, or the ASCII space.
pub(crate) fn is_printable(c: char) -> bool {
    use GeneralCategory::*;
    match c.general_category() {
        SpaceSeparator => c == ' ',
        LineSeparator | ParagraphSeparator | Control | Format | Surrogate | PrivateUse
        | Unassigned => false,
        _ => true,
    }
}

/// General category L: not `char::is_alphabetic`, which also takes letter numbers and some marks.
pub(crate) fn is_letter(c: char) -> bool {
    use GeneralCategory::*;
    matches!(
        c.general_category(),
        UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter
    )
}

/// General category N.
pub(crate) fn is_number(c: char) -> bool {
    use GeneralCategory::*;
    matches!(
        c.general_category(),
        DecimalNumber | LetterNumber | OtherNumber
    )
}

/// General category Nd.
pub(crate) fn is_decimal_number(c: char) -> bool {
    c.general_category() == GeneralCategory::DecimalNumber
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeDraftBulletRow {
    pub id: String,
    pub included: bool,
}

impl ResumeDraftBulletRow {
    /// Swift's `included` defaults to true.
    pub fn new(id: impl Into<String>, included: bool) -> Self {
        Self {
            id: id.into(),
            included,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeDraftEntryRow {
    pub id: String,
    pub bullets: Vec<ResumeDraftBulletRow>,
    pub overrides: ResumeOverrides,
}

impl ResumeDraftEntryRow {
    pub fn new(
        id: impl Into<String>,
        bullets: Vec<ResumeDraftBulletRow>,
        overrides: ResumeOverrides,
    ) -> Self {
        Self {
            id: id.into(),
            bullets,
            overrides,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResumeDraftKind {
    /// The summary: bullets only.
    Bullets,
    /// Entries, each with bullets.
    Entries,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        Self {
            title: title.into(),
            kind,
            bullets,
            entries,
            listed,
        }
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
    Override {
        entry: String,
        field: ResumeOverrideField,
    },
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
        Self {
            target,
            message: message.into(),
            blocking,
        }
    }

    pub fn id(&self) -> String {
        format!("{:?}|{}", self.target, self.message)
    }
}

/// The owner's working copy of a version: what the outline shows and what Preview and Fit send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeDraft {
    pub sections: Vec<ResumeDraftSection>,
    /// `jd_keywords` of the selection the draft was made from, passed through as they were (never invented).
    pub keywords: Vec<String>,
}

/// The bullets a selection lists, each on the page.
fn included_rows(json: Option<&ResumeJSON>) -> Vec<ResumeDraftBulletRow> {
    strings(json)
        .into_iter()
        .map(|id| ResumeDraftBulletRow::new(id, true))
        .collect()
}

/// Where the group that `start` leads ends: past the bullets that each continue the one before it.
fn group_end(
    rows: &[ResumeDraftBulletRow],
    start: usize,
    follows: &HashMap<String, String>,
) -> usize {
    let mut end = start + 1;
    while end < rows.len() && follows.get(&rows[end].id) == Some(&rows[end - 1].id) {
        end += 1;
    }
    end
}

/// What `issues` has found so far.
struct IssueCheck<'a> {
    pool: Option<&'a ResumePool>,
    out: Vec<ResumeDraftIssue>,
    /// Every bullet id on the page.
    seen: HashSet<&'a str>,
}

impl<'a> IssueCheck<'a> {
    fn add(&mut self, target: ResumeDraftIssueTarget, message: impl Into<String>) {
        self.out.push(ResumeDraftIssue::new(target, message, true));
    }

    fn bullets(&mut self, rows: &'a [ResumeDraftBulletRow], place: &ResumeDraftPlace) {
        let mut previous: Option<&str> = None;
        for row in rows.iter().filter(|r| r.included) {
            let mark = |check: &mut Self, message: &str| {
                check.add(ResumeDraftIssueTarget::Bullet(row.id.clone()), message)
            };
            if !self.seen.insert(&row.id) {
                mark(
                    self,
                    "This bullet is on the page twice; each bullet may be used once.",
                );
            }
            if let Some(pool) = self.pool {
                if pool.bullet(&row.id, place).is_none() {
                    mark(
                        self,
                        "Your knowledge base does not offer this bullet here any more.",
                    );
                }
                if pool
                    .follows
                    .get(&row.id)
                    .is_some_and(|lead| previous != Some(lead))
                {
                    mark(
                        self,
                        "This bullet continues another one and must come directly after it.",
                    );
                }
            }
            previous = Some(&row.id);
        }
    }

    /// Whether the pool offers entry `e` in the section `title`, with its bullets or as a heading.
    fn entry(&mut self, e: &ResumeDraftEntryRow, title: &str) {
        let Some(pool) = self.pool else { return };
        let target = || ResumeDraftIssueTarget::Entry(e.id.clone());
        let bare = !e.bullets.iter().any(|b| b.included);
        let heading = bare && pool.may_stay_as_heading(&e.id, title);
        let Some(offered) = pool.entry(&e.id) else {
            // An entry the base lists bare has no eligible bullet, so the pool has no entry for it;
            // it is on offer as a heading, and only as one.
            if !heading {
                self.add(
                    target(),
                    "Your knowledge base does not offer this entry any more.",
                );
            }
            return;
        };
        if !offered.sections.iter().any(|s| s == title) {
            self.add(target(), format!("This entry does not go in {title}."));
        }
        if bare && !heading {
            self.add(
                target(),
                "This entry has no bullets. Only a job, or an entry your base resume lists with none, may stay as a heading.",
            );
        }
    }

    /// The shares of the page's bullets rkb's lint wants figured: shown, and Go decides.
    fn figure_shares(&mut self, pool: &ResumePool) {
        let mut kinds: HashMap<&str, ResumePoolFigureKind> = HashMap::new();
        for b in pool.bullets() {
            if let Some(kind) = b.figure_kind {
                kinds.entry(&b.id).or_insert(kind);
            }
        }
        let on_page: Vec<ResumePoolFigureKind> = self
            .seen
            .iter()
            .filter_map(|id| kinds.get(id).copied())
            .collect();
        let total = on_page.len();
        let quant = on_page
            .iter()
            .filter(|k| **k != ResumePoolFigureKind::None)
            .count();
        let impact = on_page
            .iter()
            .filter(|k| **k == ResumePoolFigureKind::Impact)
            .count();
        let share = |part: usize, whole: usize| part as f64 / whole as f64;
        let mut advise = |message| {
            self.out.push(ResumeDraftIssue::new(
                ResumeDraftIssueTarget::Page,
                message,
                false,
            ))
        };
        if total > 0 && share(quant, total) < 0.85 {
            let pct = (100.0 * share(quant, total)).round();
            advise(format!(
                "Only {quant} of {total} bullets carry a figure ({pct}%); rkb's lint requires at least 85%."
            ));
        }
        if quant > 0 && share(impact, quant) < 0.75 {
            let pct = (100.0 * share(impact, quant)).round();
            advise(format!(
                "Only {impact} of {quant} quantified bullets carry a percentage, multiple, time or rate ({pct}%); rkb's lint requires at least 75%."
            ));
        }
    }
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
        let selection = selection?;
        let mut sections = Vec::new();
        for s in selection.get("sections")?.array_value()? {
            let title = text(s, "title").filter(|t| !t.is_empty())?;
            let entries = s.get("entries").and_then(ResumeJSON::array_value);
            let bullets = s.get("bullets").and_then(ResumeJSON::array_value);
            let kind = match (entries, bullets) {
                (Some(_), _) => ResumeDraftKind::Entries,
                (None, Some(_)) => ResumeDraftKind::Bullets,
                (None, None) => pool.map_or(ResumeDraftKind::Entries, |p| p.section_kind(title)),
            };
            let mut section = ResumeDraftSection::new(title, kind, vec![], vec![], true);
            match kind {
                ResumeDraftKind::Bullets => section.bullets = included_rows(s.get("bullets")),
                ResumeDraftKind::Entries => {
                    for e in entries.unwrap_or_default() {
                        let id = text(e, "entry").filter(|id| !id.is_empty())?;
                        let mut overrides = ResumeOverrides::default();
                        for f in ResumeOverrideField::ALL_CASES {
                            overrides.set(f, text(e, f.raw_value()).unwrap_or_default());
                        }
                        section.entries.push(ResumeDraftEntryRow::new(
                            id,
                            included_rows(e.get("bullets")),
                            overrides,
                        ));
                    }
                }
            }
            sections.push(section);
        }
        let mut draft = Self {
            sections,
            keywords: strings(selection.get("jd_keywords")),
        };
        if let Some(pool) = pool {
            draft.offer_sections(pool);
        }
        Some(draft)
    }

    /// Has the sections the pool can fill and the draft leaves out, empty, and no other empty one that is not listed.
    pub fn offer_sections(&mut self, pool: &ResumePool) {
        self.sections
            .retain(|s| s.listed || !s.bullets.is_empty() || !s.entries.is_empty());
        for title in pool.section_titles() {
            if self.section(&title).is_none() {
                let kind = pool.section_kind(&title);
                self.sections
                    .push(ResumeDraftSection::new(title, kind, vec![], vec![], false));
            }
        }
    }

    // MARK: Lookup

    pub fn section(&self, title: &str) -> Option<&ResumeDraftSection> {
        self.sections.iter().find(|s| s.title == title)
    }

    /// The section an entry is under.
    pub fn section_title(&self, entry_id: &str) -> Option<&str> {
        self.sections
            .iter()
            .find(|s| s.entries.iter().any(|e| e.id == entry_id))
            .map(|s| s.title.as_str())
    }

    pub fn entry(&self, id: &str) -> Option<&ResumeDraftEntryRow> {
        self.sections
            .iter()
            .flat_map(|s| &s.entries)
            .find(|e| e.id == id)
    }

    pub fn rows(&self, place: &ResumeDraftPlace) -> Option<&[ResumeDraftBulletRow]> {
        match place {
            ResumeDraftPlace::Summary(title) => self
                .section(title)
                .filter(|s| s.kind == ResumeDraftKind::Bullets)
                .map(|s| s.bullets.as_slice()),
            ResumeDraftPlace::Entry(id) => self.entry(id).map(|e| e.bullets.as_slice()),
        }
    }

    /// Every bullet id on the page (included rows only).
    pub fn included_bullet_ids(&self) -> Vec<String> {
        self.sections
            .iter()
            .flat_map(|s| {
                s.bullets
                    .iter()
                    .chain(s.entries.iter().flat_map(|e| &e.bullets))
            })
            .filter(|b| b.included)
            .map(|b| b.id.clone())
            .collect()
    }

    // MARK: Groups (a lead and the continuations that must stay directly after it)

    /// Row ranges, each a bullet with the continuations attached to it. Moving or switching off a lead
    /// acts on its whole group.
    pub fn groups(
        rows: &[ResumeDraftBulletRow],
        follows: &HashMap<String, String>,
    ) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut start = 0;
        while start < rows.len() {
            let end = group_end(rows, start, follows);
            out.push(start..end);
            start = end;
        }
        out
    }

    // MARK: Editing

    fn rows_mut(&mut self, place: &ResumeDraftPlace) -> Option<&mut Vec<ResumeDraftBulletRow>> {
        match place {
            ResumeDraftPlace::Summary(title) => self
                .sections
                .iter_mut()
                .find(|s| s.title == *title && s.kind == ResumeDraftKind::Bullets)
                .map(|s| &mut s.bullets),
            ResumeDraftPlace::Entry(id) => self
                .sections
                .iter_mut()
                .flat_map(|s| &mut s.entries)
                .find(|e| e.id == *id)
                .map(|e| &mut e.bullets),
        }
    }

    /// The section, and the places in it, that moving entry `id` by `delta` would swap; none when it cannot move.
    fn entry_move(&self, id: &str, delta: i64) -> Option<(usize, usize, usize)> {
        let find = |s: &ResumeDraftSection| s.entries.iter().position(|e| e.id == id);
        let (s, from) = self
            .sections
            .iter()
            .enumerate()
            .find_map(|(i, s)| Some((i, find(s)?)))?;
        let to = from.checked_add_signed(isize::try_from(delta).ok()?)?;
        (to != from && to < self.sections[s].entries.len()).then_some((s, from, to))
    }

    /// The sections that moving `title` past its next reorderable neighbour would swap; none when it cannot move.
    fn section_move(
        &self,
        title: &str,
        delta: i64,
        movable: &HashSet<String>,
    ) -> Option<(usize, usize)> {
        let slots: Vec<usize> = (0..self.sections.len())
            .filter(|i| movable.contains(&self.sections[*i].title))
            .collect();
        let from = slots
            .iter()
            .position(|i| self.sections[*i].title == title)?;
        let to = from.checked_add_signed(delta.signum() as isize)?;
        (to != from && to < slots.len()).then(|| (slots[from], slots[to]))
    }

    /// Switch a bullet on or off. Switching a lead off switches off the continuations after it; switching a
    /// continuation on needs its lead on. Returns why when it refuses.
    pub fn set_included(
        &mut self,
        id: &str,
        on: bool,
        place: &ResumeDraftPlace,
        pool: &ResumePool,
    ) -> Option<String> {
        const NOT_HERE: &str = "That bullet is not here.";
        let Some(rows) = self.rows_mut(place) else {
            return Some(NOT_HERE.into());
        };
        let Some(i) = rows.iter().position(|r| r.id == id) else {
            return Some(NOT_HERE.into());
        };
        if on {
            if let Some(lead) = pool.follows.get(id)
                && !(i > 0 && rows[i - 1].id == *lead && rows[i - 1].included)
            {
                return Some(
                    "This bullet continues the one before it. Switch that one on first.".into(),
                );
            }
            rows[i].included = true;
        } else {
            let end = group_end(rows, i, &pool.follows);
            rows[i..end].iter_mut().for_each(|r| r.included = false);
        }
        None
    }

    /// Move a group within its place: `from` and `to_offset` are group indices, the destination in the
    /// coordinates of the list before the move (as SwiftUI's `onMove` gives them).
    pub fn move_group(
        &mut self,
        place: &ResumeDraftPlace,
        from: usize,
        to_offset: usize,
        pool: &ResumePool,
    ) {
        let Some(rows) = self.rows_mut(place) else {
            return;
        };
        let ranges = Self::groups(rows, &pool.follows);
        if from >= ranges.len() || to_offset > ranges.len() {
            return;
        }
        let mut chunks: Vec<Vec<ResumeDraftBulletRow>> =
            ranges.into_iter().map(|r| rows[r].to_vec()).collect();
        let moved = chunks.remove(from);
        chunks.insert(
            if to_offset > from {
                to_offset - 1
            } else {
                to_offset
            },
            moved,
        );
        *rows = chunks.concat();
    }

    /// Put a pool bullet on the page under `place`. A bullet already switched off is switched on; a
    /// continuation goes directly after its lead, which must be on. Returns why when it refuses.
    pub fn add_bullet(
        &mut self,
        id: &str,
        place: &ResumeDraftPlace,
        pool: &ResumePool,
    ) -> Option<String> {
        if pool.bullet(id, place).is_none() {
            return Some("Your knowledge base does not offer that bullet here.".into());
        }
        let Some(rows) = self.rows_mut(place) else {
            return Some("That place is not on the page.".into());
        };
        match rows.iter().find(|r| r.id == id) {
            Some(r) if r.included => return Some("That bullet is already on the page.".into()),
            Some(_) => return self.set_included(id, true, place, pool),
            None => {}
        }
        let at = match pool.follows.get(id) {
            None => rows.len(),
            Some(lead) => match rows.iter().position(|r| r.id == *lead && r.included) {
                Some(lead) => lead + 1,
                None => {
                    return Some("This bullet continues another one. Add that one first.".into());
                }
            },
        };
        rows.insert(at, ResumeDraftBulletRow::new(id, true));
        None
    }

    /// Replace a bullet (and the continuations attached to it) with another pool bullet, in the same spot.
    /// Returns why when it refuses.
    pub fn swap_bullet(
        &mut self,
        old: &str,
        new: &str,
        place: &ResumeDraftPlace,
        pool: &ResumePool,
    ) -> Option<String> {
        if pool.bullet(new, place).is_none() {
            return Some("Your knowledge base does not offer that bullet here.".into());
        }
        if pool.follows.contains_key(new) {
            return Some("That bullet continues another one; add it with its lead instead.".into());
        }
        let rows = self.rows_mut(place);
        if rows
            .as_ref()
            .is_some_and(|rows| rows.iter().any(|r| r.id == new))
        {
            return Some("That bullet is already on the page.".into());
        }
        let Some((rows, i)) =
            rows.and_then(|rows| rows.iter().position(|r| r.id == old).map(|i| (rows, i)))
        else {
            return Some("That bullet is not here.".into());
        };
        let end = group_end(rows, i, &pool.follows);
        rows.splice(i..end, [ResumeDraftBulletRow::new(new, true)]);
        None
    }

    /// Put a pool entry in a section, with its first bullet that is not a continuation (an entry with no
    /// bullet is only allowed for a job). Returns why when it refuses.
    pub fn add_entry(&mut self, id: &str, title: &str, pool: &ResumePool) -> Option<String> {
        let Some(e) = pool
            .entry(id)
            .filter(|e| e.sections.iter().any(|s| s == title))
        else {
            return Some("That entry does not go in this section.".into());
        };
        if self.entry(id).is_some() {
            return Some("That entry is already on the page.".into());
        }
        let used = |id: &str| {
            self.sections.iter().any(|s| {
                s.bullets
                    .iter()
                    .chain(s.entries.iter().flat_map(|e| &e.bullets))
                    .any(|b| b.id == id)
            })
        };
        let first = e
            .bullets
            .iter()
            .find(|b| b.follows.is_none() && !used(&b.id))
            .map(|b| ResumeDraftBulletRow::new(&b.id, true));
        let Some(section) = self
            .sections
            .iter_mut()
            .find(|s| s.title == title && s.kind == ResumeDraftKind::Entries)
        else {
            return Some("That section is not on this page.".into());
        };
        section.entries.push(ResumeDraftEntryRow::new(
            id,
            first.into_iter().collect(),
            ResumeOverrides::default(),
        ));
        None
    }

    pub fn remove_entry(&mut self, id: &str) {
        for s in &mut self.sections {
            s.entries.retain(|e| e.id != id);
        }
    }

    /// Whether `move_entry` would move the entry within its section.
    pub fn can_move_entry(&self, id: &str, delta: i64) -> bool {
        self.entry_move(id, delta).is_some()
    }

    /// Move an entry one step up or down in its section.
    pub fn move_entry(&mut self, id: &str, delta: i64) {
        if let Some((s, from, to)) = self.entry_move(id, delta) {
            self.sections[s].entries.swap(from, to);
        }
    }

    /// Whether `move_section` would move the section among the reorderable ones.
    pub fn can_move_section(&self, title: &str, delta: i64, movable: &HashSet<String>) -> bool {
        self.section_move(title, delta, movable).is_some()
    }

    /// Move a section past the next reorderable one above or below it.
    pub fn move_section(&mut self, title: &str, delta: i64, movable: &HashSet<String>) {
        if let Some((from, to)) = self.section_move(title, delta, movable) {
            self.sections.swap(from, to);
        }
    }

    pub fn set_override(&mut self, field: ResumeOverrideField, value: &str, entry_id: &str) {
        if let Some(e) = self
            .sections
            .iter_mut()
            .flat_map(|s| &mut s.entries)
            .find(|e| e.id == entry_id)
        {
            e.overrides.set(field, value);
        }
    }

    // MARK: What the pool still offers

    /// The pool's bullets for a place that have no row there yet (switched off ones are rows, and are
    /// switched back on in place), in the pool's order.
    pub fn candidates<'p>(
        &self,
        place: &ResumeDraftPlace,
        pool: &'p ResumePool,
    ) -> Vec<&'p ResumePoolBullet> {
        let have = self.rows(place).unwrap_or_default();
        let all = match place {
            ResumeDraftPlace::Summary(_) => pool.summary.as_slice(),
            ResumeDraftPlace::Entry(id) => pool
                .entry(id)
                .map(|e| e.bullets.as_slice())
                .unwrap_or_default(),
        };
        all.iter()
            .filter(|b| !have.iter().any(|r| r.id == b.id))
            .collect()
    }

    /// The pool's entries that may go in the section and are not on the page yet.
    pub fn addable_entries<'p>(
        &self,
        title: &str,
        pool: &'p ResumePool,
    ) -> Vec<&'p ResumePoolEntry> {
        pool.entries
            .iter()
            .filter(|e| e.sections.iter().any(|s| s == title) && self.entry(&e.id).is_none())
            .collect()
    }

    // MARK: Issues

    /// What Go would refuse that is cheap to see here, each on the row it is about. With no pool only the
    /// rules that need none are checked (an override, an id used twice, an empty page). A bullet or entry
    /// that is switched off is not on the page and is not checked.
    pub fn issues(&self, pool: Option<&ResumePool>) -> Vec<ResumeDraftIssue> {
        use ResumeDraftIssueTarget as Target;
        let mut check = IssueCheck {
            pool,
            out: Vec::new(),
            seen: HashSet::new(),
        };
        let mut seen_entries = HashSet::new();
        for s in &self.sections {
            match s.kind {
                ResumeDraftKind::Bullets => {
                    if let Some(pool) = pool
                        && s.bullets.iter().any(|b| b.included)
                        && !pool.summary_sections.contains(&s.title)
                    {
                        check.add(
                            Target::Section(s.title.clone()),
                            "This section does not take bullets from your knowledge base.",
                        );
                    }
                    check.bullets(&s.bullets, &ResumeDraftPlace::Summary(s.title.clone()));
                }
                ResumeDraftKind::Entries => {
                    for e in &s.entries {
                        if !seen_entries.insert(e.id.as_str()) {
                            check.add(
                                Target::Entry(e.id.clone()),
                                "This entry is on the page twice.",
                            );
                        }
                        for field in ResumeOverrideField::ALL_CASES {
                            if let Some(problem) = override_problem(field, e.overrides.get(field)) {
                                check.add(
                                    Target::Override {
                                        entry: e.id.clone(),
                                        field,
                                    },
                                    problem,
                                );
                            }
                        }
                        check.entry(e, &s.title);
                        check.bullets(&e.bullets, &ResumeDraftPlace::Entry(e.id.clone()));
                    }
                }
            }
        }
        if check.seen.is_empty() && seen_entries.is_empty() {
            check.add(
                Target::Page,
                "Nothing is on the page. Add a bullet or an entry.",
            );
        } else if let Some(pool) = pool.filter(|p| p.enforces_figure_shares()) {
            check.figure_shares(pool);
        }
        check.out
    }

    // MARK: Writing the edit

    /// The edit as `jobs resume render` reads it: only `sections` (each `title` and its `bullets` or
    /// `entries`, each entry with its `bullets` and any override) and `jd_keywords`. A section is written
    /// when it was in the selection the draft came from or has something on it; an entry that stays as a
    /// heading lists no bullets.
    pub fn edit_json(&self) -> serde_json::Result<Vec<u8>> {
        fn included(rows: &[ResumeDraftBulletRow]) -> Vec<&str> {
            rows.iter()
                .filter(|b| b.included)
                .map(|b| b.id.as_str())
                .collect()
        }
        fn entry(e: &ResumeDraftEntryRow) -> WireEntry<'_> {
            let over = |f| Some(e.overrides.get(f)).filter(|v| !v.is_empty());
            WireEntry {
                bullets: included(&e.bullets),
                dates: over(ResumeOverrideField::Dates),
                entry: &e.id,
                lead: over(ResumeOverrideField::Lead),
                org: over(ResumeOverrideField::Org),
                stack: over(ResumeOverrideField::Stack),
                title: over(ResumeOverrideField::Title),
            }
        }
        let sections = self
            .sections
            .iter()
            .filter(|s| s.listed || !s.is_empty())
            .map(|s| {
                let (bullets, entries) = match s.kind {
                    ResumeDraftKind::Bullets => {
                        (Some(included(&s.bullets)).filter(|b| !b.is_empty()), None)
                    }
                    ResumeDraftKind::Entries => (
                        None,
                        Some(s.entries.iter().map(entry).collect())
                            .filter(|e: &Vec<_>| !e.is_empty()),
                    ),
                };
                WireSection {
                    bullets,
                    entries,
                    title: &s.title,
                }
            })
            .collect();
        serde_json::to_vec(&Wire {
            jd_keywords: Some(self.keywords.as_slice()).filter(|k| !k.is_empty()),
            sections,
        })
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

/// `s` for a comparison without regard to case, decomposed so two spellings of one letter are equal. With
/// `strip_marks` an accent does not count either, on a letter of the Latin, Greek and Cyrillic blocks only, as
/// Foundation's `diacriticInsensitive` has it: a mark in another script makes another letter.
fn fold(s: &str, strip_marks: bool) -> Vec<char> {
    let mut out = Vec::with_capacity(s.len());
    let mut strips = false;
    for c in s.nfd() {
        if c.general_category_group() == GeneralCategoryGroup::Mark {
            if strips {
                continue;
            }
        } else {
            strips = strip_marks && c < '\u{510}';
        }
        match c {
            // Upper case would make it the dotted one.
            'ı' => out.push(c),
            _ => out.extend(c.to_uppercase().flat_map(char::to_lowercase)),
        }
    }
    out
}

/// Swift's `caseInsensitiveCompare(_:) == .orderedSame`.
pub(crate) fn same_ignoring_case(a: &str, b: &str) -> bool {
    fold(a, false) == fold(b, false)
}

/// A text folded character by character, so a hit in the folded text is a run of whole characters of the text.
struct FoldedText<'t> {
    graphemes: Vec<&'t str>,
    folded: Vec<char>,
    /// Where each character starts in `folded`, then its end.
    cuts: Vec<usize>,
}

impl<'t> FoldedText<'t> {
    fn new(text: &'t str) -> Self {
        let graphemes: Vec<&str> = text.graphemes(true).collect();
        let mut folded = Vec::with_capacity(text.len());
        let mut cuts = vec![0];
        for g in &graphemes {
            folded.extend(fold(g, true));
            cuts.push(folded.len());
        }
        Self {
            graphemes,
            folded,
            cuts,
        }
    }

    /// The first run of characters at or after `from` that folds to `term`; an empty term is nowhere.
    fn find(&self, term: &[char], from: usize) -> Option<Range<usize>> {
        if term.is_empty() {
            return None;
        }
        (from..self.graphemes.len()).find_map(|i| {
            let start = self.cuts[i];
            let end = self.cuts.binary_search(&(start + term.len())).ok()?;
            self.folded[start..].starts_with(term).then_some(i..end)
        })
    }
}

/// `text` cut into runs, each marked when it is (part of) a keyword hit: every case-insensitive and
/// diacritic-insensitive occurrence of any term, overlaps merged. The runs joined are `text`.
pub fn segments(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    let folded = FoldedText::new(text);
    let mut hit = vec![false; folded.graphemes.len()];
    for term in terms {
        let term = fold(term, true);
        let mut from = 0;
        while let Some(r) = folded.find(&term, from) {
            hit[r.clone()].fill(true);
            from = r.end;
        }
    }
    let mut out: Vec<(String, bool)> = Vec::new();
    for (g, hit) in folded.graphemes.into_iter().zip(hit) {
        match out.last_mut() {
            Some((run, h)) if *h == hit => run.push_str(g),
            _ => out.push((g.to_owned(), hit)),
        }
    }
    out
}

/// The posting's keywords a bullet's text contains (case-insensitive substring, in the order given,
/// each once). Empty terms match nothing.
pub fn hits(text: &str, terms: &[String]) -> Vec<String> {
    let folded = FoldedText::new(text);
    let mut out: Vec<String> = Vec::new();
    for t in terms {
        if !out.iter().any(|o| same_ignoring_case(o, t)) && folded.find(&fold(t, true), 0).is_some()
        {
            out.push(t.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests;
