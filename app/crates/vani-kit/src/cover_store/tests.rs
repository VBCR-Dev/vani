// Ports CoverStoreTests and the cover letter part of DataLifecycleTests.
//
// testOpenDoesNotLogTheText and the coverInfo/coverGet replies in the other tests are native_protocol's: the store
// itself logs nothing. What a bind logs is in cover_binding's tests.

use std::fs;

use serde_json::Value;
use tempfile::TempDir;

use super::*;
use crate::resume_store::tests::{files, pdf};

const JOB: &str = "https://boards.greenhouse.io/acme/jobs/1";
const OTHER: &str = "https://jobs.lever.co/acme/other";
const BODY: &str = "I want this role at Acme.";
const NAME: &str = "Cover_Letter.pdf";

pub(crate) fn temp_letters() -> (TempDir, CoverStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = CoverStore::new(dir.path().join("letters"), CoverStore::DEFAULT_LOCK_WAIT);
    (dir, store)
}

fn cover() -> Vec<u8> {
    pdf(64, b'c')
}

fn code<T: std::fmt::Debug>(result: Result<T, CoverStoreFailure>) -> String {
    result.unwrap_err().code
}

#[test]
fn put_then_get_returns_the_body_and_not_the_other_job() {
    let (_dir, letters) = temp_letters();
    let entry = letters.put(JOB, NAME, Some(&cover()), BODY).unwrap();
    assert_eq!((entry.bytes, entry.text_bytes), (64, BODY.len() as i64));
    #[cfg(unix)]
    {
        use crate::bank_store::tests::mode;
        assert_eq!(mode(&letters.directory), 0o700);
        for file in [&entry.text_file, &entry.file, "index.json"] {
            assert_eq!(mode(&letters.directory.join(file)), 0o600, "{file}");
        }
    }
    assert_eq!(letters.info(JOB).unwrap().as_ref(), Some(&entry));
    assert_eq!(
        letters.get(JOB).unwrap(),
        Some((entry, Some(cover()), BODY.to_owned()))
    );
    assert_eq!(letters.get(OTHER).unwrap(), None);
}

#[test]
fn a_text_only_letter_has_no_pdf_and_a_bad_letter_is_refused() {
    let (_dir, letters) = temp_letters();
    let entry = letters.put(JOB, NAME, None, BODY).unwrap();
    assert_eq!((entry.bytes, entry.file.as_str()), (0, ""));
    let (_, none, body) = letters.get(JOB).unwrap().unwrap();
    assert_eq!((none, body.as_str()), (None, BODY));
    let long_key = "k".repeat(2049);
    let long_body = "a".repeat(CoverStore::MAX_TEXT_BYTES + 1);
    let big = pdf(CoverStore::MAX_BYTES + 1, b'c');
    for (key, pdf, body, want) in [
        (JOB, Some(&b"nope"[..]), "text", "bad_request"),
        (JOB, Some(&big[..]), "text", "too_large"),
        ("", None, "text", "bad_request"),
        (&long_key, None, "text", "bad_request"),
        (JOB, None, "", "bad_request"),
        (JOB, None, &long_body, "too_large"),
    ] {
        assert_eq!(code(letters.put(key, NAME, pdf, body)), want);
    }
    let again = letters.put(JOB, NAME, None, BODY).unwrap();
    assert_eq!(
        (again.text_sha256, again.text_file),
        (entry.text_sha256, entry.text_file)
    );
    assert_eq!(files(&letters.directory, ".txt").len(), 1);
}

#[test]
fn checked_name_rejects_unsafe_characters_and_put_falls_back() {
    assert_eq!(CoverStore::checked_name(NAME).as_deref(), Some(NAME));
    assert_eq!(
        CoverStore::checked_name("  résumé_cover.PDF  ").as_deref(),
        Some("résumé_cover.PDF")
    );
    let long = "a".repeat(201) + ".pdf";
    for bad in [
        "../escape.pdf",
        "sub\\escape.pdf",
        "null\u{0000}byte.pdf",
        "ctrl\u{001F}.pdf",
        "del\u{007F}.pdf",
        "c1\u{0085}.pdf",
        "c1\u{009F}.pdf",
        "linesep\u{2028}.pdf",
        "parasep\u{2029}.pdf",
        "Cover_\u{202E}fdp.pdf",
        "zwsp\u{200B}.pdf",
        "a\u{FEFF}bom.pdf",
        ".pdf",
        "notes.txt",
        &long,
    ] {
        assert_eq!(CoverStore::checked_name(bad), None, "{bad:?}");
    }
    let (_dir, letters) = temp_letters();
    assert_eq!(
        letters
            .put(JOB, "Cover_\u{202E}fdp.pdf", Some(&cover()), BODY)
            .unwrap()
            .name,
        NAME
    );
}

