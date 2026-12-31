use serde_json::json;

use super::*;

fn fresh() -> (tempfile::TempDir, Preferences) {
    let dir = tempfile::tempdir().unwrap();
    let prefs = Preferences::in_store(dir.path());
    (dir, prefs)
}

#[test]
fn values_are_kept_by_type() {
    let (_dir, p) = fresh();
    assert_eq!(p.value("n"), None);
    p.set("n", Some(json!(3))).unwrap();
    p.set("whole", Some(json!(2.0))).unwrap();
    p.set("part", Some(json!(1.9))).unwrap();
    p.set("s", Some(json!("x"))).unwrap();
    p.set("b", Some(json!(false))).unwrap();
    // Another holder of the same file sees them.
    let p = Preferences::new(p.file().to_owned());
    assert_eq!(
        (p.integer("n"), p.integer("whole"), p.integer("part")),
        (Some(3), Some(2), None)
    );
    assert_eq!(
        (p.string("s").as_deref(), p.bool("b")),
        (Some("x"), Some(false))
    );
    assert_eq!(
        (p.string("n"), p.bool("s"), p.integer("b")),
        (None, None, None)
    );
    p.set("n", None).unwrap();
    assert_eq!((p.value("n"), p.bool("b")), (None, Some(false)));
}

#[test]
#[cfg(unix)]
fn the_file_is_this_users_alone() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let p = Preferences::in_store(&dir.path().join("made/for/it"));
    p.set("n", Some(json!(1))).unwrap();
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode(p.file()), mode(p.file().parent().unwrap())),
        (0o600, 0o700)
    );
}

/// Reading never writes; the first value set starts the file again.
#[test]
fn an_unreadable_file_reads_as_empty_and_stays_until_a_value_is_set() {
    let (_dir, p) = fresh();
    let big = format!(r#"{{"n":1,"pad":"{}"}}"#, "x".repeat(MAX_BYTES as usize));
    for bad in ["", "{", "[1]", "null", "\u{0}", &big] {
        std::fs::write(p.file(), bad).unwrap();
        assert_eq!(p.value("n"), None);
        p.set("absent", None).unwrap();
        assert_eq!(std::fs::read_to_string(p.file()).unwrap(), bad);
        p.set("n", Some(json!(2))).unwrap();
        assert_eq!(p.integer("n"), Some(2));
    }
}

#[test]
#[cfg(unix)]
fn a_link_is_neither_read_nor_written_through() {
    let (dir, p) = fresh();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, r#"{"n":1}"#).unwrap();
    std::os::unix::fs::symlink(&target, p.file()).unwrap();
    assert_eq!(p.value("n"), None);
    p.set("n", Some(json!(2))).unwrap();
    assert_eq!(p.integer("n"), Some(2));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), r#"{"n":1}"#);
}

#[test]
fn a_file_that_cannot_be_written_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    assert!(
        Preferences::in_store(&file)
            .set("n", Some(json!(1)))
            .is_err()
    );
}

/// Values set at the same time by several holders are all kept.
#[test]
fn changes_made_at_once_are_all_kept() {
    let (_dir, p) = fresh();
    std::thread::scope(|s| {
        for t in 0..8 {
            let p = p.clone();
            s.spawn(move || {
                for i in 0..10 {
                    p.set(&format!("{t}.{i}"), Some(json!(i))).unwrap();
                    assert_eq!(p.integer(&format!("{t}.{i}")), Some(i));
                }
            });
        }
    });
    assert_eq!(p.read().len(), 80);
}

/// What the Swift app's `UserDefaults` hold still counts until the port has its own value, and `defaults write` still
/// works for a key the port never sets.
#[test]
fn a_key_never_set_here_is_the_swift_apps() {
    let (_dir, p) = fresh();
    let p = Preferences {
        earlier: Some(|key| match key {
            "chromeExtensionID" => Some(json!("abcdefghijklmnopabcdefghijklmnop")),
            "similarResident" => Some(json!(false)),
            _ => None,
        }),
        ..p
    };
    assert_eq!(
        p.string("chromeExtensionID").as_deref(),
        Some("abcdefghijklmnopabcdefghijklmnop")
    );
    assert_eq!(
        (p.bool("similarResident"), p.value("other")),
        (Some(false), None)
    );
    assert!(!p.file().exists(), "reading never writes");

    p.set("chromeExtensionID", Some(json!("mine"))).unwrap();
    assert_eq!(
        (
            p.string("chromeExtensionID").as_deref(),
            p.bool("similarResident")
        ),
        (Some("mine"), Some(false))
    );
    // One removed here does not come back from there.
    for key in ["chromeExtensionID", "similarResident", "other"] {
        p.set(key, None).unwrap();
        assert_eq!(p.value(key), None, "{key}");
    }
}

/// A folder that is not the app's own never shows this computer's settings.
#[test]
fn another_folder_reads_its_file_alone() {
    let (_dir, p) = fresh();
    assert!(p.earlier.is_none() && Preferences::new(p.file().to_owned()).earlier.is_none());
}
