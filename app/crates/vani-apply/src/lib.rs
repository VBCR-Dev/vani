//! Vani Apply: the desktop app.

use gpui_kit::component::label::Label;
use gpui_kit::{
    AppContext, Bounds, Context, IntoElement, ParentElement, Render, Styled, Window, WindowBounds,
    WindowOptions, application, assets, div, init, open_window, px, size,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use vani_kit::bridge;

struct Placeholder;

impl Render for Placeholder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(Label::new("Vani Apply"))
    }
}

/// Runs the app on this thread, which must be the process's main one, and gives the process's exit code.
///
/// Both hosts call it: `main` in this crate, and `vani app` through `app/engine`. Under the second the app must
/// quit when `bridge::installed()` asks (`quit_requested`): that is how SIGTERM reaches the window. On macOS
/// quitting ends the process inside AppKit and this never returns, so nothing may depend on code after it.
pub fn run() -> i32 {
    // GPUI would go on without a display, as a process with no window and no end.
    #[cfg(target_os = "linux")]
    if ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .all(|v| std::env::var_os(v).is_none_or(|v| v.is_empty()))
    {
        eprintln!("vani: app: no display: neither WAYLAND_DISPLAY nor DISPLAY is set");
        return 1;
    }
    let code = Arc::new(AtomicI32::new(0));
    let failed = Arc::clone(&code);
    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        if let Some(bridge) = bridge::installed() {
            cx.spawn(async move |cx| {
                bridge.quit_requested().await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        }
        let bounds = Bounds::centered(None, size(px(480.), px(320.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let opening = open_window(options, cx, |_, cx| cx.new(|_| Placeholder));
        cx.spawn(async move |cx| {
            if let Err(e) = opening.await {
                eprintln!("vani: app: the window did not open: {e:#}");
                failed.store(1, Ordering::SeqCst);
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    code.load(Ordering::SeqCst)
}
