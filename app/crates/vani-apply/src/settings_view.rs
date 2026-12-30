//! Settings: what is filled, where it stays off, how Vani runs, its models and keys, the notes and exclusions kept in
//! its config, the bank, support and privacy.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Input, InputEvent, InputState, NumberInput, Textarea, TextareaState,
};
use gpui_kit::component::label::Label;
use gpui_kit::component::link::Link;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, PathPromptOptions,
    Render, SharedString, Styled as _, Window, div, px,
};
use vani_kit::app_group::home_directory;
use vani_kit::bank_store;
use vani_kit::demo_mode::{self, DemoMode};
use vani_kit::draft_settings::DraftSettings;
use vani_kit::drafting::LOGIN_KEY_STORE;
use vani_kit::exclusions::{ExclusionLists, ExclusionListsField, Exclusions};
use vani_kit::jobs::JobsClient;
use vani_kit::model_switch::{KeychainModelKeyStore, ModelKeyStore};
use vani_kit::motivation_notes::{MotivationNotes, MotivationNotesClient};
use vani_kit::pipeline;
use vani_kit::security_scoped_bookmarks;
use vani_kit::user_facing_error::UserFacingError;
use vani_kit::vani_process;

use crate::AppModels;
use crate::accessibility_controls::{AccessibleIconButton, InlineLoadingStatus, heading};
use crate::app_model::{AppModel, PendingImport};
use crate::exclusions_model::ExclusionsModel;
use crate::external;
use crate::feedback_coordinator::InlineErrorBanner;
use crate::model_settings_view::ModelSettingsSection;
use crate::model_work::{Action, Completion, blocking, mapped, run, run_app};
use crate::responsive_layout::wrap_layout;
use crate::vani_apply_app::save_diagnostic_bundle;
use crate::vani_chrome::{PaneScroll, SemanticTone, TextStyles as _, pane_column_of};

#[cfg(all(test, unix))]
pub(crate) mod fixture;
pub(crate) mod form;
use form::{
    FormSection, Picker, THIS_COMPUTER, caption, counted, icon_line, labeled_row, set_text,
    text_area, text_input, value_row,
};

/// The policy generated from docs/privacy-data-flows.json. A test keeps both of these in step with it.
const PRIVACY_POLICY_URL: &str = "https://github.com/bharathvbcr/vani/blob/main/PRIVACY.md";
const DISCLOSURE_VERSION: &str = "2026-12-21.1";

/// What the system calls the program that shows files.
const FILE_MANAGER: &str = if cfg!(target_os = "macos") {
    "Finder"
} else if cfg!(windows) {
    "File Explorer"
} else {
    "File Manager"
};

/// Where the bank and the logs are kept.
const STORE_FOLDER: &str = if cfg!(target_os = "macos") {
    "Vani Apply's App Group folder"
} else {
    "Vani Apply's own folder"
};

/// A path that can be typed or chosen, and the right to open a chosen one again.
struct PathSetting {
    path: String,
    bookmark: Option<Vec<u8>>,
    field: Entity<InputState>,
}

/// The field that adds to one exclusion list, and why the last entry was refused.
struct ExclusionField {
    list: ExclusionListsField,
    field: Entity<InputState>,
    refused: Option<String>,
}

