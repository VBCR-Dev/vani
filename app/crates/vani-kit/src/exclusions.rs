//! Port of `macos/Sources/VaniApplyKit/Exclusions.swift`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

use crate::bank_validator::BankError;
use crate::vani_process;
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

/// The owner's exclusions (`exclude` in Vani's config): postings whose title,
/// company, location or description they match are dropped without asking a
/// model. Read and saved through `vani config exclude`; Vani owns the bounds
/// and the checks and writes the config, and the app only shows what it replies.
// Declared in the order of the wire keys: a save sends them sorted.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExclusionLists {
    pub companies: Vec<String>,
    pub descriptions: Vec<String>,
    pub locations: Vec<String>,
    pub only_locations: Vec<String>,
    pub title_unless: Vec<String>,
    pub titles: Vec<String>,
}

/// Which of the lists: Swift's key path into `ExclusionLists`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExclusionListsField {
    Titles,
    TitleUnless,
    Companies,
    Locations,
    OnlyLocations,
    Descriptions,
}

impl ExclusionListsField {
    pub const ALL_CASES: [Self; 6] = [
        Self::Titles,
        Self::TitleUnless,
        Self::Companies,
        Self::Locations,
        Self::OnlyLocations,
        Self::Descriptions,
    ];
}

impl ExclusionLists {
    pub fn get(&self, field: ExclusionListsField) -> &Vec<String> {
        match field {
            ExclusionListsField::Titles => &self.titles,
            ExclusionListsField::TitleUnless => &self.title_unless,
            ExclusionListsField::Companies => &self.companies,
            ExclusionListsField::Locations => &self.locations,
            ExclusionListsField::OnlyLocations => &self.only_locations,
            ExclusionListsField::Descriptions => &self.descriptions,
        }
    }

    pub fn get_mut(&mut self, field: ExclusionListsField) -> &mut Vec<String> {
        match field {
            ExclusionListsField::Titles => &mut self.titles,
            ExclusionListsField::TitleUnless => &mut self.title_unless,
            ExclusionListsField::Companies => &mut self.companies,
            ExclusionListsField::Locations => &mut self.locations,
            ExclusionListsField::OnlyLocations => &mut self.only_locations,
            ExclusionListsField::Descriptions => &mut self.descriptions,
        }
    }

    /// Adds what the owner typed or pasted to `list`, one entry per line, each
    /// trimmed. A line is refused when it is empty, has a control character,
    /// is over `max_bytes`, repeats an entry (ignoring case and runs of
    /// whitespace, as Vani compares them) or would pass `cap`; the others are
    /// added. Returns why the first refused line was refused, or `None`. Vani
    /// checks the whole list again when it saves, so this only spares the
    /// owner a refused save.
    pub fn add(
        input: &str,
        list: &mut Vec<String>,
        cap: Option<i64>,
        max_bytes: Option<i64>,
    ) -> Option<String> {
        let mut problem = None;
        for line in input.split(is_newline) {
            let entry = line.trim();
            if entry.is_empty() {
                continue;
            }
            let why = if entry.chars().any(is_control) {
                format!("\u{201C}{entry}\u{201D} contains a control character")
            } else if let Some(max) = max_bytes.filter(|max| entry.len() as i64 > *max) {
                let start: String = entry.graphemes(true).take(24).collect();
                format!("\u{201C}{start}…\u{201D} is over {max} bytes")
            } else if list.iter().any(|e| Self::fold(e) == Self::fold(entry)) {
                format!("\u{201C}{entry}\u{201D} is already listed")
            } else if let Some(cap) = cap.filter(|cap| list.len() as i64 >= *cap) {
                format!("this list holds at most {cap} entries")
            } else {
                list.push(entry.to_owned());
                continue;
            };
            problem.get_or_insert(why);
        }
        problem
    }

