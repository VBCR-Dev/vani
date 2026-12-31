// DiagnosticBundle.swift has no Swift test file; these are new.

use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::bank::{Sensitivity, Settings};
use crate::contacts::JarvisLocation;

fn answer(key: &str, label: &str, kind: FieldKind, value: &[&str]) -> Answer {
    Answer {
        key: key.into(),
        labels: vec![label.into()],
        kind,
        value: value.iter().map(|v| v.to_string()).collect(),
        sensitivity: Sensitivity::Standard,
        signatures: vec![],
        uses: 0,
        fills: 0,
        updated_at: "2026-01-01T00:00:00Z".into(),
        review: false,
        posting_key: None,
    }
}

fn bank(answers: Vec<Answer>) -> Bank {
    let answers: BTreeMap<_, _> = answers.into_iter().map(|a| (a.key.clone(), a)).collect();
    Bank::new(answers, Settings::default())
}

fn code(e: anyhow::Error) -> String {
    e.downcast::<BankError>().expect("a refusal").code.unwrap()
}

fn upload_dir(store: &Path, id: &str) -> PathBuf {
    store.join(STAGING_DIR_NAME).join(id)
}

#[test]
fn an_upload_id_is_a_safe_folder_name() {
    for ok in ["a", "A-b_9", &"x".repeat(64)] {
        assert_eq!(checked_upload_id(Some(&json!(ok))).as_deref(), Some(ok));
    }
    let bad = [
        json!(""),
        json!("x".repeat(65)),
        json!("../a"),
        json!("a/b"),
        json!("."),
        json!("a b"),
        json!("é"),
        json!("a\0"),
        json!("a\n"),
        json!(7),
        json!(null),
        json!(["a"]),
    ];
    for bad in &bad {
        assert_eq!(checked_upload_id(Some(bad)), None, "{bad}");
    }
    assert_eq!(checked_upload_id(None), None);
}

#[test]
fn chunks_are_joined_with_the_banks_words_and_deleted() {
    let store = tempfile::tempdir().unwrap();
    let text = json!({ "page": "é/π", "n": 1 }).to_string();
    let cut = text.char_indices().nth(12).unwrap().0;
    let parts = [&text[..cut], &text[cut..]];
    // In any order, and a part sent twice counts once.
    for i in [1, 0, 1] {
        let reply = stage_chunk(store.path(), "up-1", i, 2, parts[i as usize]).unwrap();
        assert_eq!(
            Value::Object(reply),
            json!({ "ok": true, "uploadId": "up-1", "chunkIndex": i, "chunkCount": 2 })
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = upload_dir(store.path(), "up-1");
        assert_eq!(mode(dir.parent().unwrap()), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("0.part")), 0o600);
    }
    let bank = bank(vec![answer(
        "email",
        "Email",
        FieldKind::Email,
        &["someone@example.com"],
    )]);
    let out = assemble_and_clean(store.path(), "up-1", 2, &bank).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&out).unwrap(),
        json!({ "page": "é/π", "n": 1, "bank_identifying_words": ["someone@example.com"] })
    );
    assert!(!upload_dir(store.path(), "up-1").exists());
}

#[test]
fn a_failed_finish_deletes_the_staging_folder() {
    let store = tempfile::tempdir().unwrap();
    let finish =
        |count| code(assemble_and_clean(store.path(), "u", count, &bank(vec![])).unwrap_err());
    stage_chunk(store.path(), "u", 0, 2, "{}").unwrap();
    assert_eq!(finish(2), "bad_request", "chunk 1 is missing");
    assert!(!upload_dir(store.path(), "u").exists());
    for not_an_object in ["[1]", "{", "", "7"] {
        stage_chunk(store.path(), "u", 0, 1, not_an_object).unwrap();
        assert_eq!(finish(1), "bad_request", "{not_an_object}");
        assert!(!upload_dir(store.path(), "u").exists());
    }
    assert_eq!(finish(1), "bad_request", "nothing was staged");
}

#[test]
fn staging_is_bounded() {
    let store = tempfile::tempdir().unwrap();
    let stage =
        |id: &str, i, n, chunk: &str| stage_chunk(store.path(), id, i, n, chunk).map_err(code);
    assert_eq!(stage("../up", 0, 1, "x"), Err("bad_request".into()));
    for (i, n) in [
        (0, 0),
        (0, MAX_CHUNK_COUNT + 1),
        (-1, 2),
        (2, 2),
        (i64::MAX, 2),
        (0, i64::MIN),
    ] {
        assert_eq!(
            stage("u", i, n, "x"),
            Err("bad_request".into()),
            "{i} of {n}"
        );
    }
    assert!(
        !store.path().join(STAGING_DIR_NAME).exists(),
        "a refused chunk writes nothing"
    );

    let full = "x".repeat(MAX_CHUNK_BYTES);
    assert_eq!(
        stage("u", 0, 16, &(full.clone() + "x")),
        Err("too_large".into())
    );
    for i in 0..4 {
        stage("u", i, 16, &full).unwrap();
    }
    assert_eq!(stage("u", 4, 16, "x"), Err("too_large".into()));
    stage("u", 3, 16, &full).expect("replacing a part is not adding one");

    // A part grown behind the count is still refused on finish.
    let dir = upload_dir(store.path(), "big");
    stage("big", 0, 1, "{}").unwrap();
    fs::write(dir.join("0.part"), vec![b' '; MAX_TOTAL_BYTES + 1]).unwrap();
    let e = assemble_and_clean(store.path(), "big", 1, &bank(vec![])).unwrap_err();
    assert_eq!(code(e), "too_large");
}

