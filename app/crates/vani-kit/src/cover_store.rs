//! Port of `macos/Sources/VaniApplyKit/CoverStore.swift`.
//!
//! One used cover letter per posting key, beside the resume store:
//!
//! ```text
//! <group>/apply/letters/index.json
//! <group>/apply/letters/<sha>.pdf   optional
//! <group>/apply/letters/<sha>.txt   the body
//! ```
//!
//! Files are mode 0600. The activity log records an event and a count from the
//! caller that binds a letter, never the text or the file name.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::bank::iso_now;
use crate::bank_store::{
    atomic_write, make_private_directory, os_message, sorted_json, with_file_lock,
};
use crate::resume_store::{ResumeStore, read_past, remove_stored_file};
use crate::wire::whole_numbers;

const MAX_INDEX_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverStoreEntry {
    /// "" when this version has no PDF.
    pub file: String,
    pub text_file: String,
    pub name: String,
    pub bytes: i64,
    pub text_bytes: i64,
    pub sha256: String,
    #[serde(rename = "textSHA256")]
    pub text_sha256: String,
    pub picked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CoverStoreIndex {
    pub(crate) version: i64,
    pub(crate) entries: BTreeMap<String, CoverStoreEntry>,
}

/// A refusal or failure with the code the extension shows a reason for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverStoreFailure {
    pub code: String,
    pub message: String,
}

impl CoverStoreFailure {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for CoverStoreFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CoverStoreFailure {}

#[derive(Debug)]
pub struct CoverStore {
    pub directory: PathBuf,
    lock_wait: Duration,
}

impl CoverStore {
    pub const MAX_BYTES: usize = 512 * 1024;
    pub const MAX_TEXT_BYTES: usize = 32 * 1024;
    pub const MAX_ENTRIES: usize = 200;
    pub const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);

    pub fn new(directory: impl Into<PathBuf>, lock_wait: Duration) -> Self {
        Self {
            directory: directory.into(),
            lock_wait,
        }
    }

    pub fn checked_name(raw: &str) -> Option<String> {
        ResumeStore::checked_name(raw)
    }

    /// Bind the used letter. `pdf` may be None when drawing failed and the text was kept.
    pub fn put(
        &self,
        key: &str,
        name: &str,
        pdf: Option<&[u8]>,
        body: &str,
    ) -> Result<CoverStoreEntry, CoverStoreFailure> {
        let refused = |code: &str, why: String| Err(CoverStoreFailure::new(code, why));
        if key.is_empty() || key.len() > 2048 {
            return refused("bad_request", "the posting key was refused".to_owned());
        }
        if body.is_empty() {
            return refused("bad_request", "the letter has no text".to_owned());
        }
        if body.len() > Self::MAX_TEXT_BYTES {
            return refused(
                "too_large",
                format!("the letter is over {} KB", Self::MAX_TEXT_BYTES / 1024),
            );
        }
        if let Some(pdf) =
            pdf.filter(|pdf| pdf.len() > Self::MAX_BYTES || !ResumeStore::is_pdf(pdf))
        {
            let code = if pdf.len() > Self::MAX_BYTES {
                "too_large"
            } else {
                "bad_request"
            };
            let why = format!(
                "the cover letter is not a PDF of at most {} KB",
                Self::MAX_BYTES / 1024
            );
            return refused(code, why);
        }
        let name = Self::checked_name(name).unwrap_or_else(|| "Cover_Letter.pdf".to_owned());
        self.with_lock(|| {
            let mut index = self.read_index()?;
            if !index.entries.contains_key(key) && index.entries.len() >= Self::MAX_ENTRIES {
                return refused(
                    "full",
                    format!("{} jobs already have a cover letter", Self::MAX_ENTRIES),
                );
            }
            let text_sha256 = ResumeStore::hex(body.as_bytes());
            let text_file = format!("{text_sha256}.txt");
            self.write(
                body.as_bytes(),
                &self.directory.join(&text_file),
                "the cover letter",
            )?;
            let (mut file, mut sha256) = (String::new(), String::new());
            if let Some(pdf) = pdf {
                sha256 = ResumeStore::hex(pdf);
                file = format!("{sha256}.pdf");
                self.write(pdf, &self.directory.join(&file), "the cover letter PDF")?;
            }
            let entry = CoverStoreEntry {
                file,
                text_file,
                name,
                bytes: pdf.map_or(0, <[u8]>::len) as i64,
                text_bytes: body.len() as i64,
                sha256,
                text_sha256,
                picked_at: iso_now(OffsetDateTime::now_utc()),
            };
            let old = index.entries.insert(key.to_owned(), entry.clone());
            self.write_index(&index)?;
            if let Some(old) = old {
                // The new letter is bound and committed, so this put has succeeded: an error now would make a
                // multi-job binding (cover_binding) treat a stored letter as failed. An old file that cannot be
                // removed stays unreferenced on disk; delete() is the path that must report a removal failure.
                let _ = self.remove_if_unused(&old.file, &index);
                let _ = self.remove_if_unused(&old.text_file, &index);
            }
            Ok(entry)
        })
    }

