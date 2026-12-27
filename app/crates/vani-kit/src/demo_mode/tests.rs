//! What `DemoModeTests.swift` says about other modules in a demo (the connector, Jarvis, preview copies, the
//! account helper) is with those modules.
#![cfg_attr(not(unix), allow(unused))]

use super::*;

/// A valid demo root; `/tmp` keeps the socket path short.
#[cfg(unix)]
pub(crate) fn make_root() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let base = Path::new("/tmp").canonicalize().unwrap();
    let dir = tempfile::Builder::new()
        .prefix("vani-demo-")
        .tempdir_in(base)
        .unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(dir.path().join(DemoRoot::MARKER_NAME), r#"{"version":1}"#).unwrap();
    dir
}

#[cfg(unix)]
fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[cfg(unix)]
#[track_caller]
fn refusal(path: &str) -> String {
    match DemoRoot::validate(path, current_uid()) {
        Err(why) => why.to_string(),
        Ok(_) => panic!("{path} was accepted"),
    }
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

#[test]
#[cfg(unix)]
fn only_the_demo_bundle_with_a_valid_root_is_active() {
    let root = make_root();
    let given = args(&["app", DemoMode::ARGUMENT, text(root.path())]);
    let DemoMode::Active(r) = DemoMode::resolve(Some(DemoMode::BUNDLE_ID), &given) else {
        panic!("not active");
    };
    assert_eq!(r.url, root.path());
    // The shipped app, a look-alike and a bundle-less binary all ignore the argument, valid root or not.
    for id in [
        Some("dev.vbcr.vani.apply"),
        Some("dev.vbcr.vani.apply.demo2"),
        Some("DEV.VBCR.VANI.APPLY.DEMO"),
        Some(""),
        None,
    ] {
        assert_eq!(DemoMode::resolve(id, &given), DemoMode::Off, "{id:?}");
        assert_eq!(
            DemoMode::resolve(id, &args(&["app", DemoMode::ARGUMENT, "/nope"])),
            DemoMode::Off
        );
    }
}

#[test]
#[cfg(unix)]
fn the_demo_bundle_never_falls_back_to_normal() {
    let dir = make_root();
    let (root, flag) = (text(dir.path()), DemoMode::ARGUMENT);
    for given in [
        &["app"][..],
        &["app", flag],
        &["app", flag, ""],
        &["app", flag, "/nope"],
        &["app", flag, root, flag, root],
        &[],
    ] {
        let mode = DemoMode::resolve(Some(DemoMode::BUNDLE_ID), &args(given));
        assert!(matches!(mode, DemoMode::Refused(_)), "{given:?}");
    }
}

#[test]
fn this_process_is_not_a_demo() {
    assert_eq!(DemoMode::current(), &DemoMode::Off);
    assert_eq!(DemoMode::root(), None);
}

/// Off the Mac, where there are no bundles, the program's name tells the demo from the app.
#[test]
fn the_demo_executable_is_known_by_its_whole_name() {
    let id = |path: &str| bundle_id_of_executable(Path::new(path));
    assert_eq!(
        id("/opt/vani/vani-apply-demo").as_deref(),
        Some(DemoMode::BUNDLE_ID)
    );
    assert_eq!(
        id("/opt/vani/vani-apply-demo.exe").as_deref(),
        Some(DemoMode::BUNDLE_ID)
    );
    for other in [
        "/opt/vani-apply-demo/vani-apply",
        "/opt/vani/vani-apply-demo2",
        "/opt/Vani-Apply-Demo",
        "/",
    ] {
        assert_eq!(id(other), None, "{other}");
    }
}

#[test]
#[cfg(unix)]
fn a_root_that_is_not_one_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = make_root();
    let root = text(dir.path());
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    assert!(refusal("relative/path").contains("absolute"));
    assert!(refusal("/").contains("plain path"));
    assert!(refusal(&format!("{root}/../{name}")).contains("plain path"));
    assert!(refusal(&format!("{root}/\0")).contains("plain path"));
    let missing = refusal(&format!("{root}-missing"));
    assert!(missing.ends_with("No such file or directory"), "{missing}");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(root, &link).unwrap();
    assert!(refusal(text(&link)).contains("not a real directory"));
    let chmod =
        |mode| std::fs::set_permissions(root, std::fs::Permissions::from_mode(mode)).unwrap();
    for mode in [0o755, 0o770, 0o500, 0o1700] {
        chmod(mode);
        assert!(refusal(root).contains("0700"), "{mode:o}");
    }
    chmod(0o700);
    let why = DemoRoot::validate(root, current_uid() + 1).unwrap_err();
    assert!(why.to_string().contains("not owned"));
}

