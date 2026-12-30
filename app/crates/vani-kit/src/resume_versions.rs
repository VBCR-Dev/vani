//! The Studio's redraft form, versions list, comparison and coverage view, as pure data: what to ask vani for,
//! and how its replies read in words. No window, no vani. Go owns every rule; what is checked here only lets
//! the sheet say so before a round trip, and only for what Go certainly refuses.

use std::collections::HashSet;

use time::OffsetDateTime;

use crate::resume_edit::{ResumeOverrideField, ResumePool, is_printable};
use crate::resume_studio::{ResumeBulletRef, ResumeJSON, ResumeVersion};
use crate::resume_studio_replies::{
    ResumeCoverage, ResumeDiff, ResumeDiffBulletAt, ResumeDiffPlace, ResumeDiffSide, ResumeRedraft,
};
use crate::resume_studio_words as words;

/// Between the parts of a line.
const SEPARATOR: &str = " · ";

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
    let t = text.trim();
    let n = t.chars().count();
    if n > MAX_INSTRUCTION {
        return Some(format!(
            "The instruction is {n} characters, over {MAX_INSTRUCTION}."
        ));
    }
    (!t.chars().all(is_printable)).then(|| {
        "The instruction must be one printable line: it has a control, formatting or invisible character.".into()
    })
}

/// Why a scope or a lock name cannot be sent, or none.
pub fn name_problem(what: &str, name: &str) -> Option<String> {
    let t = name.trim();
    if t.is_empty() {
        Some(format!("{what} is empty."))
    } else if t.chars().count() > MAX_NAME {
        Some(format!("{what} is over {MAX_NAME} characters."))
    } else if !t.chars().all(is_printable) {
        Some(format!("{what} must be one printable line."))
    } else {
        None
    }
}

