//! The last part of `RunNoticeTests.swift`; the announcer's are with `run_notice`.

use super::*;

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn folder() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap().to_owned();
    (dir, path)
}

#[test]
fn the_lock_excludes_another_holder_until_released() {
    let (_keep, dir) = folder();
    let (mut a, mut b) = (NotifierLock::new(), NotifierLock::new());
    let first = now();
    assert_eq!(a.hold(&dir, first), None);
    assert_eq!(a.hold(&dir, now()), None, "held already");
    assert_eq!(a.held_since(), Some(first));
    assert_eq!(
        b.hold(&dir, now()).as_deref(),
        Some("another copy of Vani Apply announces runs")
    );
    assert_eq!(b.held_since(), None);
    a.release();
    assert_eq!(a.held_since(), None);
    assert_eq!(b.hold(&dir, now()), None);
    assert!(b.path().unwrap().ends_with("app/notifier.lock"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = b.path().unwrap().metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn the_lock_follows_the_state_folder() {
    let ((_one, one), (_two, two)) = (folder(), folder());
    let (mut lock, mut other) = (NotifierLock::new(), NotifierLock::new());
    assert_eq!(lock.hold(&one, now()), None);
    assert_eq!(lock.hold(&two, now()), None);
    assert_eq!(
        other.hold(&one, now()),
        None,
        "the first folder's lock was let go"
    );
}

#[test]
fn the_lock_goes_with_its_holder() {
    let (_keep, dir) = folder();
    assert_eq!(NotifierLock::new().hold(&dir, now()), None);
    assert_eq!(NotifierLock::new().hold(&dir, now()), None);
}

#[test]
#[cfg(unix)]
fn the_lock_refuses_a_symlink() {
    let (keep, dir) = folder();
    let target = keep.path().join("elsewhere");
    std::fs::write(&target, "").unwrap();
    std::fs::create_dir(keep.path().join("app")).unwrap();
    std::os::unix::fs::symlink(&target, keep.path().join("app/notifier.lock")).unwrap();
    let why = NotifierLock::new().hold(&dir, now()).unwrap();
    assert!(why.starts_with("could not open"), "{why}");
}

#[test]
fn a_folder_that_cannot_be_used_is_said() {
    let (keep, _) = folder();
    assert_eq!(
        NotifierLock::new().hold("", now()).as_deref(),
        Some("vani reported no state folder")
    );
    let file = keep.path().join("file");
    std::fs::write(&file, "").unwrap();
    let why = NotifierLock::new()
        .hold(file.to_str().unwrap(), now())
        .unwrap();
    assert!(why.starts_with("could not create"), "{why}");
}
