//! Ports the `DraftSettings` cases of `DraftingTests`, `BankStoreReadCapTests`,
//! `AdversarialChunkTests`, `StrictIntegerTests`, `RankingTests`, `SandboxDistributionTests` and
//! `SimilarOpTests`. What the protocol answers for a corrupt file is `native_protocol`'s.

use tempfile::TempDir;

use super::*;
use crate::drafting::tests::{fake, fake_vani, real_vani, temp_dir};
use crate::drafting::{DraftRequest, DraftRunnerPrepared};
use crate::similar_labels::SimilarOpRequest;
use crate::vani_process;

fn settings(config: &str, state: &str) -> DraftSettings {
    DraftSettings {
        vani_config: config.into(),
        vani_state_dir: state.into(),
        ..Default::default()
    }
}

/// A folder whose settings file holds `body`.
fn holding(body: &str) -> TempDir {
    let dir = temp_dir();
    std::fs::write(DraftSettings::url(dir.path()), body).unwrap();
    dir
}

fn reason(directory: &Path) -> String {
    DraftSettings::load(directory)
        .expect_err("the settings loaded")
        .reason
}

#[test]
fn a_file_is_read_as_leniently_as_swift_reads_it_and_no_more() {
    let read = |json: &str| serde_json::from_str::<DraftSettings>(json);
    // A file saved before accounts existed keeps its paths; its workspace id is dropped, because
    // the account's registry line carries it now.
    let old = r#"{"vaniConfig":"/a/config.json","vaniStateDir":"/a/state","anthropicWorkspace":"wrkspc_01Old","futureField":{"x":[1,2]}}"#;
    assert_eq!(read(old).unwrap(), settings("/a/config.json", "/a/state"));
    let bad = read(r#"{"vaniConfig":"/c","jobsHalfLifeDays":-5}"#).unwrap();
    assert_eq!(
        bad.jobs_half_life_days, None,
        "a bad value on disk reads as unset"
    );
    assert_eq!(bad.vani_config, "/c");
    assert_eq!(
        read(r#"{"jobsHalfLifeDays":"7"}"#)
            .unwrap()
            .jobs_half_life_days,
        None
    );
    for body in [
        "null",
        "5",
        "\"s\"",
        "[]",
        r#"{"vaniConfig":["a"]}"#,
        r#"{"vaniConfig":null,"vaniStateDir":7}"#,
    ] {
        assert!(read(body).is_err(), "{body}");
    }
}

#[test]
fn a_bad_half_life_or_path_or_account_is_refused() {
    for days in [0.0, -1.0, 400.0, f64::INFINITY, f64::NAN] {
        let s = DraftSettings {
            jobs_half_life_days: Some(days),
            ..Default::default()
        };
        assert!(s.validated().is_err(), "{days}");
    }
    for path in [
        "relative/config.json",
        "/a\0b",
        &format!("/{}", "a".repeat(1024)),
    ] {
        assert!(settings(path, "").validated().is_err(), "{path}");
        assert!(settings("", path).validated().is_err(), "{path}");
    }
    for account in ["org 500", "../org", "org\0x", &"w".repeat(65)] {
        let s = DraftSettings {
            anthropic_account: account.into(),
            ..Default::default()
        };
        assert!(s.validated().is_err(), "{account}");
    }
}

#[test]
fn clearing_a_path_clears_its_bookmark() {
    let stale = DraftSettings {
        vani_config_bookmark: Some(b"bookmark-bytes".to_vec()),
        vani_state_dir_bookmark: Some(b"bookmark-bytes".to_vec()),
        ..Default::default()
    };
    let cleared = stale.validated().unwrap();
    assert_eq!(
        (
            &cleared.vani_config_bookmark,
            &cleared.vani_state_dir_bookmark
        ),
        (&None, &None)
    );
    assert!(cleared.security_scoped_bookmarks().is_empty());
}

#[test]
fn a_save_is_private_replaces_the_file_and_leaves_nothing_else() {
    let parent = temp_dir();
    let dir = parent.path().join("store");
    let first = DraftSettings {
        anthropic_account: "  org500\n".into(),
        ..settings("/a/config.json", "/a/state")
    };
    first.save(&dir).unwrap();
    let file = DraftSettings::url(&dir);
    let read = || std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        read(),
        r#"{"anthropicAccount":"org500","vaniConfig":"/a/config.json","vaniStateDir":"/a/state"}"#
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&file)), (0o700, 0o600));
    }
    assert!(settings("relative", "").save(&dir).is_err());
    assert!(
        read().contains("org500"),
        "a refused save leaves the file alone"
    );
    DraftSettings::default().save(&dir).unwrap();
    assert!(!read().contains("org500"));
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        1,
        "no temporary file is left"
    );
}

