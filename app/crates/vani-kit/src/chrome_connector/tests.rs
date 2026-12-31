use super::*;
use ChromeConnectorBrowser::{Chrome, Chromium};

const ID: &str = ChromeConnector::DEFAULT_EXTENSION_ID;

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

fn connector(support: &Path, host: &str) -> ChromeConnector {
    ChromeConnector::new(support.into(), host.into(), DistributionChannel::Direct)
}

fn origins(c: &ChromeConnector, browser: ChromeConnectorBrowser) -> Value {
    let data = std::fs::read(c.manifest_url(browser)).unwrap();
    serde_json::from_slice::<Value>(&data).unwrap()["allowed_origins"].clone()
}

#[cfg(unix)]
#[test]
fn status_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let c = connector(dir.path(), "/bin/sh");
    let id = ids(&[ID]);
    assert_eq!(
        c.status(Chrome, &id),
        ChromeConnectorStatus::BrowserNotFound
    );

    std::fs::create_dir_all(dir.path().join(Chrome.profile_directory())).unwrap();
    assert_eq!(c.status(Chrome, &id), ChromeConnectorStatus::NotConnected);

    c.connect(Chrome, &id).unwrap();
    assert_eq!(c.status(Chrome, &id), ChromeConnectorStatus::Connected);
    let url = c.manifest_url(Chrome);
    assert_eq!(
        url,
        dir.path()
            .join(Chrome.profile_directory())
            .join("NativeMessagingHosts/dev.vbcr.vani_apply.json")
    );
    assert_eq!(
        std::fs::read_to_string(&url).unwrap(),
        format!(
            r#"{{
  "allowed_origins": [
    "chrome-extension://{ID}/"
  ],
  "description": "Vani Apply answer bank",
  "name": "dev.vbcr.vani_apply",
  "path": "/bin/sh",
  "type": "stdio"
}}"#
        )
    );
    let left = std::fs::read_dir(url.parent().unwrap()).unwrap().count();
    assert_eq!(left, 1, "no temporary file is left");

    let stale = |s: ChromeConnectorStatus, why: &str| {
        assert_eq!(s, ChromeConnectorStatus::Stale(why.into()));
    };
    // The app moved: the manifest names another binary.
    let moved = connector(dir.path(), "/bin/zsh");
    stale(
        moved.status(Chrome, &id),
        "it points at another copy of the app",
    );
    stale(
        c.status(Chrome, &ids(&[&"a".repeat(32)])),
        "it allows a different extension id",
    );
    stale(
        c.status(Chrome, &ids(&["nope"])),
        "the configured extension id is invalid",
    );

    c.disconnect(Chrome).unwrap();
    assert_eq!(c.status(Chrome, &id), ChromeConnectorStatus::NotConnected);

    // A binary that is not there, or that nobody may run.
    let host = dir.path().join("host");
    let gone = connector(dir.path(), host.to_str().unwrap());
    gone.connect(Chrome, &id).unwrap();
    stale(gone.status(Chrome, &id), "the host binary is missing");
    std::fs::write(&host, "").unwrap();
    stale(gone.status(Chrome, &id), "the host binary is missing");

    for bad in ["", "[]", "not json"] {
        std::fs::write(&url, bad).unwrap();
        stale(c.status(Chrome, &id), "the host manifest is unreadable");
    }
}

#[cfg(unix)]
#[test]
fn disconnect_removes_only_its_own_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let c = connector(dir.path(), "/bin/sh");
    c.connect(Chromium, &ids(&[ID])).unwrap();
    let neighbour = c
        .manifest_url(Chromium)
        .with_file_name("com.other.host.json");
    std::fs::write(&neighbour, "{}").unwrap();
    c.disconnect(Chromium).unwrap();
    assert!(!c.manifest_url(Chromium).exists());
    assert!(neighbour.exists());
    c.disconnect(Chromium).expect("disconnecting twice is fine");
}

#[test]
fn refuses_a_bad_extension_id() {
    let c = connector(Path::new("/nonexistent"), "/bin/sh");
    for bad in [
        "",
        "short",
        &"z".repeat(32),
        &"A".repeat(32),
        &format!("{ID}a"),
    ] {
        assert!(c.manifest(&ids(&[bad])).is_err(), "{bad}");
        assert!(c.manifest(&ids(&[ID, bad])).is_err(), "list with {bad}");
    }
    assert!(c.manifest(&[]).is_err(), "an empty list is refused");
}

#[cfg(unix)]
#[test]
fn dual_extension_ids_allow_store_and_unpacked() {
    let dir = tempfile::tempdir().unwrap();
    let store = "b".repeat(32);
    let c = connector(dir.path(), "/bin/sh");

    let both = ChromeConnector::resolved_extension_ids(Some(&store), true);
    assert_eq!(both, [&store, ID]);
    assert_eq!(
        ChromeConnector::resolved_extension_ids(Some(ID), true),
        [ID]
    );
    assert_eq!(
        ChromeConnector::resolved_extension_ids(Some(""), false),
        Vec::<String>::new()
    );

    // Repeated ids are written once, in order.
    c.connect(Chrome, &ids(&[&store, ID, &store])).unwrap();
    let want = [
        format!("chrome-extension://{store}/"),
        format!("chrome-extension://{ID}/"),
    ];
    assert_eq!(origins(&c, Chrome), json!(want));
    assert_eq!(c.status(Chrome, &both), ChromeConnectorStatus::Connected);
    // Checking against only one of the two reads stale, so the UI prompts to reconnect.
    for one in [ID, &store] {
        assert!(matches!(
            c.status(Chrome, &ids(&[one])),
            ChromeConnectorStatus::Stale(_)
        ));
    }
}

#[test]
fn a_mac_app_store_build_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let c = ChromeConnector::new(
        dir.path().into(),
        "/bin/sh".into(),
        DistributionChannel::MacAppStore,
    );
    assert!(
        c.connect(Chrome, &ids(&[ID]))
            .unwrap_err()
            .is::<BankError>()
    );
    c.disconnect(Chrome).unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    if cfg!(not(windows)) {
        assert_eq!(
            c.status(Chrome, &ids(&[ID])),
            ChromeConnectorStatus::UnsupportedInSandbox
        );
    }
}

#[test]
fn a_demo_connects_under_its_own_home() {
    let demo = DemoRoot::new("/demo".into());
    let c = ChromeConnector::for_current_user(
        "/bin/sh".into(),
        DistributionChannel::Direct,
        Some(&demo),
    );
    assert!(c.application_support.starts_with("/demo/home"), "{c:?}");
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_made_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let e = connector(&file, "/bin/sh")
        .connect(Chrome, &ids(&[ID]))
        .unwrap_err();
    assert!(e.is::<std::io::Error>(), "{e:?}");
}
