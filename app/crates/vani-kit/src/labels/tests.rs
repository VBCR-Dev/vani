//! LabelsTests: replays Go's label table (internal/jobview/testdata/labels.golden.json,
//! written by `go test ./internal/jobview -update`) and holds the fallback to it.

use super::*;
use crate::jobs::Job;
use crate::jobs::tests::{FakeVani, fixture, new_job, repo_file, try_decode};

const GOLDEN: &str = "internal/jobview/testdata/labels.golden.json";

/// Held by every test that installs a table or needs the built-in one shown: the table is the
/// process's, and tests run side by side.
pub(crate) struct FallbackTable(#[allow(dead_code)] MutexGuard<'static, ()>);

static TABLE: Mutex<()> = Mutex::new(());

pub(crate) fn fallback_table() -> FallbackTable {
    let held = TABLE.lock().unwrap_or_else(PoisonError::into_inner);
    use_fallback();
    FallbackTable(held)
}

impl Drop for FallbackTable {
    fn drop(&mut self) {
        use_fallback();
    }
}

fn golden() -> LabelVocabulary {
    LabelVocabulary::deserialize(fixture(GOLDEN)).unwrap()
}

#[test]
fn golden_decodes_at_the_supported_version() {
    let g = golden();
    assert_eq!(
        g.v,
        LabelVocabulary::SUPPORTED_VERSION,
        "bump SUPPORTED_VERSION with jobview.LabelsVersion"
    );
    assert_eq!(
        g.fit[0],
        LabelVocabularyEntry::new("strong_fit", "Strong fit")
    );
    assert_eq!(g.label("dead"), Some("Closed"));
    assert_eq!(g.label("onsite"), Some("On-site"));
    assert_eq!(g.label("future_value"), None);
}

/// The built-in table is a fallback, not a second owner: it must equal Go's.
#[test]
fn fallback_equals_go() {
    assert_eq!(LabelVocabulary::fallback(), golden());
}

/// The new word is one no other test looks up, so a test beside this one reads the same words.
#[test]
fn installed_table_wins_and_the_source_says_so() {
    let _table = fallback_table();
    assert_eq!(source(), LabelsSource::Fallback);
    let mut g = golden();
    let last = g.fit.last_mut().unwrap();
    assert_eq!(last.value, "mismatch_domain");
    last.label = "Another field".to_owned();
    let g = LabelVocabulary::new(g.v, g.fit, g.status, g.category, g.triage);
    let values = g.values(&g.fit);
    install(g);
    assert_eq!(source(), LabelsSource::Vani);
    assert_eq!(Job::label("mismatch_domain"), "Another field");
    assert_eq!(Job::role_fit_order(), values);
    assert_eq!(
        Job::seniority_options(),
        [
            "intern_or_new_grad",
            "mid",
            "senior",
            "staff_plus",
            "manager"
        ]
    );
    let mut job = new_job("k", "c", "t");
    job.triage = Some(BTreeMap::from([(
        "role_fit".to_owned(),
        "mismatch_domain".to_owned(),
    )]));
    assert_eq!(job.fit_label().as_deref(), Some("Another field"));
    use_fallback();
    assert_eq!(source(), LabelsSource::Fallback);
    assert_eq!(Job::label("mismatch_domain"), "Different field");
}

#[test]
fn unknown_values_and_none() {
    assert_eq!(label("none"), "No reading");
    assert_eq!(
        label("some_new-value"),
        "some new value",
        "an option no table knows is never shown as a known word"
    );
}

#[test]
fn a_newer_table_is_refused_by_version() {
    let refuse = |json: &str| serde_json::from_str::<LabelVocabulary>(json).unwrap_err();
    for version in [2, 0, -1, i64::MAX] {
        let e = refuse(&format!(r#"{{"v":{version},"unexpected":true}}"#));
        assert_eq!(
            LabelVocabularyDecodeError::from_serde(&e),
            Some(LabelVocabularyDecodeError { version })
        );
    }
    let e = refuse(r#"{"v":1}"#);
    assert_eq!(
        LabelVocabularyDecodeError::from_serde(&e),
        None,
        "a missing list is an error, not an empty menu, and not a version"
    );
    for bad in ["[]", "null", "{}", r#"{"v":"1"}"#, r#"{"v":1.5}"#] {
        assert!(try_decode::<LabelVocabulary>(bad).is_err(), "{bad}");
    }
}

#[test]
#[ignore = "needs vani_process"]
fn the_client_reads_labels_from_vani() {
    let fake = FakeVani::script(&format!(
        "[ \"$1 $2\" = \"labels --json\" ] || exit 2\ncat '{}'",
        repo_file(GOLDEN).display()
    ));
    assert_eq!(fake.client().labels().unwrap(), golden());
}

#[test]
#[ignore = "needs vani_process"]
fn the_client_fails_loudly_when_vani_cannot_answer() {
    for body in [
        "echo 'vani: unknown command \"labels\"' >&2\nexit 2",
        "echo '{\"v\":1}'",
        "exit 0",
    ] {
        assert!(FakeVani::script(body).client().labels().is_err(), "{body}");
    }
}

#[test]
fn the_real_vanis_table_decodes() {
    use crate::jobs::tests::{decode, real_vani, run_vani, state_with};
    let Some(vani) = real_vani() else { return };
    let state = state_with(&[]);
    let reply = run_vani(&vani, state.path(), &strings(&["labels", "--json"]), None).unwrap();
    assert_eq!(decode::<LabelVocabulary>(&reply), golden());
}
