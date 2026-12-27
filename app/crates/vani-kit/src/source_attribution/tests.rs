//! SourceAttributionTests.

use super::*;
use crate::job_row::JobRow;
use crate::jobs::tests::{fixture, new_job};

fn golden_rows() -> Vec<JobRow> {
    let rows = fixture("internal/jobview/testdata/rows.golden.json")["rows"].take();
    serde_json::from_value(rows).unwrap()
}

fn job(source: Option<&str>, note: Option<&str>) -> Job {
    let mut row = golden_rows().remove(0);
    row.source = source.map(str::to_owned);
    row.source_note = note.map(str::to_owned);
    let mut job = new_job("gh:acme:1", "Acme", "Software Engineer");
    job.row = Some(row);
    job
}

#[test]
fn deduplicated_notes_keep_first_seen_order() {
    let (dice, adzuna) = ("Dice AI notice from contract", "Jobs by Adzuna (contract)");
    let jobs = [
        job(None, None),
        job(Some("Dice"), Some(dice)),
        job(Some("Dice"), Some(dice)),
        job(Some("Adzuna"), Some(adzuna)),
        job(Some("Adzuna"), Some(&format!("  {adzuna}  "))),
        job(Some("Himalayas"), Some("   ")),
    ];
    assert_eq!(deduplicated_notes(&jobs), [dice, adzuna]);
    assert_eq!(
        deduplicated_notes(&jobs[3..4]),
        [adzuna],
        "only the rows shown"
    );
    assert!(deduplicated_notes([]).is_empty());
}

#[test]
fn accessibility_label_includes_source_and_note() {
    let label = |source, note| accessibility_label(source, note);
    assert_eq!(
        label(Some("Dice"), Some("Retrieved with AI")).as_deref(),
        Some("via Dice, Retrieved with AI")
    );
    assert_eq!(
        label(Some("Himalayas"), None).as_deref(),
        Some("via Himalayas")
    );
    assert_eq!(label(None, None), None);
    assert_eq!(label(Some("  "), Some("  ")), None);
}

#[test]
fn the_golden_dice_row_is_attributed_on_screen_and_to_a_reader() {
    let row = golden_rows()
        .into_iter()
        .find(|r| r.key.starts_with("dc:"))
        .unwrap();
    let mut job = new_job(&*row.key, &*row.company, &*row.title);
    job.row = Some(row);
    assert_eq!(row_label(job.source()).as_deref(), Some("via Dice"));
    let note = row_note(job.source_note()).unwrap();
    assert!(note.contains("AI"));
    let read = accessibility_label(job.source(), job.source_note()).unwrap();
    assert!(read.contains("via Dice") && read.contains(&note), "{read}");
    assert_eq!(deduplicated_notes([&job, &job]), [note]);
}
