use super::*;
use crate::resume_edit::{
    ResumeDraftBulletRow, ResumeDraftEntryRow, ResumeDraftKind, ResumeDraftSection, ResumeOverrides,
};

const KEY: &str = "gh:acme:../../1";

fn saved(lead: &str) -> ResumeSavedDraft {
    let overrides = ResumeOverrides {
        lead: lead.into(),
        ..Default::default()
    };
    // A row that is switched off keeps its place: `edit_json` would lose it.
    let rows = vec![
        ResumeDraftBulletRow::new("j1", false),
        ResumeDraftBulletRow::new("j2", true),
    ];
    let job = ResumeDraftEntryRow::new("job1", rows, overrides);
    let sections = vec![
        ResumeDraftSection::new("Summary", ResumeDraftKind::Bullets, vec![], vec![], false),
        ResumeDraftSection::new(
            "Experience",
            ResumeDraftKind::Entries,
            vec![],
            vec![job],
            true,
        ),
    ];
    ResumeSavedDraft {
        from: Some(3),
        draft: ResumeDraft::new(sections, vec!["CUDA".into()]),
    }
}

fn store() -> (tempfile::TempDir, ResumeDraftStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ResumeDraftStore::beside(dir.path());
    (dir, store)
}

fn files(store: &ResumeDraftStore) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(&store.directory)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_draft_comes_back_whole_and_each_job_has_its_own() {
    let (_dir, store) = store();
    assert_eq!(store.load(KEY).unwrap(), None);
    store.remove(KEY).unwrap();
    store.save(KEY, &saved("Größe 日本 \"x\"\n")).unwrap();
    store.save(KEY, &saved("later")).unwrap();
    let base = ResumeSavedDraft {
        from: None,
        ..saved("")
    };
    store.save("other", &base).unwrap();
    assert_eq!(store.load(KEY).unwrap(), Some(saved("later")));
    assert_eq!(store.load("other").unwrap(), Some(base));
    assert_eq!(
        files(&store).len(),
        2,
        "nothing half written, and no name from a key"
    );
    store.remove_fitted(KEY, &saved("x").draft).unwrap();
    assert_eq!(
        store.load(KEY).unwrap(),
        Some(saved("later")),
        "another draft was fitted"
    );
    store.remove_fitted(KEY, &saved("later").draft).unwrap();
    assert_eq!(store.load(KEY).unwrap(), None);
    store.save(KEY, &saved("later")).unwrap();
    store.remove(KEY).unwrap();
    assert_eq!(store.load(KEY).unwrap(), None);
    assert!(store.load("other").unwrap().is_some());
}

#[test]
fn one_that_cannot_be_opened_or_read_stays_where_it_is() {
    let (_dir, store) = store();
    // A folder in the file's place fails to be read whoever runs the test.
    fs::create_dir_all(store.path(KEY)).unwrap();
    for _ in 0..2 {
        let unread = store.load(KEY).unwrap_err();
        assert!(
            matches!(unread, ResumeDraftUnread::Unreadable(_)),
            "{unread:?}"
        );
        assert!(unread.error().to_string().contains("left where it is"));
        assert!(store.path(KEY).is_dir());
    }
    assert_eq!(files(&store).len(), 1, "nothing was set aside");
}

#[cfg(unix)]
#[test]
fn a_draft_is_for_its_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_dir, store) = store();
    store.save(KEY, &saved("x")).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode(&store.directory), mode(&store.path(KEY))),
        (0o700, 0o600)
    );
}

#[test]
fn one_that_cannot_be_read_is_said_and_set_aside() {
    let (_dir, store) = store();
    store.save(KEY, &saved("x")).unwrap();
    let whole = fs::read_to_string(store.path(KEY)).unwrap();
    let cases = [
        (String::new(), "damaged"),
        (whole[..whole.len() / 2].to_owned(), "damaged"),
        ("[]".into(), "damaged"),
        (whole.replace("\"listed\":true", "\"listed\":7"), "damaged"),
        (
            whole.replace("\"version\":1", "\"version\":2"),
            "another version",
        ),
        (whole.replace(KEY, "gh:acme:2"), "another job"),
        (
            " ".repeat(ResumeDraftStore::MAX_BYTES) + &whole,
            "too large",
        ),
    ];
    for (text, why) in cases {
        fs::write(store.path(KEY), &text).unwrap();
        let unread = store.load(KEY).unwrap_err();
        assert!(matches!(unread, ResumeDraftUnread::Refused(_)));
        let said = unread.error().to_string();
        assert!(said.contains(why) && said.contains("set aside"), "{said}");
        assert_eq!(
            fs::read_to_string(store.path(KEY).with_extension("unreadable.json")).unwrap(),
            text
        );
        assert_eq!(store.load(KEY).unwrap(), None);
        store.save(KEY, &saved("next")).unwrap();
        assert_eq!(files(&store).len(), 2, "the next draft leaves it alone");
    }
}

#[test]
fn a_draft_that_cannot_be_written_is_an_error_and_the_last_one_stays() {
    let (dir, store) = store();
    store.save(KEY, &saved("x")).unwrap();
    let said = store
        .save(KEY, &saved(&"x".repeat(ResumeDraftStore::MAX_BYTES)))
        .unwrap_err()
        .to_string();
    assert!(said.contains("over 1024 KB"), "{said}");
    assert_eq!(store.load(KEY).unwrap(), Some(saved("x")));
    let file = dir.path().join("file");
    fs::write(&file, "").unwrap();
    assert!(
        ResumeDraftStore::beside(&file)
            .save(KEY, &saved("x"))
            .is_err()
    );
}
