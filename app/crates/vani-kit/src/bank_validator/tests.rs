//! `StrictIntegerTests.swift` and `BankStoreInt32AdversarialTests.swift`: the parts about these functions.
//! What they say about the protocol, the store and the settings is with those modules.

use serde_json::json;

use super::*;

/// One answer as a bank holds it, `extra` laid over it.
fn row(key: &str, extra: Value) -> Value {
    let mut a = json!({
        "key": key, "labels": [key], "kind": "text", "value": ["v"], "sensitivity": "standard",
        "signatures": [], "uses": 1, "fills": 0, "updatedAt": "2026-10-18T00:00:00.000Z", "review": false,
    });
    for (k, v) in extra.as_object().unwrap() {
        a[k] = v.clone();
    }
    a
}

fn bank(rows: Vec<Value>) -> Value {
    let answers: Value = rows
        .into_iter()
        .map(|a| (a["key"].as_str().unwrap().to_owned(), a))
        .collect::<serde_json::Map<_, _>>()
        .into();
    json!({"version": 1, "answers": answers})
}

#[track_caller]
fn refused(raw: Value, contains: &str) {
    let err = validate(&raw).unwrap_err().to_string();
    assert!(err.contains(contains), "{err:?} should mention {contains}");
}

#[test]
fn accepts_a_well_formed_bank() {
    let mut raw = bank(vec![row("first name", json!({"value": ["Ada"]}))]);
    raw["settings"] = json!({"captureSelfId": true, "disabledHosts": ["x.example"]});
    let r = validate(&raw).unwrap();
    assert_eq!(r.dropped_secret, 0);
    assert_eq!(r.bank.answers["first name"].value, ["Ada"]);
    assert_eq!(
        r.bank.settings,
        crate::bank::Settings::new(true, vec!["x.example".into()])
    );
}

#[test]
fn refuses_malformed_shapes() {
    refused(json!([1, 2]), "bank is not an object");
    for (version, shown) in [(json!(2), "2"), (json!("1"), "1"), (json!(true), "true")] {
        let mut raw = bank(vec![]);
        raw["version"] = version;
        refused(raw, &format!("bank version {shown}, want 1"));
    }
    refused(json!({"answers": {}}), "bank version undefined, want 1");
    refused(
        json!({"version": 1, "answers": []}),
        "answers is not an object",
    );
    refused(
        json!({"version": 1, "answers": {"ab": row("other", json!({}))}}),
        "malformed",
    );
    refused(bank(vec![row("x", json!({}))]), "malformed"); // key shorter than 2
    refused(bank(vec![row(&"k".repeat(201), json!({}))]), "malformed");
    refused(
        bank(vec![row("ab", json!({"kind": "widget"}))]),
        "unknown kind",
    );
    for value in [
        json!([1]),
        json!(["x".repeat(10_001)]),
        json!(vec!["x"; 201]),
    ] {
        refused(bank(vec![row("ab", json!({"value": value}))]), "malformed");
    }
    refused(
        bank(vec![row("ab", json!({"labels": vec!["x"; 21]}))]),
        "malformed",
    );
}

#[test]
fn refuses_too_many_answers() {
    let many = (0..2001)
        .map(|i| row(&format!("question {i}"), json!({})))
        .collect();
    refused(bank(many), "bank has 2001 answers, max 2000");
}

#[test]
fn accepts_a_bank_over_1_mb_and_refuses_one_over_the_cap() {
    let big = |n: usize, chars: usize| {
        let value = vec!["y".repeat(chars); 10];
        bank(
            (0..n)
                .map(|i| row(&format!("question {i}"), json!({"value": value})))
                .collect(),
        )
    };
    assert_eq!(validate(&big(100, 1000)).unwrap().bank.answers.len(), 100);
    refused(
        big(MAX_BANK_BYTES / 100_000 + 1, 10_000),
        "delete some answers",
    );
}

#[test]
fn drops_and_counts_secret_answers() {
    let r = validate(&bank(vec![
        row("social security number", json!({"value": ["123"]})),
        row("notes", json!({"labels": ["Your password"]})),
        row("first name", json!({})),
    ]))
    .unwrap();
    assert_eq!(r.dropped_secret, 2);
    assert_eq!(r.bank.answers.keys().collect::<Vec<_>>(), ["first name"]);
}

#[test]
fn recomputes_sensitivity_instead_of_trusting_it() {
    let r = validate(&bank(vec![row(
        "gender",
        json!({"sensitivity": "standard"}),
    )]))
    .unwrap();
    assert_eq!(r.bank.answers["gender"].sensitivity, Sensitivity::SelfID);
}