pub fn names_problem(scope: Option<&str>, lock: &[String]) -> Option<String> {
    if let Some(problem) = scope
        .filter(|s| !s.is_empty())
        .and_then(|s| name_problem("The scope", s))
    {
        return Some(problem);
    }
    if lock.len() > MAX_LOCKS {
        return Some(format!("More than {MAX_LOCKS} sections are locked."));
    }
    lock.iter().find_map(|l| name_problem("A lock", l))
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
        let pool = pool?;
        let list = selection?.get("sections")?.array_value()?;
        let fillable = pool.section_titles();
        let mut sections: Vec<ResumeRedraftTargetsSection> = Vec::new();
        for s in list {
            let Some(title) = s.get("title").and_then(ResumeJSON::string_value) else {
                continue;
            };
            if !fillable.iter().any(|t| t == title) || sections.iter().any(|x| x.title == title) {
                continue;
            }
            let entries = s
                .get("entries")
                .and_then(ResumeJSON::array_value)
                .unwrap_or_default()
                .iter()
                .filter_map(|e| {
                    let text = |key: &str| {
                        e.get(key)
                            .and_then(ResumeJSON::string_value)
                            .filter(|t| !t.is_empty())
                    };
                    let id = text("entry")?;
                    let title = text("title")
                        .or_else(|| pool.entry(id).map(|p| p.title.as_str()))
                        .unwrap_or(id);
                    Some(ResumeRedraftTargetsEntry {
                        id: id.into(),
                        title: title.into(),
                    })
                });
            sections.push(ResumeRedraftTargetsSection {
                title: title.into(),
                entries: entries.collect(),
            });
        }
        (!sections.is_empty()).then_some(Self { sections })
    }

    /// The title of the section that has entry `id`.
    pub fn section_containing_entry(&self, id: &str) -> Option<&str> {
        self.sections
            .iter()
            .find(|s| s.entries.iter().any(|e| e.id == id))
            .map(|s| s.title.as_str())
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
    pub fn new(
        scope: ResumeRedraftFormScope,
        locked: HashSet<String>,
        instruction: impl Into<String>,
    ) -> Self {
        Self {
            scope,
            locked,
            instruction: instruction.into(),
        }
    }

    /// The section the scope is in, when there is a scope.
    pub fn scoped_section(&self, targets: &ResumeRedraftTargets) -> Option<String> {
        match &self.scope {
            ResumeRedraftFormScope::Whole => None,
            ResumeRedraftFormScope::Section(t) => Some(t.clone()),
            ResumeRedraftFormScope::Entry(id) => {
                targets.section_containing_entry(id).map(str::to_owned)
            }
        }
    }

    /// A scoped section is the one being re-picked: it cannot also be kept.
    pub fn is_lockable(&self, title: &str, targets: &ResumeRedraftTargets) -> bool {
        self.scoped_section(targets).as_deref() != Some(title)
    }

    /// The locks that are sent: in the page's order, without the scoped section.
    pub fn effective_locks(&self, targets: &ResumeRedraftTargets) -> Vec<String> {
        targets
            .sections
            .iter()
            .map(|s| &s.title)
            .filter(|t| self.locked.contains(*t) && self.is_lockable(t, targets))
            .cloned()
            .collect()
    }

    pub fn request(&self, version: i64, targets: &ResumeRedraftTargets) -> ResumeRedraft {
        let scope = match &self.scope {
            ResumeRedraftFormScope::Whole => None,
            ResumeRedraftFormScope::Section(name) | ResumeRedraftFormScope::Entry(name) => {
                Some(name.clone())
            }
        };
        ResumeRedraft::new(
            version,
            scope,
            self.effective_locks(targets),
            Some(self.instruction.clone()),
        )
    }

    /// Why the redraft cannot be asked for yet, each in a sentence.
    pub fn problems(&self, targets: &ResumeRedraftTargets) -> Vec<String> {
        let mut out: Vec<String> = instruction_problem(&self.instruction).into_iter().collect();
        let missing = match &self.scope {
            ResumeRedraftFormScope::Whole => None,
            ResumeRedraftFormScope::Section(t) => (!targets.sections.iter().any(|s| s.title == *t))
                .then_some("The section to re-pick is not on this version."),
            ResumeRedraftFormScope::Entry(id) => targets
                .section_containing_entry(id)
                .is_none()
                .then_some("The entry to re-pick is not on this version."),
        };
        if let Some(missing) = missing {
            out.push(missing.into());
        } else if self.effective_locks(targets).len() == targets.sections.len() {
            // A scope leaves its own section open, so only a page with no scope can have every section locked.
            out.push("Every section is locked, so there is nothing to redraft.".into());
        }
        out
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
    let line = |v: &ResumeVersion, from| {
        v.instruction
            .clone()
            .filter(|t| !t.is_empty())
            .map(|text| ResumeInstructionLine { text, from })
    };
    let mut at = v;
    let mut found = line(v, None);
    for _ in all {
        if found.is_some() || !is_derived(&at.source) || at.parent < 1 || at.parent >= at.version {
            break;
        }
        at = all.iter().find(|p| p.version == at.parent)?;
        found = line(at, Some(at.version));
    }
    found
}

/// "re-picked only GPU Systems · kept Summary, Experience", none when nothing was kept.
pub fn kept_line(scope: Option<&str>, lock: &[String]) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(scope) = scope.filter(|s| !s.is_empty()) {
        parts.push(format!("re-picked only {}", words::clipped(scope, 60)));
    }
    if !lock.is_empty() {
        parts.push(format!("kept {}", words::clipped_list(lock, 40)));
    }
    (!parts.is_empty()).then(|| parts.join(SEPARATOR))
}

/// The versions, newest first.
pub fn rows(versions: &[ResumeVersion]) -> Vec<ResumeVersionRow> {
    let mut sorted: Vec<&ResumeVersion> = versions.iter().collect();
    sorted.sort_by_key(|v| std::cmp::Reverse(v.version));
    sorted
        .into_iter()
        .map(|v| ResumeVersionRow {
            version: v.version,
            title: [
                format!("v{}", v.version),
                words::source(Some(&v.source)),
                words::pages_phrase(v.pages),
            ]
            .join(SEPARATOR),
            created: v.created,
            badges: [(v.current, "current"), (v.used, "in use")]
                .into_iter()
                .filter(|b| b.0)
                .map(|b| b.1.into())
                .collect(),
            parent: v.parent,
            kept: kept_line(v.scope.as_deref(), &v.lock),
            instruction: instruction(v, versions),
        })
        .collect()
}

