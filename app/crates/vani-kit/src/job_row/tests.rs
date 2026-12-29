//! JobRowTests: replays Go's golden rows (internal/jobview/testdata/rows.golden.json, written
//! by `go test ./internal/jobview -update`) through the one JobRow type, and
//! holds the fallback vocabulary to Go's.

use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::job_applied::JobMatch;
use crate::jobs::Job;
use crate::jobs::tests::{fixture, new_job};
use crate::labels;

fn golden() -> Value {
    fixture("internal/jobview/testdata/rows.golden.json")
}

pub(crate) fn golden_rows() -> Vec<JobRow> {
    let rows = golden()["rows"].take();
    serde_json::from_value(rows).unwrap()
}

#[test]
fn golden_rows_decode_at_the_supported_version() {
    assert_eq!(
        golden()["version"],
        JobRow::SUPPORTED_VERSION,
        "bump SUPPORTED_VERSION with jobview.Version"
    );
    let rows = golden_rows();
    assert!(rows.len() >= 5, "golden file looks truncated");
    let first = &rows[0];
    assert_eq!(first.fit.as_deref(), Some("strong_fit"));
    assert_eq!(first.fit_label.as_deref(), Some("Strong fit"));
    assert_eq!(first.status_label, "Scored");
    assert_eq!(first.age_label.as_deref(), Some("3d"));
    assert_eq!(first.reasons.as_ref().unwrap().len(), 2);
    let duplicate = rows.iter().find(|r| r.status == "duplicate").unwrap();
    assert_eq!(duplicate.similar, 2);
    assert_eq!(
        duplicate.fit, None,
        "a reading outside the fixture carries no fit"
    );
    // A job board's row names its source and its terms' note; an employer's own row has neither.
    let dice = rows.iter().find(|r| r.key.starts_with("dc:")).unwrap();
    assert_eq!(dice.source.as_deref(), Some("Dice"));
    assert!(dice.source_note.as_ref().unwrap().contains("AI"));
    assert_eq!((&first.source, &first.source_note), (&None, &None));
}

#[test]
fn every_golden_row_round_trips_without_loss() {
    for row in golden_rows() {
        let object = row.json_object().unwrap();
        let back: JobRow = serde_json::from_value(Value::Object(object)).unwrap();
        assert_eq!(back, row);
    }
}

#[test]
fn an_unknown_major_version_is_refused_loudly() {
    let mut row = golden()["rows"][0].take();
    for version in [0, 2, 99, -1] {
        row["v"] = version.into();
        let e = serde_json::from_str::<JobRow>(&row.to_string()).unwrap_err();
        assert_eq!(
            JobRowDecodeError::from_serde(&e),
            Some(JobRowDecodeError { version })
        );
        assert!(e.to_string().contains("not supported"), "{e}");
        // A newer vani's row inside a list fails the whole page: the Jobs tab shows
        // an error rather than a list of mis-rendered rows.
        let job = json!({"key": "k", "company": "C", "title": "T", "status": "scored", "row": row});
        assert!(serde_json::from_value::<Job>(job).is_err());
    }
    row.as_object_mut().unwrap().remove("v");
    let e = serde_json::from_value::<JobRow>(row).unwrap_err();
    assert_eq!(JobRowDecodeError::from_serde(&e), None);
}

#[test]
fn a_job_shows_go_supplied_labels_and_falls_back_only_without_a_row() {
    let mut row = golden_rows().remove(0);
    let mut job = new_job(&*row.key, &*row.company, &*row.title);
    job.triage = Some(BTreeMap::from([(
        "role_fit".to_owned(),
        "strong_fit".to_owned(),
    )]));
    assert_eq!(
        job.fit_label().as_deref(),
        Some("Strong fit"),
        "no row: the labelled fallback table"
    );
    row.fit_label = Some("Go says so".to_owned());
    row.age_label = Some("Go age".to_owned());
    job.row = Some(row.clone());
    assert_eq!(
        job.fit_label().as_deref(),
        Some("Go says so"),
        "a row's own string wins over the fallback"
    );
    assert_eq!(job.age_label().as_deref(), Some("Go age"));
    row.fit = None;
    row.fit_label = None;
    job.row = Some(row);
    assert_eq!(
        job.fit_label(),
        None,
        "a row with no reading shows none, even when triage carries one"
    );
}

#[test]
fn fallback_fit_vocabulary_matches_go() {
    let _table = labels::tests::fallback_table();
    let g = golden();
    assert_eq!(json!(Job::role_fit_order()), g["fit_order"]);
    for f in Job::role_fit_order() {
        assert_eq!(g["fit_labels"][&f], Job::label(&f));
    }
}

#[test]
fn a_find_reply_passes_the_row_through() {
    let row = golden()["rows"][0].take();
    let reply = json!({
        "url": "https://example.com/a", "matches": 1,
        "job": {"key": row["key"], "company": row["company"], "title": row["title"], "status": row["status"],
                "matched_on": "url", "row": row},
    });
    let found: JobMatch = serde_json::from_value(reply).unwrap();
    let out = Value::Object(found.as_json_object());
    assert_eq!(out["job"]["row"]["fit_label"], "Strong fit");
    assert_eq!(out["job"]["row"]["v"], 1);
}
