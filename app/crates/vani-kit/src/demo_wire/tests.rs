use serde_json::json;

use super::*;

#[test]
fn a_request_is_parsed() {
    let args = BTreeMap::from([("surface".to_owned(), DemoValue::String("jobs".into()))]);
    assert_eq!(
        DemoRequest::parse(br#"{"id":7,"op":"show","args":{"surface":"jobs"}}"#),
        Ok(DemoRequest::new(DemoValue::Number(7.0), "show", args))
    );
    assert_eq!(
        DemoRequest::parse(br#"{"op":"state"}"#),
        Ok(DemoRequest::new(DemoValue::Null, "state", BTreeMap::new()))
    );
    let deep = "[".repeat(5000);
    let long = " ".repeat(DemoRequest::MAX_LINE_BYTES) + r#"{"op":"a"}"#;
    let long_id = format!(r#"{{"id":"{}","op":"a"}}"#, "x".repeat(129));
    for bad in [
        "",
        "null",
        "[]",
        "{",
        "{}",
        r#"{"op":""}"#,
        r#"{"op":1}"#,
        r#"{"op":"a","args":[]}"#,
        r#"{"op":"a","x":1}"#,
        r#"{"id":{},"op":"a"}"#,
        r#"{"id":true,"op":"a"}"#,
        "\u{FF}",
        &deep,
        &long,
        &long_id,
    ] {
        assert!(DemoRequest::parse(bad.as_bytes()).is_err(), "{:.30}", bad);
    }
    let kept = DemoRequest::parse(br#"{"id":"q","op":"a","args":3}"#).unwrap_err();
    assert_eq!(
        kept.id,
        DemoValue::String("q".into()),
        "the caller can match the error"
    );
}

#[test]
fn a_reply_keeps_types_and_sorts_its_keys() {
    let result = DemoValue::new(&json!({"t": true, "n": 1.0, "f": 0.5, "p": "a/b\nc"})).unwrap();
    let text = String::from_utf8(line(&DemoValue::Number(3.0), &Ok(result))).unwrap();
    assert_eq!(
        text,
        "{\"id\":3,\"ok\":true,\"result\":{\"f\":0.5,\"n\":1,\"p\":\"a/b\\nc\",\"t\":true}}\n"
    );
    let failure = DemoFailure::new(DemoCode::BadValue, "no");
    let text = String::from_utf8(line(&DemoValue::Null, &Err(failure))).unwrap();
    assert_eq!(
        text,
        "{\"code\":\"bad_value\",\"error\":\"no\",\"id\":null,\"ok\":false}\n"
    );
    // A number JSON cannot hold is null, never a line that does not parse.
    assert_eq!(DemoValue::Number(f64::NAN).json(), Value::Null);
}

#[test]
fn the_line_reader() {
    let mut r = DemoLineReader::new(4);
    let line = |s: &str| DemoLineReaderItem::Line(s.as_bytes().to_vec());
    assert_eq!(r.feed(b"ab"), []);
    assert_eq!(r.feed(b"c\r\n\n\nd\n"), [line("abc"), line("d")]);
    assert_eq!(
        r.feed(b"12345"),
        [DemoLineReaderItem::TooLong],
        "told at once, not at the newline"
    );
    assert_eq!(r.feed(b"6789012345"), [], "and once");
    assert_eq!(r.feed(b"x\nok\n"), [line("ok")]);
}
