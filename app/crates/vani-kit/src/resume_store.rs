//! Port of `macos/Sources/VaniApplyKit/ResumeStore.swift`.
//!
//! The resume chosen for each job, for the browser extensions' Fill (extension/src/resume.ts).
//! The owner binds a PDF to a job's application page from the popup; the bytes are copied
//! here, into the App Group container beside the answer bank, because the sandboxed Safari
//! extension cannot read a file elsewhere on disk. Both browsers then read the same copy.
//!
//! ```text
//! <group>/apply/resumes/index.json   {"version":1,"entries":{"<pageKey>":{file,name,bytes,sha256,pickedAt}}}
//! <group>/apply/resumes/<sha256>.pdf one file per distinct PDF, shared by the jobs bound to it
//! <group>/apply/resumes/index.lock   the advisory lock every writer holds
//! ```
//!
//! A job with nothing bound has nothing: there is no default resume, because a resume made
//! for another job is the wrong one. The bytes leave this store in a resumeGet reply to the
//! browser tab being filled, and in a temporary copy the owner opens in a PDF viewer. The file
//! name (it carries the owner's name) is kept here and shown in the popup, on the page and
//! in the viewer's title; it never reaches the activity log or a model prompt.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory as _};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::bank::iso_now;
use crate::bank_store::{
    atomic_write, make_private_directory, os_message, private_file_options, remove_item, set_mode,
    sorted_json, unique_name, with_file_lock,
};
use crate::demo_mode::DemoRoot;
use crate::editing::trim_spaces;
use crate::resume_page_key;
use crate::wire::whole_numbers;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeStoreEntry {
    pub file: String,
    pub name: String,
    pub bytes: i64,
    pub sha256: String,
    pub picked_at: String,
}

/// One saved resume, without its bytes. `key` is the page key and is not shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeStoreListed {
    pub key: String,
    pub name: String,
    pub bytes: i64,
    pub picked_at: String,
}

impl ResumeStoreListed {
    pub fn new(
        key: impl Into<String>,
        name: impl Into<String>,
        bytes: i64,
        picked_at: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            bytes,
            picked_at: picked_at.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ResumeStoreIndex {
    pub(crate) version: i64,
    pub(crate) entries: BTreeMap<String, ResumeStoreEntry>,
}

/// A refusal or failure with the code the extension shows a reason for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeStoreFailure {
    pub code: String,
    pub message: String,
}

impl ResumeStoreFailure {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ResumeStoreFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ResumeStoreFailure {}

#[derive(Debug)]
pub struct ResumeStore {
    pub directory: PathBuf,
    pub(crate) lock_wait: Duration,
}

impl ResumeStore {
    /// The largest resume. A Chrome native-messaging reply is capped at 1 MiB and base64 adds a
    /// third, so 512 KiB leaves room for the envelope. extension/src/resume.ts MAX_RESUME_BYTES matches.
    pub const MAX_BYTES: usize = 512 * 1024;
    /// Jobs with a resume bound. Rebinding a job already in the index is allowed when full.
    pub const MAX_ENTRIES: usize = 200;
    /// Preview copies kept under the temporary directory. Older ones are removed.
    pub const MAX_PREVIEW_COPIES: usize = 8;
    pub(crate) const MAX_NAME_CHARS: usize = 200;
    pub(crate) const PREVIEW_ROOT_NAME: &'static str = "VaniApply-resume-preview";
    /// index.json is a few hundred bytes per job; anything far past that is not ours.
    pub(crate) const MAX_INDEX_BYTES: usize = 1024 * 1024;
    pub const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);

    pub fn new(directory: impl Into<PathBuf>, lock_wait: Duration) -> Self {
        Self {
            directory: directory.into(),
            lock_wait,
        }
    }

    pub(crate) fn index_url(&self) -> PathBuf {
        self.directory.join("index.json")
    }

    pub(crate) fn lock_url(&self) -> PathBuf {
        self.directory.join("index.lock")
    }

