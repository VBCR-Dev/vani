use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use gpui_kit::{App, Context, Entity};
use vani_kit::exclusions::{
    ExclusionLists, ExclusionListsField, Exclusions, ExclusionsClient, ExclusionsEditor,
};

use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{Completion, Inbox, announce, blocking, run};

/// The exclusion lists as Settings shows and edits them and as Jobs adds to them. The rules are
/// `ExclusionsEditor`'s, which saves on a thread of its own; this carries what it says to the UI thread and
/// keeps its waiting calls off it.
pub struct ExclusionsModel {
    editor: Arc<ExclusionsEditor>,
    client: Rc<dyn Fn(&App) -> ExclusionsClient>,
    /// The client the editor's threads use, made anew by each call that may reach `vani`.
    current: Arc<Mutex<ExclusionsClient>>,
    pub feedback: Option<Entity<FeedbackCoordinator>>,
}

enum Said {
    Changed,
    Saved,
    Announced(String),
}

impl ExclusionsModel {
    /// `on_saved` runs after each save Vani accepts (the app reloads Jobs).
    pub fn new(
        client: Rc<dyn Fn(&App) -> ExclusionsClient>,
        on_saved: Rc<dyn Fn(&mut App)>,
        feedback: Option<Entity<FeedbackCoordinator>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = Arc::new(Mutex::new(client(cx)));
        let said: Inbox<Said> = Inbox::default();
        let (using, saved, announced, changed) = (
            Arc::clone(&current),
            said.clone(),
            said.clone(),
            said.clone(),
        );
        let editor = ExclusionsEditor::new(
            Arc::new(move || using.lock().unwrap_or_else(PoisonError::into_inner).clone()),
            Arc::new(move || saved.put(Said::Saved)),
            Some(Arc::new(move |message| {
                announced.put(Said::Announced(message.to_owned()))
            })),
        );
        editor.set_on_change(Some(Arc::new(move || changed.put(Said::Changed))));
        cx.spawn(async move |this, cx| {
            loop {
                let told = match said.next().await {
                    Said::Changed => this.update(cx, |_, cx| cx.notify()),
                    Said::Announced(message) => {
                        this.update(cx, |m, cx| announce(m.feedback.as_ref(), &message, cx))
                    }
                    // Outside the model: what reloads Jobs may read it.
                    Said::Saved => this
                        .update(cx, |_, _| ())
                        .map(|()| cx.update(|cx| on_saved(cx))),
                };
                if told.is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            editor,
            client,
            current,
            feedback,
        }
    }

    /// What Settings shows and edits.
    pub fn lists(&self) -> ExclusionLists {
        self.editor.lists()
    }

    /// Edits the lists, which saves them when they differ.
    pub fn set_lists(&mut self, lists: ExclusionLists, cx: &mut Context<Self>) {
        self.renew(cx);
        self.editor.set_lists(lists);
        cx.notify();
    }

    /// Said when a save was merged with exclusions changed elsewhere; the next edit clears it.
    pub fn notice(&self) -> Option<String> {
        self.editor.notice()
    }

    /// The last reply from Vani: the lists in the config and Vani's caps. `None`
    /// until a read succeeds, and editing waits for it.
    pub fn saved(&self) -> Option<Exclusions> {
        self.editor.saved()
    }

    /// Why the last read or save failed.
    pub fn problem(&self) -> Option<String> {
        self.editor.problem()
    }

    /// A `vani config exclude` call is running.
    pub fn busy(&self) -> bool {
        self.editor.busy()
    }

    /// The lists differ from the config's: a save is running or was refused.
    pub fn unsaved(&self) -> bool {
        self.editor.unsaved()
    }

    /// Reads the config's lists. See `ExclusionsEditor::load`.
    pub fn load(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        self.off_main(ExclusionsEditor::load, cx)
    }

    /// Reads the config unless there are edits it has not taken, which a read
    /// would throw away: what Settings does when it appears.
    pub fn refresh(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        self.off_main(ExclusionsEditor::refresh, cx)
    }

    /// Adds an entry (a posting's company, from Jobs) and waits for its save.
    /// Returns why it was not added or not saved, or `None`.
    pub fn add(
        &mut self,
        entry: &str,
        list: ExclusionListsField,
        cx: &mut Context<Self>,
    ) -> Completion<Option<String>> {
        let entry = entry.to_owned();
        self.off_main(move |editor| editor.add(&entry, list), cx)
    }

    /// Removes an entry from `list` (matching as Vani compares entries) and waits for its save.
    /// Returns why it was not saved, or `None`.
    pub fn remove(
        &mut self,
        entry: &str,
        list: ExclusionListsField,
        cx: &mut Context<Self>,
    ) -> Completion<Option<String>> {
        let entry = entry.to_owned();
        self.off_main(move |editor| editor.remove(&entry, list), cx)
    }

    /// Saves the edited lists again after a refused save.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.renew(cx);
        self.editor.retry();
        cx.notify();
    }

    /// Waits for the save that is running, if any.
    pub fn settled(&self, cx: &mut Context<Self>) -> Completion<()> {
        let editor = Arc::clone(&self.editor);
        let work = blocking(cx, move || editor.settled());
        run(cx, async move |_, _| work.await)
    }

    fn renew(&self, cx: &App) {
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = (self.client)(cx);
    }

    fn off_main<R: Send + 'static>(
        &self,
        work: impl FnOnce(&Arc<ExclusionsEditor>) -> R + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Completion<R> {
        self.renew(cx);
        let editor = Arc::clone(&self.editor);
        let work = blocking(cx, move || work(&editor));
        run(cx, async move |_, _| work.await)
    }
}

#[cfg(test)]
mod tests;