pub struct SettingsView {
    app: Entity<AppModel>,
    exclusions: Entity<ExclusionsModel>,
    models: Entity<ModelSettingsSection>,
    host: Entity<InputState>,
    config: PathSetting,
    state_dir: PathSetting,
    account: String,
    accounts: Vec<String>,
    accounts_problem: Option<String>,
    half_life: f64,
    half_life_field: Entity<InputState>,
    notes: String,
    notes_field: Entity<TextareaState>,
    /// What the config has, or nothing before Vani said.
    saved_notes: Option<MotivationNotes>,
    notes_problem: Option<UserFacingError>,
    is_notes_busy: bool,
    /// The read or save of the notes whose answer counts.
    notes_generation: u64,
    exclusion_fields: Vec<ExclusionField>,
    includes_contacts: bool,
    is_saving_bundle: bool,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_keys(Arc::new(KeychainModelKeyStore::new()), window, cx)
    }

    pub(crate) fn with_keys(
        keys: Arc<dyn ModelKeyStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let AppModels {
            app, exclusions, ..
        } = cx.global::<AppModels>().clone();
        let settings = app.update(cx, |app, cx| {
            app.refresh_draft_settings(cx);
            if let Some(problem) = app.draft_settings_problem().map(str::to_owned) {
                app.set_action_error(problem, cx);
            }
            app.draft_settings().clone()
        });
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        cx.observe(&exclusions, |_, _, cx| cx.notify()).detach();

        let host = text_input("", "jobs.example.com", window, cx, |_: &mut Self, _, cx| {
            cx.notify()
        });
        cx.subscribe_in(&host, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.add_host(window, cx);
            }
        })
        .detach();
        let config = Self::path_setting(
            &settings.vani_config,
            settings.vani_config_bookmark.clone(),
            window,
            cx,
            |v| &mut v.config,
        );
        let state = settings.vani_state_dir_bookmark.clone();
        let state_dir = Self::path_setting(&settings.vani_state_dir, state, window, cx, |v| {
            &mut v.state_dir
        });
        let half_life = settings
            .jobs_half_life_days
            .unwrap_or(JobsClient::DEFAULT_HALF_LIFE_DAYS);
        let half_life_field = Self::half_life_field(half_life, window, cx);
        let notes_field = text_area("", 5, window, cx, |this: &mut Self, text, cx| {
            this.notes = text;
            cx.notify();
        });
        let exclusion_fields = ExclusionListsField::ALL_CASES
            .iter()
            .enumerate()
            .map(|(ix, list)| ExclusionField {
                list: *list,
                field: Self::exclusion_input(ix, *list, window, cx),
                refused: None,
            })
            .collect();
        let models = cx.new(|cx| ModelSettingsSection::new(keys, window, cx));
        let mut this = Self {
            app,
            exclusions,
            models,
            host,
            config,
            state_dir,
            account: settings.anthropic_account,
            accounts: Vec::new(),
            accounts_problem: None,
            half_life,
            half_life_field,
            notes: String::new(),
            notes_field,
            saved_notes: None,
            notes_problem: None,
            is_notes_busy: false,
            notes_generation: 0,
            exclusion_fields,
            includes_contacts: false,
            is_saving_bundle: false,
        };
        this.load_notes(window, cx);
        // Dropped, as below: the models say what came.
        drop(this.exclusions.update(cx, |e, cx| e.refresh(cx)));
        drop(this.app.update(cx, |app, cx| app.refresh_agent(cx)));
        let listing = this.app.read(cx).anthropic_accounts(cx);
        drop(run(cx, async move |this, cx| {
            let listed = listing.await;
            let _ = this.update(cx, |this, cx| {
                match listed {
                    Ok(names) => this.accounts = names,
                    Err(problem) => this.accounts_problem = Some(problem),
                }
                cx.notify();
            });
        }));
        this
    }

    fn path_setting(
        path: &str,
        bookmark: Option<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
        of: fn(&mut Self) -> &mut PathSetting,
    ) -> PathSetting {
        // Only an edit is written back, never the shortened form of what is there.
        let field = text_input(
            &shown(path),
            "default",
            window,
            cx,
            move |this: &mut Self, text, cx| {
                let setting = of(this);
                if text != shown(&setting.path) {
                    setting.path = text;
                    if setting.path.is_empty() {
                        setting.bookmark = None;
                    }
                    cx.notify();
                }
            },
        );
        PathSetting {
            path: path.to_owned(),
            bookmark,
            field,
        }
    }

    fn half_life_field(
        days: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(days.to_string())
                .min(1.)
                .max(JobsClient::MAX_HALF_LIFE_DAYS)
                .step(1.)
        });
        cx.subscribe_in(
            &field,
            window,
            |this: &mut Self, field, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Ok(days) = field.read(cx).value().trim().parse::<f64>()
                        && days.is_finite()
                    {
                        this.half_life = days;
                        cx.notify();
                    }
                }
                // What is not a number goes back to the last one.
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    set_text(field, &this.half_life.to_string(), window, cx);
                }
                InputEvent::Focus => {}
            },
        )
        .detach();
        field
    }

    fn exclusion_input(
        ix: usize,
        list: ExclusionListsField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let field = text_input(
            "",
            words(list).prompt,
            window,
            cx,
            move |this: &mut Self, _, cx| {
                this.exclusion_fields[ix].refused = None;
                cx.notify();
            },
        );
        cx.subscribe_in(
            &field,
            window,
            move |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_exclusion(ix, window, cx);
                }
            },
        )
        .detach();
        field
    }

    // MARK: - Actions

    fn add_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host.read(cx).value().to_string();
        if host.is_empty() || self.app.read(cx).store_error().is_some() {
            return;
        }
        let adding = self.app.update(cx, |app, cx| app.disable(&host, cx));
        let field = self.host.clone();
        cx.spawn_in(window, async move |_, cx| {
            if adding.await {
                let _ = cx.update(|window, cx| set_text(&field, "", window, cx));
            }
        })
        .detach();
    }

    fn remove_host(&mut self, host: &str, cx: &mut Context<Self>) {
        let removing = self.app.update(cx, |app, cx| app.enable(host, cx));
        let (app, feedback, host) = (
            self.app.clone(),
            cx.global::<AppModels>().feedback.clone(),
            host.to_owned(),
        );
        drop(run_app(cx, async move |cx| {
            if !removing.await {
                return;
            }
            let message = format!("Removed \u{201C}{host}\u{201D} from disabled sites.");
            let undo: Action = Rc::new(move |cx| {
                let adding = app.update(cx, |app, cx| app.disable(&host, cx));
                run_app(cx, async move |_| {
                    adding.await;
                })
            });
            feedback.update(cx, |f, cx| f.show_undo(message, undo, cx));
        }));
    }

    fn choose_path(
        &mut self,
        is_folder: bool,
        of: fn(&mut Self) -> &mut PathSetting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let what = if is_folder {
            "choose folder"
        } else {
            "choose file"
        };
        let options = PathPromptOptions {
            files: !is_folder,
            directories: is_folder,
            multiple: false,
            prompt: None,
        };
        let choosing = external::open_paths(what, options, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = choosing.await.and_then(|paths| paths.into_iter().next()) else {
                return;
            };
            // The pane may be gone.
            let _ = this.update_in(cx, |this, window, cx| {
                let setting = of(this);
                setting.path = path.to_string_lossy().into_owned();
                setting.bookmark = security_scoped_bookmarks::create(&path).ok();
                let (field, text) = (setting.field.clone(), shown(&setting.path));
                set_text(&field, &text, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn edited_settings(&self) -> DraftSettings {
        let bookmark = |s: &PathSetting| {
            if s.path.is_empty() {
                None
            } else {
                s.bookmark.clone()
            }
        };
        DraftSettings {
            vani_config: self.config.path.clone(),
            vani_state_dir: self.state_dir.path.clone(),
            anthropic_account: self.account.clone(),
            jobs_half_life_days: (self.half_life != JobsClient::DEFAULT_HALF_LIFE_DAYS)
                .then_some(self.half_life),
            vani_config_bookmark: bookmark(&self.config),
            vani_state_dir_bookmark: bookmark(&self.state_dir),
        }
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edited = self.edited_settings();
        self.app
            .update(cx, |app, cx| app.save_draft_settings(edited, cx));
        cx.global::<AppModels>()
            .jobs
            .clone()
            .update(cx, |jobs, cx| jobs.reload(cx));
        self.load_notes(window, cx);
        self.load_exclusions(cx);
    }

    fn load_exclusions(&mut self, cx: &mut Context<Self>) {
        // Dropped: the model says when it is there.
        drop(self.exclusions.update(cx, |e, cx| e.load(cx)));
    }

    /// Runs `vani config motivation` in the background; the reply replaces the editor's text.
    fn run_notes(
        &mut self,
        call: impl FnOnce(&MotivationNotesClient) -> anyhow::Result<MotivationNotes> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = self.app.read(cx);
        let client = app
            .draft_settings()
            .motivation_notes_client(app.vani_binary());
        self.is_notes_busy = true;
        self.notes_generation += 1;
        let generation = self.notes_generation;
        let work = blocking(cx, move || call(&client));
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.notes_generation != generation {
                    return;
                }
                this.is_notes_busy = false;
                match result {
                    Ok(saved) => {
                        this.notes = saved.text.clone();
                        this.notes_field.update(cx, |field, cx| {
                            if field.value() != saved.text.as_str() {
                                field.set_value(saved.text.clone(), window, cx);
                            }
                        });
                        this.saved_notes = Some(saved);
                        this.notes_problem = None;
                    }
                    Err(e) => this.notes_problem = Some(mapped(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_notes(MotivationNotesClient::load, window, cx);
    }

    fn save_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.notes.clone();
        self.run_notes(move |client| client.save(&text), window, cx);
    }

    fn add_exclusion(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.exclusion_fields[ix].field.clone();
        let typed = field.read(cx).value().to_string();
        if !typed.trim().is_empty() && self.add_exclusions(ix, &typed, cx) {
            set_text(&field, "", window, cx);
        }
    }

    /// Adds the lines pasted into a list's field, an entry each, or says that it is one line for the field to take: the
    /// field holds one line and would run them together.
    fn paste_exclusions(&mut self, ix: usize, text: &str, cx: &mut Context<Self>) -> bool {
        if text.lines().filter(|line| !line.trim().is_empty()).count() < 2 {
            return false;
        }
        self.add_exclusions(ix, text, cx);
        true
    }

    /// Adds each line of `text` to a list. False when one was refused, which is then said, or when the lists were never
    /// read.
    fn add_exclusions(&mut self, ix: usize, text: &str, cx: &mut Context<Self>) -> bool {
        let list = self.exclusion_fields[ix].list;
        let model = self.exclusions.read(cx);
        let Some(saved) = model.saved() else {
            return false;
        };
        let mut lists = model.lists();
        let refused = ExclusionLists::add(
            text,
            lists.get_mut(list),
            Some(cap(list, &saved)),
            Some(saved.max_entry_bytes),
        );
        // The lines that were fine are kept, whatever was refused.
        if lists != model.lists() {
            self.exclusions.update(cx, |e, cx| e.set_lists(lists, cx));
        }
        let all = refused.is_none();
        self.exclusion_fields[ix].refused = refused;
        cx.notify();
        all
    }

    fn remove_exclusion(&mut self, list: ExclusionListsField, entry: &str, cx: &mut Context<Self>) {
        let mut lists = self.exclusions.read(cx).lists();
        let entries = lists.get_mut(list);
        let at = entries
            .iter()
            .position(|e| e == entry)
            .unwrap_or(entries.len());
        entries.retain(|e| e != entry);
        self.exclusions.update(cx, |e, cx| e.set_lists(lists, cx));
        let message = format!(
            "Removed \u{201C}{entry}\u{201D} from {}.",
            words(list).label
        );
        let (exclusions, entry) = (self.exclusions.clone(), entry.to_owned());
        let undo: Action = Rc::new(move |cx| {
            exclusions.update(cx, |e, cx| {
                let mut lists = e.lists();
                let entries = lists.get_mut(list);
                // Added again by hand meanwhile: once is enough.
                if !entries
                    .iter()
                    .any(|e| collapsed(&e.to_lowercase()) == collapsed(&entry.to_lowercase()))
                {
                    entries.insert(at.min(entries.len()), entry.clone());
                    e.set_lists(lists, cx);
                }
            });
            Completion::ready(())
        });
        let feedback = cx.global::<AppModels>().feedback.clone();
        feedback.update(cx, |f, cx| f.show_undo(message, undo, cx));
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let reading = app.update(cx, |app, cx| app.export_data(self.includes_contacts, cx));
        drop(run_app(cx, async move |cx| {
            let Some((data, warning)) = reading.await else {
                return;
            };
            let Some(path) = cx
                .update(|cx| external::save_path("vani-answers.json", cx))
                .await
            else {
                return;
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let written = cx
                .update(|cx| {
                    blocking(cx, move || {
                        bank_store::atomic_write(&data, &path, "the exported answers")
                    })
                })
                .await;
            app.update(cx, |app, cx| match (written, warning) {
                (Ok(()), Some(warning)) => {
                    app.set_notice(format!("Exported {name}. {warning}"), cx)
                }
                (Ok(()), None) => app.set_notice(format!("Exported {name}."), cx),
                (Err(e), _) => app.set_action_error(format!("Export failed: {e}"), cx),
            });
        }));
    }

    fn export_all(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let choosing = external::save_path("vani-backup.tar.gz", cx);
        drop(run_app(cx, async move |cx| {
            if let Some(path) = choosing.await {
                app.update(cx, |app, cx| app.export_all_data(path, cx))
                    .await;
            }
        }));
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let choosing = external::open_one_file("import bank", cx);
        drop(run_app(cx, async move |cx| {
            let Some(path) = choosing.await else { return };
            let Some(pending) = app.update(cx, |app, cx| app.prepare_import(path, cx)).await else {
                return;
            };
            cx.update(|cx| confirm_import(app, pending, cx));
        }));
    }

    fn confirm_clear(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let title = format!(
            "Clear all {}?",
            counted(app.read(cx).answers().count(), "saved answer")
        );
        let message = format!(
            "This deletes every saved answer from bank.json and bank.sqlite in {STORE_FOLDER}. Settings are kept."
        );
        let action: Action = Rc::new(move |cx| app.update(cx, |app, cx| app.clear_bank(cx)));
        let feedback = cx.global::<AppModels>().feedback.clone();
        feedback.update(cx, |f, cx| {
            f.confirm(title, message, "Clear Bank", action, cx)
        });
    }

    fn save_bundle(&mut self, cx: &mut Context<Self>) {
        let set = |view: gpui_kit::WeakEntity<Self>, on: bool| {
            move |cx: &mut App| {
                // The pane may be gone; the bundle is saved all the same.
                let _ = view.update(cx, |this, cx| {
                    this.is_saving_bundle = on;
                    cx.notify();
                });
            }
        };
        let view = cx.entity().downgrade();
        let saving = save_diagnostic_bundle(Some(Rc::new(set(view.clone(), true))), cx);
        drop(run_app(cx, async move |cx| {
            saving.await;
            cx.update(set(view, false));
        }));
    }

    // MARK: - Sections

    fn self_id_section(&self, cx: &mut Context<Self>) -> FormSection {
        let app = self.app.read(cx);
        FormSection::new("settings.self_id", "Self-identification")
            .footer(
                "Gender, race and ethnicity, veteran, disability and orientation questions. Off by default; shown \
                 masked in the list.",
            )
            .child(
                Switch::new("settings.self_id.capture")
                    .checked(app.settings().capture_self_id)
                    .label("Save and fill voluntary self-identification answers")
                    .disabled(app.store_error().is_some())
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        // Dropped: the bank's own change redraws the switch.
                        drop(this.app.update(cx, |app, cx| app.set_capture_self_id(*on, cx)));
                    })),
            )
    }

    fn sites_section(&self, cx: &mut Context<Self>) -> FormSection {
        let app = self.app.read(cx);
        let is_blocked = app.store_error().is_some() || self.host.read(cx).value().is_empty();
        let rows: Vec<_> = app
            .settings()
            .disabled_hosts
            .iter()
            .enumerate()
            .map(|(ix, host)| {
                let removed = host.clone();
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(
                        Label::new(host.clone())
                            .id(SharedString::from(format!("settings.sites.row.{ix}")))
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        Button::new(SharedString::from(format!("settings.sites.remove.{ix}")))
                            .outline()
                            .label("Remove")
                            .accessibility_label(format!("Remove {host}"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_host(&removed, cx)),
                            ),
                    )
            })
            .collect();
        FormSection::new("settings.sites", "Sites where Vani Apply stays off")
            .children(rows)
            .child(labeled_row(
                "Hostname",
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.host)
                                .id("settings.sites.host")
                                .aria_label("Hostname"),
                        ),
                    )
                    .child(
                        Button::new("settings.sites.add")
                            .outline()
                            .label("Add")
                            .accessibility_label("Add site")
                            .disabled(is_blocked)
                            .on_click(cx.listener(|this, _, window, cx| this.add_host(window, cx))),
                    ),
            ))
    }

    fn path_row(
        &self,
        id: &'static str,
        label: &'static str,
        is_folder: bool,
        of: fn(&mut Self) -> &mut PathSetting,
        field: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        labeled_row(
            label,
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .monospaced(cx)
                        .child(Input::new(field).id(id).aria_label(label)),
                )
                .child(
                    Button::new(SharedString::from(format!("{id}.choose")))
                        .outline()
                        .label("Choose…")
                        .accessibility_label(format!("Choose {label}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_path(is_folder, of, window, cx)
                        })),
                ),
        )
    }

    fn vani_section(&self, cx: &mut Context<Self>) -> FormSection {
        let default = self
            .accounts
            .first()
            .map_or_else(|| "Default".to_owned(), |name| format!("Default ({name})"));
        // A saved account the registry no longer lists is offered too, so the picker always shows what is saved.
        let unlisted = Some(&self.account).filter(|a| !a.is_empty() && !self.accounts.contains(a));
        let accounts = std::iter::once(("".into(), default.into()))
            .chain(
                self.accounts
                    .iter()
                    .chain(unlisted)
                    .map(|a| (a.clone().into(), a.clone().into())),
            )
            .collect();
        let view = cx.entity().downgrade();
        let account = Picker::new(
            "settings.vani.account",
            "Anthropic account",
            self.account.clone(),
            accounts,
            move |picked, _, cx| {
                // The pane may be gone.
                let _ = view.update(cx, |this, cx| {
                    this.account = picked.to_owned();
                    cx.notify();
                });
            },
        );
        let (max, usual) = (
            JobsClient::MAX_HALF_LIFE_DAYS,
            JobsClient::DEFAULT_HALF_LIFE_DAYS,
        );
        let is_unchanged = self.edited_settings() == *self.app.read(cx).draft_settings();
        FormSection::new("settings.vani", "Vani (Jobs and drafting)")
            .footer(format!(
                "Jobs lists the roles in that state folder's ledger and keeps your saved, applied and hidden marks and \
                 notes beside it (marks/); it spends nothing. Drafts run Vani's \u{201C}vani draft\u{201D} with the \
                 model and daily spending cap in that config (llm.model, decide.daily_usd.llm), shared with the daily \
                 listings run. Empty means Vani's default in {}. When that config's llm.provider is anthropic, Vani \
                 starts through anthropic-account, which reads the chosen account's key (and its workspace id, if \
                 listed) from your {LOGIN_KEY_STORE} and ~/.anthropic-accounts; this app never sees the key. Default \
                 is the first account listed.",
                default_folder()
            ))
            .child(self.path_row(
                "settings.vani.config",
                "Vani config",
                false,
                |v| &mut v.config,
                &self.config.field,
                cx,
            ))
            .child(self.path_row(
                "settings.vani.state_dir",
                "Vani state folder",
                true,
                |v| &mut v.state_dir,
                &self.state_dir.field,
                cx,
            ))
            .child(labeled_row("Anthropic account", account))
            .children(self.accounts_problem.clone().map(|why| caption("settings.vani.accounts_problem", why, cx)))
            .child(labeled_row(
                "Freshness half-life",
                h_flex()
                    .gap_2()
                    .child(
                        div().w(px(120.)).child(
                            NumberInput::new(&self.half_life_field)
                                .accessibility_id("settings.vani.half_life")
                                .accessibility_label("Freshness half-life, days"),
                        ),
                    )
                    .child("days"),
            ))
            .child(caption(
                "settings.vani.half_life.caption",
                format!(
                    "Days of age that halve a job's freshness bonus in the Jobs priority. From 1 to {max} days. Vani's \
                     default is {usual}. Display only: it reorders roles, never drops one."
                ),
                cx,
            ))
            .child(
                h_flex().justify_end().child(
                    Button::new("settings.vani.save")
                        .outline()
                        .label("Save")
                        .accessibility_label("Save Vani settings")
                        .disabled(is_unchanged)
                        .on_click(cx.listener(|this, _, window, cx| this.save_settings(window, cx))),
                ),
            )
    }

    fn guided_section(&self, cx: &mut Context<Self>) -> FormSection {
        FormSection::new("settings.guided", "Guided setup")
            .child(caption(
                "settings.guided.caption",
                "Boards, your target summary and the identifying terms it is checked against, and a zero-spend test \
                 fetch.",
                cx,
            ))
            .child(h_flex().child(Button::new("settings.guided.open").outline().label("Open guided setup").on_click(
                cx.listener(|this, _, _, cx| this.app.update(cx, |app, cx| app.open_onboarding_wizard(None, cx))),
            )))
    }

    fn motivation_section(&self, cx: &mut Context<Self>) -> FormSection {
        let bytes = collapsed(&self.notes).len() as i64;
        let max = self.saved_notes.as_ref().map(|n| n.max_bytes);
        let over = max.map(|max| bytes - max).filter(|over| *over > 0);
        let status = max.map(|max| match over {
            Some(over) => {
                let text = format!(
                    "{bytes} of {max} bytes — over limit by {over} bytes. Shorten to save."
                );
                icon_line(
                    "settings.motivation.bytes",
                    IconName::TriangleAlert,
                    text,
                    Some(SemanticTone::Problem),
                    cx,
                )
                .into_any_element()
            }
            None => caption(
                "settings.motivation.bytes",
                format!("{bytes} of {max} bytes"),
                cx,
            )
            .into_any_element(),
        });
        let is_unchanged = self
            .saved_notes
            .as_ref()
            .is_none_or(|saved| self.notes.trim() == saved.text);
        let problem = self.notes_problem.clone().map(|problem| {
            let can_retry = problem.can_retry;
            InlineErrorBanner::new("settings.motivation.problem", problem)
                .when(can_retry, |banner| {
                    banner.on_retry(cx.listener(|this, _, window, cx| this.load_notes(window, cx)))
                })
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.notes_problem = None;
                    cx.notify();
                }))
        });
        FormSection::new("settings.motivation", "What you care about (for \u{201C}Why this company?\u{201D} drafts)")
            .footer(
                "Your own words on what you care about in your work and why. Drafts use them only for questions like \
             \u{201C}Why <company>?\u{201D}, tying your reasons to what the posting says; the model is told not to add \
             reasons you did not give. This text is sent to the model: do not put your name, contact details, \
             location, work authorization, or names of people, employers or schools in it. Saved as motivation_notes \
             in the Vani config above (saved settings), which Vani checks before it writes.",
            )
            .child(
                Textarea::new(&self.notes_field)
                    .aria_label("Motivation notes")
                    .accessibility_id("settings.motivation.notes")
                    .disabled(self.is_notes_busy || self.saved_notes.is_none()),
            )
            .child(
                wrap_layout(8.)
                    .child(div().flex_1().min_w(px(200.)).children(status))
                    .child(
                        Button::new("settings.motivation.reload")
                            .outline()
                            .label("Reload")
                            .accessibility_label("Reload motivation notes")
                            .disabled(self.is_notes_busy)
                            .on_click(cx.listener(|this, _, window, cx| this.load_notes(window, cx))),
                    )
                    .child(
                        Button::new("settings.motivation.save")
                            .outline()
                            .label("Save")
                            .accessibility_label("Save motivation notes")
                            .disabled(self.is_notes_busy || over.is_some() || is_unchanged)
                            .on_click(cx.listener(|this, _, window, cx| this.save_notes(window, cx))),
                    ),
            )
            .children(problem)
    }

    fn exclusions_section(&self, cx: &mut Context<Self>) -> FormSection {
        let model = self.exclusions.read(cx);
        let (saved, lists) = (model.saved(), model.lists());
        let (is_busy, is_unsaved, problem) = (model.busy(), model.unsaved(), model.problem());
        let rows: Vec<_> = (0..self.exclusion_fields.len())
            .map(|ix| self.exclusion_row(ix, &lists, saved.as_ref(), cx))
            .collect();
        let status = if is_busy {
            Some(InlineLoadingStatus::new("settings.exclusions.busy", "Saving…").into_any_element())
        } else if is_unsaved {
            let tone = Some(SemanticTone::Problem);
            Some(
                icon_line(
                    "settings.exclusions.unsaved",
                    IconName::TriangleAlert,
                    "Not saved",
                    tone,
                    cx,
                )
                .into_any_element(),
            )
        } else if saved.is_some() {
            Some(
                icon_line(
                    "settings.exclusions.saved",
                    IconName::CircleCheck,
                    "Saved",
                    None,
                    cx,
                )
                .into_any_element(),
            )
        } else {
            None
        };
        let reload = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .outline()
                .label(label)
                .on_click(cx.listener(|this, _, _, cx| this.load_exclusions(cx)))
        };
        let actions = if is_unsaved && !is_busy {
            let retry = Button::new("settings.exclusions.retry")
                .outline()
                .label("Retry Save")
                .on_click(
                    cx.listener(|this, _, _, cx| this.exclusions.update(cx, |e, cx| e.retry(cx))),
                );
            vec![
                reload("settings.exclusions.undo", "Undo Changes", cx),
                retry,
            ]
        } else if saved.is_none() && !is_busy {
            vec![reload("settings.exclusions.again", "Try Again", cx)]
        } else {
            Vec::new()
        };
        FormSection::new("settings.exclusions", "Exclude postings")
            .footer(
                "Type an entry and press Return; paste several lines to add each. Any case. Each change is saved at \
                 once, and Jobs hides the roles it matches; the next run drops them, and removing an entry brings its \
                 roles back. Roles you saved, applied to or hid are never dropped. The line under each list says how \
                 it matches. \u{201C}vani prefilter --list\u{201D} shows what the next run will do. Saved as exclude \
                 in the Vani config above.",
            )
            .children(rows)
            .child(wrap_layout(8.).child(div().flex_1().min_w(px(160.)).children(status)).children(actions))
            // The model announces its own problems.
            .children(problem.map(|why| InlineErrorBanner::message("settings.exclusions.problem", why).silent()))
    }

    /// One exclusion list as chips to remove, with a field that adds what is typed (or each pasted line) on Return,
    /// and its count against Vani's cap once Vani has replied.
    fn exclusion_row(
        &self,
        ix: usize,
        lists: &ExclusionLists,
        saved: Option<&Exclusions>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let ExclusionField {
            list,
            field,
            refused,
        } = &self.exclusion_fields[ix];
        let (list, words, entries) = (*list, words(*list), lists.get(*list));
        let part =
            |name: &str| SharedString::from(format!("settings.exclusions.{}.{name}", words.id));
        let is_off = saved.is_none();
        let chips =
            entries.iter().enumerate().map(|(at, entry)| {
                let removed = entry.clone();
                h_flex()
                    .max_w_full()
                    .min_w_0()
                    .pl_2()
                    .pr_0p5()
                    .rounded_full()
                    .bg(cx.theme().secondary)
                    .text_color(cx.theme().secondary_foreground)
                    .child(
                        Label::new(entry.clone())
                            .id(part(&format!("entry.{at}")))
                            .min_w_0()
                            .truncate()
                            .font_callout(),
                    )
                    .child(
                        AccessibleIconButton::new(
                            part(&format!("remove.{at}")),
                            format!("Remove {entry}"),
                            IconName::X,
                        )
                        .help(format!("Remove \u{201C}{entry}\u{201D}"))
                        .hit_target(24.)
                        .disabled(is_off)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_exclusion(list, &removed, cx)
                        })),
                    )
            });
        let chips =
            (!entries.is_empty()).then(|| wrap_layout(6.).children(chips.collect::<Vec<_>>()));
        let count = saved.map(|saved| {
            let (count, cap) = (entries.len() as i64, cap(list, saved));
            if count > cap {
                let text = format!("{count} of {cap} — over limit by {}", count - cap);
                icon_line(
                    part("count"),
                    IconName::TriangleAlert,
                    text,
                    Some(SemanticTone::Problem),
                    cx,
                )
                .into_any_element()
            } else {
                caption(part("count"), format!("{count} of {cap}"), cx).into_any_element()
            }
        });
        let refused = refused.clone().map(|why| {
            InlineErrorBanner::message(part("refused"), why).on_dismiss(cx.listener(
                move |this, _, _, cx| {
                    this.exclusion_fields[ix].refused = None;
                    cx.notify();
                },
            ))
        });
        let is_empty = field.read(cx).value().trim().is_empty();
        let this = cx.weak_entity();
        labeled_row(
            words.label,
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .children(chips)
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .child(
                            div().flex_1().min_w(px(120.)).child(
                                Input::new(field)
                                    .id(part("field"))
                                    .aria_label(format!("Add to {}", words.label))
                                    .disabled(is_off)
                                    .on_paste(move |clipboard, _, cx| {
                                        let Some(text) = clipboard.text() else {
                                            return false;
                                        };
                                        this.update(cx, |this, cx| {
                                            this.paste_exclusions(ix, &text, cx)
                                        })
                                        .unwrap_or(false)
                                    }),
                            ),
                        )
                        .child(
                            Button::new(part("add"))
                                .outline()
                                .label("Add")
                                .accessibility_label(format!("Add to {}", words.label))
                                .disabled(is_off || is_empty)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.add_exclusion(ix, window, cx)
                                })),
                        )
                        .children(count),
                )
                .children(refused)
                .child(caption(part("help"), words.help, cx)),
        )
    }

    fn agent_section(&self, cx: &mut Context<Self>) -> FormSection {
        let safari = if cfg!(target_os = "macos") {
            " Safari can only reach Vani through this agent."
        } else {
            ""
        };
        FormSection::new("settings.agent", "Browser suggestions (Vani Apply agent)")
            .footer(format!(
                "Suggest in the browser panel sends the page's new free-text questions (labels only) to the decision \
                 model, then has the configured language model draft the ones it reads as essays, using the config \
                 above. Visa, consent and self-identification questions never reach a model.{safari}"
            ))
            .child(value_row("settings.agent.summary", "Agent", self.app.read(cx).agent_summary()))
    }

    fn bank_section(&self, cx: &mut Context<Self>) -> FormSection {
        let app = self.app.read(cx);
        let (count, is_blocked) = (app.answers().count(), app.store_error().is_some());
        let folder = app.store().map(|store| store.directory.clone());
        let section = FormSection::new("settings.bank", "Bank")
            .footer(format!(
                "Import replaces every answer with the file's, after the same checks capture applies (secret-looking \
                 answers are dropped). The bank is a private file in {STORE_FOLDER} on {THIS_COMPUTER}; nothing is \
                 sent anywhere."
            ))
            .child(value_row("settings.bank.answers", "Answers", format!("{count} · {} KB", app.bank_bytes() / 1000)))
            .child(value_row("settings.bank.revision", "Revision", app.snapshot().rev.to_string()));
        let has_backup = app.has_pre_import_backup();
        section
            .child(
                Switch::new("settings.bank.include_contacts")
                    .checked(self.includes_contacts)
                    .label("Include contact details in JSON export (from Jarvis)")
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.includes_contacts = *on;
                        cx.notify();
                    })),
            )
            .child(
                wrap_layout(8.)
                    .child(
                        Button::new("settings.bank.export")
                            .outline()
                            .label("Export…")
                            .accessibility_label("Export answers")
                            .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                    )
                    .child(
                        Button::new("settings.bank.export_all")
                            .outline()
                            .label("Export All Data…")
                            .on_click(cx.listener(|this, _, _, cx| this.export_all(cx))),
                    )
                    .child(
                        Button::new("settings.bank.import")
                            .outline()
                            .label("Import…")
                            .accessibility_label("Import answers")
                            .disabled(is_blocked)
                            .on_click(cx.listener(|this, _, _, cx| this.import(cx))),
                    )
                    .children(folder.map(|folder: PathBuf| {
                        Button::new("settings.bank.show")
                            .outline()
                            .label(format!("Show Store in {FILE_MANAGER}"))
                            .on_click(move |_, _, cx| {
                                external::reveal(std::slice::from_ref(&folder), cx)
                            })
                    })),
            )
            .child(
                h_flex().child(
                    Button::new("settings.bank.clear")
                        .outline()
                        .label("Clear Bank…")
                        .text_color(SemanticTone::Problem.foreground(cx))
                        .disabled(is_blocked || count == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_clear(cx))),
                ),
            )
            .when(has_backup, |section| {
                let text = "Previous bank backup available.";
                section.child(
                    wrap_layout(8.)
                        .child(div().flex_1().min_w(px(200.)).child(icon_line(
                            "settings.bank.backup",
                            IconName::RotateCcw,
                            text,
                            None,
                            cx,
                        )))
                        .child(
                            Button::new("settings.bank.restore")
                                .outline()
                                .label("Restore Previous Bank")
                                .disabled(is_blocked)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    // Dropped: the app says what came of it.
                                    drop(
                                        this.app.update(cx, |app, cx| {
                                            app.restore_pre_import_backup(cx)
                                        }),
                                    );
                                })),
                        ),
                )
            })
    }

    fn support_section(&self, cx: &mut Context<Self>) -> FormSection {
        let page = |id: &'static str, label: &'static str, url: &'static str| {
            Button::new(id)
                .outline()
                .label(label)
                .on_click(move |_, _, cx| {
                    external::open(url, cx);
                })
        };
        FormSection::new("settings.support", "Support & Diagnostics")
            .footer(
                "Save Diagnostic Bundle runs \u{201C}vani support bundle\u{201D} locally with zero network or model \
                 calls. Secrets, home paths, and identifying words are redacted, and if the identifying-words list is \
                 missing or has no terms, all free text is withheld. Job-site host and company names are included; \
                 answer banks, resumes, cover letters, vault secrets, private notes, and sponsorship readings are \
                 excluded.",
            )
            .child(
                wrap_layout(8.)
                    .child(page("settings.support.guide", "Support Guide", pipeline::SUPPORT_GUIDE))
                    .child(page("settings.support.bug", "Report a Bug…", pipeline::REPORT_BUG))
                    .child(page("settings.support.security", "Security Policy", pipeline::SECURITY_POLICY))
                    .child(
                        Button::new("settings.support.bundle")
                            .outline()
                            .label(if self.is_saving_bundle { "Saving…" } else { "Save Diagnostic Bundle…" })
                            .loading(self.is_saving_bundle)
                            .disabled(self.is_saving_bundle)
                            .on_click(cx.listener(|this, _, _, cx| this.save_bundle(cx))),
                    ),
            )
    }

    fn privacy_section(&self) -> FormSection {
        let kept = if cfg!(target_os = "macos") {
            "stay in this Mac's App Group folder (mode 0600, protected at rest by FileVault)"
        } else if cfg!(unix) {
            "stay in Vani Apply's own folder on this computer (mode 0600)"
        } else {
            "stay in Vani Apply's own folder on this computer"
        };
        FormSection::new("settings.privacy", "Privacy & Legal")
            .footer(format!(
                "Saved answers (bank.json), diagnostic fill reports (fill-reports.jsonl) and the activity log \
                 (activity.jsonl) {kept}. Network traffic comes from the job-listing fetches you configure, from a \
                 listing crawl you start in the browser extension, and from AI features you invoke (drafting with your \
                 configured LLM provider, decision triage, and Claude Code, Antigravity or Manvi form review). Fill \
                 does not submit a form; a page is submitted only when you turn on \u{201C}Allow submit on this \
                 page\u{201D} and press Submit this page."
            ))
            .child(labeled_row(
                "Privacy Policy",
                Link::new("settings.privacy.policy").child("PRIVACY.md on GitHub").on_click(|_, _, cx| {
                    external::open(PRIVACY_POLICY_URL, cx);
                }),
            ))
            .child(value_row("settings.privacy.version", "Disclosure version", DISCLOSURE_VERSION))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        PaneScroll::new("settings")
            .column(pane_column_of(860.).gap_4())
            .child(heading("settings.title", "Settings", 1).font_title2())
            .child(self.self_id_section(cx))
            .child(self.sites_section(cx))
            .child(self.vani_section(cx))
            .child(self.guided_section(cx))
            .child(self.models.clone())
            .child(self.motivation_section(cx))
            .child(self.exclusions_section(cx))
            .child(self.agent_section(cx))
            .child(self.bank_section(cx))
            .child(self.support_section(cx))
            .child(self.privacy_section())
    }
}