    pub fn info(&self, key: &str) -> Result<Option<CoverStoreEntry>, CoverStoreFailure> {
        self.with_lock(|| Ok(self.read_index()?.entries.remove(key)))
    }

    /// The used letter: its entry, PDF and body. The PDF is None when this version has none. The body is
    /// always present.
    #[allow(clippy::type_complexity)]
    pub fn get(
        &self,
        key: &str,
    ) -> Result<Option<(CoverStoreEntry, Option<Vec<u8>>, String)>, CoverStoreFailure> {
        self.with_lock(|| {
            let Some(entry) = self.read_index()?.entries.remove(key) else {
                return Ok(None);
            };
            let body = self.read_text(&entry)?;
            let pdf = self.read_pdf(&entry)?;
            Ok(Some((entry, pdf, body)))
        })
    }

    /// Remove the stored cover letter for `key` and delete unreferenced PDF/text files. The files go
    /// first: a file that cannot be removed is an error and keeps the entry, so the letter (personal text)
    /// is never left on disk with nothing pointing at it, and a second delete retries it.
    pub fn delete(&self, key: &str) -> Result<bool, CoverStoreFailure> {
        self.with_lock(|| {
            let mut index = self.read_index()?;
            let Some(old) = index.entries.remove(key) else {
                return Ok(false);
            };
            self.remove_if_unused(&old.file, &index)?;
            self.remove_if_unused(&old.text_file, &index)?;
            self.write_index(&index)?;
            Ok(true)
        })
    }

    fn read_text(&self, entry: &CoverStoreEntry) -> Result<String, CoverStoreFailure> {
        if !is_hash_file(&entry.text_file, ".txt") {
            return Err(CoverStoreFailure::new(
                "unreadable",
                "the cover letter index is damaged",
            ));
        }
        let data = read_file(
            &self.directory.join(&entry.text_file),
            Self::MAX_TEXT_BYTES,
            "cover letter",
        )?;
        let intact = ResumeStore::hex(&data) == entry.text_sha256;
        String::from_utf8(data)
            .ok()
            .filter(|body| intact && !body.is_empty())
            .ok_or_else(|| {
                CoverStoreFailure::new(
                    "unreadable",
                    "the stored cover letter was changed or damaged",
                )
            })
    }

    fn read_pdf(&self, entry: &CoverStoreEntry) -> Result<Option<Vec<u8>>, CoverStoreFailure> {
        if entry.file.is_empty() {
            return Ok(None);
        }
        if !is_hash_file(&entry.file, ".pdf") {
            return Err(CoverStoreFailure::new(
                "unreadable",
                "the cover letter index is damaged",
            ));
        }
        let data = read_file(
            &self.directory.join(&entry.file),
            Self::MAX_BYTES,
            "cover letter PDF",
        )?;
        if !ResumeStore::is_pdf(&data) || ResumeStore::hex(&data) != entry.sha256 {
            return Err(CoverStoreFailure::new(
                "unreadable",
                "the stored cover letter PDF was changed or damaged",
            ));
        }
        Ok(Some(data))
    }

