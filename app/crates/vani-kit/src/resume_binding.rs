//! Port of `macos/Sources/VaniApplyKit/ResumeBinding.swift`.
//!
//! The one place a PDF is bound to a job's page keys in the browsers' resume store (ResumeStore) and
//! logged. Two callers go through it: the native protocol's `resumePut` (a browser's popup chose a file,
//! one key) and Resume Studio's "Use for this job" (a tailored version, under the posting's URL and its
//! application URL). It binds, writes the activity entry once, and tells the app, so a window that shows
//! the saved resume reloads (`ResumeBoundCenter`).

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use time::OffsetDateTime;

use crate::bank::iso_now;
use crate::bank_store::{ActivityEntry, ActivityEntryEvent, BankStore, Source};
use crate::resume_page_key;
use crate::resume_store::{ResumeStore, ResumeStoreEntry, ResumeStoreFailure, read_past};
use crate::resume_studio::ResumeUsed;

/// Told the page keys a resume was just bound under.
pub type ResumeBoundObserver = Arc<dyn Fn(&[String]) + Send + Sync>;

/// Who is told that a resume was bound to one or more page keys: Swift's NotificationCenter and its
/// `vaniResumeBound`. Observers run on the posting thread and hop to the main one themselves.
#[derive(Default)]
pub struct ResumeBoundCenter {
    observers: Mutex<ResumeBoundObservers>,
}

#[derive(Default)]
struct ResumeBoundObservers {
    next: u64,
    list: Vec<(u64, ResumeBoundObserver)>,
}

/// Names an observer to `ResumeBoundCenter::remove_observer`. Dropping it leaves the observer in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeBoundToken(u64);

static DEFAULT_CENTER: LazyLock<ResumeBoundCenter> = LazyLock::new(ResumeBoundCenter::default);

impl ResumeBoundCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// The process's own center, which every caller outside a test posts to.
    pub fn default_center() -> &'static ResumeBoundCenter {
        &DEFAULT_CENTER
    }

    fn observers(&self) -> MutexGuard<'_, ResumeBoundObservers> {
        self.observers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add_observer(&self, observer: ResumeBoundObserver) -> ResumeBoundToken {
        let mut observers = self.observers();
        let token = ResumeBoundToken(observers.next);
        observers.next += 1;
        observers.list.push((token.0, observer));
        token
    }

    pub fn remove_observer(&self, token: ResumeBoundToken) {
        self.observers().list.retain(|(id, _)| *id != token.0);
    }

    /// Calls every observer, with no lock held: one may add or remove observers.
    pub(crate) fn post(&self, keys: &[String]) {
        let list: Vec<ResumeBoundObserver> = self
            .observers()
            .list
            .iter()
            .map(|(_, o)| o.clone())
            .collect();
        for observer in list {
            observer(keys);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeBindingBound {
    pub key: String,
    pub entry: ResumeStoreEntry,
}

/// A key the store refused after another was bound (full, or an I/O failure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeBindingKeyFailure {
    pub key: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeBindingOutcome {
    /// Keys now bound, in the order given.
    pub bound: Vec<ResumeBindingBound>,
    /// Keys that were not, when at least one was. Never silent: the caller says so.
    pub failures: Vec<ResumeBindingKeyFailure>,
}

/// Bind `data` (a PDF, at most `ResumeStore::MAX_BYTES`) under each of `keys` (already reduced to page
/// keys; a repeated key is bound once). One `Resume {"chosen":1}` activity entry is written when at
/// least one key was bound, whatever their number, and the center is told the bound
/// keys. When none is bound the first failure is returned and nothing is logged or posted; when only
/// some are, the rest are in `failures`.
pub fn bind(
    data: &[u8],
    name: &str,
    keys: &[String],
    resumes: &ResumeStore,
    store: Option<&BankStore>,
    source: Source,
    center: &ResumeBoundCenter,
) -> Result<ResumeBindingOutcome, ResumeStoreFailure> {
    let keys = distinct(keys);
    if keys.is_empty() {
        return Err(ResumeStoreFailure::new(
            "bad_request",
            "there is no page key to save the resume under",
        ));
    }
    let mut bound = Vec::new();
    let mut failures = Vec::new();
    for key in keys {
        match resumes.put(key, name, data) {
            Ok(entry) => bound.push(ResumeBindingBound {
                key: key.clone(),
                entry,
            }),
            Err(f) => failures.push(ResumeBindingKeyFailure {
                key: key.clone(),
                code: f.code,
                message: f.message,
            }),
        }
    }
    if bound.is_empty() {
        let first = failures.remove(0);
        return Err(ResumeStoreFailure::new(first.code, first.message));
    }
    log_chosen(store, source, ActivityEntryEvent::Resume);
    center.post(&bound.iter().map(|b| b.key.clone()).collect::<Vec<_>>());
    Ok(ResumeBindingOutcome { bound, failures })
}

// A job's page keys

/// A URL of the job that Resume Studio binds under, and why one was left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeBindingTargets {
    /// The reduced page keys, posting page first, without repeats.
    pub keys: Vec<String>,
    /// One sentence for each address that has no key (never silent).
    pub skipped: Vec<String>,
    /// Both addresses reduce to one key (the same page, or one Workday posting).
    pub same_key: bool,
}

/// The keys a job's resume is bound under: `resume_page_key::posting_key` of `url` and of `apply_url`, which is
/// what the browser extension looks a page up by. An address with no key (not an http(s) page) is left
/// out and said so.
pub fn targets(url: Option<&str>, apply_url: Option<&str>) -> ResumeBindingTargets {
    let mut keys = Vec::new();
    let mut skipped = Vec::new();
    let mut present = 0;
    for (label, raw) in [("posting page", url), ("application page", apply_url)] {
        let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
            continue;
        };
        present += 1;
        match resume_page_key::posting_key(raw) {
            Some(key) if keys.contains(&key) => {}
            Some(key) => keys.push(key),
            None => skipped.push(format!(
                "The {label} has no address a browser resume can be saved under, so none is saved for it."
            )),
        }
    }
    let same_key = present == 2 && skipped.is_empty() && keys.len() == 1;
    ResumeBindingTargets {
        keys,
        skipped,
        same_key,
    }
}

