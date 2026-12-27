//! `SandboxDistributionTests.swift`: the parts about this module. The entitlements check is about the Swift
//! app's signing files; the connector, Keychain and settings parts are with those modules.

use super::*;

#[test]
fn the_channel_of_this_build() {
    let want = if MAC_APP_STORE {
        DistributionChannel::MacAppStore
    } else {
        DistributionChannel::Direct
    };
    assert_eq!(DistributionChannel::current(), want);
}

#[test]
fn sandbox_detection_from_the_environment() {
    let env = |id: &str| BTreeMap::from([("APP_SANDBOX_CONTAINER_ID".to_owned(), id.to_owned())]);
    assert!(!DistributionChannel::is_sandboxed(&BTreeMap::new()));
    assert!(!DistributionChannel::is_sandboxed(&env("")));
    assert!(DistributionChannel::is_sandboxed(&env(
        "dev.vbcr.vani.apply"
    )));
}

/// A helper's own app is found from its executable, through a link, and not from far above it.
#[test]
#[cfg(unix)]
fn the_enclosing_app_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let app = root.join("Vani.app");
    let helper = app.join("Contents/Helpers/vani-apply-host");
    std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
    std::fs::write(&helper, "").unwrap();
    let link = root.join("host");
    std::os::unix::fs::symlink(&helper, &link).unwrap();
    assert_eq!(enclosing_app(&helper), Some(app.clone()));
    assert_eq!(enclosing_app(&link), Some(app.clone()));
    assert_eq!(enclosing_app(&root.join("elsewhere")), None);
    assert_eq!(enclosing_app(&app.join("1/2/3/4/5/6/7/8/9")), None);
}

#[test]
#[cfg(target_os = "macos")]
fn a_value_is_read_from_the_apps_info_plist() {
    let dir = tempfile::tempdir().unwrap();
    let contents = dir.path().join("X.app/Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    let info = plist::Value::Dictionary(plist::Dictionary::from_iter([
        ("Given", plist::Value::from(" abc ")),
        ("Blank", plist::Value::from("  ")),
        ("Number", plist::Value::from(3)),
    ]));
    info.to_file_xml(contents.join("Info.plist")).unwrap();
    let read = |key| DistributionChannel::info_value(key, Some(&contents.join("MacOS/x")));
    assert_eq!(read("Given").as_deref(), Some("abc"));
    for key in ["Blank", "Number", "Absent"] {
        assert_eq!(read(key), None, "{key}");
    }
}
