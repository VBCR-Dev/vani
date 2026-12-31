//! Port of `macos/Sources/VaniApplyKit/ResumePreviewFile.swift`.
//!
//! The page an unfitted `jobs resume render` leaves for the Studio to look at: rkb's screen HTML, copied by
//! vani to `<state>/resumes/.tmp/preview-N.html` (0600). It holds the header (the owner's name and contact
//! lines), so it must not outlive the look: the app reads it once and deletes it in the same step, before
//! any view is asked to draw it, and a path that is not exactly that shape is neither read nor removed.

use std::fmt;
use std::fs::{self, File};
use std::path::Path;

use crate::resume_store::read_past;

/// vani's own bound on the page (maxPreviewHTML, 4 MiB).
pub const MAX_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePreviewFileFailure {
    pub message: String,
}

impl ResumePreviewFileFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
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
    if !Path::new(path).is_absolute() || path.contains('\0') {
        return false;
    }
    // The last three parts as written: `..` or an empty part among them is not a path vani writes.
    let mut parts = path.rsplit(std::path::is_separator);
    let name = parts.next().unwrap_or_default();
    let digits = name
        .strip_prefix("preview-")
        .and_then(|n| n.strip_suffix(".html"));
    digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        && parts.next() == Some(".tmp")
        && parts.next() == Some("resumes")
}

/// Read the page and remove the file. The file is removed whether or not it could be read, as long
/// as it is a plain file of the right name; a link, a folder or a path of another shape is left alone
/// and refused. Blocks briefly (one small file): call it off the main thread.
pub fn take(path: &str) -> Result<String, ResumePreviewFileFailure> {
    let refused = |why: &str| ResumePreviewFileFailure::new(why);
    if !is_preview_path(path) {
        return Err(refused("vani named a preview page this app will not read"));
    }
    let about = fs::symlink_metadata(path)
        .map_err(|_| refused("the preview page is not where vani said it is"))?;
    if !about.is_file() {
        return Err(refused(
            "vani named a preview page that is not a plain file",
        ));
    }
    let page = read_page(path, about.len());
    let _ = fs::remove_file(path);
    page
}

fn read_page(path: &str, size: u64) -> Result<String, ResumePreviewFileFailure> {
    let refused = |why: &str| ResumePreviewFileFailure::new(why);
    if size > MAX_BYTES as u64 {
        let why = format!(
            "the preview page is over {} MiB, so it is not shown",
            MAX_BYTES >> 20
        );
        return Err(refused(&why));
    }
    let file = File::open(path).map_err(|_| refused("the preview page could not be opened"))?;
    let data = read_past(file, MAX_BYTES).unwrap_or_default();
    if data.is_empty() || data.len() > MAX_BYTES {
        return Err(refused("the preview page is empty or too large"));
    }
    String::from_utf8(data).map_err(|_| refused("the preview page is not text this app can show"))
}

#[cfg(test)]
mod tests;
