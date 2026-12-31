//! `CoverLetter.swift` has no tests of its own in Swift; these hold its contract.

use super::*;
use crate::drafting::tests::{fake, options, temp_dir};
use crate::drafting::{DraftRunnerKeySource, DraftRunnerOptions};

fn client(vani: &Path, state: Option<&Path>) -> CoverLetterClient {
    let state_dir = state.map(|s| s.display().to_string());
    let options = DraftRunnerOptions {
        state_dir,
        ..options(None, DraftRunnerKeySource::NoKey)
    };
    CoverLetterClient::new(DraftRunner::new(vani, options), Duration::from_secs(10))
}

fn failure<T: std::fmt::Debug>(outcome: CoverLetterClientOutcome<T>) -> (String, String) {
    match outcome {
        CoverLetterClientOutcome::Failure { code, message } => (code, message),
        CoverLetterClientOutcome::Success(value) => panic!("{value:?}"),
    }
}

#[test]
fn a_path_is_standardized_by_its_spelling() {
    let made = |path: &str| standardized(Path::new(path)).unwrap();
    assert_eq!(made("/a/./b/../c"), Path::new("/a/c"));
    assert_eq!(made("/../../a"), Path::new("/a"));
}

#[test]
fn a_key_vani_did_not_issue_is_refused_before_it_is_started() {
    let client = client(Path::new("/nonexistent/vani"), None);
    for key in ["", "--set", "a\nb", &"k".repeat(513)] {
        assert_eq!(failure(client.build(key)).0, "bad_request", "{key}");
        assert_eq!(failure(client.r#use(key)).0, "bad_request", "{key}");
    }
}

#[test]
fn replies_are_read_by_their_version() {
    let vani = fake(
        "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$* keychain=$VANI_NO_KEYCHAIN\" >> \"$d/args\"\ncat \"$d/reply\"\n",
    );
    let client = client(&vani.vani, None);
    vani.write("reply", r#"{"version":2.0,"pdf":true,"code":"untailored"}"#);
    let saved = CoverLetterClientSaved {
        version: 2,
        pdf: true,
        code: Some("untailored".into()),
    };
    assert_eq!(
        client.build("gh:acme:1"),
        CoverLetterClientOutcome::Success(saved)
    );
    vani.write(
        "reply",
        r#"{"version":1,"text_path":"/s/letters/a.txt","pdf_path":""}"#,
    );
    let used = CoverLetterClientUsed {
        version: 1,
        pdf: false,
        text_path: "/s/letters/a.txt".into(),
        pdf_path: None,
    };
    assert_eq!(
        client.r#use("gh:acme:1"),
        CoverLetterClientOutcome::Success(used)
    );
    assert_eq!(
        vani.recorded("args"),
        "jobs cover build --json gh:acme:1 keychain=1\njobs cover use --json gh:acme:1 keychain=1\n"
    );

    let said = |reply: &str| {
        vani.write("reply", reply);
        (failure(client.build("k")), failure(client.r#use("k")))
    };
    let pair = |code: &str, message: &str| (code.to_owned(), message.to_owned());
    let spent = pair("budget_exhausted", "today is spent");
    assert_eq!(
        said(r#"{"error":"today is spent","code":"budget_exhausted"}"#),
        (spent.clone(), spent)
    );
    assert_eq!(
        said("{}"),
        (
            pair("failed", "the cover letter was not saved"),
            pair("failed", "the cover letter could not be used")
        )
    );
    assert_eq!(
        said("not json").0,
        pair(
            "unreadable_reply",
            "vani jobs cover did not reply with JSON"
        )
    );
    vani.write("reply", r#"{"version":3,"text_path":""}"#);
    assert_eq!(
        failure(client.r#use("k")).0,
        "failed",
        "a letter with no text is not used"
    );
}

#[cfg(unix)]
#[test]
fn only_a_file_under_the_letters_folder_is_read() {
    use std::os::unix::fs::symlink;
    let state = temp_dir();
    let letters = state.path().join("letters");
    std::fs::create_dir_all(letters.join("k")).unwrap();
    std::fs::write(letters.join("k/v1.txt"), "Dear").unwrap();
    std::fs::write(letters.join("empty"), "").unwrap();
    std::fs::write(state.path().join("ledger"), "private").unwrap();
    std::fs::create_dir(state.path().join("letters-other")).unwrap();
    std::fs::write(state.path().join("letters-other/x"), "private").unwrap();
    symlink("../ledger", letters.join("link")).unwrap();
    let runner = client(Path::new("/x/vani"), Some(state.path()));
    let read = |path: &str, max: usize| {
        runner.read_allowed(&format!("{}/{path}", state.path().display()), max)
    };
    assert_eq!(read("letters/k/v1.txt", 4).unwrap(), b"Dear");
    assert_eq!(read("letters/k/../k/v1.txt", 100).unwrap(), b"Dear");
    assert_eq!(read("letters/k/v1.txt", 3), None, "over the cap");
    for bad in [
        "ledger",
        "letters",
        "letters/k",
        "letters/../ledger",
        "letters-other/x",
        "letters/link",
        "letters/empty",
        "letters/gone",
    ] {
        assert_eq!(read(bad, 100), None, "{bad}");
    }
    assert_eq!(
        client(Path::new("/x/vani"), None).read_allowed("/etc/hostname", 100),
        None,
        "no state folder, no root"
    );
}