    /// Lowercased, with each run of whitespace one space.
    pub(crate) fn fold(s: &str) -> String {
        s.to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What the owner changed, `edited` against the `base` they started from,
    /// applied to `current`: entries they removed leave it and entries they
    /// added join it (entries compare as Vani compares them), so what someone
    /// else saved in between stays. The merge of a stale copy, never its replacement.
    pub fn rebase(
        edited: &ExclusionLists,
        base: &ExclusionLists,
        current: &ExclusionLists,
    ) -> ExclusionLists {
        let mut out = current.clone();
        for field in ExclusionListsField::ALL_CASES {
            let folds = |lists: &ExclusionLists| -> HashSet<String> {
                lists.get(field).iter().map(|e| Self::fold(e)).collect()
            };
            let (before, after) = (folds(base), folds(edited));
            let list = out.get_mut(field);
            list.retain(|e| !before.contains(&Self::fold(e)) || after.contains(&Self::fold(e)));
            for entry in edited.get(field) {
                let folded = Self::fold(entry);
                if !before.contains(&folded) && !list.iter().any(|e| Self::fold(e) == folded) {
                    list.push(entry.clone());
                }
            }
        }
        out
    }
}

/// Every character that ends a line (Swift's `Character.isNewline`).
fn is_newline(c: char) -> bool {
    matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// A control or an invisible format character (Foundation's `controlCharacters`).
fn is_control(c: char) -> bool {
    matches!(
        c.general_category(),
        GeneralCategory::Control | GeneralCategory::Format
    )
}

/// What `vani config exclude` replies: the saved lists and Vani's bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exclusions {
    pub lists: ExclusionLists,
    /// Identifies `lists`; a save that hands it back is refused (`ExclusionsStale`)
    /// when the config's lists changed since. `None` from a vani that predates it.
    pub revision: Option<String>,
    /// Vani's cap on entries per list, but descriptions.
    pub max_entries: i64,
    /// Vani's cap on description phrases.
    pub max_descriptions: i64,
    /// Vani's cap on one entry, in bytes.
    pub max_entry_bytes: i64,
}

wire_struct!(Exclusions);

impl WireStruct for Exclusions {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        Ok(Self {
            lists: c.required("exclude")?,
            revision: c.optional("revision")?,
            max_entries: c.required("max_entries")?,
            max_descriptions: c.required("max_descriptions")?,
            max_entry_bytes: c.required("max_entry_bytes")?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ExclusionsClient {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub(crate) timeout: Duration,
}

impl ExclusionsClient {
    pub const TIMEOUT: Duration = Duration::from_secs(15);
    pub(crate) const MAX_OUTPUT_BYTES: usize = 512 << 10;

    /// The code of vani's reply to a stale save (config.ErrStale). Matched on the code, never the
    /// error text: a refusal echoes the owner's entry, which can spell any phrase.
    pub(crate) const STALE_CODE: &'static str = "stale";

    pub fn new(
        vani_binary: impl Into<PathBuf>,
        config_path: Option<String>,
        state_dir: Option<String>,
        timeout: Duration,
    ) -> Self {
        Self {
            vani_binary: vani_binary.into(),
            config_path,
            state_dir,
            timeout,
        }
    }

    pub fn load(&self) -> anyhow::Result<Exclusions> {
        self.call(&["config", "exclude"], None)
    }

    /// Replace every list; empty lists clear them. Vani validates the whole
    /// config before it writes, so refused exclusions leave the file as it was.
    /// The lists travel on stdin as JSON, never as arguments. With `revision`
    /// (the one a read replied with) Vani refuses the save, returning
    /// `ExclusionsStale`, when the lists changed since; without it the save
    /// replaces whatever is there.
    pub fn save(
        &self,
        lists: &ExclusionLists,
        revision: Option<&str>,
    ) -> anyhow::Result<Exclusions> {
        let mut args = vec!["config", "exclude", "--set"];
        if let Some(revision) = revision {
            args.extend(["--revision", revision]);
        }
        self.call(&args, Some(&serde_json::to_vec(lists)?))
    }

    fn call(&self, args: &[&str], input: Option<&[u8]>) -> anyhow::Result<Exclusions> {
        vani_process::call(
            &self.vani_binary,
            args,
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            input,
            self.timeout,
            Self::MAX_OUTPUT_BYTES,
            "this vani is too old for exclusions; rebuild the app",
            None,
        )
        .map_err(|e| match e.downcast_ref::<BankError>() {
            Some(refusal) if refusal.code.as_deref() == Some(Self::STALE_CODE) => {
                ExclusionsStale.into()
            }
            _ => e,
        })
    }
}

/// A save was refused because the config's exclusions changed after they were read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExclusionsStale;

impl std::fmt::Display for ExclusionsStale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the exclusions changed since they were read")
    }
}

impl std::error::Error for ExclusionsStale {}

/// The exclusions as the app edits them: one copy for Settings and Jobs, owned
/// by the app so it outlives a pane switch. Every change through `set_lists`
/// is saved through `vani config exclude --set` at once, one call at a time;
/// changes made while a save runs go out in the next one. A refused save keeps
/// the edited lists and says why, and nothing is retried until the owner edits
/// again or asks.
///
/// Saves run on a thread of the editor's own. `load`, `refresh`, `add`, `remove` and
/// `settled` block until their call ends, so the app calls them from its background
/// executor; the rest return at once. Callbacks run with no lock held, on whichever
/// thread made the change.
pub struct ExclusionsEditor {
    client: Arc<dyn Fn() -> ExclusionsClient + Send + Sync>,
    on_saved: Arc<dyn Fn() + Send + Sync>,
    state: Mutex<ExclusionsEditorState>,
    /// Told when a read or a save ends.
    settled: Condvar,
}

/// Told what the editor did, for the accessibility announcement.
pub type ExclusionsAnnouncement = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct ExclusionsEditorState {
    lists: ExclusionLists,
    notice: Option<String>,
    saved: Option<Exclusions>,
    problem: Option<String>,
    busy: bool,
    /// The save thread is running.
    saving: bool,
    /// A read is running; a save waits for it.
    loading: bool,
    on_status_announcement: Option<ExclusionsAnnouncement>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ExclusionsEditorState {
    fn unsaved(&self) -> bool {
        self.saved
            .as_ref()
            .is_some_and(|saved| saved.lists != self.lists)
    }

    /// Takes the owner's edit; whether a save is to be started for it.
    fn edit(&mut self, lists: ExclusionLists) -> bool {
        self.lists = lists;
        self.notice = None;
        self.begin_save()
    }

    /// Whether the caller is to start the save thread: it is not running, and there is a base to save on.
    fn begin_save(&mut self) -> bool {
        if self.saved.is_none() || self.saving {
            return false;
        }
        self.saving = true;
        self.busy = true;
        true
    }

    fn end_save(&mut self) {
        self.saving = false;
        self.busy = self.loading;
    }
}

impl ExclusionsEditor {
    /// How many times in a row a save may find the config changed under it
    /// before the owner is told instead.
    pub(crate) const MAX_STALE_RETRIES: u32 = 3;

    /// `on_saved` runs after each save Vani accepts (the app reloads Jobs).
    pub fn new(
        client: Arc<dyn Fn() -> ExclusionsClient + Send + Sync>,
        on_saved: Arc<dyn Fn() + Send + Sync>,
        on_status_announcement: Option<ExclusionsAnnouncement>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            on_saved,
            state: Mutex::new(ExclusionsEditorState {
                on_status_announcement,
                ..Default::default()
            }),
            settled: Condvar::new(),
        })
    }

