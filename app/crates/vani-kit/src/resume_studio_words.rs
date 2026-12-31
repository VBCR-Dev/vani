//! The words of Resume Studio, as pure functions so the views stay thin and the wording is tested.
//!
//! One rule runs through all of it: a check that did not run is never worded like one that passed.
//! Each check state maps to a `ResumeCheckLevel`; only `Ok` is drawn as a pass, and `NotRun` (not run,
//! could not run, unknown, an unrecognised value, or no value at all) is never `Ok`.
//!
//! The free functions are Swift's `ResumeWords`, with the members ResumeEdit.swift and ResumeVersions.swift add.

use std::path::Path;

use unicode_segmentation::UnicodeSegmentation;

use crate::resume_edit::{is_decimal_number, is_letter};
use crate::resume_studio::{
    ResumeBudget, ResumeCost, ResumeDryRun, ResumeEligibility, ResumeFailure, ResumeSaved,
};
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
    id.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MODEL_NAME)
}

/// Sentence-initial form of `display_model`.
pub fn sentence_model(id: Option<&str>) -> &str {
    match display_model(id) {
        MODEL_NAME => "The tailoring model",
        m => m,
    }
}

/// Swift's default `max` for `clipped`.
pub(crate) const CLIP: usize = 240;
/// Swift's default `max` for `detail_text`: room for a multi-rule lint report with the bullets it left off.
const DETAIL_CLIP: usize = 600;

/// The first `n` characters of `s`, as Swift's `String.prefix` counts them.
pub(crate) fn prefix(s: &str, n: usize) -> &str {
    s.grapheme_indices(true)
        .nth(n)
        .map_or(s, |(at, _)| &s[..at])
}

