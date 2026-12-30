//! The app's one way out: links, files shown in the file manager, and the open and save panels. In a demo nothing
//! leaves: an open or a reveal is noted for the `state` op, and a save goes to the demo's `out/`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::{App, PathPromptOptions};
use vani_kit::app_group::home_directory;
use vani_kit::demo_mode;
use vani_kit::jobs::Job;
use vani_kit::user_facing_error::UserFacingError;

use crate::demo_external::DemoEvents;
use crate::feedback_coordinator::{self, APP_TITLE};
use crate::model_work::{Completion, SavePanel, run_app};

/// Opens a web page in the browser. A link that is not http or https opens nothing: false.
pub fn open(url: &str, cx: &mut App) -> bool {
    let Some(url) = Job::http_url(Some(url)) else {
        return false;
    };
    if demo_mode::root().is_some() {
        DemoEvents::note("open", &url, cx);
    } else {
        cx.open_url(&url);
    }
    true
}

/// Opens a file the app or `vani` wrote in the program the system has for it.
pub fn open_file(path: &Path, cx: &mut App) {
    if demo_mode::root().is_some() {
        DemoEvents::note("open", &file_name(path), cx);
    } else {
        cx.open_with_system(path);
    }
}

/// Shows files in the file manager: one window for each folder they are in.
pub fn reveal(paths: &[PathBuf], cx: &mut App) {
    if demo_mode::root().is_some() {
        let names: Vec<String> = paths.iter().map(|p| file_name(p)).collect();
        DemoEvents::note("reveal", &names.join(", "), cx);
        return;
    }
    for path in one_per_folder(paths) {
        cx.reveal_path(path);
    }
}

fn one_per_folder(paths: &[PathBuf]) -> Vec<&PathBuf> {
    let mut folders = Vec::new();
    paths
        .iter()
        .filter(|path| {
            let folder = path.parent();
            let is_new = !folders.contains(&folder);
            folders.push(folder);
            is_new
        })
        .collect()
}

/// Where the owner wants `name` saved, or nothing when they cancelled. A panel that did not open is an alert, not
/// a cancel.
pub fn save_path(name: &str, cx: &mut App) -> Completion<Option<PathBuf>> {
    save_path_in(&home_directory(), name, cx)
}

/// `save_path` with the panel opened in `folder`.
pub fn save_path_in(folder: &Path, name: &str, cx: &mut App) -> Completion<Option<PathBuf>> {
    if let Some(demo) = demo_mode::root() {
        return Completion::ready(match demo.export_file(name) {
            Ok(path) => {
                DemoEvents::note("save", &file_name(&path), cx);
                Some(path)
            }
            Err(e) => {
                DemoEvents::note("save_failed", &e.to_string(), cx);
                None
            }
        });
    }
    let answer = cx.prompt_for_new_path(folder, Some(name));
    run_app(cx, async move |cx| {
        let answer = answer.await;
        // A panel that is gone without an answer was not answered: the same as Cancel.
        cx.update(|cx| answer.map_or(None, |a| panel_answer(a, cx)))
    })
}

/// Asks for files or folders to read. Nothing when the owner cancelled, or when `may_present(what)` refuses.
pub fn open_paths(
    what: &str,
    options: PathPromptOptions,
    cx: &mut App,
) -> Completion<Option<Vec<PathBuf>>> {
    if !may_present(what, cx) {
        return Completion::ready(None);
    }
    let answer = cx.prompt_for_paths(options);
    run_app(cx, async move |cx| {
        let answer = answer.await;
        cx.update(|cx| answer.map_or(None, |a| panel_answer(a, cx)))
    })
}

/// One file to read.
pub fn open_one_file(what: &str, cx: &mut App) -> Completion<Option<PathBuf>> {
    let options = PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    };
    let paths = open_paths(what, options, cx);
    run_app(cx, async move |_| {
        paths.await.and_then(|p| p.into_iter().next())
    })
}

/// Whether `what` may ask for a file or open a page of the system. Never in a demo, which notes it.
pub fn may_present(what: &str, cx: &mut App) -> bool {
    if demo_mode::root().is_none() {
        return true;
    }
    DemoEvents::note("present", what, cx);
    false
}

/// `save_path` for a model.
pub fn save_panel() -> SavePanel {
    Rc::new(save_path)
}

fn panel_answer<T>(answer: anyhow::Result<Option<T>>, cx: &mut App) -> Option<T> {
    answer.unwrap_or_else(|e| {
        let error = UserFacingError::new(
            "The file panel could not be opened.",
            Some(&format!("{e:#}")),
            false,
            cfg!(target_os = "linux")
                .then_some("Install a desktop portal (xdg-desktop-portal) to choose files."),
        );
        if let Some(feedback) = feedback_coordinator::shared(cx) {
            feedback.update(cx, |f, cx| {
                f.present_error(error, APP_TITLE, None, None, cx)
            });
        }
        None
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
