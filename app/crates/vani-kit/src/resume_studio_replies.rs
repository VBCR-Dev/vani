//! The replies and the request added with redraft, version comparison, restore and coverage
//! (docs/RUNTIME.md "Resume Studio" and "Coverage"; cmd/vani/jobsresume{,diff,coverage}.go):
//!
//! ```text
//! build --from vN --scope NAME --lock NAME ... --instruction TEXT    a redraft (ResumeRedraft)
//! diff KEY vA vB                                                     what differs between two stored versions
//! current KEY vN                                                     make a stored version the current one
//! coverage KEY [vN]                                                  which posting keywords a version covers
//! gaps [--dry-run] KEY                                               hand the keywords no bullet covers to the career session
//! ```
//!
//! Every reply decodes strictly where a missing field would turn "did not run" or "nothing differs" into a
//! good answer (a diff's lists and `same`, a coverage's lists and totals, a hand-off's `written`), and
//! leniently everywhere else (unknown fields are ignored). All of them also serialize, so the shapes round-trip.

use serde::Serialize;
use time::OffsetDateTime;

use crate::resume_edit::same_ignoring_case;
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

wire_struct!(ResumeDiff);
wire_struct!(ResumeDiffSide);
wire_struct!(ResumeDiffPlace);
wire_struct!(ResumeDiffBulletAt);
wire_struct!(ResumeDiffMovedAt);
wire_struct!(ResumeDiffBullets);
wire_struct!(ResumeDiffOverride);
wire_struct!(ResumeDiffOrder);
wire_struct!(ResumeDiffKeywords);
wire_struct!(ResumeCurrentSet);
wire_struct!(ResumeCoverage);
wire_struct!(ResumeCoverageHit);
wire_struct!(ResumeGaps);

// MARK: - Redraft request

/// What a redraft asks of `build`: the version it starts from and, optionally, a scope, locks and the
/// owner's one-line instruction. `from` is always named: the Studio redrafts the version it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRedraft {
    pub from: i64,
    /// A section title or an entry id of that version: only that part is re-picked. None re-picks the page.
    pub scope: Option<String>,
    /// Section titles kept as they are.
    pub lock: Vec<String>,
    /// The owner's preference, one line of at most 500 characters.
    pub instruction: Option<String>,
}

impl ResumeRedraft {
    pub fn new(
        from: i64,
        scope: Option<String>,
        lock: Vec<String>,
        instruction: Option<String>,
    ) -> Self {
        Self {
            from,
            scope,
            lock,
            instruction,
        }
    }

    /// A scope or a lock keeps parts of the version, which the base fallback would not.
    pub fn keeps(&self) -> bool {
        self.scope.as_deref().is_some_and(|s| !s.is_empty()) || !self.lock.is_empty()
    }

    /// The text is trimmed and an empty one is no instruction, as Go does.
    pub(crate) fn trimmed_instruction(&self) -> Option<&str> {
        self.instruction
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    /// The flags, in the `--flag=value` form so a value that starts with a dash is never read as a flag.
    pub(crate) fn arguments(&self) -> Vec<String> {
        let mut out = vec![format!("--from=v{}", self.from)];
        if let Some(scope) = self.scope.as_deref().filter(|s| !s.is_empty()) {
            out.push(format!("--scope={scope}"));
        }
        out.extend(self.lock.iter().map(|l| format!("--lock={l}")));
        if let Some(text) = self.trimmed_instruction() {
            out.push(format!("--instruction={text}"));
        }
        out
    }
}

// MARK: - diff

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeDiffSide {
    pub version: i64,
    pub source: String,
    pub parent: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub lock: Vec<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::jobs::rfc3339_option::serialize"
    )]
    pub created: Option<OffsetDateTime>,
}

impl WireStruct for ResumeDiffSide {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            version: numbered(c)?,
            source: c.required("source")?,
            parent: c.lenient("parent").unwrap_or(0),
            instruction: c.lenient_text("instruction"),
            scope: c.lenient_text("scope"),
            lock: c.lenient("lock").unwrap_or_default(),
            created: c.lenient_date("created"),
        })
    }
}