/// Asks before the bank is replaced by a checked file.
fn confirm_import(app: Entity<AppModel>, pending: PendingImport, cx: &mut App) {
    let current = pending.current_answer_count;
    let title = format!("Replace {}?", counted(current, "saved answer"));
    let message = import_message(&pending);
    let action: Action = Rc::new(move |cx| {
        let importing = app.update(cx, |app, cx| app.commit_import(pending.clone(), cx));
        run_app(cx, async move |_| {
            importing.await;
        })
    });
    let feedback = cx.global::<AppModels>().feedback.clone();
    feedback.update(cx, |f, cx| {
        f.confirm(title, message, "Replace Bank", action, cx)
    });
}

fn import_message(pending: &PendingImport) -> String {
    let current = pending.current_answer_count;
    let mut message = format!(
        "“{}” has {} and will replace your {current} current {}.",
        pending.file_name,
        counted(pending.incoming_answer_count, "answer"),
        if current == 1 { "answer" } else { "answers" },
    );
    match pending.dropped_secret_count {
        0 => {}
        1 => message.push_str(" 1 secret-looking entry will be dropped."),
        n => message.push_str(&format!(" {n} secret-looking entries will be dropped.")),
    }
    message.push_str(
        " A backup of your current bank will be saved automatically so you can restore it.",
    );
    message
}