    fn index_url(&self) -> PathBuf {
        self.directory.join("index.json")
    }

    fn read_index(&self) -> Result<CoverStoreIndex, CoverStoreFailure> {
        let path = self.index_url();
        if !path.exists() {
            return Ok(CoverStoreIndex {
                version: 1,
                entries: BTreeMap::new(),
            });
        }
        let data = read_file(&path, MAX_INDEX_BYTES, "cover letter index")?;
        serde_json::from_slice::<Value>(&data)
            .ok()
            .and_then(|value| CoverStoreIndex::deserialize(whole_numbers(&value).as_ref()).ok())
            .filter(|index| index.version == 1)
            .ok_or_else(|| {
                CoverStoreFailure::new("unreadable", "the cover letter index is unreadable")
            })
    }

    fn write_index(&self, index: &CoverStoreIndex) -> Result<(), CoverStoreFailure> {
        let data = sorted_json(index).map_err(|e| CoverStoreFailure::new("io", e.to_string()))?;
        self.write(&data, &self.index_url(), "the cover letter index")
    }

    fn write(&self, data: &[u8], dest: &Path, what: &str) -> Result<(), CoverStoreFailure> {
        atomic_write(data, dest, what).map_err(|e| CoverStoreFailure::new("io", e.to_string()))
    }

    /// Remove `file` unless `index` still references it.
    fn remove_if_unused(
        &self,
        file: &str,
        index: &CoverStoreIndex,
    ) -> Result<(), CoverStoreFailure> {
        // Only a file this store named (<sha256>.pdf or .txt) is removed: a changed or damaged index must not
        // point the delete at a path outside the folder (ResumeStore::remove_if_unused has the same guard).
        if !is_hash_file(file, ".pdf") && !is_hash_file(file, ".txt")
            || index
                .entries
                .values()
                .any(|e| e.file == file || e.text_file == file)
        {
            return Ok(());
        }
        remove_stored_file(&self.directory.join(file)).map_err(|e| {
            let why = format!(
                "a stored cover letter file could not be deleted: {}",
                os_message(&e)
            );
            CoverStoreFailure::new("io", why)
        })
    }

    fn with_lock<T>(
        &self,
        body: impl FnOnce() -> Result<T, CoverStoreFailure>,
    ) -> Result<T, CoverStoreFailure> {
        make_private_directory(&self.directory)
            .map_err(|_| CoverStoreFailure::new("io", "cannot create the cover letter folder"))?;
        let lock = self.directory.join("index.lock");
        with_file_lock(
            &lock,
            true,
            self.lock_wait,
            "the cover letter index",
            || Ok(body()?),
        )
        .map_err(as_failure)
    }
}

fn as_failure(e: anyhow::Error) -> CoverStoreFailure {
    e.downcast::<CoverStoreFailure>()
        .unwrap_or_else(|e| CoverStoreFailure::new("io", e.to_string()))
}

fn is_hash_file(s: &str, extension: &str) -> bool {
    s.strip_suffix(extension).is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn read_file(path: &Path, max: usize, what: &str) -> Result<Vec<u8>, CoverStoreFailure> {
    let file = File::open(path).map_err(|_| {
        CoverStoreFailure::new(
            "missing",
            format!("the {what} chosen for this job could not be opened"),
        )
    })?;
    let data = read_past(file, max).unwrap_or_default();
    if data.len() > max {
        return Err(CoverStoreFailure::new(
            "too_large",
            format!("the stored {what} is over the cap"),
        ));
    }
    Ok(data)
}

#[cfg(test)]
pub(crate) mod tests;