#[test]
fn normalizes_counters_flags_and_times() {
    let mut raw = bank(vec![
        row("aa", json!({"uses": -1, "fills": 1.5, "review": 1})),
        row(
            "bb",
            json!({"uses": true, "fills": "3", "review": true, "updatedAt": "9".repeat(60)}),
        ),
        row(
            "cc",
            json!({"uses": 9_007_199_254_740_992.0, "updatedAt": 3, "postingKey": "é".repeat(3000)}),
        ),
        row("dd", json!({"postingKey": ""})),
    ]);
    raw["settings"] = json!({"captureSelfId": 1, "disabledHosts": "x"});
    let b = validate(&raw).unwrap().bank;
    let (aa, bb, cc) = (&b.answers["aa"], &b.answers["bb"], &b.answers["cc"]);
    assert_eq!((aa.uses, aa.fills, aa.review), (0, 0, false));
    assert_eq!((bb.uses, bb.fills, bb.review), (0, 0, true));
    assert_eq!(bb.updated_at.len(), 40);
    assert_eq!(
        (cc.uses, cc.updated_at.as_str()),
        (0, "1970-01-01T00:00:00.000Z")
    );
    assert_eq!(cc.posting_key.as_ref().unwrap().chars().count(), 2048);
    assert_eq!(b.answers["dd"].posting_key, None);
    assert_eq!(b.settings, crate::bank::Settings::new(false, vec![]));
}

#[test]
fn a_count_keeps_int32_max_and_zeroes_one_past_it() {
    let max = i64::from(i32::MAX);
    for (n, kept) in [(max, max), (max + 1, 0), (8, 8)] {
        let r = validate(&bank(vec![row("aa", json!({"uses": n, "fills": n}))])).unwrap();
        assert_eq!(
            (r.bank.answers["aa"].uses, r.bank.answers["aa"].fills),
            (kept, kept)
        );
    }
}

#[test]
fn import_file_limits() {
    assert_eq!(
        validate_json(b"{nope").unwrap_err().to_string(),
        "bank is not valid JSON"
    );
    let over = validate_json(&vec![b' '; MAX_BANK_BYTES + 1])
        .unwrap_err()
        .to_string();
    assert_eq!(
        over,
        format!("bank file is larger than {MAX_BANK_BYTES} bytes")
    );
}

#[test]
fn round_trips_through_encoding() {
    let r = validate(&bank(vec![row(
        "why us",
        json!({"value": ["Because / of the team"]}),
    )]))
    .unwrap();
    assert_eq!(validate_bank(&r.bank).unwrap().bank, r.bank);
    assert_eq!(
        validate_json(&r.bank.encoded().unwrap()).unwrap().bank,
        r.bank
    );
}

/// The same answer is named whatever order the file holds them in.
#[test]
fn a_refusal_names_the_first_key_in_order() {
    refused(
        bank(vec![
            row("zz", json!({"kind": 1})),
            row("bb", json!({"kind": 1})),
        ]),
        "answer bb",
    );
}

#[test]
fn a_strict_integer_is_never_a_truncated_one() {
    let read = |text: &str| strict_int(Some(&serde_json::from_str(text).unwrap()));
    for (text, want) in [("3", 3), ("3.0", 3), ("-4", -4)] {
        assert_eq!(read(text), Some(want), "{text}");
    }
    for text in [
        "1.9",
        "-0.5",
        "1e300",
        "9.3e18",
        "18446744073709551615",
        "true",
        "\"3\"",
        "null",
    ] {
        assert_eq!(read(text), None, "{text}");
    }
    assert_eq!(strict_int(None), None);
}

#[test]
fn counts_and_the_mirrors_limit() {
    for (text, want, over) in [
        ("2147483647", 2_147_483_647, false),
        ("2147483648", 0, true),
        ("9007199254740991", 0, true),
        ("1e20", 0, true),
        ("-1", 0, false),
        ("-2147483649", 0, false),
        ("1.5", 0, false),
        ("2147483648.5", 0, false),
        ("true", 0, false),
        ("\"2147483648\"", 0, false),
        ("null", 0, false),
        ("0", 0, false),
        ("1.0", 1, false),
    ] {
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(count(Some(&v)), want, "{text}");
        assert_eq!(exceeds_mirror_counter(Some(&v)), over, "{text}");
    }
    assert_eq!(count(None), 0);
    assert!(!exceeds_mirror_counter(None));
}

/// An editor may save an exported file with a byte order mark; JSONSerialization skips it.
#[test]
fn json_text_may_begin_with_one_byte_order_mark() {
    let text = bank(vec![row("city", json!({}))]).to_string();
    let marked = format!("\u{FEFF}{text}");
    assert_eq!(
        validate_json(marked.as_bytes()).unwrap().bank,
        validate_json(text.as_bytes()).unwrap().bank
    );
    for bad in [format!("\u{FEFF}{marked}"), "\u{FEFF}".to_owned()] {
        assert_eq!(
            validate_json(bad.as_bytes()).unwrap_err().to_string(),
            "bank is not valid JSON"
        );
    }
}
