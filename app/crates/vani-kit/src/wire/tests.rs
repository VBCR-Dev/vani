use serde_json::json;

use super::*;
use crate::doctor::DoctorReply;
use crate::pipeline::PipelineStatusLastRunBoardsItem;
use crate::resume_studio::{ResumeChecks, ResumeShown};
use crate::retriage::RetriageDryRun;

fn object(v: Value) -> WireObject {
    match v {
        Value::Object(map) => WireObject::new(map),
        _ => panic!("not an object"),
    }
}

fn error<T: DeserializeOwned>(v: Value) -> String {
    match T::deserialize(&v) {
        Ok(_) => panic!("{v} decoded"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn an_integer_is_read_as_swift_reads_one() {
    let c = object(json!({
        "whole": 2.0, "fraction": 1.9, "bool": true, "text": "2", "huge": 1e300, "edge": 9_223_372_036_854_775_808.0,
        "low": -9_223_372_036_854_775_808.0, "map": {"a": 3.0}, "list": [1, 2.0], "null": null,
    }));
    assert_eq!(c.required::<i64>("whole"), Ok(2));
    assert_eq!(c.required::<f64>("whole"), Ok(2.0));
    assert_eq!(c.required::<i64>("low"), Ok(i64::MIN));
    assert_eq!(
        c.required::<Map<String, Value>>("map").unwrap()["a"],
        json!(3)
    );
    assert_eq!(c.required_list::<i64>("list"), Ok(vec![1, 2]));
    for key in ["fraction", "bool", "text", "huge", "edge"] {
        assert_eq!(
            c.required::<i64>(key).unwrap_err().to_string(),
            format!("{key} has the wrong type")
        );
        assert!(c.optional::<i64>(key).is_err());
        assert_eq!(c.lenient::<i64>(key), None);
    }
}

#[test]
fn absent_null_and_wrong_are_three_things() {
    let c = object(json!({"null": null, "text": "x", "empty": "", "less": -1}));
    assert_eq!(
        c.required::<String>("gone").unwrap_err().to_string(),
        "gone is missing"
    );
    assert_eq!(
        c.required::<String>("null").unwrap_err().to_string(),
        "null is missing a value"
    );
    assert_eq!(c.optional::<i64>("gone"), Ok(None));
    assert_eq!(c.optional::<i64>("null"), Ok(None));
    assert!(c.optional::<i64>("text").is_err());
    assert_eq!(c.lenient_text("empty"), None);
    assert_eq!(c.lenient_count("less"), None);
    assert_eq!(c.lenient_money("less"), None);
    assert_eq!(c.lenient_finite("less"), Some(-1.0));
    assert!(c.contains("null") && !c.contains_value("null") && !c.contains("gone"));
}

/// A place is a path of keys and positions, whichever module's type is at the end of it, and never the value.
#[test]
fn an_error_names_its_place_and_not_the_value() {
    let c = object(
        json!({"items": [{"token": "a"}], "at": "2026-01-01 00:00:00Z SENTINEL", "secret": "SENTINEL"}),
    );
    let e = c
        .required_list::<PipelineStatusLastRunBoardsItem>("items")
        .err()
        .unwrap()
        .to_string();
    assert!(
        e.starts_with("items[0].") && e.ends_with(" is missing"),
        "{e}"
    );
    assert_eq!(
        c.required::<i64>("secret").unwrap_err().to_string(),
        "secret has the wrong type"
    );
    assert_eq!(
        c.required_date("at").unwrap_err().to_string(),
        "at is not an RFC 3339 time"
    );
    assert_eq!(
        error::<DoctorReply>(json!([])),
        "the reply has the wrong type"
    );
    assert_eq!(error::<RetriageDryRun>(json!({})), "estimate is missing");
    let shown = json!({"key": "k", "eligibility_checked": true, "versions": [{"version": 1.5}]});
    assert_eq!(
        error::<ResumeShown>(shown),
        "versions[0].version has the wrong type"
    );
}

#[test]
fn a_refused_value_names_no_place_however_deep() {
    let checks = json!({"eligibility": "", "lint": "ok", "fit": "ok", "figures": "ok"});
    assert!(error::<ResumeChecks>(checks.clone()).starts_with("refused: "));
    let c = object(json!({"checks": checks}));
    assert!(
        c.required::<ResumeChecks>("checks")
            .err()
            .unwrap()
            .to_string()
            .starts_with("refused: ")
    );
}
