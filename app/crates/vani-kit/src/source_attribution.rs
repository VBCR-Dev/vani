//! Pure presentation helpers for job-board attribution.
//! Never duplicates board notice strings (diceNote, adzunaNote); every label and note
//! comes directly from Go's `posting.SourceOf` contract carried on `Job::source` and `Job::source_note`.

use std::collections::HashSet;

use crate::jobs::Job;

/// Visible source tag ("via Dice"), or `None` when the posting is from an employer's own board.
pub fn row_label(source: Option<&str>) -> Option<String> {
    row_note(source).map(|tag| format!("via {tag}"))
}

/// Trimmed board attribution note when present and non-empty.
pub fn row_note(note: Option<&str>) -> Option<String> {
    note.map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
}

/// Combined attribution text for screen readers.
/// Includes both the source tag and the full board attribution note when present.
pub fn accessibility_label(source: Option<&str>, note: Option<&str>) -> Option<String> {
    let parts: Vec<String> = [row_label(source), row_note(note)]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Distinct non-empty board attribution notes for the currently rendered jobs, in first-seen order.
/// Matches the deduplicated footer pattern in `internal/digest/digest.go` (`posting.SourceNotes`).
pub fn deduplicated_notes<'a>(jobs: impl IntoIterator<Item = &'a Job>) -> Vec<String> {
    let mut seen = HashSet::new();
    jobs.into_iter()
        .filter_map(|job| row_note(job.source_note()))
        .filter(|note| seen.insert(note.clone()))
        .collect()
}

#[cfg(test)]
mod tests;
