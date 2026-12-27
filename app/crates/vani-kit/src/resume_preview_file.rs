//! Port of `macos/Sources/VaniApplyKit/ResumePreviewFile.swift`.
//!
//! The page an unfitted `jobs resume render` leaves for the Studio to look at: rkb's screen HTML, copied by
//! vani to `<state>/resumes/.tmp/preview-N.html` (0600). It holds the header (the owner's name and contact
//! lines), so it must not outlive the look: the app reads it once and deletes it in the same step, before
//! any view is asked to draw it, and a path that is not exactly that shape is neither read nor removed.

use std::fmt;

/// vani's own bound on the page (maxPreviewHTML, 4 MiB).
pub const MAX_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePreviewFileFailure {
    pub message: String,
}

impl ResumePreviewFileFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl fmt::Display for ResumePreviewFileFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ResumePreviewFileFailure {}

/// Whether `path` is a preview vani writes: absolute, `.../resumes/.tmp/preview-<digits>.html`.
pub fn is_preview_path(path: &str) -> bool {
    todo!()
}

/// Read the page and remove the file. The file is removed whether or not it could be read, as long
/// as it is a plain file of the right name; a link, a folder or a path of another shape is left alone
/// and refused. Blocks briefly (one small file): call it off the main thread.
pub fn take(path: &str) -> Result<String, ResumePreviewFileFailure> {
    todo!()
}
