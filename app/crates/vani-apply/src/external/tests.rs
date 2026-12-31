//! The demo's side, which notes instead of opening, is `demo_mode`'s root, fixed for the process at launch: the app
//! under `scripts/shot.sh` or the demo suite shows it, and `demo_external` is tested on its own.

use gpui_kit::TestAppContext;

use super::*;
use crate::test_app::TestApp;

#[gpui_kit::test]
fn only_web_links_open(cx: &mut TestAppContext) {
    for link in [
        "",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "mailto:someone@example.invalid",
        "vani://x",
        "/etc/passwd",
        "http://",
        "ht\ntp://example.invalid",
    ] {
        assert!(!cx.update(|cx| open(link, cx)), "{link:?} was opened");
        assert_eq!(cx.opened_url(), None);
    }
    assert!(cx.update(|cx| open("https://jobs.example.invalid/1?a=b", cx)));
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://jobs.example.invalid/1?a=b")
    );
}

#[gpui_kit::test]
fn a_file_opens_as_a_path_whatever_its_name_is(cx: &mut TestAppContext) {
    let path = Path::new("/tmp/-rf $(x) ü.pdf");
    cx.update(|cx| open_file(path, cx));
    assert_eq!(cx.opened_path().as_deref(), Some(path));
}

#[test]
fn files_of_one_folder_show_one_window() {
    let paths = ["/a/1", "/a/2", "/b/1", "/a/3"].map(PathBuf::from);
    assert_eq!(one_per_folder(&paths), [&paths[0], &paths[2]]);
    assert!(one_per_folder(&[]).is_empty());
}

#[gpui_kit::test]
async fn a_save_gives_the_path_or_nothing_on_cancel(cx: &mut TestAppContext) {
    for chosen in [Some(PathBuf::from("/tmp/bundle.json")), None] {
        let path = cx.update(|cx| save_path("bundle.json", cx));
        assert!(cx.did_prompt_for_new_path());
        let answer = chosen.clone();
        cx.simulate_new_path_selection(move |_| answer);
        assert_eq!(path.await, chosen);
    }
}

#[gpui_kit::test]
async fn one_file_is_asked_for_as_one_file(cx: &mut TestAppContext) {
    let file = cx.update(|cx| open_one_file("import", cx));
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec!["/tmp/bank.json".into()])
    });
    assert_eq!(file.await, Some(PathBuf::from("/tmp/bank.json")));
}

/// A panel that did not open must not look like a cancel.
#[gpui_kit::test]
async fn a_panel_that_did_not_open_is_an_alert(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let alert = |cx: &TestAppContext| {
        app.models
            .feedback
            .read_with(cx, |f, _| f.current_alert().map(|a| a.message.clone()))
    };
    assert_eq!(cx.update(|cx| panel_answer::<PathBuf>(Ok(None), cx)), None);
    assert_eq!(alert(cx), None);
    assert_eq!(
        cx.update(|cx| panel_answer::<PathBuf>(Err(anyhow::anyhow!("no portal")), cx)),
        None
    );
    assert_eq!(
        alert(cx).as_deref(),
        Some("The file panel could not be opened.")
    );
}
