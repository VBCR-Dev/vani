//! The agent's service name and requirement, which Swift checks beside these, are `agent`'s.

use std::collections::BTreeMap;

use super::*;

/// The store folder a process with these variables and this home gets when the system grants it no container: the Mac
/// always names the user's real one, which no test may touch.
fn store(vars: &[(&str, &Path)], home: &Path) -> Result<PathBuf, BankError> {
    let vars: BTreeMap<_, _> = vars.iter().map(|(k, v)| (*k, v.to_path_buf())).collect();
    store_directory_for(&|name| vars.get(name).cloned(), home, None)
}

#[test]
fn a_team_id_is_ten_letters_and_digits() {
    // The test runner is in no bundle, and the environment is never consulted.
    assert_eq!(
        resolve_team_id(std::env::current_exe().ok().as_deref()),
        DEFAULT_TEAM_ID
    );
    assert!(is_valid_team_id("ABCDE12345"));
    for bad in ["", "ABC\" or 1", "ABCDE1234", "ABCDE1234é"] {
        assert!(!is_valid_team_id(bad), "{bad}");
    }
}

#[test]
fn the_store_folder_is_made_for_this_user_alone() {
    let home = tempfile::tempdir().unwrap();
    let dir = store(&[], home.path()).unwrap();
    assert!(dir.ends_with("apply") && dir.is_dir(), "{}", dir.display());
    assert_eq!(store(&[], home.path()).unwrap(), dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
}

#[test]
#[cfg(target_os = "macos")]
fn the_store_folder_is_the_containers_and_else_the_homes() {
    let (home, container) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let granted =
        store_directory_for(&|_| None, home.path(), Some(container.path().to_owned())).unwrap();
    assert_eq!(granted, container.path().join("apply"));
    let groups = home.path().join("Library/Group Containers");
    assert_eq!(
        store(&[], home.path()).unwrap(),
        groups.join(identifier()).join("apply")
    );

    std::fs::remove_dir_all(&groups).unwrap();
    std::fs::write(&groups, "").unwrap();
    let support = home.path().join("Library/Application Support/Vani/apply");
    assert_eq!(store(&[], home.path()).unwrap(), support);
}

#[test]
#[cfg(target_os = "linux")]
fn the_store_folder_follows_an_absolute_xdg_data_home() {
    let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let there = store(&[("XDG_DATA_HOME", data.path())], home.path()).unwrap();
    assert_eq!(there, data.path().join("vani/apply"));
    let relative = store(&[("XDG_DATA_HOME", Path::new("data"))], home.path()).unwrap();
    assert_eq!(relative, home.path().join(".local/share/vani/apply"));
}

#[test]
fn the_override_is_used_as_it_is() {
    let home = tempfile::tempdir().unwrap();
    let custom = home.path().join("custom-store");
    assert_eq!(
        store(&[("VANI_APPLY_STORE_DIR", &custom)], home.path()).unwrap(),
        custom
    );
    assert!(!custom.exists(), "making it is the store's to do");
}

#[test]
fn no_usable_folder_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("home");
    std::fs::write(&file, "").unwrap();
    let err = store(&[], &file).unwrap_err().to_string();
    assert!(
        err.contains("no writable store directory could be resolved"),
        "{err}"
    );
}