    // Checks at the boundary

    /// A bounded, printable file name ending in .pdf, trimmed; None otherwise.
    /// Format characters (bidi overrides, zero-width, BOM) are refused: the viewer's title
    /// is this string, and one of them can make a different name look like a .pdf.
    ///
    /// A caller holding JSON passes `as_str()`: a value that is no string has no name.
    pub fn checked_name(raw: &str) -> Option<String> {
        let s = trim_spaces(raw);
        let chars = s.graphemes(true).count();
        if chars <= 4 || chars > Self::MAX_NAME_CHARS || !s.to_lowercase().ends_with(".pdf") {
            return None;
        }
        let bad = |c: char| {
            matches!(c, '/' | '\\' | '\u{2028}' | '\u{2029}')
                || c.is_control()
                || c.general_category() == GeneralCategory::Format
        };
        (!s.contains(bad)).then(|| s.to_owned())
    }

    pub(crate) fn is_pdf(d: &[u8]) -> bool {
        d.starts_with(b"%PDF-")
    }

    pub(crate) fn hex(d: &[u8]) -> String {
        Sha256::digest(d)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// The only file names the index may point at, so a tampered index cannot name another file.
    pub(crate) fn is_stored_file_name(s: &str) -> bool {
        s.len() == 68
            && s.strip_suffix(".pdf")
                .is_some_and(|hex| hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    }

    fn check_pdf(data: &[u8]) -> Result<(), ResumeStoreFailure> {
        if data.len() > Self::MAX_BYTES {
            return Err(over_the_cap("the resume"));
        }
        if !Self::is_pdf(data) {
            return Err(ResumeStoreFailure::new(
                "bad_request",
                "the resume is not a PDF",
            ));
        }
        Ok(())
    }

    // Operations

    /// Bind data (a checked PDF) to the job page key. Replaces an earlier binding for the same job.
    pub fn put(
        &self,
        key: &str,
        name: &str,
        data: &[u8],
    ) -> Result<ResumeStoreEntry, ResumeStoreFailure> {
        Self::check_pdf(data)?;
        self.with_lock(true, || {
            let mut index = self.read_index()?;
            if !index.entries.contains_key(key) && index.entries.len() >= Self::MAX_ENTRIES {
                let why = format!(
                    "{} jobs already have a resume; remove one first",
                    Self::MAX_ENTRIES
                );
                return Err(ResumeStoreFailure::new("full", why));
            }
            let sha = Self::hex(data);
            let file = format!("{sha}.pdf");
            self.write(data, &self.directory.join(&file), "the resume")?;
            let entry = ResumeStoreEntry {
                file,
                name: name.to_owned(),
                bytes: data.len() as i64,
                sha256: sha,
                picked_at: iso_now(OffsetDateTime::now_utc()),
            };
            let old = index.entries.insert(key.to_owned(), entry.clone());
            self.write_index(&index)?;
            // Committed, so this put has succeeded; an old file that cannot be removed stays unreferenced
            // (delete() is the path that reports a removal failure).
            if let Some(old) = old {
                let _ = self.remove_if_unused(&old.file, &index);
            }
            Ok(entry)
        })
    }

    /// The binding for key, without the bytes; None when nothing is bound.
    pub fn info(&self, key: &str) -> Result<Option<ResumeStoreEntry>, ResumeStoreFailure> {
        self.with_lock(false, || Ok(self.read_index()?.entries.remove(key)))
    }

    /// The binding and the PDF, read and checked; None when nothing is bound.
    pub fn get(
        &self,
        key: &str,
    ) -> Result<Option<(ResumeStoreEntry, Vec<u8>)>, ResumeStoreFailure> {
        let unreadable = |why: &str| ResumeStoreFailure::new("unreadable", why);
        let missing = |why: &str| ResumeStoreFailure::new("missing", why);
        self.with_lock(false, || {
            let Some(entry) = self.read_index()?.entries.remove(key) else { return Ok(None) };
            if !Self::is_stored_file_name(&entry.file) {
                return Err(unreadable("the resume index is damaged"));
            }
            let path = self.directory.join(&entry.file);
            let size = fs::symlink_metadata(&path)
                .map_err(|_| {
                    missing("the resume chosen for this job is no longer in the Vani Apply app; choose it again")
                })?
                .len();
            if size > Self::MAX_BYTES as u64 {
                return Err(over_the_cap("the stored resume"));
            }
            let file = File::open(&path)
                .map_err(|_| missing("the resume chosen for this job could not be opened; choose it again"))?;
            let data = read_past(file, Self::MAX_BYTES).unwrap_or_default();
            if data.len() > Self::MAX_BYTES {
                return Err(over_the_cap("the stored resume"));
            }
            if !Self::is_pdf(&data) || Self::hex(&data) != entry.sha256 {
                return Err(unreadable("the stored resume was changed or damaged; choose it again"));
            }
            Ok(Some((entry, data)))
        })
    }

    /// Every binding, newest first. The bytes stay in the store.
    pub fn catalog(&self) -> Result<Vec<ResumeStoreListed>, ResumeStoreFailure> {
        let entries = self.with_lock(false, || Ok(self.read_index()?.entries))?;
        let mut listed: Vec<ResumeStoreListed> = entries
            .into_iter()
            .map(|(key, e)| ResumeStoreListed::new(key, e.name, e.bytes, e.picked_at))
            .collect();
        // Stable, so the same moment keeps the order of the keys.
        listed.sort_by(|l, r| r.picked_at.cmp(&l.picked_at));
        Ok(listed)
    }

    /// The binding whose key is a URL's posting key, else its exact-route `page_key`, else an unambiguous
    /// percent-escape-only `legacy_posting_key` or `old_swift_posting_key` (no stripped Workday requisition ID
    /// segments or job-naming query parameters). Ambiguous legacy keys are never auto-matched; call
    /// `ambiguous_legacy_matches` to surface them separately for explicit reuse. The first URL that hits wins.
    pub fn match_urls(urls: &[String], listed: &[ResumeStoreListed]) -> Option<ResumeStoreListed> {
        for raw in urls {
            let Some(post) = resume_page_key::posting_key(raw) else {
                continue;
            };
            let old = [
                resume_page_key::legacy_posting_key(raw),
                resume_page_key::old_swift_posting_key(raw),
            ];
            let old = old
                .into_iter()
                .flatten()
                .filter(|old| resume_page_key::is_unambiguous_legacy_key(old, &post));
            let keys = std::iter::once(post.clone())
                .chain(resume_page_key::page_key(raw))
                .chain(old);
            if let Some(hit) = keys
                .into_iter()
                .find_map(|key| listed.iter().find(|l| l.key == key))
            {
                return Some(hit.clone());
            }
        }
        None
    }

    /// Bindings saved under an ambiguous legacy Workday key (`legacy_posting_key` or `old_swift_posting_key`
    /// where requisition ID segments or job-naming query parameters were stripped). Never returned by
    /// `match_urls`; surfaced separately so the user can inspect or explicitly copy one onto this job.
    pub fn ambiguous_legacy_matches(
        urls: &[String],
        listed: &[ResumeStoreListed],
    ) -> Vec<ResumeStoreListed> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in urls {
            let Some(post) = resume_page_key::posting_key(raw) else {
                continue;
            };
            let page = resume_page_key::page_key(raw);
            let old = [
                resume_page_key::legacy_posting_key(raw),
                resume_page_key::old_swift_posting_key(raw),
            ];
            for old in old.into_iter().flatten() {
                if old == post
                    || Some(&old) == page.as_ref()
                    || resume_page_key::is_unambiguous_legacy_key(&old, &post)
                    || seen.contains(&old)
                {
                    continue;
                }
                out.extend(listed.iter().find(|l| l.key == old).cloned());
                seen.insert(old);
            }
        }
        out
    }

    /// The folder in the temporary directory. On a Mac and on Windows that directory is this user's own; elsewhere all
    /// share it, and the folder of whoever was first is closed to the others.
    pub(crate) fn preview_root_name() -> String {
        if cfg!(all(unix, not(target_os = "macos"))) {
            format!(
                "{}-{}",
                Self::PREVIEW_ROOT_NAME,
                crate::demo_mode::current_uid()
            )
        } else {
            Self::PREVIEW_ROOT_NAME.to_owned()
        }
    }

    /// A copy a PDF viewer can open, named for the owner, under a private temporary directory.
    /// The job's URL is not part of the path. A name that is not a safe file name is `Resume.pdf`.
    /// At most `MAX_PREVIEW_COPIES` copies are kept. `temp_root` is where the private folder is made (the system
    /// temporary directory when None); a test that counts the copies gives its own, because the system one is
    /// shared with every other process that opens a preview, and a count taken there is not its own.
    /// A demo makes it in its own root: a ninth demo preview would otherwise prune one the owner has open.
    /// A caller outside a test passes `demo_mode::root()`.
    pub fn preview_copy(
        name: &str,
        data: &[u8],
        temp_root: Option<&Path>,
        demo: Option<&DemoRoot>,
    ) -> Result<PathBuf, ResumeStoreFailure> {
        Self::check_pdf(data)?;
        let display = Self::checked_name(name)
            // On Windows a colon in a name opens a stream of another file, and the others are refused.
            .filter(|s| !cfg!(windows) || !s.contains([':', '*', '?', '"', '<', '>', '|']))
            .unwrap_or_else(|| "Resume.pdf".to_owned());
        let failed = |why: &str, e: std::io::Error| {
            ResumeStoreFailure::new("io", format!("{why}: {}", os_message(&e)))
        };
        let root = temp_root
            .map(Path::to_path_buf)
            .or_else(|| demo.map(DemoRoot::temp))
            .unwrap_or_else(std::env::temp_dir)
            .join(Self::preview_root_name());
        make_private_directory(&root)
            .and_then(|()| set_mode(&root, 0o700))
            .map_err(|e| failed("cannot create a folder for the resume preview", e))?;
        let dir = root.join(unique_name());
        let file = dir.join(display);
        make_private_directory(&dir)
            .and_then(|()| {
                private_file_options()
                    .write(true)
                    .create_new(true)
                    .open(&file)
            })
            .and_then(|mut f| f.write_all(data))
            .map_err(|e| failed("the resume could not be prepared for Preview", e))?;
        prune_previews(&root, &dir);
        Ok(file)
    }

    /// Unbind key. True when something was bound. The file goes first: one that cannot be removed
    /// is an error and keeps the entry, so the resume is never left on disk unreferenced, and a second
    /// delete retries it (CoverStore::delete does the same).
    pub fn delete(&self, key: &str) -> Result<bool, ResumeStoreFailure> {
        self.with_lock(true, || {
            let mut index = self.read_index()?;
            let Some(old) = index.entries.remove(key) else {
                return Ok(false);
            };
            self.remove_if_unused(&old.file, &index)?;
            self.write_index(&index)?;
            Ok(true)
        })
    }

    // Unlocked primitives (callers hold the lock)

    fn read_index(&self) -> Result<ResumeStoreIndex, ResumeStoreFailure> {
        let path = self.index_url();
        if !path.exists() {
            return Ok(ResumeStoreIndex {
                version: 1,
                entries: BTreeMap::new(),
            });
        }
        let data = File::open(&path)
            .and_then(|file| read_past(file, Self::MAX_INDEX_BYTES))
            .map_err(|e| {
                let why = format!("the resume index could not be opened: {}", os_message(&e));
                ResumeStoreFailure::new("unreadable", why)
            })?;
        Some(data)
            .filter(|data| data.len() <= Self::MAX_INDEX_BYTES)
            .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
            .and_then(|value| ResumeStoreIndex::deserialize(whole_numbers(&value).as_ref()).ok())
            .filter(|index| index.version == 1)
            .ok_or_else(|| {
                ResumeStoreFailure::new(
                    "unreadable",
                    "the resume index is unreadable; it was left untouched",
                )
            })
    }

    fn write_index(&self, index: &ResumeStoreIndex) -> Result<(), ResumeStoreFailure> {
        let data = sorted_json(index).map_err(|e| ResumeStoreFailure::new("io", e.to_string()))?;
        self.write(&data, &self.index_url(), "the resume index")
    }

    fn write(&self, data: &[u8], dest: &Path, what: &str) -> Result<(), ResumeStoreFailure> {
        atomic_write(data, dest, what).map_err(|e| ResumeStoreFailure::new("io", e.to_string()))
    }

    /// Remove `file` unless `index` still references it.
    fn remove_if_unused(
        &self,
        file: &str,
        index: &ResumeStoreIndex,
    ) -> Result<(), ResumeStoreFailure> {
        if !Self::is_stored_file_name(file) || index.entries.values().any(|e| e.file == file) {
            return Ok(());
        }
        remove_stored_file(&self.directory.join(file)).map_err(|e| {
            let why = format!(
                "a stored resume file could not be deleted: {}",
                os_message(&e)
            );
            ResumeStoreFailure::new("io", why)
        })
    }

    fn with_lock<T>(
        &self,
        exclusive: bool,
        body: impl FnOnce() -> Result<T, ResumeStoreFailure>,
    ) -> Result<T, ResumeStoreFailure> {
        make_private_directory(&self.directory).map_err(|e| {
            ResumeStoreFailure::new(
                "io",
                format!("cannot create the resume folder: {}", os_message(&e)),
            )
        })?;
        with_file_lock(
            &self.lock_url(),
            exclusive,
            self.lock_wait,
            "the resume index",
            || Ok(body()?),
        )
        .map_err(as_failure)
    }
}

fn over_the_cap(what: &str) -> ResumeStoreFailure {
    ResumeStoreFailure::new(
        "too_large",
        format!("{what} is over {} KB", ResumeStore::MAX_BYTES / 1024),
    )
}

/// A lock or a write that failed, unless `e` is already this store's own refusal.
fn as_failure(e: anyhow::Error) -> ResumeStoreFailure {
    e.downcast::<ResumeStoreFailure>()
        .unwrap_or_else(|e| ResumeStoreFailure::new("io", e.to_string()))
}

/// At most `max` + 1 bytes: one past a cap is enough to know the file is over it.
pub(crate) fn read_past(file: File, max: usize) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut data)?;
    Ok(data)
}

/// Remove a file an index named. One that is already gone counts as removed.
pub(crate) fn remove_stored_file(path: &Path) -> std::io::Result<()> {
    match remove_item(path) {
        Err(e) if fs::symlink_metadata(path).is_ok() => Err(e),
        _ => Ok(()),
    }
}

fn prune_previews(root: &Path, keeping: &Path) {
    let Ok(kids) = fs::read_dir(root) else { return };
    let mut dirs: Vec<(Option<SystemTime>, PathBuf)> = kids
        .flatten()
        .filter(|kid| !kid.file_name().to_string_lossy().starts_with('.'))
        .filter(|kid| kid.file_type().is_ok_and(|t| t.is_dir()))
        .map(|kid| (kid.metadata().and_then(|m| m.modified()).ok(), kid.path()))
        .collect();
    let extra = dirs.len().saturating_sub(ResumeStore::MAX_PREVIEW_COPIES);
    dirs.sort();
    for (_, dir) in dirs.iter().filter(|(_, dir)| dir != keeping).take(extra) {
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
pub(crate) mod tests;