#[test]
fn a_save_that_cannot_replace_the_file_says_so_and_cleans_up() {
    let dir = temp_dir();
    // A folder with something in it stands where the file belongs, so the rename fails.
    std::fs::create_dir_all(DraftSettings::url(dir.path()).join("x")).unwrap();
    let error = DraftSettings::default()
        .save(dir.path())
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("cannot replace draft settings: "),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

// MARK: loading

#[test]
fn what_was_saved_is_loaded_and_a_missing_file_is_the_defaults() {
    let dir = temp_dir();
    let store = dir.path().join("目录").join("bänk-α");
    std::fs::create_dir_all(&store).unwrap();
    assert_eq!(
        DraftSettings::load(&store).unwrap(),
        DraftSettings::default()
    );
    let saved = DraftSettings {
        jobs_half_life_days: Some(21.0),
        vani_config_bookmark: Some(b"bookmark-bytes".to_vec()),
        vani_state_dir_bookmark: Some(vec![0, 255]),
        ..settings("/tmp/custom/config.json", "/tmp/custom/state")
    };
    saved.save(&store).unwrap();
    let loaded = DraftSettings::load(&store).unwrap();
    assert_eq!(loaded, saved);
    assert_eq!(loaded.security_scoped_bookmarks().len(), 2);
}

/// B2-9: a missing file is the defaults; a present but corrupt one is a named error, and every
/// launch path built from it refuses instead of running against the default config and account.
#[test]
fn corrupt_settings_are_a_named_error_and_every_runner_refuses() {
    let vani = Path::new("/x/vani");
    let runner =
        |dir: &Path| DraftSettings::runner_loading_from(dir, vani, DraftRunnerKeySource::NoKey);
    assert!(runner(temp_dir().path()).refusal.is_none());
    for body in ["{nope", "", r#"{"vaniConfig":5}"#, "[]"] {
        let dir = holding(body);
        assert_eq!(reason(dir.path()), "not valid settings JSON", "{body}");
        let runner = runner(dir.path());
        let DraftRunnerPrepared::Refused(reply) = runner.prepare(&["draft".into()], false, false)
        else {
            panic!("{body}: launched")
        };
        assert_eq!(reply.code.unwrap(), "settings");
        assert!(reply.error.unwrap().contains("draft-settings.json"));
        assert_eq!(
            runner.run(&DraftRequest::default()).code.unwrap(),
            "settings"
        );

        let jobs = DraftSettings::jobs_backend(dir.path(), vani, JobsClient::TIMEOUT, false, false);
        assert!(jobs.mark_applied("gh:acme:1").is_err(), "{body}");
        assert!(jobs.find("https://example.com/a").is_err(), "{body}");
        assert!(jobs.ingest(b"{}").is_err(), "{body}");
        let bundles =
            DraftSettings::diagnostic_bundle_backend(dir.path(), vani, Duration::from_secs(1));
        assert_eq!(
            bundles
                .export_diagnostic_bundle(b"{}")
                .unwrap_err()
                .code
                .unwrap(),
            "settings"
        );
        let request = SimilarOpRequest {
            texts: vec!["a".into(), "b".into()],
            split: 1,
            is_private: false,
            min_cos: 0.5,
        };
        let reply = DraftSettings::similar(dir.path(), vani, false, None).similar(&request);
        assert_eq!(reply["available"], false);
        assert!(reply["reason"].as_str().unwrap().contains("settings"));
    }
}

#[cfg(unix)]
mod on_disk {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    /// A file of `bytes` zeros that takes no room.
    fn sparse(path: &Path, bytes: usize) {
        std::fs::File::create(path)
            .unwrap()
            .set_len(bytes as u64)
            .unwrap();
    }

    #[test]
    fn a_file_over_the_cap_is_refused_and_one_at_it_is_decoded() {
        for through_a_link in [false, true] {
            let load = |bytes: usize| {
                let dir = temp_dir();
                let file = DraftSettings::url(dir.path());
                if through_a_link {
                    sparse(&dir.path().join("body.json"), bytes);
                    symlink("body.json", &file).unwrap();
                } else {
                    sparse(&file, bytes);
                }
                reason(dir.path())
            };
            assert_eq!(
                load(DraftSettings::MAX_FILE_BYTES + 1),
                "larger than 262144 bytes"
            );
            assert_eq!(
                load(DraftSettings::MAX_FILE_BYTES),
                "not valid settings JSON"
            );
        }
    }

    #[test]
    fn what_is_not_a_file_is_an_error_never_the_defaults() {
        let dir = temp_dir();
        let file = DraftSettings::url(dir.path());
        symlink("nowhere.json", &file).unwrap();
        assert_eq!(
            reason(dir.path()),
            "cannot be read (a link to a missing file)"
        );

        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert_eq!(reason(dir.path()), "cannot be read");

        std::fs::remove_dir(&file).unwrap();
        symlink("other.json", &file).unwrap();
        symlink(DraftSettings::FILE_NAME, dir.path().join("other.json")).unwrap();
        assert_eq!(reason(dir.path()), "cannot be read", "a loop of links");

        // A FIFO is never opened: with no writer that would block for good.
        std::fs::remove_file(&file).unwrap();
        let fifo = dir.path().join("pipe");
        let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        symlink("pipe", &file).unwrap();
        assert_eq!(reason(dir.path()), "cannot be read");
    }

    #[test]
    fn a_file_this_user_may_not_read_is_an_error() {
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("SKIPPED: root reads every file");
            return;
        }
        let dir = holding("{}");
        std::fs::set_permissions(
            DraftSettings::url(dir.path()),
            PermissionsExt::from_mode(0o000),
        )
        .unwrap();
        assert!(reason(dir.path()).starts_with("cannot be read"));
    }

    #[test]
    fn a_link_to_a_small_file_still_loads() {
        let dir = temp_dir();
        let saved = settings("/tmp/vani-config.json", "/tmp/vani-state");
        saved.save(&dir.path().join("real")).unwrap();
        symlink("real/draft-settings.json", DraftSettings::url(dir.path())).unwrap();
        assert_eq!(DraftSettings::load(dir.path()).unwrap(), saved);
    }
}