#[test]
#[cfg(unix)]
fn a_marker_that_is_not_one_is_refused() {
    let dir = make_root();
    let (root, marker) = (text(dir.path()), dir.path().join(DemoRoot::MARKER_NAME));
    let long = " ".repeat(2000) + r#"{"version":1}"#;
    for bad in [
        "",
        "{}",
        "[]",
        "nope",
        r#"{"version":2}"#,
        r#"{"version":"1"}"#,
        r#"{"version":true}"#,
        &long,
    ] {
        std::fs::write(&marker, bad).unwrap();
        assert!(
            refusal(root).ends_with(r#"is not {"version":1}"#),
            "{bad:.20}"
        );
    }
    std::fs::remove_file(&marker).unwrap();
    assert!(refusal(root).contains("missing"));
    let real = dir.path().join("real");
    std::fs::write(&real, r#"{"version":1}"#).unwrap();
    std::os::unix::fs::symlink(&real, &marker).unwrap();
    assert!(refusal(root).contains("link"));
    std::fs::remove_file(&marker).unwrap();
    std::fs::create_dir(&marker).unwrap();
    assert!(refusal(root).contains("regular file"));
    std::fs::remove_dir(&marker).unwrap();
    // Opening a pipe nobody writes to must not hang the launch.
    let made = std::process::Command::new("mkfifo")
        .arg(&marker)
        .status()
        .unwrap();
    assert!(made.success());
    assert!(refusal(root).contains("regular file"));
}

#[test]
#[cfg(unix)]
fn the_socket_path_limit() {
    use std::os::unix::fs::DirBuilderExt;
    let base = make_root();
    let nested = |length: usize| {
        let dir = base
            .path()
            .join("d".repeat(length - text(base.path()).len() - 1));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        std::fs::write(dir.join(DemoRoot::MARKER_NAME), r#"{"version":1}"#).unwrap();
        text(&dir).to_owned()
    };
    // "/control.sock" is 13 bytes.
    DemoRoot::validate(&nested(90), current_uid()).expect("103 bytes fit");
    assert!(refusal(&nested(91)).contains("104 bytes"));
}

#[test]
fn file_names() {
    let long = "a".repeat(64);
    for ok in ["a", "take-1.mp4", "0_x", &long] {
        assert!(DemoRoot::is_valid_file_name(ok), "{ok}");
    }
    let too_long = "a".repeat(65);
    for bad in [
        "", ".hidden", "-x", "_x", "A.png", "a/b", "..", "a b", "é", "a\n", &too_long,
    ] {
        assert!(!DemoRoot::is_valid_file_name(bad), "{bad}");
    }
}

#[test]
#[cfg(unix)]
fn an_export_goes_to_out_under_a_name_of_its_own() {
    let dir = make_root();
    let root = DemoRoot::new(dir.path().to_owned());
    assert!(root.out_file("../x").is_err());
    assert_eq!(root.out_file("a.png").unwrap(), root.out().join("a.png"));
    let export = |suggested| root.export_file(suggested).unwrap();
    let first = export("../Jobs Export 2026.XLSX");
    assert_eq!(first, root.out().join("jobs-export-2026.xlsx"));
    std::fs::write(&first, "").unwrap();
    assert_eq!(
        export("../Jobs Export 2026.XLSX"),
        root.out().join("jobs-export-2026-2.xlsx")
    );
    assert_eq!(export(""), root.out().join("export"));
    assert_eq!(
        export("naïve résumé.pdf"),
        root.out().join("na-ve-r-sum-.pdf")
    );
}

#[test]
#[cfg(unix)]
fn out_is_never_a_link() {
    let dir = make_root();
    let root = DemoRoot::new(dir.path().to_owned());
    std::os::unix::fs::symlink(std::env::temp_dir(), root.out()).unwrap();
    assert!(root.out_file("a.png").is_err());
}

#[test]
#[cfg(unix)]
fn a_demo_child_sees_only_the_root() {
    use crate::app_group::home_directory;
    use crate::vani_process::environment;
    let dir = make_root();
    let root = DemoRoot::new(dir.path().to_owned());
    let env = environment(
        Some("/owner/config.json"),
        Some("/owner/state"),
        None,
        Some(&root),
    );
    assert_eq!(env["HOME"], text(&root.home()));
    assert_eq!(env["VANI_CONFIG"], text(&root.config()));
    assert_eq!(env["VANI_STATE_DIR"], text(&root.state()));
    assert_eq!(env["VANI_NO_KEYCHAIN"], "1");
    assert_eq!(env["TMPDIR"], format!("{}/home/tmp/", text(dir.path())));
    let home = home_directory();
    let leaks = |v: &String| {
        v.contains("/owner")
            || (Path::new(v).starts_with(&home) && !Path::new(v).starts_with(dir.path()))
    };
    assert!(!env.values().any(leaks), "{env:?}");
    assert!(
        !env.keys()
            .any(|k| k.starts_with("XDG_") || k.starts_with("DBUS_")),
        "{env:?}"
    );
}

#[test]
fn no_path_shows_whose_it_is() {
    let home = "/Users/someone";
    for (path, texts) in [
        (
            "/Users/someone/Vani Demo",
            &["/Users/someone/Vani Demo"][..],
        ),
        ("/private/tmp/r", &["/private/tmp/r", "/tmp/r"]),
        ("/tmp/r", &["/private/tmp/r", "/tmp/r"]),
    ] {
        let root = DemoRoot::new(PathBuf::from(path));
        for t in texts {
            assert_eq!(
                DemoMode::shown(
                    &format!("open {t}/state/a.json: no; see {t} and {home}/x"),
                    Some(&root),
                    home
                ),
                "open ~/Vani Demo/state/a.json: no; see ~/Vani Demo and ~/x"
            );
        }
        for t in ["", "nothing here", "/private/tm", "~/Vani Demo"] {
            assert_eq!(DemoMode::shown(t, Some(&root), home), t);
        }
    }
    let as_is = DemoMode::shown("/Users/someone/x", None, home);
    assert_eq!(
        as_is, "/Users/someone/x",
        "the owner's app shows paths as they are"
    );
}

#[test]
fn a_demo_starts_from_clean_settings_and_the_owners_are_left() {
    use crate::preferences::Preferences;
    let dir = tempfile::tempdir().unwrap();
    let settings = Preferences::in_store(dir.path());
    settings
        .set("jobs.hide_duplicates", Some(true.into()))
        .unwrap();
    DemoMode::start_fresh(None, settings.file());
    assert_eq!(settings.bool("jobs.hide_duplicates"), Some(true));
    let demo = DemoRoot::new(PathBuf::from("/tmp/r"));
    DemoMode::start_fresh(Some(&demo), settings.file());
    assert_eq!(settings.value("jobs.hide_duplicates"), None);
}
