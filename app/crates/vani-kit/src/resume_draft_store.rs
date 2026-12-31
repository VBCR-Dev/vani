//! The Resume Studio's drafts: a job's edits that are not a version yet, kept so that a crash, a kill or a quit does
//! not lose them. A version is vani's (`jobs resume render --fit`); a draft is the app's alone, and the Swift app has
//! none.
//!
//! ```text
//! <store>/resume-drafts/<sha256 of the job's key>.json             {"version":1,"key","from","draft"}
//! <store>/resume-drafts/<sha256 of the job's key>.unreadable.json  one this app could not read, set aside
//! ```
//!
//! A file is there while its job has edits that were neither fitted nor discarded. It holds bullet ids and the words
//! the owner typed over an entry, never the page's header.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bank_store::{atomic_write, make_private_directory, os_message};
use crate::bank_validator::BankError;
use crate::resume_edit::ResumeDraft;
use crate::resume_store::{ResumeStore, read_past, remove_stored_file};

/// Edits and the version they were made from, `None` for the base selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeSavedDraft {
    pub from: Option<i64>,
    pub draft: ResumeDraft,
}

#[derive(Serialize, Deserialize)]
struct Stored<K, S> {
    version: i64,
    key: K,
    #[serde(flatten)]
    saved: S,
}

/// Why a job's draft was not had back.
#[derive(Debug)]
pub enum ResumeDraftUnread {
    /// Its file was read and refused, and set aside (or could not be): the next draft may be written.
    Refused(BankError),
    /// Its file could not be read now. It is where it was and may be whole, so nothing may replace it.
    Unreadable(BankError),
}

impl ResumeDraftUnread {
    pub fn error(&self) -> &BankError {
        match self {
            Self::Refused(e) | Self::Unreadable(e) => e,
        }
    }
}

impl From<ResumeDraftUnread> for BankError {
    fn from(unread: ResumeDraftUnread) -> Self {
        match unread {
            ResumeDraftUnread::Refused(e) | ResumeDraftUnread::Unreadable(e) => e,
        }
    }
}

const WHAT: &str = "the resume draft";

#[derive(Debug, Clone)]
pub struct ResumeDraftStore {
    directory: PathBuf,
}

impl ResumeDraftStore {
    /// Far past any page; a longer one is not written, so that every one written can be read.
    pub const MAX_BYTES: usize = 1024 * 1024;

    /// The drafts beside the answer bank in `store`.
    pub fn beside(store: &Path) -> Self {
        Self {
            directory: store.join("resume-drafts"),
        }
    }

    /// A job's key is vani's text, so it never names a file.
    pub fn path(&self, key: &str) -> PathBuf {
        self.directory
            .join(format!("{}.json", ResumeStore::hex(key.as_bytes())))
    }

    /// The job's draft, if it has one. One whose content is refused is set aside, so that the next draft does not
    /// replace it; one that could not be read is left alone, for a later try.
    pub fn load(&self, key: &str) -> Result<Option<ResumeSavedDraft>, ResumeDraftUnread> {
        let path = self.path(key);
        let why: String = match File::open(&path).and_then(|file| read_past(file, Self::MAX_BYTES))
        {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                let why = format!("{}; it was left where it is", os_message(&e));
                return Err(ResumeDraftUnread::Unreadable(BankError::new(why, None)));
            }
            Ok(data) if data.len() > Self::MAX_BYTES => "it is too large".into(),
            Ok(data) => match serde_json::from_slice::<Stored<String, ResumeSavedDraft>>(&data) {
                Ok(stored) if stored.version == 1 && stored.key == key => {
                    return Ok(Some(stored.saved));
                }
                Ok(_) => "it is from another version of the app or for another job".into(),
                Err(_) => "it is damaged".into(),
            },
        };
        let aside = path.with_extension("unreadable.json");
        let then = match fs::rename(&path, &aside) {
            Ok(()) => format!("it was set aside as {}", aside.display()),
            Err(e) => format!("and could not be set aside: {}", os_message(&e)),
        };
        let why = BankError::new(format!("{why}; {then}"), None);
        Err(ResumeDraftUnread::Refused(why))
    }

    pub fn save(&self, key: &str, saved: &ResumeSavedDraft) -> Result<(), BankError> {
        let refused = |why: String| BankError::new(format!("cannot write {WHAT}: {why}"), None);
        let data = serde_json::to_vec(&Stored {
            version: 1,
            key,
            saved,
        })
        .map_err(|e| refused(e.to_string()))?;
        if data.len() > Self::MAX_BYTES {
            return Err(refused(format!("it is over {} KB", Self::MAX_BYTES / 1024)));
        }
        make_private_directory(&self.directory).map_err(|e| refused(os_message(&e)))?;
        atomic_write(&data, &self.path(key), WHAT)
    }

    /// Removes the job's draft if it is `draft`: a version holds it now. Another one stays.
    pub fn remove_fitted(&self, key: &str, draft: &ResumeDraft) -> Result<(), BankError> {
        if self.load(key)?.is_some_and(|saved| saved.draft == *draft) {
            self.remove(key)
        } else {
            Ok(())
        }
    }

    /// The job has no unsaved edits any more. A draft that is not there is no error.
    pub fn remove(&self, key: &str) -> Result<(), BankError> {
        remove_stored_file(&self.path(key))
            .map_err(|e| BankError::new(format!("cannot delete {WHAT}: {}", os_message(&e)), None))
    }
}

#[cfg(test)]
mod tests;
