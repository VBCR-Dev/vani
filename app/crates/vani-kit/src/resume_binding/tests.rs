// Ports ResumeBindingTests: the one bind-and-log shared by the extension's `resumePut` and Resume Studio's "Use for
// this job". A generated PDF with a neutral name stands in for a resume: no personal data in any test.
//
// testTheExtensionsResumePutGoesThroughTheSameFunction... is about native_protocol's resumePut reply and its source;
// it is for that module's tests.

use tempfile::TempDir;

use super::*;
use crate::bank_store::tests::{events, store_at};
use crate::resume_store::tests::pdf;

const POSTING: &str = "https://boards.greenhouse.io/acme/jobs/123";
const APPLY: &str = "https://boards.greenhouse.io/acme/jobs/123/application";
const OTHER: &str = "https://jobs.lever.co/acme/abc-def";

struct Rig {
    dir: TempDir,
    store: BankStore,
    resumes: ResumeStore,
    center: ResumeBoundCenter,
    /// The keys of every post the center was sent.
    heard: Arc<Mutex<Vec<Vec<String>>>>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let center = ResumeBoundCenter::new();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let to = heard.clone();
        center.add_observer(Arc::new(move |keys| to.lock().unwrap().push(keys.to_vec())));
        let resumes = ResumeStore::new(dir.path().join("resumes"), ResumeStore::DEFAULT_LOCK_WAIT);
        Self {
            store: store_at(dir.path()),
            resumes,
            center,
            heard,
            dir,
        }
    }

    fn bind(
        &self,
        data: &[u8],
        keys: &[String],
    ) -> Result<ResumeBindingOutcome, ResumeStoreFailure> {
        bind(
            data,
            "Tailored_Test.pdf",
            keys,
            &self.resumes,
            Some(&self.store),
            Source::App,
            &self.center,
        )
    }

    fn bind_used(
        &self,
        used: &ResumeUsed,
        targets: &ResumeBindingTargets,
    ) -> Result<ResumeBindingOutcome, ResumeStoreFailure> {
        bind_used(
            used,
            targets,
            &self.resumes,
            Some(&self.store),
            &self.center,
        )
    }

    fn heard(&self) -> Vec<Vec<String>> {
        self.heard.lock().unwrap().clone()
    }

    fn logged(&self) -> Vec<ActivityEntry> {
        events(&self.store, ActivityEntryEvent::Resume)
    }
}

fn key(url: &str) -> String {
    resume_page_key::posting_key(url).unwrap()
}

fn code<T: std::fmt::Debug>(result: Result<T, ResumeStoreFailure>) -> String {
    result.unwrap_err().code
}

#[test]
fn a_jobs_posting_and_application_addresses_are_both_bound() {
    let r = Rig::new();
    let t = targets(Some(POSTING), Some(OTHER));
    assert_eq!(
        t,
        ResumeBindingTargets {
            keys: vec![key(POSTING), key(OTHER)],
            skipped: Vec::new(),
            same_key: false
        }
    );
    let data = pdf(2048, b'A');
    let out = r.bind(&data, &t.keys).unwrap();
    assert_eq!(
        out.bound.iter().map(|b| &b.key).collect::<Vec<_>>(),
        t.keys.iter().collect::<Vec<_>>()
    );
    assert_eq!(out.failures, []);
    for key in &t.keys {
        let (entry, got) = r.resumes.get(key).unwrap().unwrap();
        assert_eq!(got, data);
        assert_eq!(entry.name, "Tailored_Test.pdf");
    }
    let logged = r.logged();
    assert_eq!(
        logged.len(),
        1,
        "one activity entry for one choice, however many addresses it is bound under"
    );
    assert_eq!(logged[0].source, Source::App);
    assert_eq!(logged[0].counts, Some([("chosen".to_owned(), 1)].into()));
    assert_eq!(
        logged[0].host, None,
        "the activity log holds no address and no name"
    );
    let raw = std::fs::read_to_string(r.dir.path().join("activity.jsonl")).unwrap();
    assert!(
        !raw.contains("Tailored") && !raw.contains("greenhouse"),
        "{raw}"
    );
    assert_eq!(
        r.heard(),
        [t.keys],
        "one notification, naming the bound keys"
    );
}