/// The required `version`, which is never under 1.
fn numbered(c: &WireObject) -> Result<i64, WireError> {
    match c.required("version")? {
        n if n >= 1 => Ok(n),
        _ => Err(WireError::refused("version: a version is numbered from 1")),
    }
}

/// Where a bullet sits: its section, its entry (none in a summary section) and its place in that list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeDiffPlace {
    pub section: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    pub index: i64,
}

impl WireStruct for ResumeDiffPlace {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            section: c.required("section")?,
            entry: c.optional("entry")?,
            index: c.required("index")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeDiffBulletAt {
    pub id: String,
    pub section: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    pub index: i64,
}

impl WireStruct for ResumeDiffBulletAt {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            id: c.required("id")?,
            section: c.required("section")?,
            entry: c.optional("entry")?,
            index: c.required("index")?,
        })
    }
}

/// Swift's `ResumeDiff.Moved`: `ResumeDiffMoved` is the row the comparison view shows (`resume_versions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeDiffMovedAt {
    pub id: String,
    pub from: ResumeDiffPlace,
    pub to: ResumeDiffPlace,
}

impl WireStruct for ResumeDiffMovedAt {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            id: c.required("id")?,
            from: c.required("from")?,
            to: c.required("to")?,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ResumeDiffBullets {
    pub added: Vec<ResumeDiffBulletAt>,
    pub removed: Vec<ResumeDiffBulletAt>,
    pub moved: Vec<ResumeDiffMovedAt>,
}

impl WireStruct for ResumeDiffBullets {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            added: c.required_list("added")?,
            removed: c.required_list("removed")?,
            moved: c.required_list("moved")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeDiffOverride {
    pub entry: String,
    pub field: String,
    pub from: String,
    pub to: String,
}

impl WireStruct for ResumeDiffOverride {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            entry: c.required("entry")?,
            field: c.required("field")?,
            from: c.required("from")?,
            to: c.required("to")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeDiffOrder {
    pub from: Vec<String>,
    pub to: Vec<String>,
}

impl WireStruct for ResumeDiffOrder {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            from: c.required("from")?,
            to: c.required("to")?,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ResumeDiffKeywords {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl WireStruct for ResumeDiffKeywords {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            added: c.required_list("added")?,
            removed: c.required_list("removed")?,
        })
    }
}

/// `diff KEY vA vB`: what a stored version `to` changed against `from`. Every list is present, and a
/// reply without one is unreadable, never "nothing differs".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeDiff {
    pub key: String,
    pub from: ResumeDiffSide,
    pub to: ResumeDiffSide,
    /// The two choices are identical in bullets, places, overrides, section order and keywords. The sides can
    /// still differ in how they were made.
    pub same: bool,
    pub bullets: ResumeDiffBullets,
    pub overrides: Vec<ResumeDiffOverride>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_order: Option<ResumeDiffOrder>,
    pub keywords: ResumeDiffKeywords,
}

impl WireStruct for ResumeDiff {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            key: c.required("key")?,
            from: c.required("from")?,
            to: c.required("to")?,
            same: c.required("same")?,
            bullets: c.required("bullets")?,
            overrides: c.required_list("overrides")?,
            section_order: c.lenient("section_order"),
            keywords: c.required("keywords")?,
        })
    }
}

impl ResumeDiff {
    /// Nothing differs, in all five respects. `same` is vani's word; this must agree with the lists, or the
    /// reply contradicts itself and is not drawn as "no difference".
    pub fn lists_are_empty(&self) -> bool {
        let b = &self.bullets;
        b.added.is_empty()
            && b.removed.is_empty()
            && b.moved.is_empty()
            && self.overrides.is_empty()
            && self.section_order.is_none()
            && self.keywords.added.is_empty()
            && self.keywords.removed.is_empty()
    }
}

// MARK: - current

/// `current KEY vN`: the version now shown and redrafted from. `previous` is the one that was current.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeCurrentSet {
    pub key: String,
    pub version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<i64>,
    /// False when vN already was the current version: nothing moved.
    pub changed: bool,
}

impl WireStruct for ResumeCurrentSet {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            key: c.required("key")?,
            version: numbered(c)?,
            previous: c.lenient::<i64>("previous").filter(|n| *n >= 1),
            changed: c.required("changed")?,
        })
    }
}

// MARK: - coverage

