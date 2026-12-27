//! Port of `macos/Sources/VaniApplyKit/CoverLetter.swift`.

use std::time::Duration;

use crate::drafting::DraftRunner;

/// Runs `vani cover`'s tracked commands. Build saves a version. Use is what the
/// extension may fetch. The reply paths are under the state directory's letters
/// folder. Letter text and letterhead are not logged.
#[derive(Clone)]
pub struct CoverLetterClient {
    pub runner: DraftRunner,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverLetterClientSaved {
    pub version: i64,
    pub pdf: bool,
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverLetterClientUsed {
    pub version: i64,
    pub pdf: bool,
    pub text_path: String,
    pub pdf_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverLetterClientOutcome<Value> {
    Success(Value),
    Failure { code: String, message: String },
}

impl CoverLetterClient {
    /// The default of `new`'s `timeout`.
    pub const TIMEOUT: Duration = Duration::from_secs(120);

    pub fn new(runner: DraftRunner, timeout: Duration) -> Self {
        Self { runner, timeout }
    }

    pub fn build(&self, key: &str) -> CoverLetterClientOutcome<CoverLetterClientSaved> {
        let _ = key;
        todo!()
    }

    pub fn r#use(&self, key: &str) -> CoverLetterClientOutcome<CoverLetterClientUsed> {
        let _ = key;
        todo!()
    }

    /// A file under `<state>/letters` that is a version's text or PDF. Symlinks are refused.
    pub fn read_allowed(&self, path: &str, max: usize) -> Option<Vec<u8>> {
        let _ = (path, max);
        todo!()
    }
}
