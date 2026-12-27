//! The words of Resume Studio, as pure functions so the views stay thin and the wording is tested.
//!
//! One rule runs through all of it: a check that did not run is never worded like one that passed.
//! Each check state maps to a `ResumeCheckLevel`; only `Ok` is drawn as a pass, and `NotRun` (not run,
//! could not run, unknown, an unrecognised value, or no value at all) is never `Ok`.
//!
//! The free functions are Swift's `ResumeWords`, with the members ResumeEdit.swift and ResumeVersions.swift add.

use crate::resume_studio::{ResumeBudget, ResumeCost, ResumeDryRun, ResumeEligibility, ResumeFailure, ResumeSaved};
use crate::resume_studio_replies::{ResumeGaps, ResumeRedraft};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeCheckLevel {
    /// The check ran and passed.
    Ok,
    /// The check ran and passed with a note the owner should read.
    Caution,
    /// The check ran and failed, or the version is out of date.
    Bad,
    /// The check did not run, could not run, or this app does not know its state.
    NotRun,
}

/// One check state in words: a short chip and a sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeCheckWord {
    pub short: String,
    pub long: String,
    pub level: ResumeCheckLevel,
}

/// What the owner can do about a failure. Each is a choice, never done on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeOffer {
    /// Drop what went stale and rebuild (no model, nothing spent).
    Revalidate,
    /// Build a fresh tailored version (goes back through the cost confirmation).
    BuildAgain,
    /// Build the owner's base selection instead (`--allow-base`), because Opus cannot run.
    BuildBase,
}

/// A failure in plain words, whether trying again makes sense, and what else the owner may choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeFailureText {
    pub message: String,
    /// "The model was paid $0.031 ... " for a build that cost money and saved nothing; none otherwise.
    pub cost_note: Option<String>,
    pub can_retry: bool,
    pub offer: Option<ResumeOffer>,
}

/// The cost confirmation's content, from the estimate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeConfirmation {
    /// "At most $0.42 · up to 2 turns · 18,400 input tokens · daily cap $20, $18.75 left".
    pub cost_text: Option<String>,
    pub sent_text: String,
    pub price_source: Option<String>,
    /// Opus can run and the cap leaves room: Build may spend.
    pub can_confirm: bool,
    /// Why Build is disabled; none when it is not.
    pub blocked_reason: Option<String>,
    /// Opus cannot run: the explicit "Build base selection anyway" choice is offered (it spends nothing).
    pub offers_base: bool,
    /// What a base build is, said beside its button.
    pub base_note: Option<String>,
    /// The job already has a current version, which a new build is made from (a redraft says which one).
    pub made_from_text: Option<String>,
    /// What a redraft re-picks and keeps; none for a plain build.
    pub redraft_text: Option<String>,
}

/// What the app calls the tailoring model when no model id is known.
pub const MODEL_NAME: &str = "the tailoring model";

/// The sentence on the card and the confirmation: what is sent, and what never is.
pub fn sent_line(model: Option<&str>) -> String {
    format!(
        "Sent to {}: the posting's text and the bullets your knowledge base offers for it. Never your name, contact details or work authorization.",
        display_model(model)
    )
}

/// Shows the active model id when present, falling back to `MODEL_NAME`.
pub fn display_model(id: Option<&str>) -> &str {
    id.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(MODEL_NAME)
}

/// Sentence-initial form of `display_model`.
pub fn sentence_model(id: Option<&str>) -> &str {
    match display_model(id) {
        MODEL_NAME => "The tailoring model",
        m => m,
    }
}

// MARK: Check states

/// A version's eligibility. `fresh` is true when vani just checked it (a `show` without
/// `--no-check`); false for the state stored when the version was built, which `use` checks
/// again before binding, so "current" is then worded as what it was.
pub fn eligibility(state: Option<&str>, fresh: bool) -> ResumeCheckWord {
    todo!()
}

pub fn fit(state: Option<&str>) -> ResumeCheckWord {
    todo!()
}

pub fn lint(state: Option<&str>) -> ResumeCheckWord {
    todo!()
}

pub fn figures(state: Option<&str>) -> ResumeCheckWord {
    todo!()
}

/// "tailored", "base selection (not tailored)", "edited by hand", "revalidated".
pub fn source(source: Option<&str>) -> String {
    todo!()
}

// MARK: Money

/// "$0.42", "<$0.001": the retriage word for money, so the two features say a price one way.
pub fn money(v: f64) -> String {
    crate::retriage::money(v)
}

