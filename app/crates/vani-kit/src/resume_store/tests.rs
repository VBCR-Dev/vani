// Ports ResumeStoreTests and the resume part of DataLifecycleTests. A generated PDF with a neutral name stands in for a
// resume: no personal data in any test.
//
// The Swift tests go through NativeProtocol, whose requests, replies, base64, opener and refusal codes are
// native_protocol's to test. What each showed about the store is here. Left to native_protocol:
// testTheLargestResumeStillFitsInOneChromeReply (and ...WhenUsedAsTheRecentOne), testResumeOpen... (three),
// testTheLogGetsAnEvent... (the store logs nothing; a bind's one entry is in resume_binding's tests), and
// testResumeRecent... and testResumeUseRecent... (six), which put the catalog's first row and a bind together.

use std::collections::BTreeSet;
use std::path::PathBuf;

use tempfile::TempDir;

use super::*;

const JOB: &str = "https://boards.greenhouse.io/acme/jobs/123";
const OTHER: &str = "https://jobs.lever.co/acme/abc-def";

pub(crate) fn pdf(size: usize, fill: u8) -> Vec<u8> {
    let mut d = b"%PDF-1.4\n".to_vec();
    d.resize(size, fill);
    d
}

pub(crate) fn temp_resumes() -> (TempDir, ResumeStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ResumeStore::new(dir.path().join("resumes"), ResumeStore::DEFAULT_LOCK_WAIT);
    (dir, store)
}

/// The stored files whose names end so.
pub(crate) fn files(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    let all = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .map(|f| f.unwrap().path());
    all.filter(|f| f.to_str().unwrap().ends_with(suffix))
        .collect()
}

fn names(listed: &[ResumeStoreListed]) -> Vec<&str> {
    listed.iter().map(|l| l.name.as_str()).collect()
}

fn matched(url: &str, listed: &[ResumeStoreListed]) -> Option<String> {
    ResumeStore::match_urls(&[url.to_owned()], listed).map(|l| l.name)
}

fn candidates(url: &str, listed: &[ResumeStoreListed]) -> Vec<String> {
    ResumeStore::ambiguous_legacy_matches(&[url.to_owned()], listed)
        .into_iter()
        .map(|l| l.name)
        .collect()
}

fn code<T: std::fmt::Debug>(result: Result<T, ResumeStoreFailure>) -> String {
    result.unwrap_err().code
}

#[test]
fn put_then_get_returns_the_same_bytes() {
    let (_dir, store) = temp_resumes();
    let bytes = pdf(2048, b'A');
    let entry = store.put(JOB, "Resume_Test.pdf", &bytes).unwrap();
    assert_eq!(
        (entry.bytes, entry.name.as_str()),
        (2048, "Resume_Test.pdf")
    );
    assert_eq!(entry.sha256, ResumeStore::hex(&bytes));
    assert!(!entry.picked_at.is_empty());
    assert_eq!(store.get(JOB).unwrap(), Some((entry.clone(), bytes)));
    assert_eq!(store.info(JOB).unwrap(), Some(entry));
    // Another job has nothing bound: no fallback to the one above.
    assert_eq!(store.get(OTHER).unwrap(), None);
    assert_eq!(store.info(OTHER).unwrap(), None);
}

/// A copy in the store, not a reference to the original, and not under the owner's name for it.
#[test]
fn the_file_is_a_private_copy_named_by_its_hash() {
    let (_dir, store) = temp_resumes();
    let entry = store.put(JOB, "Resume_Test.pdf", &pdf(2048, b'A')).unwrap();
    assert_eq!(
        files(&store.directory, ".pdf"),
        [store.directory.join(format!("{}.pdf", entry.sha256))]
    );
    assert!(store.index_url().exists());
    #[cfg(unix)]
    {
        use crate::bank_store::tests::mode;
        assert_eq!(mode(&store.directory), 0o700);
        for file in [
            store.directory.join(entry.file),
            store.index_url(),
            store.lock_url(),
        ] {
            assert_eq!(mode(&file), 0o600, "{}", file.display());
        }
    }
}