    pub fn set_on_status_announcement(&self, callback: Option<ExclusionsAnnouncement>) {
        self.state().on_status_announcement = callback;
    }

    /// Called after any observable value changed, so a view knows to draw again.
    pub fn set_on_change(&self, callback: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.state().on_change = callback;
    }

    /// What Settings shows and edits.
    pub fn lists(&self) -> ExclusionLists {
        self.state().lists.clone()
    }

    /// Edits the lists, which saves them when they differ.
    pub fn set_lists(self: &Arc<Self>, lists: ExclusionLists) {
        let began = {
            let mut state = self.state();
            if lists == state.lists {
                return;
            }
            state.edit(lists)
        };
        self.changed();
        self.run_save(began);
    }

    /// Said when a save was merged with exclusions changed elsewhere; the next edit clears it.
    pub fn notice(&self) -> Option<String> {
        self.state().notice.clone()
    }

    /// The last reply from Vani: the lists in the config and Vani's caps. `None`
    /// until a read succeeds, and editing waits for it.
    pub fn saved(&self) -> Option<Exclusions> {
        self.state().saved.clone()
    }

    /// Why the last read or save failed.
    pub fn problem(&self) -> Option<String> {
        self.state().problem.clone()
    }

    /// A `vani config exclude` call is running.
    pub fn busy(&self) -> bool {
        self.state().busy
    }

