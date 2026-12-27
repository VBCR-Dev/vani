//! ImpressionsTests: what a screen reports to `vani impressions log`: keys and positions, once per
//! slate, bounded, and never a posting's text.

use serde_json::{Value, json};
use time::macros::{datetime, offset};

use super::*;
use crate::jobs::tests::{FakeVani, decode, event, missing_vani, real_vani, run_vani, state_with};

fn rows(keys: &[&str], first: i64, source: Option<&str>, p: Option<f64>) -> Value {
    let body = JobsClient::impressions_request(&strings(keys), first, source, p).unwrap();
    let mut body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body.as_object().unwrap().len(), 1);
    body["rows"].take()
}

#[test]
fn a_request_holds_keys_and_positions_only() {
    assert_eq!(
        rows(&["gh:a:1", "gh:a:2"], 1, None, None),
        json!([{"key": "gh:a:1", "position": 1}, {"key": "gh:a:2", "position": 2}])
    );
    assert_eq!(
        rows(&["gh:a:1"], 3, Some("Disagree:Teacher_Wants"), Some(0.25)),
        json!([{"key": "gh:a:1", "position": 3, "source": "disagree:teacher_wants", "p_select": 0.25}])
    );
    for low in [0, -7, i64::MIN] {
        assert_eq!(
            rows(&["gh:a:1"], low, None, None)[0]["position"],
            1,
            "a position is 1-based"
        );
    }
}

/// vani refuses a row with only one of source and p_select (the whole request), so the app never sends half a pair.
#[test]
fn a_sampled_row_sends_source_and_probability_together_or_neither() {
    for (source, p) in [
        (Some(""), Some(0.25)),
        (None, Some(0.25)),
        (Some("decile:3"), None),
        (Some("decile:3"), Some(0.0)),
        (Some("decile:3"), Some(f64::NAN)),
        (Some("decile:3"), Some(f64::INFINITY)),
    ] {
        assert_eq!(
            rows(&["gh:a:1"], 1, source, p),
            json!([{"key": "gh:a:1", "position": 1}]),
            "{source:?} {p:?}"
        );
    }
}

#[test]
fn a_request_is_bounded_by_vanis_own_limit() {
    let keys = vec!["gh:a:1"; JobsClient::MAX_IMPRESSION_ROWS + 50];
    assert_eq!(
        rows(&keys, 1, None, None).as_array().unwrap().len(),
        JobsClient::MAX_IMPRESSION_ROWS
    );
}

#[test]
fn a_slate_token_is_the_token_go_takes() {
    let token = JobsClient::slate_token;
    assert_eq!(token("All 2026/10/20"), "all-2026-10-20");
    assert_eq!(token("2026-W43"), "2026-w43");
    assert_eq!(token("decile:3"), "decile:3");
    assert_eq!(token("Zürich\n"), "z-rich-");
    assert_eq!(token(&"x".repeat(100)).len(), 64);
    assert_eq!(token(""), "");
}

#[test]
fn a_jobs_slate_is_one_per_view_per_local_day() {
    let slate = |view, day| JobsClient::jobs_slate(view, day, offset!(-7));
    let evening = datetime!(2026-10-20 22:00 -7);
    assert_eq!(slate(JobView::New, evening), "new-20261020");
    assert_eq!(
        slate(JobView::New, datetime!(2026-10-20 08:00 -7)),
        "new-20261020"
    );
    assert_eq!(
        slate(JobView::New, datetime!(2026-10-21 01:00 -7)),
        "new-20261021"
    );
    assert_eq!(slate(JobView::Saved, evening), "saved-20261020");
}

#[test]
fn arguments() {
    let args = JobsClient::impressions_arguments;
    assert_eq!(
        args(ImpressionSurface::Jobs, "New-1", "new").join(" "),
        "impressions log --json --surface jobs --slate new-1 --section new"
    );
    assert_eq!(
        args(ImpressionSurface::Audit, "w1", "").join(" "),
        "impressions log --json --surface audit --slate w1",
        "no section flag when there is none"
    );
}

#[test]
fn nothing_shown_starts_nothing() {
    let options = ImpressionsOptions::default();
    let logged = missing_vani().log_impressions(ImpressionSurface::Jobs, "s", &[], &options);
    assert_eq!(logged.unwrap(), 0);
}

#[test]
#[ignore = "needs vani_process"]
fn an_unreported_slate_is_an_error_never_a_silent_pass() {
    let options = ImpressionsOptions::default();
    let keys = strings(&["gh:a:1"]);
    let log = |c: JobsClient| c.log_impressions(ImpressionSurface::Jobs, "s", &keys, &options);
    assert!(log(missing_vani()).is_err());
    assert!(log(FakeVani::replying("{}", 0).client()).is_err());
    let fake = FakeVani::replying(r#"{"logged":1}"#, 0);
    assert_eq!(log(fake.client()).unwrap(), 1);
    let sent = std::fs::read(fake.dir.path().join("stdin")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&sent).unwrap(),
        json!({"rows": [{"key": "gh:a:1", "position": 1}]})
    );
}

#[test]
fn the_real_vani_takes_the_request() {
    let Some(vani) = real_vani() else { return };
    let at = "2026-10-18T12:00:00Z";
    let state = state_with(&[event("gh:a:1", "Engineer", "digested", at, json!({}))]);
    let args = JobsClient::impressions_arguments(ImpressionSurface::Jobs, "New 1", "new");
    for (source, p, slate_rows) in [(Some("decile 3"), Some(0.25), 1), (None, None, 0)] {
        let body = JobsClient::impressions_request(&strings(&["gh:a:1"]), 1, source, p).unwrap();
        let reply = run_vani(&vani, state.path(), &args, Some(&body)).unwrap();
        assert_eq!(
            decode::<JobsClientImpressionsLogged>(&reply).logged,
            slate_rows,
            "a key counts once per slate"
        );
    }
}
