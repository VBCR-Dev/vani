//! The replies of `vani config target-summary` in the shape Go writes them (cmd/vani/configsummary.go).
//! Names and terms are synthetic. The status facet of `TargetSummaryTests` is `pipeline`'s and its
//! board replies are `watchlist`'s.

use super::*;
use crate::drafting::tests::recording;

fn read(json: &str) -> TargetSummary {
    serde_json::from_str(json).unwrap()
}

#[test]
fn decodes_the_reply() {
    let s = read(
        r#"{"target_summary":"Early-career systems roles","max_bytes":4096,"identifying_words_path":"/s/tracks/identifying-words.txt","identifying_words_ok":true}"#,
    );
    let want = TargetSummary {
        text: "Early-career systems roles".into(),
        identifying_words_path: "/s/tracks/identifying-words.txt".into(),
        identifying_words_ok: true,
        ..Default::default()
    };
    assert_eq!(s, want);
}

#[test]
fn decodes_a_missing_list_and_an_empty_summary() {
    // Go writes the missing flag and the reason only when they apply, and an unset summary as "".
    let s = read(
        r#"{"target_summary":"","max_bytes":2048.0,"identifying_words_path":"/s/w.txt","identifying_words_ok":false,"identifying_words_missing":true,"identifying_words_reason":"identifying-words.txt does not exist at /s/w.txt"}"#,
    );
    assert_eq!((s.text.as_str(), s.max_bytes), ("", 2048));
    assert!(
        !s.identifying_words_ok
            && s.identifying_words_missing
            && s.identifying_words_reason.is_some()
    );
}

#[test]
fn an_empty_object_is_not_ready() {
    assert_eq!(read("{}"), TargetSummary::default());
    assert_eq!(read(r#"{"max_bytes":null}"#).max_bytes, 4096);
    for bad in [
        "[]",
        r#"{"target_summary":1}"#,
        r#"{"max_bytes":1.5}"#,
        r#"{"identifying_words_ok":"yes"}"#,
    ] {
        assert!(serde_json::from_str::<TargetSummary>(bad).is_err(), "{bad}");
    }
}

#[test]
fn unreadable_settings_refuse_every_call_before_vani_is_started() {
    let options = TargetSummaryClientOptions {
        refusal: Some("the settings are unreadable".into()),
        ..Default::default()
    };
    let client = TargetSummaryClient::new("/nonexistent/vani", options);
    for result in [
        client.load(),
        client.save("x"),
        client.save_identifying_words("x"),
    ] {
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "the settings are unreadable");
        assert_eq!(
            error.downcast_ref::<BankError>().unwrap().code.as_deref(),
            Some("settings")
        );
    }
}

#[test]
fn what_is_saved_travels_on_stdin_never_as_an_argument() {
    let vani = recording(r#"{"target_summary":"t","identifying_words_ok":true}"#, 0);
    let options = TargetSummaryClientOptions {
        config_path: Some("/tmp/c.json".into()),
        ..Default::default()
    };
    let client = TargetSummaryClient::new(&vani.vani, options);
    let text = "systems --set; $(echo injected)";
    client.load().unwrap();
    assert_eq!(
        (vani.recorded("args"), vani.recorded("stdin")),
        ("config target-summary\n".into(), String::new())
    );
    assert_eq!(vani.recorded("config"), "/tmp/c.json");
    client.save(text).unwrap();
    assert_eq!(
        (vani.recorded("args"), vani.recorded("stdin")),
        ("config target-summary --set\n".into(), text.into())
    );
    client.save_identifying_words("alpha\nbeta").unwrap();
    assert_eq!(vani.recorded("args"), "config target-summary --set-words\n");
    assert_eq!(vani.recorded("stdin"), "alpha\nbeta");
    let old = recording("", 2);
    let error = TargetSummaryClient::new(&old.vani, Default::default())
        .load()
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("too old for target summary editing"),
        "{error}"
    );
}