    /// The lists differ from the config's: a save is running or was refused.
    pub fn unsaved(&self) -> bool {
        self.state().unsaved()
    }

    /// Reads the config's lists. Does nothing while a call runs, so it never
    /// overtakes a save. The read replaces the shown lists, except that what
    /// the owner edited while it ran is kept and merged onto it (`rebase`), then
    /// saved: an old read never writes old lists back over an edit.
    pub fn load(self: &Arc<Self>) {
        let before = {
            let mut state = self.state();
            if state.busy {
                return;
            }
            state.busy = true;
            state.loading = true;
            state.lists.clone()
        };
        self.changed();
        let result = (self.client)().load();
        let (began, failed) = {
            let mut state = self.state();
            state.loading = false;
            state.busy = state.saving;
            match result {
                Ok(read) => {
                    state.problem = None;
                    state.lists = if state.lists == before {
                        read.lists.clone()
                    } else {
                        ExclusionLists::rebase(&state.lists, &before, &read.lists)
                    };
                    state.saved = Some(read);
                    (state.unsaved() && state.begin_save(), None)
                }
                Err(e) => {
                    let message = e.to_string();
                    state.problem = Some(message.clone());
                    (false, Some(message))
                }
            }
        };
        self.settled.notify_all();
        self.changed();
        if let Some(message) = failed {
            self.announce(&message);
        }
        self.run_save(began);
    }

    /// Reads the config unless there are edits it has not taken, which a read
    /// would throw away: what Settings does when it appears.
    pub fn refresh(self: &Arc<Self>) {
        if !self.unsaved() {
            self.load();
        }
    }

    /// Adds an entry (a posting's company, from Jobs) and waits for its save.
    /// The entry comes from a posting, so its whitespace, newlines included, is
    /// collapsed to single spaces, which Vani's matching ignores anyway, and it
    /// stays one entry. Returns why it was not added or not saved, or `None`.
    pub fn add(self: &Arc<Self>, entry: &str, list: ExclusionListsField) -> Option<String> {
        let one = entry.split_whitespace().collect::<Vec<_>>().join(" ");
        if one.is_empty() {
            return Some("nothing to exclude: the entry is empty".into());
        }
        self.edit_and_wait(|lists, saved| {
            let cap = if list == ExclusionListsField::Descriptions {
                saved.max_descriptions
            } else {
                saved.max_entries
            };
            ExclusionLists::add(
                &one,
                lists.get_mut(list),
                Some(cap),
                Some(saved.max_entry_bytes),
            )
            .map(|why| format!("not excluded: {why}"))
        })
    }

    /// Removes an entry from `list` (matching as Vani compares entries) and waits for its save.
    /// Returns why it was not saved, or `None`.
    pub fn remove(self: &Arc<Self>, entry: &str, list: ExclusionListsField) -> Option<String> {
        let target = ExclusionLists::fold(entry);
        if target.is_empty() {
            return None;
        }
        self.edit_and_wait(|lists, _| {
            lists
                .get_mut(list)
                .retain(|e| ExclusionLists::fold(e) != target);
            None
        })
    }

    /// Saves the edited lists again after a refused save.
    pub fn retry(self: &Arc<Self>) {
        let began = self.state().begin_save();
        if began {
            self.changed();
        }
        self.run_save(began);
    }

    /// Waits for the save that is running, if any.
    pub fn settled(&self) {
        drop(self.wait_while(|state| state.saving));
    }