#[test]
fn stale_uploads_are_swept_and_fresh_ones_kept() {
    let store = tempfile::tempdir().unwrap();
    for id in ["old", "fresh"] {
        stage_chunk(store.path(), id, 0, 1, "{}").unwrap();
    }
    let past = SystemTime::now() - STALE_AGE_SECONDS - Duration::from_secs(5);
    #[cfg(unix)]
    fs::File::open(upload_dir(store.path(), "old"))
        .unwrap()
        .set_modified(past)
        .unwrap();
    stage_chunk(store.path(), "new", 0, 1, "{}").unwrap();
    assert_eq!(upload_dir(store.path(), "old").exists(), cfg!(not(unix)));
    assert!(upload_dir(store.path(), "fresh").exists());
}

#[test]
fn identifying_words_come_from_personal_answers_only() {
    let b = bank(vec![
        answer("a_mail", "Reach", FieldKind::Email, &["a@example.com"]),
        answer(
            "b_site",
            "Page",
            FieldKind::Url,
            &["https://example.com/me"],
        ),
        answer(
            "c",
            "Legal NAME",
            FieldKind::Text,
            &[" Sample Person ", "sample person", "Jo"],
        ),
        answer("d_why", "Why us?", FieldKind::Textarea, &["Because"]),
        answer("e_github_user", "User", FieldKind::Text, &["samplehub"]),
    ]);
    let want = [
        "a@example.com",
        "https://example.com/me",
        "Sample Person",
        "samplehub",
    ];
    assert_eq!(bank_identifying_words(&b), want);
}

fn client(jarvis: JarvisLocationState, vani: PathBuf) -> DiagnosticBundleClient {
    DiagnosticBundleClient::new(
        vani,
        DiagnosticBundleClientOptions {
            jarvis,
            ..Default::default()
        },
    )
}

#[test]
fn a_payload_out_of_bounds_starts_nothing() {
    let c = client(JarvisLocationState::Absent, "/nonexistent/vani".into());
    for payload in [vec![], vec![b' '; MAX_ASSEMBLED_PAYLOAD_BYTES + 1]] {
        let e = c.export_diagnostic_bundle(&payload).unwrap_err();
        assert_eq!(e.code.as_deref(), Some("bad_request"));
    }
}

#[cfg(unix)]
fn script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("vani");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn export_relays_vanis_reply_and_its_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let run = |jarvis, body: &str| {
        client(jarvis, script(dir.path(), body)).export_diagnostic_bundle(b"{}")
    };
    let absent = || JarvisLocationState::Absent;
    assert_eq!(
        run(
            absent(),
            r#"test "$*" = "support bundle --diagnostic-stdin --json" && cat"#
        )
        .unwrap(),
        b"{}"
    );
    let e = run(
        absent(),
        r#"echo '{"error":"held back","code":"E_X"}'; exit 1"#,
    )
    .unwrap_err();
    assert_eq!(
        (e.description.as_str(), e.code.as_deref()),
        ("held back", Some("E_X"))
    );
    let e = run(absent(), "exit 3").unwrap_err();
    assert_eq!(e.description, "vani support bundle exited with status 3");
    let e = run(absent(), "head -c 300000 /dev/zero").unwrap_err();
    assert!(e.description.contains("exceeded 262144 bytes"), "{e}");

    let jarvis = JarvisLocationState::Configured(JarvisLocation::new("/j/bin", "/j/root", ""));
    let env = r#"echo "$VANI_JARVIS_BINARY $VANI_JARVIS_ROOT ${VANI_JARVIS_BANK-unset}""#;
    assert_eq!(run(jarvis, env).unwrap(), b"/j/bin /j/root unset\n");
    let mut jarvis = JarvisLocation::new("", "", "");
    jarvis.socket = "/j/jarvis.sock".into();
    let env = r#"echo "$VANI_JARVIS_SOCKET ${VANI_JARVIS_BINARY-unset} ${VANI_JARVIS_ROOT-unset}""#;
    assert_eq!(
        run(JarvisLocationState::Configured(jarvis), env).unwrap(),
        b"/j/jarvis.sock unset unset\n"
    );
    let e = run(
        JarvisLocationState::Broken("no root".into()),
        "echo started",
    )
    .unwrap_err();
    assert_eq!(
        e.code.as_deref(),
        Some("E_DIAGNOSTIC_SCREEN"),
        "screening that cannot run refuses"
    );
}
