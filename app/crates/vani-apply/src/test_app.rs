//! The app over a temporary store, with a window, for the tests of what is on the screen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Render, TestAppContext, Window,
    WindowBounds, WindowOptions, px, size,
};
use vani_kit::bank_store::BankStore;

use crate::AppModels;
use crate::app_model::AppModelOptions;
use crate::jobs_fixture::{eventually, wait_for_processes};
use crate::vani_chrome;

/// Set in the process of a test that needs the tree assistive technology reads (`alone_with_a11y_tree`).
const A11Y_ACTIVE: &str = "VANI_APPLY_TEST_A11Y";

pub(crate) struct TestApp {
    folder: tempfile::TempDir,
    pub models: AppModels,
}

impl TestApp {
    /// The models over an empty store; their `vani` is `<folder>/vani`, which is not there until a test writes one
    /// (`jobs_fixture::script`), so a call before that fails. Nothing polls.
    pub async fn new(cx: &mut TestAppContext) -> Self {
        Self::over(|_| {}, cx).await
    }

    /// The same, over what `fill` puts in the store folder first.
    pub async fn over(fill: impl FnOnce(&Path), cx: &mut TestAppContext) -> Self {
        wait_for_processes(cx);
        let folder = tempfile::tempdir().unwrap();
        fill(folder.path());
        let store = BankStore::new(
            folder.path(),
            BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
            BankStore::DEFAULT_LOCK_WAIT,
        );
        let options = AppModelOptions {
            auto_start_timer: false,
            vani: Some(folder.path().join("vani")),
            ..AppModelOptions::default()
        };
        let models = cx.update(|cx| {
            gpui_kit::init(cx);
            vani_chrome::install(cx);
            AppModels::install(Some(Arc::new(store)), options, None, cx)
        });
        let read = models.app.update(cx, |app, cx| app.reload(cx));
        read.await;
        Self { folder, models }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Opens a window of this size on a view and draws it.
    pub async fn window<V: Render>(
        &self,
        (width, height): (f32, f32),
        cx: &mut TestAppContext,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    ) -> (AnyWindowHandle, Entity<V>) {
        let opening = cx.update(|cx| {
            let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            };
            gpui_kit::open_window(options, cx, build)
        });
        let opened = opening.await.unwrap();
        if std::env::var_os(A11Y_ACTIVE).is_some() {
            gpui_kit::VisualTestContext::from_window(opened.0, cx)
                .simulate_accessibility_activation();
        }
        cx.run_until_parked();
        opened
    }
}

impl TestApp {
    /// Puts a `vani` in place whose `jobs` answers are the fixture's, and whose `status --json` is `status.json`
    /// beside it, or a failure while there is none.
    pub fn answer_from(&self, jobs: &crate::jobs_fixture::JobsFixture) {
        let script = "#!/bin/sh\nd=$(dirname \"$0\")\nif [ \"$1\" = status ]; then\n    \
                      [ -f \"$d/status.json\" ] && exec cat \"$d/status.json\"\n    \
                      echo 'vani: status: timed out reading the ledger' >&2; exit 1\nfi\n";
        let rest = format!("exec '{}' \"$@\"\n", jobs.vani().display());
        crate::jobs_fixture::script(&self.path("vani"), &format!("{script}{rest}"));
    }
}

/// Runs `f` in the window, then draws it again with what `f` changed.
pub(crate) fn act<R>(
    window: AnyWindowHandle,
    cx: &mut TestAppContext,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    use gpui_kit::test::TestWindowExt as _;
    let result = cx
        .update_window(window, |_, window, cx| f(window, cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    result
}

/// Whether the element is on the screen now.
pub(crate) fn shows(window: AnyWindowHandle, id: &'static str, cx: &mut TestAppContext) -> bool {
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(window, |_, window, _| {
        window.try_find(id).is_some_and(|e| e.visible())
    })
    .unwrap()
}

/// Every text and control name drawn now, scrolled out of sight or not, a line each, in no order to rely on.
pub(crate) fn screen_text(window: AnyWindowHandle, cx: &mut TestAppContext) -> String {
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let texts = window
            .elements()
            .into_iter()
            .flat_map(|e| [e.label().map(str::to_owned), e.value().map(str::to_owned)]);
        texts.flatten().collect::<Vec<_>>().join("\n")
    })
    .unwrap()
}

/// Waits until the element is on the screen.
pub(crate) async fn until_shown(
    window: AnyWindowHandle,
    id: &'static str,
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    eventually(cx, id, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some_and(|e| e.visible())
        })
        .unwrap()
    })
    .await;
}

/// Runs the test that calls it again, in a process of its own where GPUI builds the tree assistive technology reads:
/// it does so only with a client connected, which `TestApp::window` then says there is. True in that process; the
/// caller returns at once on false.
pub(crate) fn alone_with_a11y_tree(test: &str) -> bool {
    if std::env::var_os(A11Y_ACTIVE).is_some() {
        return true;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(A11Y_ACTIVE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}