/// A term some chosen bullet covers: the ids (at most 40, page order) and how many bullets cover it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeCoverageHit {
    pub term: String,
    pub bullets: Vec<String>,
    pub n: i64,
}

impl ResumeCoverageHit {
    pub fn id(&self) -> &str {
        &self.term
    }
}

impl WireStruct for ResumeCoverageHit {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            term: c.required("term")?,
            bullets: c.required_list("bullets")?,
            n: c.required("n")?,
        })
    }
}

/// `coverage KEY [vN]`: which of the posting's keywords a version's bullets cover. Terms and ids only: the
/// wording is the pool's. A reply without one of its lists is unreadable: a missing `miss` must never read as
/// "nothing missed".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeCoverage {
    pub key: String,
    /// The version measured; none when the job has none and its base selection was measured instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    pub base: bool,
    /// "posting", "jd_keywords", both joined by "+", or "none": whose terms were judged.
    pub keywords_source: String,
    /// Why the posting's own keywords could not be read; the judgement then holds the version's terms alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords_error: Option<String>,
    pub hit: Vec<ResumeCoverageHit>,
    /// Judged terms no chosen bullet covers.
    pub miss: Vec<String>,
    /// The part of `miss` no eligible bullet in the whole pool covers either: a swap cannot fix those.
    pub uncovered: Vec<String>,
    /// Phrases the matcher cannot hold: in none of hit, miss and uncovered, so never read as a miss.
    pub unjudged: Vec<String>,
    /// Chosen bullet ids with no eligible wording now: they cover nothing here.
    pub unresolved: Vec<String>,
    pub terms_total: i64,
    /// More terms were asked about than were judged.
    pub terms_truncated: bool,
    /// What DevPrism found missing or weak for the posting.
    pub gap_missing: Vec<String>,
}

impl WireStruct for ResumeCoverage {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let version = c.lenient::<i64>("version").filter(|n| *n >= 1);
        let base = c.lenient("base").unwrap_or(false);
        if version.is_none() && !base {
            return Err(WireError::refused(
                "version: coverage names neither a version nor the base selection",
            ));
        }
        let terms_total: i64 = c.required("terms_total")?;
        if terms_total < 0 {
            return Err(WireError::refused("terms_total: a count is not negative"));
        }
        Ok(Self {
            key: c.required("key")?,
            version,
            base,
            keywords_source: c.required("keywords_source")?,
            keywords_error: c.lenient_text("keywords_error"),
            hit: c.required_list("hit")?,
            miss: c.required_list("miss")?,
            uncovered: c.required_list("uncovered")?,
            unjudged: c.required_list("unjudged")?,
            unresolved: c.required_list("unresolved")?,
            terms_total,
            terms_truncated: c.lenient("terms_truncated").unwrap_or(false),
            gap_missing: c.lenient("gap_missing").unwrap_or_default(),
        })
    }
}

impl ResumeCoverage {
    /// The terms vani judged: those covered and those not.
    pub fn judged(&self) -> usize {
        self.hit.len() + self.miss.len()
    }

    /// Missed terms a swap could fix: the bank has a bullet for them.
    pub fn swappable(&self) -> Vec<String> {
        self.miss
            .iter()
            .filter(|m| !self.uncovered.iter().any(|u| same_ignoring_case(u, m)))
            .cloned()
            .collect()
    }
}

// MARK: - gaps

/// `gaps [--dry-run] KEY`: the terms handed to the career session. `written` is whether a line was added to
/// `file`; a dry run, a job with nothing to hand over and a retry that adds nothing all say `written: false`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeGaps {
    pub key: String,
    pub terms: Vec<String>,
    pub written: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub dry_run: bool,
    /// The file's newest line for this job already held exactly these terms.
    pub unchanged: bool,
    pub terms_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl WireStruct for ResumeGaps {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            key: c.required("key")?,
            terms: c.required_list("terms")?,
            written: c.required("written")?,
            file: c.lenient_text("file"),
            dry_run: c.lenient("dry_run").unwrap_or(false),
            unchanged: c.lenient("unchanged").unwrap_or(false),
            terms_truncated: c.lenient("terms_truncated").unwrap_or(false),
            note: c.lenient_text("note"),
        })
    }
}

#[cfg(test)]
mod tests;
