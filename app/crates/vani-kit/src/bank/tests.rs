use serde_json::json;

use super::*;

/// Swift's `answer(_:_:)`, for the tests of this module and the ones built on it.
fn answer(key: &str) -> Answer {
    serde_json::from_value(json!({
        "key": key, "labels": [key], "kind": "text", "value": ["a/b"], "sensitivity": "standard",
        "signatures": [], "uses": 1, "fills": 0, "updatedAt": "2026-10-18T00:00:00.000Z", "review": false,
    }))
    .unwrap()
}

#[test]
fn encoding_sorts_every_key_and_escapes_no_slash() {
    let mut bank = Bank::empty();
    bank.answers.insert("b".into(), answer("b"));
    bank.answers.insert("a".into(), answer("a"));
    let text = String::from_utf8(bank.encoded().unwrap()).unwrap();
    assert!(!text.contains(r"\/") && !text.contains(' '), "{text}");
    fn sorted(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.keys().is_sorted() && o.values().all(sorted),
            Value::Array(a) => a.iter().all(sorted),
            _ => true,
        }
    }
    assert!(sorted(&serde_json::from_str(&text).unwrap()), "{text}");
    assert_eq!(serde_json::from_str::<Bank>(&text).unwrap(), bank);
}

#[test]
fn a_counter_is_read_as_swift_reads_one() {
    let mut row = Value::Object(answer("a").json_object().unwrap());
    row["uses"] = json!(2.0);
    assert_eq!(
        serde_json::from_value::<Answer>(row.clone()).unwrap().uses,
        2
    );
    for bad in [json!(1.9), json!(true), json!("2"), json!(null)] {
        row["uses"] = bad.clone();
        assert!(
            serde_json::from_value::<Answer>(row.clone()).is_err(),
            "{bad}"
        );
    }
}