/// The versions a version can be compared with: every other one, newest first.
pub fn comparable(version: i64, versions: &[ResumeVersion]) -> Vec<i64> {
    let mut out: Vec<i64> = versions
        .iter()
        .map(|v| v.version)
        .filter(|n| *n != version)
        .collect();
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
pub fn make_diff(
    d: &ResumeDiff,
    pool: Option<&ResumePool>,
    versions: &[ResumeVersion],
) -> ResumeDiffView {
    let entry_name = |id: &str| {
        pool.and_then(|p| p.entry(id))
            .map_or(id, |e| e.title.as_str())
            .to_owned()
    };
    let place = |section: &str, entry: Option<&str>, index: i64| {
        let mut parts = vec![section.to_owned()];
        parts.extend(entry.map(entry_name));
        parts.push(format!("#{}", index.saturating_add(1)));
        parts.join(SEPARATOR)
    };
    let text = |id: &str| pool.and_then(|p| p.bullet_text(id)).map(str::to_owned);
    let bullets = |list: &[ResumeDiffBulletAt]| -> Vec<ResumeDiffBullet> {
        list.iter()
            .map(|b| ResumeDiffBullet {
                id: b.id.clone(),
                text: text(&b.id),
                place: place(&b.section, b.entry.as_deref(), b.index),
            })
            .collect()
    };
    let added = bullets(&d.bullets.added);
    let removed = bullets(&d.bullets.removed);
    let at = |p: &ResumeDiffPlace| place(&p.section, p.entry.as_deref(), p.index);
    let moved: Vec<ResumeDiffMoved> = d
        .bullets
        .moved
        .iter()
        .map(|m| ResumeDiffMoved {
            id: m.id.clone(),
            text: text(&m.id),
            change: format!("{} → {}", at(&m.from), at(&m.to)),
        })
        .collect();
    let overridden = |s: &str| {
        if s.is_empty() {
            "(no override)".to_owned()
        } else {
            s.to_owned()
        }
    };
    let overrides: Vec<String> = d
        .overrides
        .iter()
        .map(|o| {
            let field = ResumeOverrideField::from_raw_value(&o.field)
                .map_or(o.field.as_str(), |f| f.label());
            format!(
                "{} · {field}: {} → {}",
                entry_name(&o.entry),
                overridden(&o.from),
                overridden(&o.to)
            )
        })
        .collect();
    let headline = if d.same {
        "No difference in bullets, overrides, section order or keywords. The two versions can still have been made differently.".into()
    } else {
        let keywords = d.keywords.added.len() + d.keywords.removed.len();
        let counts: Vec<String> = [
            (added.len(), "added".to_owned()),
            (removed.len(), "removed".to_owned()),
            (moved.len(), "moved".to_owned()),
            (
                overrides.len(),
                format!("override{} changed", words::plural(overrides.len() as i64)),
            ),
            (
                usize::from(d.section_order.is_some()),
                "section order changed".to_owned(),
            ),
            (
                keywords,
                format!("keyword{} changed", words::plural(keywords as i64)),
            ),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        format!(
            "v{} to v{}: {}",
            d.from.version,
            d.to.version,
            counts.join(", ")
        )
    };
    let side = |s: &ResumeDiffSide| {
        let mut parts = vec![format!("v{}", s.version), words::source(Some(&s.source))];
        parts.extend(kept_line(s.scope.as_deref(), &s.lock));
        if let Some(own) = &s.instruction {
            parts.push(format!("asked: {}", words::clipped(own, 140)));
        } else if let Some(line) = versions
            .iter()
            .find(|v| v.version == s.version)
            .and_then(|v| instruction(v, versions))
        {
            parts.push(format!("asked {}", words::clipped(&line.display(), 160)));
        }
        parts.join(SEPARATOR)
    };
    ResumeDiffView {
        title: format!("v{} → v{}", d.from.version, d.to.version),
        headline,
        from_line: side(&d.from),
        to_line: side(&d.to),
        same: d.same,
        added,
        removed,
        moved,
        overrides,
        section_order: d
            .section_order
            .as_ref()
            .map(|o| format!("{} → {}", o.from.join(", "), o.to.join(", "))),
        keywords_added: d.keywords.added.clone(),
        keywords_removed: d.keywords.removed.clone(),
    }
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
pub fn make_coverage(
    c: &ResumeCoverage,
    pool: Option<&ResumePool>,
    dirty: bool,
) -> ResumeCoverageView {
    let version = c.version.unwrap_or(0);
    let judged = c.judged();
    let headline = if judged == 0 {
        "No keyword could be judged, so there is no coverage to report.".into()
    } else {
        let what = if c.base {
            "your base selection".into()
        } else {
            format!("v{version}")
        };
        format!("{what} covers {} of {judged} judged keywords.", c.hit.len())
    };
    let scope_line = if c.base {
        "Measured on your base selection: this job has no saved version yet.".into()
    } else {
        format!(
            "Measured on v{version} as saved.{}",
            if dirty {
                " Your unsaved edits are not counted."
            } else {
                ""
            }
        )
    };
    let mut notes: Vec<String> = c
        .keywords_error
        .iter()
        .map(|e| words::clipped(e, words::CLIP))
        .collect();
    if c.terms_truncated {
        notes.push(format!(
            "{} terms were asked about and only the first 200 were judged. The rest are in no list below.",
            c.terms_total
        ));
    }
    if !c.unjudged.is_empty() {
        let n = c.unjudged.len();
        notes.push(format!(
            "{n} phrase{} could not be matched at all. They are not counted as misses.",
            words::plural(n as i64)
        ));
    }
    let bullet = |id: &String| ResumeCoverageHitRowBullet {
        id: id.clone(),
        text: pool.and_then(|p| p.bullet_text(id)).map(str::to_owned),
    };
    ResumeCoverageView {
        headline,
        scope_line,
        source_line: source_line(&c.keywords_source),
        notes,
        hits: c
            .hit
            .iter()
            .map(|h| ResumeCoverageHitRow {
                term: h.term.clone(),
                count: h.n,
                bullets: h.bullets.iter().map(bullet).collect(),
            })
            .collect(),
        swappable: c.swappable(),
        uncovered: c.uncovered.clone(),
        unjudged: c.unjudged.clone(),
        unresolved: c.unresolved.clone(),
        gap_missing: c.gap_missing.clone(),
    }
}

/// Whose terms were judged, in words.
pub fn source_line(source: &str) -> String {
    match source {
        "posting" => "Judged on the posting's keywords.".into(),
        "jd_keywords" => {
            "Judged on the keywords the tailoring model took from the posting (the posting's own could not be read)."
                .into()
        }
        "posting+jd_keywords" => {
            "Judged on the posting's keywords and the ones the tailoring model took from it.".into()
        }
        "none" => "No keywords were available to judge.".into(),
        other => format!("Judged on keywords this app does not recognise ({}).", words::clipped(other, 40)),
    }
}

// MARK: - Orphan last lines

/// The bullets rkb's fit report named with an orphan last line. They are not a structured field of the
/// version: vani writes them into a note as `... (orphan b1, orphan b2, long b3)` (cmd, internal/rkbresume
/// `fitIDs`, at most 8 of each kind), so they are read back from the note text and only ids that are on the
/// page count. A note that names more than 8 is cut by vani, so this can miss some, never invent one.
///
/// Swift's `ResumeOrphans.ids`.
pub fn orphan_ids(notes: &[String], bullets: &[ResumeBulletRef]) -> HashSet<String> {
    let named: HashSet<&str> = notes
        .iter()
        .flat_map(|note| note.split("orphan ").skip(1))
        .filter_map(|rest| {
            rest.split(|c: char| c.is_whitespace() || c == ',' || c == ')')
                .next()
        })
        .collect();
    bullets
        .iter()
        .map(|b| &b.id)
        .filter(|id| named.contains(id.as_str()))
        .cloned()
        .collect()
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
    if jobs.is_empty() {
        return None;
    }
    let names: Vec<String> = jobs
        .iter()
        .map(|j| words::clipped(j, 80))
        .filter(|n| !n.is_empty())
        .take(8)
        .collect();
    let more = if jobs.len() > 8 {
        format!("\nand {} more", jobs.len() - 8)
    } else {
        String::new()
    };
    Some(ResumeQuitPrompt {
        title: if jobs.len() == 1 {
            "Quit and discard your unsaved resume edits?".into()
        } else {
            format!(
                "Quit and discard unsaved resume edits in {} windows?",
                jobs.len()
            )
        },
        message: format!(
            "These Resume Studio windows have edits that were not fitted, so they are not saved as a version:\n{}{more}\nQuitting discards them. This cannot be undone.",
            names.join("\n")
        ),
        quit: "Quit and Discard".into(),
        stay: "Keep Editing".into(),
    })
}

#[cfg(test)]
mod tests;