// MARK: what the settings are given to

#[test]
fn the_half_life_reaches_the_jobs_client() {
    let client = |s: DraftSettings| s.jobs_client(Path::new("/x/vani"), Default::default());
    assert_eq!(
        client(DraftSettings {
            jobs_half_life_days: Some(21.0),
            ..Default::default()
        })
        .half_life_days,
        Some(21.0)
    );
    assert_eq!(client(DraftSettings::default()).half_life_days, None);
}

#[test]
fn the_account_comes_from_the_settings() {
    let vani = fake_vani();
    let launcher = fake(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/args\"\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
    );
    let config = vani.dir.path().join("config.json");
    std::fs::write(&config, r#"{"llm":{"provider":"anthropic","model":"m"}}"#).unwrap();
    let run = |account: &str| {
        let s = DraftSettings {
            anthropic_account: account.into(),
            ..settings(config.to_str().unwrap(), "")
        };
        let keys = DraftRunnerKeySource::AnthropicAccount(Some(launcher.vani.clone()));
        let runner = s.runner(
            &vani.vani,
            keys,
            DraftRunner::KEYCHAIN_TIMEOUT,
            None,
            JarvisLocationState::Absent,
        );
        let reply = runner.run(&DraftRequest {
            question: "q".into(),
            ..Default::default()
        });
        assert!(reply.draft.is_some(), "{reply:?}");
    };
    run("org200");
    run("");
    let program = vani.vani.display();
    assert_eq!(
        launcher.recorded("args"),
        format!("exec --account org200 -- {program} draft\nexec -- {program} draft\n")
    );
}

/// The clients the settings build, against the Go vani itself.
#[test]
fn the_real_vani_answers_every_client() {
    let Some(vani) = real_vani() else { return };
    let dir = temp_dir();
    let place = |name: &str| dir.path().join(name).display().to_string();
    let s = settings(&place("config.json"), &place("state"));
    let mut environment =
        vani_process::environment(Some(&s.vani_config), Some(&s.vani_state_dir), None, None);
    environment.insert("VANI_NO_KEYCHAIN".into(), "1".into());
    let made = vani_process::run(
        &vani,
        &["init"],
        &environment,
        None,
        Duration::from_secs(60),
        1 << 16,
        None,
        None,
    );
    assert_eq!(made.status, Some(0));

    let exclusions = s.exclusions_client(&vani);
    let read = exclusions.load().unwrap();
    let mut lists = read.lists.clone();
    lists.titles.push("test title".into());
    let saved = exclusions.save(&lists, read.revision.as_deref()).unwrap();
    assert_eq!(saved.lists, lists);
    let stale = exclusions
        .save(&read.lists, read.revision.as_deref())
        .unwrap_err();
    assert!(stale.is::<crate::exclusions::ExclusionsStale>(), "{stale}");

    let notes = s.motivation_notes_client(&vani);
    assert_eq!(
        notes.save("I like small teams.").unwrap(),
        notes.load().unwrap()
    );
    let summary = s.target_summary_client(&vani);
    summary.load().unwrap();
    summary
        .save_identifying_words("alphaword\nbetaword")
        .unwrap();
    assert_eq!(summary.save("Systems roles").unwrap().text, "Systems roles");

    let runner = s.runner(
        &vani,
        DraftRunnerKeySource::NoKey,
        DraftRunner::KEYCHAIN_TIMEOUT,
        None,
        JarvisLocationState::Absent,
    );
    let letters = crate::cover_letter::CoverLetterClient::new(runner, Duration::from_secs(60));
    let crate::cover_letter::CoverLetterClientOutcome::Failure { message, .. } =
        letters.build("gh:acme:1")
    else {
        panic!("a letter for no posting")
    };
    assert!(message.starts_with("cover: "), "{message}");
}
