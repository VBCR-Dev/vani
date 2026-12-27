//! Pure presentation helpers for job-board attribution.
//! Never duplicates board notice strings (diceNote, adzunaNote); every label and note
//! comes directly from Go's `posting.SourceOf` contract carried on `Job::source` and `Job::source_note`.

use crate::jobs::Job;

/// Visible source tag ("via Dice"), or `None` when the posting is from an employer's own board.
pub fn row_label(source: Option<&str>) -> Option<String> {
    let _ = source;
    todo!()
}

/// Trimmed board attribution note when present and non-empty.
pub fn row_note(note: Option<&str>) -> Option<String> {
    let _ = note;
    todo!()
}

/// Combined attribution text for screen readers.
/// Includes both the source tag and the full board attribution note when present.
pub fn accessibility_label(source: Option<&str>, note: Option<&str>) -> Option<String> {
    let _ = (source, note);
    todo!()
}

/// Distinct non-empty board attribution notes for the currently rendered jobs, in first-seen order.
/// Matches the deduplicated footer pattern in `internal/digest/digest.go` (`posting.SourceNotes`).
pub fn deduplicated_notes<'a>(jobs: impl IntoIterator<Item = &'a Job>) -> Vec<String> {
    let _ = jobs;
    todo!()
}
