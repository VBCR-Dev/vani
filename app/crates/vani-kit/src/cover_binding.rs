//! Port of `macos/Sources/VaniApplyKit/CoverBinding.swift`.
//!
//! The one place a used cover letter is bound to a job's page keys in the browsers' cover store
//! (CoverStore) and logged. Mirrors resume_binding so Vani Apply writes cover letters under the
//! canonical posting URL keys (`resume_page_key::posting_key`) that the extension queries via
//! `coverInfo`, `coverGet`, and `coverOpen`.

use crate::bank_store::{ActivityEntryEvent, BankStore, Source};
use crate::cover_store::{CoverStore, CoverStoreEntry, CoverStoreFailure};
use crate::resume_binding::{ResumeBindingKeyFailure, ResumeBindingTargets, distinct, log_chosen};

/// The name a letter is bound under when the caller has none of its own.
pub const DEFAULT_NAME: &str = "Cover_Letter.pdf";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverBindingBound {
    pub key: String,
    pub entry: CoverStoreEntry,
}

/// A key the store refused after another was bound (full, or an I/O failure): the resume binding's type.
pub type CoverBindingKeyFailure = ResumeBindingKeyFailure;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverBindingOutcome {
    /// Keys now bound, in the order given.
    pub bound: Vec<CoverBindingBound>,
    /// Keys that were not, when at least one was. Never silent: the caller says so.
    pub failures: Vec<CoverBindingKeyFailure>,
}

/// The keys a job's cover letter is bound under: `resume_page_key::posting_key` of `url` and of `apply_url`,
/// reusing `resume_binding::targets` so resume and cover-letter URL normalization stay identical.
pub fn targets(url: Option<&str>, apply_url: Option<&str>) -> ResumeBindingTargets {
    let mut result = crate::resume_binding::targets(url, apply_url);
    for sentence in &mut result.skipped {
        *sentence = sentence.replace("browser resume", "browser cover letter");
    }
    result
}

/// Bind `pdf` (optional) and `body` under each of `keys` (already reduced to page keys; a repeated key
/// is bound once). One `Cover {"chosen":1}` activity entry is written when at least one key was bound,
/// whatever their number. Never logs cover-letter text, file names, or posting URLs.
pub fn bind(
    name: &str,
    pdf: Option<&[u8]>,
    body: &str,
    keys: &[String],
    letters: &CoverStore,
    store: Option<&BankStore>,
    source: Source,
) -> Result<CoverBindingOutcome, CoverStoreFailure> {
    let keys = distinct(keys);
    if keys.is_empty() {
        return Err(CoverStoreFailure::new(
            "bad_request",
            "there is no page key to save the cover letter under",
        ));
    }
    let mut bound = Vec::new();
    let mut failures = Vec::new();
    for key in keys {
        match letters.put(key, name, pdf, body) {
            Ok(entry) => bound.push(CoverBindingBound {
                key: key.clone(),
                entry,
            }),
            Err(f) => failures.push(CoverBindingKeyFailure {
                key: key.clone(),
                code: f.code,
                message: f.message,
            }),
        }
    }
    if bound.is_empty() {
        let first = failures.remove(0);
        return Err(CoverStoreFailure::new(first.code, first.message));
    }
    log_chosen(store, source, ActivityEntryEvent::Cover);
    Ok(CoverBindingOutcome { bound, failures })
}

/// Bind a used cover letter under the job's page keys. Refuses when no valid http(s) address exists,
/// leaving `CoverStore` and activity logs unchanged.
pub fn bind_used(
    name: &str,
    pdf: Option<&[u8]>,
    body: &str,
    targets: &ResumeBindingTargets,
    letters: &CoverStore,
    store: Option<&BankStore>,
    source: Source,
) -> Result<CoverBindingOutcome, CoverStoreFailure> {
    if targets.keys.is_empty() {
        let none = "this job has no address a browser cover letter can be saved under";
        return Err(CoverStoreFailure::new(
            "bad_request",
            targets.skipped.first().map_or(none, String::as_str),
        ));
    }
    bind(name, pdf, body, &targets.keys, letters, store, source)
}

/// What was bound, in a sentence, and every address that was not. A clean bind keeps the app's
/// long-standing sentence; a partial one names how many addresses were bound and why the rest were not.
pub fn note(outcome: &CoverBindingOutcome, targets: &ResumeBindingTargets, version: i64) -> String {
    if outcome.failures.is_empty() && targets.skipped.is_empty() {
        return format!("v{version} is the letter the browser may attach.");
    }
    let addresses = match outcome.bound.len() {
        1 => "1 address".to_owned(),
        n => format!("{n} addresses"),
    };
    let mut parts = vec![format!(
        "v{version} is the letter the browser may attach under {addresses} of this job."
    )];
    parts.extend(
        outcome
            .failures
            .iter()
            .map(|f| format!("One address was not saved: {}", f.message)),
    );
    parts.extend(targets.skipped.iter().cloned());
    parts.join(" ")
}

#[cfg(test)]
mod tests;