/// "s" for any count but one.
pub(crate) fn plural(n: i64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Each name clipped to `max`, joined by commas.
pub(crate) fn clipped_list(names: &[String], max: usize) -> String {
    names
        .iter()
        .map(|n| clipped(n, max))
        .collect::<Vec<_>>()
        .join(", ")
}

fn word(short: &str, long: impl Into<String>, level: ResumeCheckLevel) -> ResumeCheckWord {
    ResumeCheckWord {
        short: short.into(),
        long: long.into(),
        level,
    }
}

// MARK: Check states

/// A version's eligibility. `fresh` is true when vani just checked it (a `show` without
/// `--no-check`); false for the state stored when the version was built, which `use` checks
/// again before binding, so "current" is then worded as what it was.
pub fn eligibility(state: Option<&str>, fresh: bool) -> ResumeCheckWord {
    use ResumeCheckLevel::*;
    match state {
        Some("current") if fresh => word(
            "Vouched for",
            "Your knowledge base still vouches for every bullet on this version.",
            Ok,
        ),
        Some("current") => word(
            "Vouched for when built",
            "Your knowledge base vouched for every bullet when this version was built. Using it checks again.",
            Ok,
        ),
        Some("stale") => word(
            "Out of date",
            "Some bullets are no longer vouched for by your knowledge base. Revalidate the version, or build again.",
            Bad,
        ),
        Some("unknown") => word(
            "Not checked",
            "This version could not be checked against your knowledge base, so it is not treated as vouched for.",
            NotRun,
        ),
        None | Some("") => word(
            "Not checked",
            "Vani did not say whether your knowledge base vouches for this version.",
            NotRun,
        ),
        Some(other) => word(
            "Unrecognised",
            format!(
                "Vani reported an eligibility state this app does not know ({}), so it is not treated as vouched for.",
                clipped(other, 40)
            ),
            NotRun,
        ),
    }
}

pub fn fit(state: Option<&str>) -> ResumeCheckWord {
    use ResumeCheckLevel::*;
    match state {
        Some("passed") => word("Fits", "The page was fitted in Chrome and fits.", Ok),
        Some("soft") => word(
            "Fits, with a note",
            "The page fits, with a layout flaw rkb flagged (see the notes). It can be used; check it in Preview.",
            Caution,
        ),
        Some("failed") => word(
            "Does not fit",
            "The page did not fit. This version cannot be used.",
            Bad,
        ),
        Some("not_run") => word(
            "Layout not measured",
            "The layout was never measured, so there is no PDF to use.",
            NotRun,
        ),
        Some("could_not_run") => word(
            "Layout could not be measured",
            "Chrome or the PDF tools could not measure the layout, so this page is not known to fit.",
            NotRun,
        ),
        None | Some("") => word(
            "Layout not known",
            "Vani did not say whether the page fits.",
            NotRun,
        ),
        Some(other) => word(
            "Unrecognised",
            format!(
                "Vani reported a fit state this app does not know ({}), so the page is not treated as fitting.",
                clipped(other, 40)
            ),
            NotRun,
        ),
    }
}

pub fn lint(state: Option<&str>) -> ResumeCheckWord {
    use ResumeCheckLevel::*;
    match state {
        Some("passed") => word("Lint passed", "rkb's lint passed.", Ok),
        Some("failed") => word("Lint failed", "rkb's lint failed on this page.", Bad),
        Some("not_run") => word("Lint not run", "rkb's lint did not run.", NotRun),
        _ => word(
            "Lint unknown",
            "Vani did not report a lint result this app knows, so the page is not treated as linted.",
            NotRun,
        ),
    }
}

pub fn figures(state: Option<&str>) -> ResumeCheckWord {
    use ResumeCheckLevel::*;
    match state {
        Some("verified") => word(
            "Figures verified",
            "Every figure on the page is one the validator backs.",
            Ok,
        ),
        Some("dropped") => word(
            "Figures dropped",
            "A figure the validator does not back was left off the page.",
            Caution,
        ),
        Some("not_run") => word("Figures not checked", "Figures were not checked.", NotRun),
        _ => word(
            "Figures unknown",
            "Vani did not report a figures result this app knows, so they are not treated as verified.",
            NotRun,
        ),
    }
}

/// "tailored", "base selection (not tailored)", "edited by hand", "revalidated".
pub fn source(source: Option<&str>) -> String {
    match source {
        Some("tailored") => "tailored".into(),
        Some("base") => "base selection (not tailored)".into(),
        Some("edited") => "edited by hand".into(),
        Some("revalidated") => "revalidated".into(),
        None | Some("") => "source not known".into(),
        Some(other) => clipped(other, 30),
    }
}

// MARK: Money

/// "$0.42", "<$0.001": the retriage word for money, so the two features say a price one way.
pub fn money(v: f64) -> String {
    crate::retriage::money(v)
}

/// "$0.031", or "at least $0.031" when a turn's cost was unknown, so the figure is a lower bound.
pub fn cost_phrase(cost: &ResumeCost) -> Option<String> {
    let usd = cost.usd.filter(|v| *v > 0.0)?;
    Some(if cost.complete {
        money(usd)
    } else {
        format!("at least {}", money(usd))
    })
}

// MARK: Before the spend

/// `redraft` is what was asked for (a redraft); vani's own echo in the dry run, when it has one, is what is
/// worded, so the owner confirms what vani will do and not only what the app meant to send.
pub fn confirmation(dry: &ResumeDryRun, redraft: Option<&ResumeRedraft>) -> ResumeConfirmation {
    let model = display_model(dry.model.as_deref());
    let leading_model = sentence_model(dry.model.as_deref());
    let sent_text = sent_line(dry.model.as_deref());
    let is_redraft = redraft.is_some() || dry.from.is_some();
    let from = redrafted_from(dry, redraft);
    let made_from_text = if from == 0 {
        None
    } else if from == dry.current {
        Some(format!(
            "A new version is made from v{from}, the current one, and replaces it as the current version."
        ))
    } else {
        let current = if dry.current > 0 {
            format!(", v{}", dry.current)
        } else {
            String::new()
        };
        Some(format!(
            "A new version is made from v{from}. It does not replace the current version{current}; make it current afterwards if you want it."
        ))
    };
    let redraft_text = is_redraft.then(|| redraft_sentence(dry, redraft));
    let Some(e) = dry.estimate.as_ref().filter(|_| dry.opus_usable) else {
        let why = dry
            .no_model
            .as_deref()
            .map_or_else(|| "no reason was given".into(), |r| clipped(r, 200));
        let what = if is_redraft {
            "no redraft can be made"
        } else {
            "a tailored resume cannot be built"
        };
        // A redraft needs the tailoring model: the base selection is not a redraft and would not keep what was kept.
        return ResumeConfirmation {
            cost_text: None,
            sent_text,
            price_source: None,
            can_confirm: false,
            blocked_reason: Some(format!("{leading_model} cannot run right now ({why}), so {what} and nothing can be spent.")),
            offers_base: !is_redraft,
            base_note: (!is_redraft).then(|| {
                "Build base selection anyway uses your base choice of bullets, with no model and no cost. It is a fallback, not tailored to this posting, and it does not replace a current version this job already has.".into()
            }),
            made_from_text,
            redraft_text,
        };
    };
    let cost_text = [
        format!("At most {}", money(e.max_usd)),
        format!("up to {} turn{}", e.turns, plural(e.turns)),
        format!(
            "{} input tokens at most",
            crate::jobs::formatted(e.input_tokens)
        ),
        cap_text(&dry.budget, e.cap_reached),
    ]
    .join(" · ");
    let blocked_reason = e.cap_reached.then(|| {
        format!(
            "What is left of today's cap (decide.daily_usd.llm in Vani's config) is less than the first turn can cost, so {model} cannot be asked until it resets."
        )
    });
    ResumeConfirmation {
        cost_text: Some(cost_text),
        sent_text,
        price_source: e.price_source.clone(),
        can_confirm: blocked_reason.is_none(),
        blocked_reason,
        offers_base: false,
        base_note: None,
        made_from_text,
        redraft_text,
    }
}

/// The version a build is made from: vani's echo, else what was asked, else the current one (0 for none).
fn redrafted_from(dry: &ResumeDryRun, redraft: Option<&ResumeRedraft>) -> i64 {
    dry.from.or(redraft.map(|r| r.from)).unwrap_or(dry.current)
}

/// "Redraft of v3: re-picks only GPU Systems, keeps Summary and Experience, and sends your 62-character
/// instruction with the posting (it is never printed on the page)."
pub(crate) fn redraft_sentence(dry: &ResumeDryRun, redraft: Option<&ResumeRedraft>) -> String {
    let from = redrafted_from(dry, redraft);
    let (scope, lock, runes) = if dry.from.is_some() {
        (
            dry.scope.as_deref(),
            dry.lock.as_slice(),
            dry.instruction_runes,
        )
    } else {
        match redraft {
            Some(r) => (
                r.scope.as_deref(),
                r.lock.as_slice(),
                r.trimmed_instruction().map(|t| t.chars().count() as i64),
            ),
            None => (None, &[][..], None),
        }
    };
    let mut line = match scope.filter(|s| !s.is_empty()) {
        Some(scope) => format!("Redraft of v{from}: re-picks only {}", clipped(scope, 60)),
        None => format!("Redraft of v{from}: re-picks the whole page"),
    };
    if !lock.is_empty() {
        line.push_str(&format!(", keeps {}", clipped_list(lock, 40)));
    }
    if let Some(runes) = runes {
        line.push_str(&format!(
            ", and sends your {runes}-character instruction with the posting (it is never printed on the page)"
        ));
    }
    line + "."
}

/// Why a version is out of date, naming what the knowledge base found: the counts and the bullet ids (never
/// text), including a figure rkb no longer double-verifies. None for a current version.
pub fn eligibility_detail(e: Option<&ResumeEligibility>) -> Option<String> {
    let e = e.filter(|e| e.state != "current")?;
    let ids = |list: &[String]| {
        let more = if list.len() > 6 {
            format!(" and {} more", list.len() - 6)
        } else {
            String::new()
        };
        list[..list.len().min(6)].join(", ") + &more
    };
    let mut parts: Vec<String> = [
        ("rkb no longer double-verifies a figure in ", &e.unverified),
        ("reworded in the bank: ", &e.reworded),
        ("gone from the bank: ", &e.gone),
        ("no longer eligible: ", &e.ineligible),
    ]
    .into_iter()
    .filter(|(_, list)| !list.is_empty())
    .map(|(what, list)| format!("{what}{}", ids(list)))
    .collect();
    parts.extend(
        e.why
            .as_deref()
            .filter(|w| !w.is_empty())
            .map(|w| clipped(w, 300)),
    );
    (!parts.is_empty()).then(|| parts.join("; ") + ".")
}

/// The cap clause: spent, how much is left, or that the spend could not be read.
pub(crate) fn cap_text(b: &ResumeBudget, cap_reached: bool) -> String {
    match (cap_reached, b.daily_cap_usd, b.remaining_usd) {
        (true, Some(cap), _) => format!("the daily cap of {} is nearly spent", money(cap)),
        (true, None, _) => "the daily cap is nearly spent".into(),
        (false, Some(cap), Some(remaining)) => {
            format!("daily cap {}, {} left", money(cap), money(remaining))
        }
        (false, Some(cap), None) => {
            format!("daily cap {}, today's spend could not be read", money(cap))
        }
        (false, None, Some(remaining)) => format!("{} left today", money(remaining)),
        (false, None, None) => {
            "the daily cap was not reported, and today's spend could not be read".into()
        }
    }
}

// MARK: After

/// "v3 saved: tailored, 2 pages, fits. It is now the current version." / why it is not current.
pub fn saved_line(saved: &ResumeSaved) -> String {
    let v = &saved.version;
    let mut line = format!(
        "v{} saved: {}, {}, {}.",
        v.version,
        source(Some(&v.source)),
        pages_phrase(v.pages),
        fit(Some(&v.checks.fit)).short.to_lowercase()
    );
    if saved.current_moved {
        line.push_str(" It is now the current version.");
    } else if let Some(note) = saved.current_note.as_deref().filter(|n| !n.is_empty()) {
        line.push(' ');
        line.push_str(&clipped(note, CLIP));
    }
    if !saved.dropped_stale.is_empty() {
        line.push_str(&format!(" Dropped: {}.", saved.dropped_stale.join(", ")));
    }
    line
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
    let cost = cost?;
    Some(format!(
        "Charged {} over {} turn{}",
        cost_phrase(cost)?,
        cost.turns,
        plural(cost.turns)
    ))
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
    "bad_request",
    "unknown_key",
    "ledger",
    "config",
    "store",
    "not_found",
    "damaged",
    "unsupported",
    "full",
    "busy",
    "not_usable",
    "stale",
    "unchecked",
    "not_stale",
    "failed",
    "kb",
    "render",
    "lint",
    "fit",
    "too_large",
    "pages",
    "timeout",
    "cancelled",
    "kb_changed",
    "no_model",
    "ineligible",
    "bad_edit",
    "figures",
    "bad_instruction",
    "bad_scope",
    "scope",
    "redraft",
    "account",
    "keychain",
    "settings",
    "provider",
    "budget",
    "budget_exhausted",
    "cap_reached",
    "no_reply",
    "unreadable_reply",
    "bind",
];

/// Plain words for a failure; none for a `cancelled` that cost nothing (the owner stopped it).
pub fn failure(f: &ResumeFailure, model: Option<&str>) -> Option<ResumeFailureText> {
    let detail = detail_text(&f.message, DETAIL_CLIP);
    let leading_model = sentence_model(model);
    // Whether trying again makes sense, and what else the owner may choose, unless an arm says otherwise.
    let mut can_retry = false;
    let mut offer = None;
    let message = match f.code.as_str() {
        "cancelled" => {
            f.cost.as_ref()?;
            "Stopped. Nothing was saved.".into()
        }
        "busy" => {
            can_retry = true;
            "Another resume build or render is already running (Vani allows one at a time). Nothing was spent. Try again when it finishes.".into()
        }
        "kb_changed" => {
            offer = Some(ResumeOffer::BuildAgain);
            can_retry = true;
            "Your knowledge base changed while the resume was being built, so the build was thrown away. Build again."
                .into()
        }
        "no_model" => {
            offer = Some(ResumeOffer::BuildBase);
            format!(
                "{leading_model} cannot run right now ({detail}), so no tailored resume was built and nothing was spent."
            )
        }
        "stale" => {
            offer = Some(ResumeOffer::Revalidate);
            let what = f
                .eligibility
                .as_ref()
                .and_then(ResumeEligibility::summary)
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            format!(
                "This version is out of date: your knowledge base no longer vouches for every bullet on it{what}. Revalidate it, or build again."
            )
        }
        "unchecked" => {
            can_retry = true;
            "This version could not be checked against your knowledge base, so Vani will not use it. Nothing was changed. Try again.".into()
        }
        "ineligible" => format!("The edit uses a bullet the knowledge base does not offer for this page: {detail}"),
        "bad_edit" => format!("The edit is not a page Vani can build: {detail}"),
        // Go's message names the rule, never the text.
        "bad_instruction" => {
            format!(
                "Vani did not accept the instruction: {} Nothing was spent. Change it, or leave it out.",
                stop(&detail)
            )
        }
        "bad_scope" => format!("Vani cannot re-pick or keep what you chose: {} Nothing was spent.", stop(&detail)),
        "scope" => format!(
            "{leading_model} changed a part you asked to keep, even after one retry, so no page was built and nothing was saved. {detail}"
        ),
        "redraft" => format!(
            "{leading_model}'s choices did not make a page that keeps what you asked to keep, so nothing was saved. Your base selection is not built in its place. {detail}"
        ),
        "not_stale" => {
            offer = Some(ResumeOffer::BuildAgain);
            "Your knowledge base still vouches for this version, so there is nothing to revalidate. If it cannot be used for another reason (its layout was never measured, or it was recorded unchecked), build again.".into()
        }
        "not_usable" => {
            offer = Some(ResumeOffer::BuildAgain);
            format!(
                "This version cannot be used: its layout did not pass, its bullets were not vouched for when it was built, or it has no PDF. {detail} Build again."
            )
        }
        "timeout" => {
            can_retry = true;
            "Vani did not finish in time. Nothing is saved unless a new version appears in the list.".into()
        }
        "config" => format!("Vani's configuration cannot build a resume: {detail}"),
        "kb" => format!("The knowledge base could not be read: {detail}"),
        "fit" => format!("The page could not be made to fit its page budget: {detail}"),
        "lint" => format!("rkb's lint refused the page: {detail}"),
        "render" => format!("rkb could not render the page: {detail}"),
        "pages" => format!("The page is not one to two pages long: {detail}"),
        "figures" => format!("A figure on the page is not one the validator backs: {detail}"),
        "too_large" => detail,
        "unknown_key" => "Vani no longer has this posting in its ledger. Refresh the list.".into(),
        "ledger" => format!("Vani could not read its ledger: {detail}"),
        "bad_request" => format!("Vani did not accept the request: {detail}"),
        "not_found" => format!("That version does not exist any more: {detail}"),
        "damaged" => {
            format!(
                "This job's saved resume is damaged: {detail} Nothing was changed. It is not the same as having no resume."
            )
        }
        "unsupported" => {
            format!(
                "This job's saved resumes were written by a newer Vani than this one can read: {detail} Nothing was changed."
            )
        }
        "store" => format!("Vani could not read or write its resume store: {detail}"),
        "full" => format!("Vani's resume store is full (20 versions for a job, 200 jobs): {detail}"),
        "failed" => format!("Vani could not finish this resume step: {detail}"),
        "budget" | "budget_exhausted" | "cap_reached" => {
            "Today's daily language-model cap is spent (decide.daily_usd.llm in Vani's config). Try again tomorrow."
                .into()
        }
        "provider" => {
            can_retry = true;
            format!("{leading_model} could not be reached, or did not answer in time. Nothing was saved.")
        }
        "account" => format!(
            "anthropic-account could not start Vani with an Anthropic key: {detail}. Check the Anthropic account in Settings, or run `anthropic-account doctor`."
        ),
        "settings" => format!("Vani Apply's settings could not be read: {detail}"),
        "keychain" | "no_reply" | "unreadable_reply" => {
            can_retry = true;
            detail
        }
        // This app's own: vani bound the version, the browsers' copy could not be saved. The sentence is complete.
        "bind" => {
            can_retry = true;
            f.message.clone()
        }
        code if detail.is_empty() => format!("The resume step failed ({}).", clipped(code, 40)),
        _ => detail,
    };
    let cost_note = f.cost.as_ref().and_then(cost_phrase).map(|phrase| {
        let recorded = if f.attempt_recorded {
            "Vani recorded the attempt."
        } else {
            "Vani could not record the attempt."
        };
        format!("{leading_model} was asked and charged {phrase}, but nothing was saved; {recorded}")
    });
    Some(ResumeFailureText {
        message,
        cost_note,
        can_retry,
        offer,
    })
}

/// `s` as the end of a sentence: Go's messages carry no full stop, and a sentence follows them.
pub(crate) fn stop(s: &str) -> String {
    if s.is_empty() || s.ends_with(['.', '!', '?', ')', '"']) {
        s.into()
    } else {
        format!("{s}.")
    }
}

/// `s` trimmed and cut to `max` characters with "…" after a cut. `CLIP` is Swift's default `max`.
pub fn clipped(s: &str, max: usize) -> String {
    let t = s.trim();
    let kept = prefix(t, max);
    if kept.len() == t.len() {
        t.into()
    } else {
        format!("{kept}…")
    }
}

/// vani's message without its `jobs resume: ` or `resume: ` prefix, clipped.
pub(crate) fn detail_text(s: &str, max: usize) -> String {
    let t = s.trim();
    let t = ["jobs resume: ", "resume: "]
        .into_iter()
        .find_map(|p| t.strip_prefix(p))
        .unwrap_or(t);
    clipped(t, max)
}

// MARK: Hand-off and names

/// What a `gaps` reply says happened. Only `written: true` is worded as sent: a dry run, a job with nothing
/// to hand over and a retry that adds nothing all say `written: false`, and each is worded as what it is.
pub fn hand_off(g: &ResumeGaps) -> String {
    let n = g.terms.len();
    let terms = format!("{n} term{}", plural(n as i64));
    let cut = if g.terms_truncated {
        " Only the first terms were kept: the rest were over the hand-off's bound."
    } else {
        ""
    };
    let note = || {
        g.note
            .as_deref()
            .map(|n| format!(" {}", clipped(n, 200)))
            .unwrap_or_default()
    };
    if g.written {
        let file = g
            .file
            .as_deref()
            .and_then(|f| Path::new(f).file_name())
            .map_or("the hand-off file".into(), |f| f.to_string_lossy());
        return format!(
            "Sent {terms} to your career session: written to {file} in Vani's resumes folder. It reads them from there.{cut}"
        );
    }
    if g.dry_run {
        return if n == 0 {
            format!("Nothing to hand over.{}", note())
        } else {
            format!("{terms} would be written. Nothing has been written yet.{cut}")
        };
    }
    if g.unchanged {
        return "Nothing was added: the file's newest line for this job already holds exactly these terms.".into();
    }
    format!("Nothing was written.{}", note())
}

/// The file a version's PDF is named for the owner: `Resume_<Company>.pdf` (vani's `resumeFileName`,
/// cmd/vani/resumecmd.go: runs of letters and digits joined by `_`, at most 60 characters), `Resume.pdf`
/// when the company has none.
pub fn resume_file_name(company: &str) -> String {
    let words: Vec<&str> = company
        .split(|c| !(is_letter(c) || is_decimal_number(c)))
        .filter(|w| !w.is_empty())
        .collect();
    let joined: String = words.join("_").chars().take(60).collect();
    match joined.trim_end_matches('_') {
        "" => "Resume.pdf".into(),
        name => format!("Resume_{name}.pdf"),
    }
}

#[cfg(test)]
mod tests;
