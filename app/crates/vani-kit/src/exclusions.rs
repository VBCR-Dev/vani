//! Port of `macos/Sources/VaniApplyKit/Exclusions.swift`.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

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
    pub fn add(input: &str, list: &mut Vec<String>, cap: Option<i64>, max_bytes: Option<i64>) -> Option<String> {
        let _ = (input, list, cap, max_bytes);
        todo!()
    }

    /// Lowercased, with each run of whitespace one space.
    pub(crate) fn fold(s: &str) -> String {
        s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// What the owner changed, `edited` against the `base` they started from,
    /// applied to `current`: entries they removed leave it and entries they
    /// added join it (entries compare as Vani compares them), so what someone
    /// else saved in between stays. The merge of a stale copy, never its replacement.
    pub fn rebase(edited: &ExclusionLists, base: &ExclusionLists, current: &ExclusionLists) -> ExclusionLists {
        let _ = (edited, base, current);
        todo!()
    }
}

/// What `vani config exclude` replies: the saved lists and Vani's bounds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Exclusions {
    #[serde(rename = "exclude")]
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
        Self { vani_binary: vani_binary.into(), config_path, state_dir, timeout }
    }

    pub fn load(&self) -> anyhow::Result<Exclusions> {
        todo!()
    }

    /// Replace every list; empty lists clear them. Vani validates the whole
    /// config before it writes, so refused exclusions leave the file as it was.
    /// The lists travel on stdin as JSON, never as arguments. With `revision`
    /// (the one a read replied with) Vani refuses the save, returning
    /// `ExclusionsStale`, when the lists changed since; without it the save
    /// replaces whatever is there.
    pub fn save(&self, lists: &ExclusionLists, revision: Option<&str>) -> anyhow::Result<Exclusions> {
        let _ = (lists, revision);
        todo!()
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
            state: Mutex::new(ExclusionsEditorState { on_status_announcement, ..Default::default() }),
            settled: Condvar::new(),
        })
    }

    pub fn set_on_status_announcement(&self, callback: Option<ExclusionsAnnouncement>) {
        let _ = callback;
        todo!()
    }

    /// Called after any observable value changed, so a view knows to draw again.
    pub fn set_on_change(&self, callback: Option<Arc<dyn Fn() + Send + Sync>>) {
        let _ = callback;
        todo!()
    }

    /// What Settings shows and edits.
    pub fn lists(&self) -> ExclusionLists {
        todo!()
    }

    /// Edits the lists, which saves them when they differ.
    pub fn set_lists(self: &Arc<Self>, lists: ExclusionLists) {
        let _ = lists;
        todo!()
    }

    /// Said when a save was merged with exclusions changed elsewhere; the next edit clears it.
    pub fn notice(&self) -> Option<String> {
        todo!()
    }

    /// The last reply from Vani: the lists in the config and Vani's caps. `None`
    /// until a read succeeds, and editing waits for it.
    pub fn saved(&self) -> Option<Exclusions> {
        todo!()
    }

    /// Why the last read or save failed.
    pub fn problem(&self) -> Option<String> {
        todo!()
    }

    /// A `vani config exclude` call is running.
    pub fn busy(&self) -> bool {
        todo!()
    }

    /// The lists differ from the config's: a save is running or was refused.
    pub fn unsaved(&self) -> bool {
        todo!()
    }

    /// Reads the config's lists. Does nothing while a call runs, so it never
    /// overtakes a save. The read replaces the shown lists, except that what
    /// the owner edited while it ran is kept and merged onto it (`rebase`), then
    /// saved: an old read never writes old lists back over an edit.
    pub fn load(self: &Arc<Self>) {
        todo!()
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
        let _ = (entry, list);
        todo!()
    }

    /// Removes an entry from `list` (matching as Vani compares entries) and waits for its save.
    /// Returns why it was not saved, or `None`.
    pub fn remove(self: &Arc<Self>, entry: &str, list: ExclusionListsField) -> Option<String> {
        let _ = (entry, list);
        todo!()
    }

    /// Saves the edited lists again after a refused save.
    pub fn retry(self: &Arc<Self>) {
        todo!()
    }

    /// Waits for the save that is running, if any.
    pub fn settled(&self) {
        todo!()
    }
}
