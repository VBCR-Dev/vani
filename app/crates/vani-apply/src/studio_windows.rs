//! The open Resume Studio windows, so quitting can ask once about edits that were not fitted. A window's own close
//! button asks for itself (`Window::on_window_should_close`); quitting does not close windows one by one, so without
//! this the edits would go without a word.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, Global};
use vani_kit::resume_versions::{ResumeQuitPrompt, quit_prompt};

/// The job's name when its window holds unsaved edits; nothing when it holds none, or is gone.
type Unsaved = Rc<dyn Fn(&App) -> Option<String>>;

#[derive(Default)]
pub struct StudioWindows {
    editors: BTreeMap<String, Unsaved>,
}

impl Global for StudioWindows {}

impl StudioWindows {
    /// Called by a Studio window for the posting `key`. `unsaved` holds its editor weakly.
    pub fn register(key: &str, unsaved: impl Fn(&App) -> Option<String> + 'static, cx: &mut App) {
        cx.default_global::<Self>().editors.insert(key.to_owned(), Rc::new(unsaved));
    }

    pub fn forget(key: &str, cx: &mut App) {
        cx.default_global::<Self>().editors.remove(key);
    }

    /// The jobs whose Studio windows hold unsaved edits, in a stable order.
    pub fn dirty_jobs(cx: &App) -> Vec<String> {
        let Some(this) = cx.try_global::<Self>() else { return Vec::new() };
        let mut jobs: Vec<String> = this.editors.values().filter_map(|unsaved| unsaved(cx)).collect();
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