#[test]
fn rebinding_replaces_and_shared_bytes_are_kept_until_unused() {
    let (_dir, store) = temp_resumes();
    let (a, b) = (pdf(2048, b'A'), pdf(2048, b'B'));
    store.put(JOB, "Resume_Test.pdf", &a).unwrap();
    store.put(OTHER, "Resume_Test.pdf", &a).unwrap();
    store.put(JOB, "Resume_Other.pdf", &b).unwrap();
    assert_eq!(store.get(JOB).unwrap().unwrap().1, b);
    assert_eq!(store.get(OTHER).unwrap().unwrap().1, a);

    assert!(store.delete(OTHER).unwrap());
    assert_eq!(store.get(OTHER).unwrap(), None);
    assert_eq!(
        files(&store.directory, ".pdf").len(),
        1,
        "the unused copy is removed"
    );
    assert!(
        !store.delete(OTHER).unwrap(),
        "deleting what is not bound is not an error"
    );
}

#[test]
fn refusals_store_nothing() {
    let (_dir, store) = temp_resumes();
    for (data, want) in [
        (b"<html>".to_vec(), "bad_request"),
        (Vec::new(), "bad_request"),
        (pdf(ResumeStore::MAX_BYTES + 1, b'A'), "too_large"),
    ] {
        assert_eq!(code(store.put(JOB, "a.pdf", &data)), want);
    }
    assert_eq!(store.get(JOB).unwrap(), None);
    assert!(files(&store.directory, ".pdf").is_empty());
    store
        .put(JOB, "a.pdf", &pdf(ResumeStore::MAX_BYTES, b'A'))
        .unwrap();
}

#[test]
fn names_that_are_not_a_plain_pdf_name_are_refused() {
    let long = "x".repeat(300) + ".pdf";
    for bad in [
        "a.docx",
        "../a.pdf",
        "a\\b.pdf",
        "a\n.pdf",
        ".pdf",
        "",
        &long,
        "Resume_\u{202E}fdp.pdf",
        "a\u{200B}b.pdf",
    ] {
        assert_eq!(ResumeStore::checked_name(bad), None, "{bad:?}");
    }
    assert_eq!(
        ResumeStore::checked_name("résumé.PDF").as_deref(),
        Some("résumé.PDF")
    );
    assert_eq!(
        ResumeStore::checked_name(" Resume_Built.pdf ").as_deref(),
        Some("Resume_Built.pdf")
    );
}

#[test]
fn a_missing_or_tampered_file_is_reported_never_sent_as_is() {
    let (_dir, store) = temp_resumes();
    let entry = store.put(JOB, "Resume_Test.pdf", &pdf(2048, b'A')).unwrap();
    let file = store.directory.join(entry.file);
    // Not a PDF; a PDF that is not the one that was chosen; grown past the cap behind the app's back; deleted.
    for (data, want) in [
        (b"<html>".to_vec(), "unreadable"),
        (b"%PDF-1.4\ntampered".to_vec(), "unreadable"),
        (pdf(ResumeStore::MAX_BYTES + 10, b'A'), "too_large"),
    ] {
        fs::write(&file, data).unwrap();
        assert_eq!(code(store.get(JOB)), want);
    }
    fs::remove_file(&file).unwrap();
    assert_eq!(code(store.get(JOB)), "missing");
    fs::create_dir(&file).unwrap();
    assert!(store.get(JOB).is_err());
}

#[test]
fn a_corrupt_index_is_reported_and_left_in_place() {
    let (_dir, store) = temp_resumes();
    fs::create_dir(&store.directory).unwrap();
    for bad in [
        "{not json",
        "",
        r#"{"version":9,"entries":{}}"#,
        r#"{"version":1,"entries":{"k":{"name":"a.pdf"}}}"#,
    ] {
        fs::write(store.index_url(), bad).unwrap();
        assert_eq!(code(store.get(JOB)), "unreadable", "{bad}");
        // A write over a corrupt index would drop every binding.
        assert!(store.put(JOB, "a.pdf", &pdf(2048, b'A')).is_err());
        assert!(store.delete(JOB).is_err());
        assert_eq!(fs::read_to_string(store.index_url()).unwrap(), bad);
    }
}

/// An index changed by hand cannot name a file outside the store, to be read or to be deleted.
#[test]
fn an_index_that_names_another_file_reaches_none() {
    let (dir, store) = temp_resumes();
    store.put(JOB, "Resume_Test.pdf", &pdf(2048, b'A')).unwrap();
    let victim = dir.path().join("victim.pdf");
    fs::write(&victim, pdf(64, b'V')).unwrap();
    let mut index: serde_json::Value =
        serde_json::from_slice(&fs::read(store.index_url()).unwrap()).unwrap();
    index["entries"][JOB]["file"] = "../victim.pdf".into();
    fs::write(store.index_url(), index.to_string()).unwrap();
    assert_eq!(code(store.get(JOB)), "unreadable");
    let _ = store.delete(JOB);
    assert!(victim.exists());
}

