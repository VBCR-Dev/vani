// Ports CoverBindingTests: binding under canonical posting keys, one stored file for one letter, the shared vectors,
// addresses that are skipped, and a store that fills. The coverInfo, coverGet and coverOpen replies the Swift tests
// also read are native_protocol's.

use tempfile::TempDir;

use super::*;
use crate::bank_store::tests::{events, store_at};
use crate::cover_store::tests::temp_letters;
use crate::resume_page_key::posting_key;
use crate::resume_page_key::tests::{job_url_cases, vectors};
use crate::resume_store::tests::{files, pdf};

const POSTING: &str = "https://boards.greenhouse.io/acme/jobs/123";
const APPLY: &str = "https://boards.greenhouse.io/acme/jobs/123/application";
const OTHER: &str = "https://jobs.lever.co/acme/abc-def";

struct Rig {
    dir: TempDir,
    store: BankStore,
    letters: CoverStore,
}

impl Rig {
    fn new() -> Self {
        let (dir, letters) = temp_letters();
        Self {
            store: store_at(dir.path()),
            letters,
            dir,
        }
    }

    fn bind(
        &self,
        pdf: Option<&[u8]>,
        body: &str,
        t: &ResumeBindingTargets,
    ) -> Result<CoverBindingOutcome, CoverStoreFailure> {
        bind_used(
            DEFAULT_NAME,
            pdf,
            body,
            t,
            &self.letters,
            Some(&self.store),
            Source::App,
        )
    }
}

#[test]
fn both_addresses_are_bound_and_share_one_file() {
    let r = Rig::new();
    let t = targets(Some(POSTING), Some(APPLY));
    assert_eq!(
        t.keys,
        [posting_key(POSTING).unwrap(), posting_key(APPLY).unwrap()]
    );
    assert!(t.skipped.is_empty() && !t.same_key);
    let (data, body) = (
        pdf(512, b'A'),
        "Dear Acme hiring team, I am excited to apply for this role.",
    );
    let out = r.bind(Some(&data), body, &t).unwrap();
    assert_eq!(
        out.bound.iter().map(|b| b.key.clone()).collect::<Vec<_>>(),
        t.keys
    );
    assert_eq!(out.failures, []);
    for key in &t.keys {
        let (entry, got, text) = r.letters.get(key).unwrap().unwrap();
        assert_eq!(
            (entry.name.as_str(), got.as_ref(), text.as_str()),
            ("Cover_Letter.pdf", Some(&data), body)
        );
    }
    assert_eq!(files(&r.letters.directory, ".pdf").len(), 1);
    assert_eq!(files(&r.letters.directory, ".txt").len(), 1);

    let logged = events(&r.store, ActivityEntryEvent::Cover);
    assert_eq!(logged.len(), 1);
    assert_eq!(
        (logged[0].source, logged[0].host.as_ref()),
        (Source::App, None)
    );
    assert_eq!(logged[0].counts, Some([("chosen".to_owned(), 1)].into()));
    let raw = std::fs::read_to_string(r.dir.path().join("activity.jsonl")).unwrap();
    for private in ["Dear Acme", "Cover_Letter", "greenhouse"] {
        assert!(!raw.contains(private), "{raw}");
    }
    assert_eq!(
        note(&out, &t, 2),
        "v2 is the letter the browser may attach."
    );
}

#[test]
fn the_shared_vectors_are_the_keys_a_letter_is_bound_under() {
    for which in ["workday_cases", "linkedin_cases"] {
        for (raw, out) in job_url_cases(which, 10) {
            let t = targets(Some(&raw), None);
            assert_eq!((t.keys, t.skipped.len()), (vec![out.unwrap()], 0), "{raw}");
        }
    }
    // The twin of extension/test/cover-binding-vectors.test.ts: the keys the extension asks coverGet with.
    let all = vectors("cover-binding.json");
    let cases = all["cases"].as_array().unwrap();
    assert!(cases.len() >= 5, "vector file looks truncated");
    for c in cases {
        let t = targets(c["url"].as_str(), c["applyURL"].as_str());
        assert_eq!(serde_json::json!(t.keys), c["keys"], "{}", c["name"]);
        assert_eq!(
            serde_json::json!(t.skipped.len()),
            c["skipped"],
            "{}",
            c["name"]
        );
        for page in c["pages"].as_array().unwrap() {
            let key = posting_key(page.as_str().unwrap()).unwrap();
            assert!(
                t.keys.contains(&key),
                "{}: {page} reduces to {key}",
                c["name"]
            );
        }
    }
}