#[test]
fn the_same_address_is_bound_once_and_one_with_no_key_is_said() {
    let same = targets(Some(POSTING), Some(POSTING));
    assert_eq!((same.keys.len(), same.same_key), (1, true));
    // A page of the same posting under a different path reduces to its own key: not the same key.
    assert_eq!(targets(Some(POSTING), Some(APPLY)).keys.len(), 2);
    let none = targets(None, Some("  "));
    assert!(
        none.keys.is_empty() && none.skipped.is_empty(),
        "no address at all is not a skipped address"
    );

    let r = Rig::new();
    let t = targets(Some(POSTING), Some("mailto:jobs@example.invalid"));
    assert_eq!(t.keys, [key(POSTING)]);
    assert_eq!(t.skipped.len(), 1);
    assert!(
        t.skipped[0].contains("application page"),
        "{}",
        t.skipped[0]
    );
    let twice = [t.keys[0].clone(), t.keys[0].clone()];
    let out = r.bind(&pdf(2048, b'A'), &twice).unwrap();
    assert_eq!(out.bound.len(), 1);
    let said = note(&out, &t);
    assert!(said.contains("1 address"), "{said}");
    assert!(
        said.contains("The application page has no address"),
        "the address that was left out is said: {said}"
    );
    assert_eq!(r.heard().len(), 1);
}

#[test]
fn a_bind_refused_for_every_key_leaves_no_activity_or_notification() {
    let r = Rig::new();
    let posting = [POSTING.to_owned()];
    assert_eq!(
        code(r.bind(&pdf(2048, b'A'), &[])),
        "bad_request",
        "a job with no address the store can key"
    );
    assert_eq!(code(r.bind(b"not a pdf", &posting)), "bad_request");
    assert_eq!(
        code(r.bind(&pdf(ResumeStore::MAX_BYTES + 1, b'A'), &posting)),
        "too_large"
    );
    assert!(r.logged().is_empty() && r.heard().is_empty());
    assert_eq!(r.resumes.catalog().unwrap(), []);
}

#[test]
fn a_store_that_fills_after_one_key_reports_the_other() {
    let r = Rig::new();
    let filler = pdf(64, b'B');
    for i in 0..ResumeStore::MAX_ENTRIES - 1 {
        r.resumes
            .put(
                &format!("https://example.invalid/job/{i}"),
                "F.pdf",
                &filler,
            )
            .unwrap();
    }
    let t = targets(Some(POSTING), Some(OTHER));
    let out = r.bind(&pdf(2048, b'A'), &t.keys).unwrap();
    assert_eq!((out.bound.len(), &out.bound[0].key), (1, &t.keys[0]));
    assert_eq!(
        (
            out.failures.len(),
            &out.failures[0].key,
            out.failures[0].code.as_str()
        ),
        (1, &t.keys[1], "full")
    );
    assert!(r.resumes.info(&t.keys[0]).unwrap().is_some());
    assert!(r.resumes.info(&t.keys[1]).unwrap().is_none());
    assert_eq!(r.logged().len(), 1);
    assert_eq!(
        r.heard(),
        [[t.keys[0].clone()]],
        "only what was bound is announced"
    );
    assert!(
        note(&out, &t).contains("One address was not saved"),
        "a partial bind says so"
    );

    // Every key refused: the first failure is returned, and nothing more is logged or posted.
    assert_eq!(
        code(r.bind(
            &pdf(2048, b'A'),
            &["https://example.invalid/new".to_owned()]
        )),
        "full"
    );
    assert_eq!((r.logged().len(), r.heard().len()), (1, 1));
}