// A version's PDF

/// Read the PDF a `use` named: an absolute path to a regular file (not a link), at most
/// `ResumeStore::MAX_BYTES`, starting `%PDF-`, whose SHA-256 is the one vani reported.
pub fn load_pdf(path: &str, sha256: &str) -> Result<Vec<u8>, ResumeStoreFailure> {
    let failed = |code: &str, why: &str| ResumeStoreFailure::new(code, why);
    let cap = ResumeStore::MAX_BYTES / 1024;
    let file = Path::new(path);
    if !file.is_absolute() || path.contains('\0') || !path.to_lowercase().ends_with(".pdf") {
        return Err(failed(
            "bad_request",
            "vani named a PDF path this app will not read",
        ));
    }
    let about = fs::symlink_metadata(file)
        .map_err(|_| failed("missing", "the version's PDF is not where vani said it is"))?;
    if !about.is_file() {
        return Err(failed(
            "bad_request",
            "vani named a PDF path that is not a plain file",
        ));
    }
    if about.len() > ResumeStore::MAX_BYTES as u64 {
        let size = about.len() / 1024;
        let why =
            format!("the version's PDF is {size} KB, over the {cap} KB a browser resume can be");
        return Err(failed("too_large", &why));
    }
    let opened =
        File::open(file).map_err(|_| failed("missing", "the version's PDF could not be opened"))?;
    let data = read_past(opened, ResumeStore::MAX_BYTES).unwrap_or_default();
    if data.len() > ResumeStore::MAX_BYTES {
        let why = format!("the version's PDF is over the {cap} KB a browser resume can be");
        return Err(failed("too_large", &why));
    }
    if !ResumeStore::is_pdf(&data) {
        return Err(failed("bad_request", "the version's file is not a PDF"));
    }
    if ResumeStore::hex(&data) != sha256.to_lowercase() {
        let why = "the version's PDF does not match the checksum vani reported; it was changed or damaged";
        return Err(failed("unreadable", why));
    }
    Ok(data)
}

/// Bind a version `use` just bound in vani's store for the browsers: read its PDF, check it, and bind it under
/// the job's page keys. `skipped` (addresses with no key) is carried into the outcome's note by the caller.
pub fn bind_used(
    used: &ResumeUsed,
    targets: &ResumeBindingTargets,
    resumes: &ResumeStore,
    store: Option<&BankStore>,
    center: &ResumeBoundCenter,
) -> Result<ResumeBindingOutcome, ResumeStoreFailure> {
    let refused = |why: &str| ResumeStoreFailure::new("bad_request", why);
    let name = ResumeStore::checked_name(&used.name)
        .ok_or_else(|| refused("the resume's file name was refused"))?;
    if targets.keys.is_empty() {
        let none = "this job has no address a browser resume can be saved under";
        return Err(refused(
            targets.skipped.first().map_or(none, String::as_str),
        ));
    }
    let data = load_pdf(&used.pdf_path, &used.pdf_sha256)?;
    bind(
        &data,
        &name,
        &targets.keys,
        resumes,
        store,
        Source::App,
        center,
    )
}

/// What was bound, in a sentence, and every address that was not.
pub fn note(outcome: &ResumeBindingOutcome, targets: &ResumeBindingTargets) -> String {
    let mut parts = vec![match outcome.bound.len() {
        _ if targets.same_key => "Saved for the browsers under this job's address.".to_owned(),
        1 => "Saved for the browsers under 1 address of this job.".to_owned(),
        n => format!("Saved for the browsers under {n} addresses of this job."),
    }];
    parts.extend(
        outcome
            .failures
            .iter()
            .map(|f| format!("One address was not saved: {}", f.message)),
    );
    parts.extend(targets.skipped.iter().cloned());
    parts.join(" ")
}

/// `keys` in order, each once.
pub(crate) fn distinct(keys: &[String]) -> Vec<&String> {
    let mut seen = HashSet::new();
    keys.iter().filter(|k| seen.insert(*k)).collect()
}

/// One `{"chosen":1}` activity entry. A log that cannot be written does not undo the binding.
pub(crate) fn log_chosen(store: Option<&BankStore>, source: Source, event: ActivityEntryEvent) {
    if let Some(store) = store {
        let at = iso_now(OffsetDateTime::now_utc());
        let counts = BTreeMap::from([("chosen".to_owned(), 1)]);
        let _ = store.log(&ActivityEntry::new(at, source, event, None, Some(counts)));
    }
}

#[cfg(test)]
mod tests;