#[test]
fn a_posting_and_its_other_routes_are_one_address() {
    let r = Rig::new();
    let w = "https://acme.wd5.myworkdayjobs.com";
    let slug = "Senior-Software-Engineer_JR123";
    let apply = format!("{w}/en-US/careers/job/Austin-TX/{slug}/apply/applyManually?utm_source=x");
    let t = targets(Some(&format!("{w}/careers/details/{slug}")), Some(&apply));
    assert!(t.same_key);
    assert_eq!(t.keys, [format!("{w}/careers/job/{slug}")]);
    let out = r
        .bind(Some(&pdf(512, b'A')), "Workday cover letter body.", &t)
        .unwrap();
    assert_eq!(out.bound.len(), 1);
    assert_eq!(
        note(&out, &t, 1),
        "v1 is the letter the browser may attach."
    );
    let (_, _, body) = r
        .letters
        .get(&posting_key(&apply).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(body, "Workday cover letter body.");

    let view = "https://www.linkedin.com/jobs/view/4489148114";
    let split = "https://www.linkedin.com/jobs/search/?currentJobId=4489148114&keywords=engineer";
    let t = targets(Some(&format!("{view}/")), Some(split));
    assert!(t.same_key);
    assert_eq!(t.keys, [view]);
}

#[test]
fn a_skipped_address_and_a_full_store_are_reported() {
    let r = Rig::new();
    let t = targets(Some(POSTING), Some("mailto:jobs@example.invalid"));
    assert_eq!((t.keys.len(), t.skipped.len()), (1, 1));
    assert!(
        t.skipped[0].contains("application page") && t.skipped[0].contains("cover letter"),
        "{}",
        t.skipped[0]
    );
    let out = r.bind(None, "Text-only cover letter.", &t).unwrap();
    let said = note(&out, &t, 3);
    assert!(
        said.starts_with("v3 is the letter the browser may attach under 1 address of this job."),
        "{said}"
    );
    assert!(
        said.contains("The application page has no address"),
        "{said}"
    );

    let r = Rig::new();
    for i in 0..CoverStore::MAX_ENTRIES - 1 {
        let key = format!("https://example.invalid/job/{i}");
        r.letters
            .put(&key, DEFAULT_NAME, None, &format!("filler {i}"))
            .unwrap();
    }
    let t = targets(Some(POSTING), Some(OTHER));
    let out = r
        .bind(Some(&pdf(512, b'A')), "Partial bind letter.", &t)
        .unwrap();
    assert_eq!((out.bound.len(), &out.bound[0].key), (1, &t.keys[0]));
    assert_eq!(
        (
            out.failures.len(),
            &out.failures[0].key,
            out.failures[0].code.as_str()
        ),
        (1, &t.keys[1], "full")
    );
    assert_eq!(events(&r.store, ActivityEntryEvent::Cover).len(), 1);
    assert!(note(&out, &t, 1).contains("One address was not saved:"));
}

#[test]
fn no_http_address_refuses_and_changes_nothing() {
    let r = Rig::new();
    let empty = targets(None, Some("   "));
    let bad = targets(
        Some("mailto:jobs@example.invalid"),
        Some("ftp://example.invalid/job/1"),
    );
    assert_eq!((empty.skipped.len(), bad.skipped.len()), (0, 2));
    for t in [empty, bad] {
        assert!(t.keys.is_empty());
        assert_eq!(
            r.bind(Some(&pdf(512, b'A')), "Body", &t).unwrap_err().code,
            "bad_request"
        );
    }
    assert!(!r.letters.directory.exists());
    assert!(events(&r.store, ActivityEntryEvent::Cover).is_empty());
}
