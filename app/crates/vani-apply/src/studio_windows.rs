//! The open Resume Studio windows, so quitting can ask once about edits that were not fitted. A window's own close
//! button asks for itself (`Window::on_window_should_close`); quitting does not close windows one by one, so without
//! this the edits would go without a word.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, Global, Window, WindowId};
use vani_kit::resume_versions::{ResumeQuitPrompt, quit_prompt};

/// The job's name when its window holds unsaved edits; nothing when it holds none, or is gone.
type Unsaved = Rc<dyn Fn(&App) -> Option<String>>;
/// Whether the window may close now. When not, it asks for itself.
type Guard = Rc<dyn Fn(&mut App) -> bool>;

#[derive(Default)]
pub struct StudioWindows {
    editors: BTreeMap<String, Unsaved>,
    /// By the posting's key, for a Close command, which does not go through the window's close button.
    guards: BTreeMap<String, (WindowId, Guard)>,
}

impl Global for StudioWindows {}

impl StudioWindows {
    /// Called by a Studio window for the posting `key`. `unsaved` holds its editor weakly.
    pub fn register(key: &str, unsaved: impl Fn(&App) -> Option<String> + 'static, cx: &mut App) {
        cx.default_global::<Self>()
            .editors
            .insert(key.to_owned(), Rc::new(unsaved));
    }

    pub fn forget(key: &str, cx: &mut App) {
        let this = cx.default_global::<Self>();
        this.editors.remove(key);
        this.guards.remove(key);
    }

    /// Asks `may_close` before a Close command closes this window.
    pub fn guard(
        key: &str,
        window: &Window,
        may_close: impl Fn(&mut App) -> bool + 'static,
        cx: &mut App,
    ) {
        let guard = (
            window.window_handle().window_id(),
            Rc::new(may_close) as Guard,
        );
        cx.default_global::<Self>()
            .guards
            .insert(key.to_owned(), guard);
    }

    /// Whether a Close command may close this window. A window that is no Studio's always may.
    pub fn may_close(window: &Window, cx: &mut App) -> bool {
        let id = window.window_handle().window_id();
        let guards = cx.try_global::<Self>().map(|this| &this.guards);
        let guard = guards
            .and_then(|g| g.values().find(|(w, _)| *w == id))
            .map(|(_, guard)| Rc::clone(guard));
        guard.is_none_or(|may_close| may_close(cx))
    }

    /// The jobs whose Studio windows hold unsaved edits, in a stable order.
    pub fn dirty_jobs(cx: &App) -> Vec<String> {
        let Some(this) = cx.try_global::<Self>() else {
            return Vec::new();
        };
        let mut jobs: Vec<String> = this
            .editors
            .values()
            .filter_map(|unsaved| unsaved(cx))
            .collect();
        jobs.sort();
        jobs
    }

    /// The one question for quitting, or nothing when nothing is unsaved.
    pub fn quit_prompt(cx: &App) -> Option<ResumeQuitPrompt> {
        quit_prompt(&Self::dirty_jobs(cx))
    }
}

#[cfg(test)]
mod tests;