/// The path as it may be shown: a demo's has no owner's name in it.
fn shown(path: &str) -> String {
    DemoMode::shown(path, demo_mode::root(), &home_directory().to_string_lossy())
}

/// Where Vani keeps its config when no path is given, from the home folder.
fn default_folder() -> String {
    let config = PathBuf::from(vani_process::default_config_path());
    let folder = config.parent().unwrap_or(Path::new("")).to_path_buf();
    match folder.strip_prefix(home_directory()) {
        Ok(rest) => Path::new("~").join(rest).display().to_string(),
        Err(_) => shown(&folder.to_string_lossy()),
    }
}

/// Runs of whitespace as one space, which is how Vani measures and compares.
fn collapsed(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cap(list: ExclusionListsField, saved: &Exclusions) -> i64 {
    if list == ExclusionListsField::Descriptions {
        saved.max_descriptions
    } else {
        saved.max_entries
    }
}

/// How one exclusion list is spoken of.
struct ExclusionWords {
    id: &'static str,
    label: &'static str,
    prompt: &'static str,
    help: &'static str,
}

fn words(list: ExclusionListsField) -> ExclusionWords {
    let (id, label, prompt, help) = match list {
        ExclusionListsField::Titles => (
            "titles",
            "Title words",
            "intern",
            "Drops a role whose title contains one, as whole words: \u{201C}intern\u{201D} does not match \
             \u{201C}Internal\u{201D} or \u{201C}Internship\u{201D}, so list each form.",
        ),
        ExclusionListsField::TitleUnless => (
            "title_unless",
            "Keep titles with",
            "internal tools",
            "Keeps a title a title word matched when it also contains one of these. Needs at least one title word.",
        ),
        ExclusionListsField::Companies => (
            "companies",
            "Companies",
            "Exact company name",
            "Drops a role at a company with exactly this name, ignoring case.",
        ),
        ExclusionListsField::Locations => (
            "locations",
            "Locations",
            "China",
            "Drops a role only when every place it lists is one of these; a role also open somewhere else is kept. \
             \u{201C}remote\u{201D} drops roles that are only remote; a US state matches by code or name.",
        ),
        ExclusionListsField::OnlyLocations => (
            "only_locations",
            "Only locations",
            "United States",
            "When set, keeps a role only if some place it lists is one of these. A role that names no place is kept.",
        ),
        ExclusionListsField::Descriptions => (
            "descriptions",
            "Description phrases",
            "security clearance",
            "Drops a role whose description contains one. The ledger records only that a phrase matched, never which.",
        ),
    };
    ExclusionWords {
        id,
        label,
        prompt,
        help,
    }
}

#[cfg(test)]
mod tests;
