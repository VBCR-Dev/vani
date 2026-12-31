//! Swift has no test of this view beyond the demo's list of ids; the connector is tested in
//! `vani_kit::chrome_connector`. Each test here runs in a process whose home folder is its own, so none looks at, or
//! writes in, the profile of a browser of the owner's.

use std::path::Path;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};

use super::*;
use crate::test_app::{TestApp, act, screen_text, shows};

/// Runs the test that calls it again with a home folder of its own. That folder in the second process, and nothing in
/// the first, whose caller returns.
fn own_home(test: &str) -> Option<PathBuf> {
    const HOME: &str = "VANI_APPLY_TEST_HOME";
    if let Some(home) = std::env::var_os(HOME) {
        return Some(home.into());
    }
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            &format!("browsers_view::tests::{test}"),
            "--exact",
            "--nocapture",
        ])
        .envs([(HOME, home.path()), ("HOME", home.path())])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    None
}

async fn browsers(app: &TestApp, cx: &mut TestAppContext) -> AnyWindowHandle {
    app.window((820., 900.), cx, |window, cx| {
        cx.new(|cx| BrowsersView::new(window, cx))
    })
    .await
    .0
}

fn manifest(home: &Path) -> PathBuf {
    home.join(".config/google-chrome/NativeMessagingHosts")
        .join(format!("{}.json", ChromeConnector::HOST_NAME))
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn chrome_is_connected_reconnected_and_disconnected(cx: &mut TestAppContext) {
    let Some(home) = own_home("chrome_is_connected_reconnected_and_disconnected") else {
        return;
    };
    std::fs::create_dir_all(home.join(".config/google-chrome")).unwrap();
    let app = TestApp::new(cx).await;
    // The host the manifest names is beside vani, and has to be there.
    let host = app.models.app.read_with(cx, |app, _| app.host_binary());
    crate::jobs_fixture::script(&host, "#!/bin/sh\n");
    let window = browsers(&app, cx).await;
    let text = screen_text(window, cx);
    assert!(
        text.contains("Not connected") && text.contains("Not installed"),
        "{text}"
    );
    assert!(
        text.contains("In chrome://extensions turn on Developer mode"),
        "{text}"
    );
    assert!(
        !shows(window, "browsers.safari", cx) && !text.contains("Safari"),
        "Safari is on a Mac only"
    );
    assert!(
        !shows(window, "browsers.chromium.connect", cx),
        "nothing to connect in a browser that is not there"
    );

    act(window, cx, |window, cx| {
        window.click("browsers.chrome.connect", cx)
    });
    assert!(manifest(&home).is_file());
    assert!(screen_text(window, cx).lines().any(|l| l == "Connected"));

    std::fs::write(manifest(&home), "{").unwrap();
    act(window, cx, |window, cx| {
        window.click("browsers.chrome.refresh", cx)
    });
    let text = screen_text(window, cx);
    assert!(
        text.contains("Needs reconnecting: the host manifest is unreadable"),
        "{text}"
    );
    act(window, cx, |window, cx| {
        window.click("browsers.chrome.connect", cx)
    });
    assert!(screen_text(window, cx).lines().any(|l| l == "Connected"));

    act(window, cx, |window, cx| {
        window.click("browsers.chrome.disconnect", cx)
    });
    assert!(!manifest(&home).exists());
    assert!(shows(window, "browsers.chrome.connect", cx));
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn a_connection_that_fails_is_told(cx: &mut TestAppContext) {
    let Some(home) = own_home("a_connection_that_fails_is_told") else {
        return;
    };
    // A file stands where the folder of the manifest goes.
    std::fs::create_dir_all(home.join(".config/google-chrome")).unwrap();
    std::fs::write(home.join(".config/google-chrome/NativeMessagingHosts"), "").unwrap();
    let app = TestApp::new(cx).await;
    let host = app.models.app.read_with(cx, |app, _| app.host_binary());
    crate::jobs_fixture::script(&host, "#!/bin/sh\n");
    let window = browsers(&app, cx).await;
    act(window, cx, |window, cx| {
        window.click("browsers.chrome.connect", cx)
    });
    let alert = app
        .models
        .feedback
        .read_with(cx, |f, _| f.current_alert().map(|a| a.alert_message()));
    assert!(
        alert
            .as_deref()
            .is_some_and(|a| a.contains("Could not connect Google Chrome")),
        "{alert:?}"
    );
    assert!(!screen_text(window, cx).lines().any(|l| l == "Connected"));
}

#[gpui_kit::test]
async fn only_a_whole_other_id_can_be_used(cx: &mut TestAppContext) {
    if own_home("only_a_whole_other_id_can_be_used").is_none() {
        return;
    }
    let app = TestApp::new(cx).await;
    let window = browsers(&app, cx).await;
    let id = |cx: &mut TestAppContext| {
        app.models
            .app
            .read_with(cx, |app, _| app.extension_id().to_owned())
    };
    let off = |id: &'static str, cx: &mut TestAppContext| {
        act(window, cx, move |window, _| {
            window.find(id).disabled() == Some(true)
        })
    };
    assert!(
        off("browsers.chrome.use_id", cx) && off("browsers.chrome.default_id", cx),
        "the default is in use"
    );
    assert!(
        off("browsers.chrome.show_folder", cx),
        "no extension comes with this vani"
    );
    assert!(!shows(window, "browsers.chrome.allow_unpacked", cx));

    let other = "abcdefghijklmnopabcdefghijklmnop";
    let type_id = |text: String, cx: &mut TestAppContext| {
        act(window, cx, move |window, cx| {
            window.click("browsers.chrome.id", cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-a"
                } else {
                    "ctrl-a"
                },
                cx,
            );
            window.input(&text, cx);
        })
    };
    for bad in [&other[..31], "ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP", "<script>"] {
        type_id(bad.to_owned(), cx);
        assert!(off("browsers.chrome.use_id", cx), "{bad}");
        act(window, cx, |window, cx| window.press("enter", cx));
        assert_eq!(id(cx), ChromeConnector::DEFAULT_EXTENSION_ID);
    }
    type_id(other.to_owned(), cx);
    act(window, cx, |window, cx| {
        window.click("browsers.chrome.use_id", cx)
    });
    assert_eq!(id(cx), other);
    let was = app
        .models
        .app
        .read_with(cx, |app, _| app.allow_unpacked_chrome_extension());
    act(window, cx, |window, cx| {
        window.click("browsers.chrome.allow_unpacked", cx)
    });
    assert_eq!(
        app.models
            .app
            .read_with(cx, |app, _| app.allow_unpacked_chrome_extension()),
        !was
    );

    act(window, cx, |window, cx| {
        window.click("browsers.chrome.default_id", cx)
    });
    assert_eq!(id(cx), ChromeConnector::DEFAULT_EXTENSION_ID);
    assert!(!shows(window, "browsers.chrome.allow_unpacked", cx));
}

#[gpui_kit::test]
async fn a_build_that_cannot_connect_chrome_says_so(cx: &mut TestAppContext) {
    if own_home("a_build_that_cannot_connect_chrome_says_so").is_none() {
        return;
    }
    let app = TestApp::new(cx).await;
    let (window, view) = app
        .window((820., 900.), cx, |window, cx| {
            cx.new(|cx| BrowsersView::new(window, cx))
        })
        .await;
    act(window, cx, |_, cx| {
        view.update(cx, |view, _| view.is_supported = false)
    });
    act(window, cx, |_, cx| view.update(cx, |_, cx| cx.notify()));
    assert!(shows(window, "browsers.chrome.unsupported", cx));
    assert!(
        !shows(window, "browsers.chrome.connect", cx) && !shows(window, "browsers.chrome.id", cx)
    );
}