#[test]
fn an_observer_can_be_removed_and_can_ask_the_center() {
    let center = Arc::new(ResumeBoundCenter::new());
    let count = Arc::new(Mutex::new(0));
    let (seen, inner) = (count.clone(), center.clone());
    let token = center.add_observer(Arc::new(move |_| {
        *seen.lock().unwrap() += 1;
        // Another observer added from inside one: the list is not held while they run.
        let extra = inner.add_observer(Arc::new(|_| ()));
        inner.remove_observer(extra);
    }));
    center.post(&[]);
    center.remove_observer(token);
    center.post(&[]);
    assert_eq!(*count.lock().unwrap(), 1);
}

// A version's PDF

#[test]
fn load_pdf_checks_the_path_the_size_the_magic_and_the_checksum() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, data: &[u8]| {
        let path = dir.path().join(name);
        fs::write(&path, data).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let data = pdf(2048, b'A');
    let sha = ResumeStore::hex(&data);
    let path = write("v1.pdf", &data);
    assert_eq!(load_pdf(&path, &sha).unwrap(), data);
    assert_eq!(load_pdf(&path, &sha.to_uppercase()).unwrap(), data);

    let folder = dir.path().join("folder.pdf");
    fs::create_dir(&folder).unwrap();
    let (big, html) = (pdf(ResumeStore::MAX_BYTES + 1, b'A'), b"hello");
    for (path, sha, want) in [
        ("relative/v1.pdf".to_owned(), sha.clone(), "bad_request"),
        (path.replace(".pdf", ".txt"), sha.clone(), "bad_request"),
        (path.replace("v1", "gone"), sha.clone(), "missing"),
        (format!("{path}\0.pdf"), sha.clone(), "bad_request"),
        (
            folder.to_str().unwrap().to_owned(),
            sha.clone(),
            "bad_request",
        ),
        (path, ResumeStore::hex(&pdf(2048, b'C')), "unreadable"),
        (write("big.pdf", &big), ResumeStore::hex(&big), "too_large"),
        (
            write("html.pdf", html),
            ResumeStore::hex(html),
            "bad_request",
        ),
    ] {
        assert_eq!(code(load_pdf(&path, &sha)), want, "{path:?}");
    }
    #[cfg(unix)]
    {
        let link = dir.path().join("link.pdf");
        std::os::unix::fs::symlink(dir.path().join("v1.pdf"), &link).unwrap();
        assert_eq!(
            code(load_pdf(link.to_str().unwrap(), &sha)),
            "bad_request",
            "a link is not followed"
        );
    }
}

#[test]
fn bind_used_binds_the_versions_pdf_and_refuses_what_it_cannot_read() {
    let r = Rig::new();
    let data = pdf(2048, b'A');
    let path = r.dir.path().join("v3.pdf");
    fs::write(&path, &data).unwrap();
    let t = targets(Some(POSTING), Some(OTHER));
    let used = ResumeUsed::new(
        "k",
        3,
        path.to_str().unwrap(),
        "Acme_Resume.pdf",
        ResumeStore::hex(&data),
    );
    assert_eq!(r.bind_used(&used, &t).unwrap().bound.len(), 2);
    assert_eq!(
        r.resumes.get(&t.keys[1]).unwrap().unwrap().0.name,
        "Acme_Resume.pdf"
    );

    let bad_name = ResumeUsed {
        name: "../escape.pdf".to_owned(),
        ..used.clone()
    };
    assert!(r.bind_used(&bad_name, &t).is_err());
    let wrong_sum = ResumeUsed {
        pdf_sha256: ResumeStore::hex(&pdf(2048, b'D')),
        ..used.clone()
    };
    assert!(r.bind_used(&wrong_sum, &t).is_err());
    let none = targets(None, Some("mailto:x@example.invalid"));
    assert!(
        r.bind_used(&used, &none)
            .unwrap_err()
            .message
            .contains("application page")
    );
    assert_eq!(
        (r.heard().len(), r.logged().len()),
        (1, 1),
        "nothing more was announced or logged"
    );
}