/// "$0.031", or "at least $0.031" when a turn's cost was unknown, so the figure is a lower bound.
pub fn cost_phrase(cost: &ResumeCost) -> Option<String> {
    todo!()
}

// MARK: Before the spend

/// `redraft` is what was asked for (a redraft); vani's own echo in the dry run, when it has one, is what is
/// worded, so the owner confirms what vani will do and not only what the app meant to send.
pub fn confirmation(dry: &ResumeDryRun, redraft: Option<&ResumeRedraft>) -> ResumeConfirmation {
    todo!()
}

/// "Redraft of v3: re-picks only GPU Systems, keeps Summary and Experience, and sends your 62-character
/// instruction with the posting (it is never printed on the page)."
pub(crate) fn redraft_sentence(dry: &ResumeDryRun, redraft: Option<&ResumeRedraft>) -> String {
    todo!()
}

/// Why a version is out of date, naming what the knowledge base found: the counts and the bullet ids (never
/// text), including a figure rkb no longer double-verifies. None for a current version.
pub fn eligibility_detail(e: Option<&ResumeEligibility>) -> Option<String> {
    todo!()
}

/// The cap clause: spent, how much is left, or that the spend could not be read.
pub(crate) fn cap_text(b: &ResumeBudget, cap_reached: bool) -> String {
    todo!()
}

// MARK: After

/// "v3 saved: tailored, 2 pages, fits. It is now the current version." / why it is not current.
pub fn saved_line(saved: &ResumeSaved) -> String {
    todo!()
}

pub fn pages_phrase(pages: i64) -> String {
    match pages {
        ..=0 => "pages not known".into(),
        1 => "1 page".into(),
        n => format!("{n} pages"),
    }
}

/// "Charged $0.031" for a version's own build cost; none when no money was spent or none was reported.
pub fn cost_line(cost: Option<&ResumeCost>) -> Option<String> {
    todo!()
}

/// The cost of a version in a chip: "$0.031", "at least $0.031" when a turn's cost was unknown, none when
/// none was spent or reported (unknown is never "$0").
pub fn cost_chip(cost: Option<&ResumeCost>) -> Option<String> {
    cost.and_then(cost_phrase)
}

// MARK: Errors

/// Every code vani's `jobs resume` can write (cmd/vani/jobsresume.go, internal/rkbresume) and the
/// ones this app adds for what it could not ask. A test words each one.
pub const KNOWN_CODES: &[&str] = &[
    "bad_request", "unknown_key", "ledger", "config", "store", "not_found", "damaged", "unsupported", "full", "busy",
    "not_usable", "stale", "unchecked", "not_stale", "failed", "kb", "render", "lint", "fit", "too_large", "pages",
    "timeout", "cancelled", "kb_changed", "no_model", "ineligible", "bad_edit", "figures",
    "bad_instruction", "bad_scope", "scope", "redraft",
    "account", "keychain", "settings", "provider", "budget", "budget_exhausted", "cap_reached", "no_reply", "unreadable_reply", "bind",
];

/// Plain words for a failure; none for a `cancelled` that cost nothing (the owner stopped it).
pub fn failure(f: &ResumeFailure, model: Option<&str>) -> Option<ResumeFailureText> {
    todo!()
}

/// `s` as the end of a sentence: Go's messages carry no full stop, and a sentence follows them.
pub(crate) fn stop(s: &str) -> String {
    todo!()
}

/// `s` trimmed and cut to `max` characters with "…" after a cut. Swift's default `max` is 240.
pub fn clipped(s: &str, max: usize) -> String {
    todo!()
}

/// vani's message without its `jobs resume: ` or `resume: ` prefix, clipped. Swift's default `max` is 600.
pub(crate) fn detail_text(s: &str, max: usize) -> String {
    todo!()
}

// MARK: Hand-off and names

/// What a `gaps` reply says happened. Only `written: true` is worded as sent: a dry run, a job with nothing
/// to hand over and a retry that adds nothing all say `written: false`, and each is worded as what it is.
pub fn hand_off(g: &ResumeGaps) -> String {
    todo!()
}

/// The file a version's PDF is named for the owner: `Resume_<Company>.pdf` (vani's `resumeFileName`,
/// cmd/vani/resumecmd.go: runs of letters and digits joined by `_`, at most 60 characters), `Resume.pdf`
/// when the company has none.
pub fn resume_file_name(company: &str) -> String {
    todo!()
}