/// From #417: an index written before cover letters were bound by posting URL (entries under a Vani job key)
/// still reads, and new URL-keyed letters are written beside the old entries.
#[test]
fn entries_under_a_vani_job_key_do_not_break_reads_or_new_writes() {
    let (_dir, letters) = temp_letters();
    fs::create_dir(&letters.directory).unwrap();
    let zeros = "0".repeat(64);
    let old = serde_json::json!({ "version": 1, "entries": { "gh:acme:1": {
        "bytes": 0, "file": "", "name": NAME, "pickedAt": "2026-01-01T00:00:00Z", "sha256": "", "textBytes": 5,
        "textFile": format!("{zeros}.txt"), "textSHA256": zeros,
    }}});
    fs::write(letters.directory.join("index.json"), old.to_string()).unwrap();
    assert_eq!(letters.info(JOB).unwrap(), None);
    assert_eq!(letters.get(JOB).unwrap(), None);
    letters.put(JOB, NAME, Some(&cover()), BODY).unwrap();
    assert_eq!(letters.get(JOB).unwrap().unwrap().2, BODY);
    let index: Value =
        serde_json::from_slice(&fs::read(letters.directory.join("index.json")).unwrap()).unwrap();
    assert_eq!(index["entries"]["gh:acme:1"], old["entries"]["gh:acme:1"]);
}

/// A rebind removes the replaced files, but only ones the store named. An index whose entry names a path
/// outside the folder (changed by hand, or damaged) must not turn the rebind into a delete of that path.
#[test]
fn a_rebind_never_deletes_a_file_the_index_names_outside_the_store() {
    let (dir, letters) = temp_letters();
    letters
        .put(JOB, NAME, Some(&cover()), "First letter.")
        .unwrap();
    let victim = dir.path().join("victim.txt");
    fs::write(&victim, "keep me").unwrap();
    let index_url = letters.directory.join("index.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&index_url).unwrap()).unwrap();
    index["entries"][JOB]["file"] = "../victim.txt".into();
    index["entries"][JOB]["textFile"] = "../victim.txt".into();
    fs::write(&index_url, index.to_string()).unwrap();
    assert_eq!(code(letters.get(JOB)), "unreadable", "nor read it");

    letters
        .put(JOB, NAME, Some(&cover()), "Second letter.")
        .unwrap();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
    assert_eq!(letters.get(JOB).unwrap().unwrap().2, "Second letter.");
}

#[test]
fn a_changed_or_missing_letter_is_reported_never_sent_as_is() {
    let (_dir, letters) = temp_letters();
    let entry = letters.put(JOB, NAME, Some(&cover()), BODY).unwrap();
    let (text, file) = (
        letters.directory.join(&entry.text_file),
        letters.directory.join(&entry.file),
    );
    fs::write(&text, "Another letter.").unwrap();
    assert!(letters.get(JOB).is_err());
    fs::write(&text, BODY).unwrap();
    fs::write(&file, pdf(64, b'x')).unwrap();
    assert!(letters.get(JOB).is_err());
    fs::remove_file(&file).unwrap();
    assert!(letters.get(JOB).is_err());
}

#[test]
fn a_corrupt_index_is_reported_and_left_in_place() {
    let (_dir, letters) = temp_letters();
    fs::create_dir(&letters.directory).unwrap();
    let index = letters.directory.join("index.json");
    fs::write(&index, "{not json").unwrap();
    assert!(letters.get(JOB).is_err());
    assert!(
        letters.put(JOB, NAME, None, BODY).is_err(),
        "a write over a corrupt index would drop every letter"
    );
    assert_eq!(fs::read_to_string(index).unwrap(), "{not json");
}

#[test]
fn delete_removes_only_that_jobs_letter() {
    let (_dir, letters) = temp_letters();
    let first = letters
        .put(JOB, NAME, Some(&cover()), "Body for the first job.")
        .unwrap();
    letters
        .put(
            OTHER,
            NAME,
            Some(&pdf(64, b'o')),
            "Body for the second job.",
        )
        .unwrap();
    assert!(letters.delete(JOB).unwrap());
    assert_eq!(letters.get(JOB).unwrap(), None);
    assert_eq!(
        letters.get(OTHER).unwrap().unwrap().2,
        "Body for the second job."
    );
    assert!(!letters.directory.join(first.file).exists());
    assert!(!letters.delete(JOB).unwrap());
}

#[cfg(unix)]
#[test]
fn delete_keeps_the_entry_when_a_file_cannot_be_removed_and_retries() {
    use crate::bank_store::tests::Immutable;
    let (_dir, letters) = temp_letters();
    let entry = letters.put(JOB, NAME, Some(&cover()), BODY).unwrap();
    let text = letters.directory.join(entry.text_file);
    let Some(held) = Immutable::new(&text) else {
        return;
    };
    assert!(letters.delete(JOB).is_err());
    assert!(
        letters.info(JOB).unwrap().is_some(),
        "the entry stays so a retry can remove the file"
    );
    assert!(text.exists());
    drop(held);
    assert!(letters.delete(JOB).unwrap());
    assert!(!text.exists() && !letters.directory.join(entry.file).exists());
    assert_eq!(letters.info(JOB).unwrap(), None);
}

/// The letters the Swift app's format holds in the seeded demo read.
#[test]
fn the_seeded_demos_letters_read() {
    let Some(demo) = std::env::var_os("VANI_TEST_DEMO") else {
        eprintln!("SKIPPED, not passed: VANI_TEST_DEMO names no seeded demo folder");
        return;
    };
    let (_dir, letters) = temp_letters();
    fs::create_dir(&letters.directory).unwrap();
    for file in files(&Path::new(&demo).join("store/letters"), "") {
        fs::copy(&file, letters.directory.join(file.file_name().unwrap())).unwrap();
    }
    let index = letters.read_index().unwrap();
    assert!(!index.entries.is_empty());
    for key in index.entries.keys() {
        assert!(!letters.get(key).unwrap().unwrap().2.is_empty(), "{key}");
    }
}
