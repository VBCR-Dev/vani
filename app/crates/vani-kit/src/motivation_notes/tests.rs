use super::*;
use crate::draft_settings::DraftSettings;
use crate::drafting::tests::recording;

fn client(vani: &std::path::Path) -> MotivationNotesClient {
    MotivationNotesClient::new(vani, None, None, MotivationNotesClient::TIMEOUT)
}

#[test]
fn a_reply_without_the_note_or_its_cap_is_refused() {
    let read = |json: &str| serde_json::from_str::<MotivationNotes>(json);
    assert_eq!(
        read(r#"{"motivation_notes":"n","max_bytes":2048.0}"#)
            .unwrap()
            .max_bytes,
        2048
    );
    for bad in [
        "{}",
        r#"{"motivation_notes":"n"}"#,
        r#"{"motivation_notes":null,"max_bytes":1}"#,
        r#"{"motivation_notes":"n","max_bytes":1.5}"#,
    ] {
        assert!(read(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_load_reads_the_config_drafting_uses() {
    let vani = recording(
        r#"{"motivation_notes":"I care about safe AI.","max_bytes":2048}"#,
        0,
    );
    let settings = DraftSettings {
        vani_config: "/tmp/vani-test/config.json".into(),
        ..Default::default()
    };
    let notes = settings.motivation_notes_client(&vani.vani).load().unwrap();
    assert_eq!(
        notes,
        MotivationNotes {
            text: "I care about safe AI.".into(),
            max_bytes: 2048
        }
    );
    assert_eq!(vani.recorded("args"), "config motivation\n");
    assert_eq!(vani.recorded("config"), "/tmp/vani-test/config.json");
    assert_eq!(vani.recorded("stdin"), "", "a read sends nothing");
}

#[test]
fn a_save_sends_the_note_on_stdin_never_as_an_argument() {
    let vani = recording(r#"{"motivation_notes":"New note","max_bytes":2048}"#, 0);
    let note = "New note --set; $(echo injected)";
    assert_eq!(client(&vani.vani).save(note).unwrap().text, "New note");
    assert_eq!(vani.recorded("args"), "config motivation --set\n");
    assert_eq!(vani.recorded("stdin"), note);
    assert_eq!(
        vani.recorded("config"),
        "none",
        "an empty config path means Vani's default"
    );
}

#[test]
fn vanis_refusal_and_an_old_vani_are_named() {
    let refused = recording(
        r#"{"motivation_notes":"","max_bytes":2048,"error":"motivation_notes is 3000 bytes after whitespace collapse, max 2048"}"#,
        1,
    );
    let error = client(&refused.vani).save("x").unwrap_err().to_string();
    assert!(error.contains("motivation_notes is 3000 bytes"), "{error}");
    let error = client(&recording("", 2).vani)
        .load()
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("too old for motivation notes") && error.contains("vani config motivation"),
        "{error}"
    );
}