#[test]
fn the_binding_count_is_bounded() {
    let (_dir, store) = temp_resumes();
    let at = |i: usize| format!("https://boards.greenhouse.io/acme/jobs/{i}");
    let bytes = pdf(64, b'A');
    for i in 0..ResumeStore::MAX_ENTRIES {
        store.put(&at(i), "a.pdf", &bytes).unwrap();
    }
    assert_eq!(
        code(store.put(&at(ResumeStore::MAX_ENTRIES), "a.pdf", &bytes)),
        "full"
    );
    // Rebinding a job already in the index is still allowed when full.
    store.put(&at(0), "a.pdf", &pdf(64, b'C')).unwrap();
}

#[test]
fn a_store_held_by_another_process_is_busy_not_empty() {
    let dir = tempfile::tempdir().unwrap();
    let store = ResumeStore::new(dir.path(), Duration::from_millis(50));
    store.put(JOB, "a.pdf", &pdf(64, b'A')).unwrap();
    let held = File::open(store.lock_url()).unwrap();
    held.lock().unwrap();
    assert!(store.info(JOB).is_err());
    held.unlock().unwrap();
    assert!(store.info(JOB).unwrap().is_some());
}

#[test]
fn a_preview_copy_refuses_a_path_and_caps_the_copies() {
    let bytes = pdf(2048, b'B');
    // Its own root: the system's temporary folder is shared with every other process that opens a preview.
    let temp = tempfile::tempdir().unwrap();
    let copy =
        |name: &str| ResumeStore::preview_copy(name, &bytes, Some(temp.path()), None).unwrap();
    let root = temp.path().join(ResumeStore::preview_root_name());
    for name in ["../Resume_Secret.pdf", "Resume_\u{202E}fdp.pdf", "a.docx"] {
        let path = copy(name);
        assert_eq!(path.file_name().unwrap(), "Resume.pdf", "{name:?}");
        assert_eq!(path.parent().unwrap().parent().unwrap(), root);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let mut last = PathBuf::new();
    for _ in 0..12 {
        last = copy("Resume_Acme.pdf");
    }
    assert_eq!(last.file_name().unwrap(), "Resume_Acme.pdf");
    assert_eq!(fs::read(&last).unwrap(), bytes);
    let kept = fs::read_dir(&root).unwrap().count();
    assert!(
        (1..=ResumeStore::MAX_PREVIEW_COPIES).contains(&kept),
        "{kept}"
    );
    #[cfg(unix)]
    {
        use crate::bank_store::tests::mode;
        assert_eq!(
            [mode(&root), mode(last.parent().unwrap()), mode(&last)],
            [0o700, 0o700, 0o600]
        );
    }
    for bad in [&b"<html>"[..], b""] {
        assert_eq!(
            code(ResumeStore::preview_copy(
                "a.pdf",
                bad,
                Some(temp.path()),
                None
            )),
            "bad_request"
        );
    }
}

#[test]
fn catalog_and_match() {
    let (_dir, store) = temp_resumes();
    let host = "https://utaustin.wd1.myworkdayjobs.com";
    let slug = "Forward-Deployed-Engineer_R_00049483";
    store
        .put(
            &format!("{host}/UTstaff/job/{slug}"),
            "Resume_Acme.pdf",
            &pdf(64, b'A'),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(5)); // picked_at is in milliseconds
    store
        .put(OTHER, "Resume_Other.pdf", &pdf(64, b'C'))
        .unwrap();
    let listed = store.catalog().unwrap();
    assert_eq!(
        names(&listed),
        ["Resume_Other.pdf", "Resume_Acme.pdf"],
        "newest first"
    );
    let apply = format!("{host}/en-US/UTstaff/job/AUSTIN%2C-TX/{slug}/apply/applyManually");
    assert_eq!(matched(&apply, &listed).as_deref(), Some("Resume_Acme.pdf"));
    let urls = ["javascript:alert(1)".to_owned(), OTHER.to_owned()];
    assert_eq!(
        ResumeStore::match_urls(&urls, &listed).unwrap().name,
        "Resume_Other.pdf"
    );
    assert_eq!(matched("https://example.com/nope", &listed), None);
    assert_eq!(ResumeStore::match_urls(&[], &listed), None);
}

const W: &str = "https://acme.wd5.myworkdayjobs.com";

/// A resume saved before Workday ID segments were kept in the posting key is bound under main's shared
/// title key (no ID segment); same-title requisitions must NOT auto-match it. Instead,
/// `ambiguous_legacy_matches` surfaces it separately for opt-in reuse, and deleting a current binding
/// leaves the shared legacy binding intact.
#[test]
fn match_reads_the_posting_key_before_workday_id_segments() {
    let (_dir, store) = temp_resumes();
    let first = format!("{W}/en-US/careers/job/Austin-TX/JR-1001/Engineer/apply");
    let second = format!("{W}/en-US/careers/job/Seattle-WA/JR-2002/Engineer/apply");
    let designer = format!("{W}/careers/job/JR-2002/Designer");
    store
        .put(
            &format!("{W}/careers/job/Engineer"),
            "Resume_Old.pdf",
            &pdf(64, b'A'),
        )
        .unwrap();
    let listed = store.catalog().unwrap();
    for url in [&first, &second, &designer] {
        assert_eq!(matched(url, &listed), None, "{url}");
    }
    // Both see it separately as an opt-in reuse candidate.
    assert_eq!(candidates(&first, &listed), ["Resume_Old.pdf"]);
    assert_eq!(candidates(&second, &listed), ["Resume_Old.pdf"]);
    assert!(candidates(&designer, &listed).is_empty());

    // Explicit reuse onto JR-1001 binds the current key without touching the shared legacy entry.
    let current = format!("{W}/careers/job/JR-1001/Engineer");
    store
        .put(&current, "Resume_New.pdf", &pdf(64, b'C'))
        .unwrap();
    let both = store.catalog().unwrap();
    assert_eq!(matched(&first, &both).as_deref(), Some("Resume_New.pdf"));
    assert_eq!(matched(&second, &both), None);

    // Removing JR-1001's binding leaves the shared legacy binding intact for JR-2002.
    assert!(store.delete(&current).unwrap());
    let after = store.catalog().unwrap();
    assert_eq!(matched(&first, &after), None);
    assert_eq!(candidates(&second, &after), ["Resume_Old.pdf"]);
}

/// #621 kept LinkedIn's currentJobId in page keys. A resume bound before then on a search page sits under the
/// bare search key, which every job on that page shared: it is never auto-matched, and is offered only as an
/// explicit reuse candidate. A resume bound under a view page's slug URL is that page's own route key (match).
#[test]
fn a_linked_in_search_key_before_current_job_id_is_offered_only_for_reuse() {
    let (_dir, store) = temp_resumes();
    let li = "https://www.linkedin.com/jobs";
    store
        .put(&format!("{li}/search"), "Resume_Search.pdf", &pdf(64, b'A'))
        .unwrap();
    store
        .put(
            &format!("{li}/view/staff-engineer-4489148114"),
            "Resume_View.pdf",
            &pdf(64, b'B'),
        )
        .unwrap();
    let listed = store.catalog().unwrap();
    let search = format!("{li}/search/?currentJobId=5550001111&keywords=engineer");
    let bare = Some(format!("{li}/search"));
    assert_eq!(resume_page_key::legacy_posting_key(&search), bare);
    assert_eq!(resume_page_key::old_swift_posting_key(&search), bare);
    assert_eq!(
        resume_page_key::page_key(&search),
        Some(format!("{li}/search?currentJobId=5550001111"))
    );
    assert_eq!(matched(&search, &listed), None);
    assert_eq!(candidates(&search, &listed), ["Resume_Search.pdf"]);

    // The slug route's own key still matches, and is no shared candidate; so does the same page with
    // ?currentJobId= naming its own posting, which folds to it (PR #636 round 3).
    for query in ["refId=x", "currentJobId=4489148114"] {
        let view = format!("{li}/view/staff-engineer-4489148114/?{query}");
        assert_eq!(
            matched(&view, &listed).as_deref(),
            Some("Resume_View.pdf"),
            "{query}"
        );
        assert!(candidates(&view, &listed).is_empty(), "{query}");
    }
}

/// PR #383 review: percent-escape-only differences (where no Workday requisition ID segment or query
/// parameter was stripped) are unambiguous and continue to match automatically, whereas stripped-ID
/// `old_swift_posting_key` bindings are ambiguous and surfaced only via `ambiguous_legacy_matches`.
#[test]
fn match_reads_keys_the_old_swift_normalizer_wrote() {
    let (_dir, store) = temp_resumes();
    for (key, name, fill) in [
        (
            format!("{W}/careers/job/Engineer-II"),
            "Resume_Ambiguous.pdf",
            b'A',
        ),
        (
            format!("{W}/careers/job/Engineer%2DII_JR1001"),
            "Resume_EscapeOnly.pdf",
            b'B',
        ),
        (
            "https://jobs.example.com/a-b".to_owned(),
            "Resume_Board.pdf",
            b'C',
        ),
    ] {
        store.put(&key, name, &pdf(64, fill)).unwrap();
    }
    let listed = store.catalog().unwrap();
    // A stripped requisition ID (JR-1001) is ambiguous: never auto-matched, surfaced as an opt-in candidate.
    let stripped = format!("{W}/careers/job/JR-1001/Engineer%2DII");
    assert_eq!(matched(&stripped, &listed), None);
    assert_eq!(
        matched(
            &format!("{W}/en-US/careers/job/Austin-TX/JR-1001/Engineer%2dII/apply"),
            &listed
        ),
        None
    );
    assert_eq!(candidates(&stripped, &listed), ["Resume_Ambiguous.pdf"]);

    // Unambiguous percent-escape-only keys (ID in slug, or non-Workday board) still auto-match.
    let in_slug = format!("{W}/en-US/careers/job/Austin-TX/Engineer%2DII_JR1001/apply");
    assert_eq!(
        matched(&in_slug, &listed).as_deref(),
        Some("Resume_EscapeOnly.pdf")
    );
    assert_eq!(
        matched("https://jobs.example.com/a%2Db", &listed).as_deref(),
        Some("Resume_Board.pdf")
    );
    assert_eq!(
        matched(&format!("{W}/careers/job/JR-1001/Engineer%2DIII"), &listed),
        None
    );
    assert_eq!(matched("https://jobs.example.com/a%2Dc", &listed), None);

    // A binding under the current key still comes first.
    store
        .put(
            &format!("{W}/careers/job/JR-1001/Engineer-II"),
            "Resume_New.pdf",
            &pdf(64, b'D'),
        )
        .unwrap();
    assert_eq!(
        matched(&stripped, &store.catalog().unwrap()).as_deref(),
        Some("Resume_New.pdf")
    );
}

#[cfg(unix)]
#[test]
fn delete_keeps_the_entry_when_the_file_cannot_be_removed_and_retries() {
    use crate::bank_store::tests::Immutable;
    let (_dir, store) = temp_resumes();
    let entry = store.put(JOB, "Resume.pdf", &pdf(64, b'A')).unwrap();
    let file = store.directory.join(entry.file);
    let Some(held) = Immutable::new(&file) else {
        return;
    };
    assert_eq!(code(store.delete(JOB)), "io");
    assert!(
        store.info(JOB).unwrap().is_some(),
        "the entry stays so a retry can remove the file"
    );
    drop(held);
    assert!(store.delete(JOB).unwrap());
    assert!(!file.exists());
}

/// The bindings the Swift app's format holds in the seeded demo read, and each file is the one its hash names.
#[test]
fn the_seeded_demos_resumes_read() {
    let Some(demo) = std::env::var_os("VANI_TEST_DEMO") else {
        eprintln!("SKIPPED, not passed: VANI_TEST_DEMO names no seeded demo folder");
        return;
    };
    let (_dir, store) = temp_resumes();
    fs::create_dir(&store.directory).unwrap();
    for file in files(&Path::new(&demo).join("store/resumes"), "") {
        fs::copy(&file, store.directory.join(file.file_name().unwrap())).unwrap();
    }
    let listed = store.catalog().unwrap();
    assert!(!listed.is_empty());
    let keys: BTreeSet<&str> = listed.iter().map(|l| l.key.as_str()).collect();
    assert!(
        keys.iter().all(|key| store.get(key).unwrap().is_some()),
        "{keys:?}"
    );
}

/// Off the Mac all users share the temporary directory, and another's folder there cannot be used. A plain file stands
/// in for it: the tests may run as root, whom no mode stops.
#[test]
#[cfg(all(unix, not(target_os = "macos")))]
fn another_users_preview_folder_is_not_in_the_way() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join(ResumeStore::PREVIEW_ROOT_NAME), "").unwrap();
    let copy = ResumeStore::preview_copy("a.pdf", &pdf(64, b'A'), Some(temp.path()), None).unwrap();
    assert_eq!(fs::read(copy).unwrap(), pdf(64, b'A'));
}