    fn state(&self) -> MutexGuard<'_, ExclusionsEditorState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_while(
        &self,
        busy: impl Fn(&ExclusionsEditorState) -> bool,
    ) -> MutexGuard<'_, ExclusionsEditorState> {
        self.settled
            .wait_while(self.state(), |state| busy(state))
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self) {
        let callback = self.state().on_change.clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    fn announce(&self, message: &str) {
        let callback = self.state().on_status_announcement.clone();
        if let Some(callback) = callback {
            callback(message);
        }
    }

    /// Changes the lists as `change` does, unless it says why not, and waits for their save.
    fn edit_and_wait(
        self: &Arc<Self>,
        change: impl FnOnce(&mut ExclusionLists, &Exclusions) -> Option<String>,
    ) -> Option<String> {
        if self.saved().is_none() {
            self.load();
        }
        let began = {
            let mut state = self.state();
            let Some(saved) = state.saved.clone() else {
                let why = state.problem.clone();
                return Some(why.unwrap_or_else(|| "the exclusions could not be read".into()));
            };
            let mut lists = state.lists.clone();
            if let Some(why) = change(&mut lists, &saved) {
                return Some(why);
            }
            lists != state.lists && state.edit(lists)
        };
        self.changed();
        self.run_save(began);
        self.settled();
        let state = self.state();
        state
            .unsaved()
            .then(|| state.problem.clone().unwrap_or_else(|| "not saved".into()))
    }

    /// Starts the save thread when `began` (`begin_save`) says it is this caller's to start.
    fn run_save(self: &Arc<Self>, began: bool) {
        if !began {
            return;
        }
        let editor = Arc::clone(self);
        let thread = std::thread::Builder::new().name("vani-exclusions".into());
        if thread.spawn(move || editor.save_until_current()).is_err() {
            let message = "the exclusions were not saved: no thread to spare. Try again.";
            {
                let mut state = self.state();
                state.problem = Some(message.into());
                state.end_save();
            }
            self.settled.notify_all();
            self.changed();
            self.announce(message);
        }
    }

    /// Saves until the config holds what the editor shows, or Vani refuses.
    /// It first waits for a read in flight, so that read's lists are the base
    /// of the save and never overwrite it.
    fn save_until_current(&self) {
        drop(self.wait_while(|state| state.loading));
        let mut stale = 0;
        let mut announced = false;
        loop {
            let (sending, base) = {
                let mut state = self.state();
                match state.saved.clone().filter(|_| state.unsaved()) {
                    Some(base) => (state.lists.clone(), base),
                    None => {
                        state.end_save();
                        break;
                    }
                }
            };
            if !announced {
                announced = true;
                self.announce("Saving exclusions…");
            }
            let Err(message) = self.save_once(&sending, &base, &mut stale) else {
                continue;
            };
            let refused = {
                let mut state = self.state();
                state.problem = Some(message.clone());
                state.lists.clone()
            };
            self.changed();
            self.announce(&message);
            let mut state = self.state();
            // Nothing is retried until the owner edits again, which they may have by now.
            if state.lists == refused {
                state.end_save();
                break;
            }
            stale = 0;
        }
        self.settled.notify_all();
        self.changed();
    }

    /// One save, naming the revision it is built on; when the config changed since
    /// (`ExclusionsStale`) it reads again and applies the owner's changes to what is there now,
    /// for the next save to send, so an exclusion added elsewhere is never replaced by this copy.
    /// The error is what to tell the owner.
    fn save_once(
        &self,
        sending: &ExclusionLists,
        base: &Exclusions,
        stale: &mut u32,
    ) -> Result<(), String> {
        let client = (self.client)();
        match client.save(sending, base.revision.as_deref()) {
            Ok(saved) => {
                *stale = 0;
                let current = {
                    let mut state = self.state();
                    state.problem = None;
                    // Vani trims what it saves; show that, unless the owner edited meanwhile.
                    let current = state.lists == *sending;
                    if current {
                        state.lists = saved.lists.clone();
                    }
                    state.saved = Some(saved);
                    current
                };
                self.changed();
                if current {
                    self.announce("Exclusions saved.");
                }
                (self.on_saved)();
                Ok(())
            }
            Err(e) if e.is::<ExclusionsStale>() => {
                *stale += 1;
                if *stale > Self::MAX_STALE_RETRIES {
                    return Err(
                        "the exclusions keep changing elsewhere; your edit was not saved. Try again.".into()
                    );
                }
                let read = client.load().map_err(|e| e.to_string())?;
                let notice =
                    "The exclusions were changed elsewhere; your edit was merged with them.";
                {
                    let mut state = self.state();
                    state.lists = ExclusionLists::rebase(&state.lists, &base.lists, &read.lists);
                    state.saved = Some(read);
                    state.notice = Some(notice.into());
                }
                self.changed();
                self.announce(notice);
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests;
