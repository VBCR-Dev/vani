//! Ports the list half of `JobsView.swift` (its toolbar, filters, saved searches and rows). The detail half is
//! `job_detail`; the pieces both use are in `jobs_pieces`.
//!
//! Its action errors come up through `FeedbackCoordinator`, as every pane's do, so the Swift view's own alert for a
//! model without one has no counterpart.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, ElementExt as _, Icon, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity,
    FocusHandle, Focusable as _, Global, InteractiveElement as _, IntoElement, KeyDownEvent,
    Keystroke, ListAlignment, ListOffset, ListState, Modifiers, MouseButton, ParentElement as _,
    Pixels, Render, Role, SharedString, Size, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, list, px,
};
use serde_json::json;
use time::OffsetDateTime;
use vani_kit::app_group::home_directory;
use vani_kit::job_list_presentation::{self, JobScore};
use vani_kit::jobs::{
    self, DuplicateBadgeKind, Job, JobFilter, JobFreshSource, JobMark, JobPay, JobReasonKind,
    JobSort, JobStage, JobView, JobsAlreadyExported, JobsClient, JobsExport,
    JobsExportRepeatPrompt, JobsExportScope, JobsPage, PlacePickerRow,
};
use vani_kit::pipeline::{local_date_time, local_offset};
use vani_kit::resume_studio_words;
use vani_kit::retriage;
use vani_kit::retriage_batch::{self, RetriageBatchClient, RetriageBatchPresentationTopPrompt};
use vani_kit::source_attribution;
use vani_kit::user_facing_error::UserFacingError;
use vani_kit::watchlist::WatchlistEntry;

use crate::AppModels;
use crate::accessibility_controls::{AccessibleIconButton, AccessibleSpinner, Disclosure, heading};
use crate::external;
use crate::feedback_coordinator::{FeedbackAlertItem, InlineErrorBanner};
use crate::insights_view::InsightsPanel;
use crate::job_detail::JobDetail;
use crate::jobs_model::{ExportMenuChoice, ExportPanels, JobsModel, OnScreenExport, export_jobs};
use crate::jobs_pieces::{
    BackToTopButton, Chip, CompanyAvatar, JobBadge, ScoreBadge, StatePill, TriageNowButton,
    batch_tone, copy_job_details_to_pasteboard, fit_tone, helped,
};
use crate::model_work::{Action, Completion, Ending, SettingsWriter, blocking, run_app};
use crate::responsive_layout::wrap_layout;
use crate::retriage_batch_views::{RetriageBatchBanner, RetriageBatchConfirmSheet};
use crate::vani_chrome::{Chrome as _, SemanticTone, TextStyles as _, divider, one_line};
use crate::window_key_monitor::{WindowKeyDownMonitor, WindowKeyFocus, shortcut_text};

/// Off by default: duplicates are noted on their rows, not removed.
pub const HIDE_DUPLICATES_KEY: &str = "jobs.hidePossibleDuplicates";

// MARK: - Hide possible duplicates

/// The setting every part of the pane shares. Read from the preferences once, off the UI thread.
struct HideDuplicates {
    on: Option<bool>,
    writer: Rc<SettingsWriter>,
}

impl Global for HideDuplicates {}

/// Whether rows that look like another one are left out of the list.
pub fn hide_duplicates(cx: &App) -> bool {
    cx.try_global::<HideDuplicates>()
        .and_then(|h| h.on)
        .unwrap_or(false)
}

pub fn set_hide_duplicates(on: bool, cx: &mut App) {
    let writer = hide_duplicates_writer(cx);
    writer.set(HIDE_DUPLICATES_KEY, Some(json!(on)), cx);
    cx.set_global(HideDuplicates {
        on: Some(on),
        writer,
    });
}

fn hide_duplicates_writer(cx: &App) -> Rc<SettingsWriter> {
    match cx.try_global::<HideDuplicates>() {
        Some(h) => Rc::clone(&h.writer),
        None => Rc::new(SettingsWriter::new(
            cx.global::<AppModels>().app.read(cx).preferences().clone(),
        )),
    }
}

fn read_hide_duplicates(cx: &mut App) {
    if cx.has_global::<HideDuplicates>() {
        return;
    }
    let writer = hide_duplicates_writer(cx);
    cx.set_global(HideDuplicates { on: None, writer });
    let preferences = cx.global::<AppModels>().app.read(cx).preferences().clone();
    let read = blocking(cx, move || preferences.bool(HIDE_DUPLICATES_KEY));
    cx.spawn(async move |cx| {
        let kept = read.await.unwrap_or(false);
        cx.update(|cx| {
            // The owner may have set it meanwhile.
            if cx.global::<HideDuplicates>().on.is_none() {
                cx.global_mut::<HideDuplicates>().on = Some(kept);
            }
        });
    })
    .detach();
}

// MARK: - The keys of the pane

/// The top-triage key while the Jobs list is key, and a text field is not. Select All stays in the search field, the
/// note and any other editor; a sheet (the cost confirmation) keeps the key too. A held key counts once
/// (`WindowKeyDownMonitor`).
pub struct TopTriageKey;

impl TopTriageKey {
    pub fn should_offer(key: &Keystroke, focus: WindowKeyFocus) -> bool {
        !focus.text_editing && !focus.sheet && is_secondary(key, "a")
    }
}

fn is_secondary(key: &Keystroke, letter: &str) -> bool {
    key.modifiers.number_of_modifiers() == 1
        && (if cfg!(target_os = "macos") {
            key.modifiers.platform
        } else {
            key.modifiers.control
        })
        && key.key.eq_ignore_ascii_case(letter)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobsKey {
    TopTriage,
    Insights,
    Refresh,
}

impl JobsKey {
    fn of(key: &Keystroke, focus: WindowKeyFocus) -> Option<Self> {
        if TopTriageKey::should_offer(key, focus) {
            return Some(Self::TopTriage);
        }
        [(Self::Insights, "i"), (Self::Refresh, "r")]
            .into_iter()
            .find(|(_, letter)| !focus.sheet && is_secondary(key, letter))
            .map(|(action, _)| action)
    }
}

// MARK: - JobsView

/// The rows as they are drawn, made once for each page and each change of Hide possible duplicates.
#[derive(Default)]
struct Rows {
    made_for: Option<(u64, bool)>,
    jobs: Vec<Arc<Job>>,
    /// The job boards' notices for these rows.
    notes: Vec<String>,
}

impl Rows {
    fn index_of(&self, key: &str) -> Option<usize> {
        self.jobs.iter().position(|j| j.key == key)
    }
}

/// What a right click was on.
enum MenuTarget {
    Row(String),
    /// Below the rows.
    Nothing,
}

/// Browse the roles Vani retrieved, and keep the ones that matter: Save, mark Applied, Hide, and a private note.
/// Posting text is board content, so it is shown verbatim (never as Markdown) and only http(s) links open.
pub struct JobsView {
    models: AppModels,
    search: Entity<InputState>,
    /// The list of what was typed last, waiting for the typing to stop.
    typing: Option<Task<()>>,
    location: Entity<LocationPopover>,
    location_open: bool,
    detail: Entity<JobDetail>,
    insights: Option<Entity<InsightsPanel>>,
    batch_banner: Entity<RetriageBatchBanner>,
    rows: Rows,
    list: ListState,
    list_focus: FocusHandle,
    /// The row the arrow keys move from, and the one a Shift selection grows from.
    cursor: Option<String>,
    anchor: Option<String>,
    menu_target: Rc<Cell<Option<MenuTarget>>>,
    asking_top_triage: bool,
    pane_size: Size<Pixels>,
    /// The width the rows were last given: a new one makes the list forget how tall its rows are.
    list_width: Pixels,
    _keys: WindowKeyDownMonitor,
    _subscriptions: Vec<Subscription>,
}

const SEARCH_PROMPT: &str = "Title, company, location or note";
const TYPING_PAUSE: Duration = Duration::from_millis(250);
/// About what a row takes, for the scrollbar until the row was drawn.
const ROW_HEIGHT: f32 = 92.;

impl JobsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let models = cx.global::<AppModels>().clone();
        read_hide_duplicates(cx);
        let jobs = models.jobs.clone();
        let query = jobs.read(cx).query().to_owned();
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(SEARCH_PROMPT)
                .default_value(query)
        });
        let keys = {
            let this = cx.weak_entity();
            WindowKeyDownMonitor::new(window, cx, JobsKey::of, move |key, window, cx| {
                // A view that is gone has no keys.
                let _ = this.update(cx, |this, cx| this.press(key, window, cx));
            })
        };
        let subscriptions = vec![
            cx.observe_in(&jobs, window, |this, _, window, cx| this.sync(window, cx)),
            cx.observe(&models.pipeline, |_, _, cx| cx.notify()),
            cx.observe_global_in::<HideDuplicates>(window, |this, window, cx| {
                this.sync(window, cx)
            }),
            cx.subscribe_in(&search, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.typed(cx);
                }
            }),
            // The cost of a batch, asked before anything is spent. `JobDetail` asks about the cost of one role.
            RetriageBatchConfirmSheet::present(window, cx),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.models
                        .jobs
                        .update(cx, JobsModel::reload_after_activation);
                }
            }),
        ];
        let mut this = Self {
            search,
            typing: None,
            location: cx.new(|cx| LocationPopover::new(jobs.clone(), window, cx)),
            location_open: false,
            detail: cx.new(|cx| JobDetail::new(window, cx)),
            insights: None,
            batch_banner: cx.new(|cx| RetriageBatchBanner::new(window, cx)),
            rows: Rows::default(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            list_focus: cx.focus_handle().tab_stop(true),
            cursor: None,
            anchor: None,
            menu_target: Rc::default(),
            asking_top_triage: false,
            pane_size: Size::default(),
            list_width: px(0.),
            models,
            _keys: keys,
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        // The initial load. Coming back to the pane reads again too.
        drop(jobs.update(cx, |m, cx| m.refresh(false, cx)));
        this
    }

    fn jobs<'a>(&self, cx: &'a App) -> &'a JobsModel {
        self.models.jobs.read(cx)
    }

    /// Follows the model: its rows, its search text, and what it asks the owner.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_rows(cx);
        if self.jobs(cx).query() != self.search.read(cx).value().as_ref() {
            let query = self.jobs(cx).query().to_owned();
            self.search
                .update(cx, |s, cx| s.set_value(query, window, cx));
            self.list_for_query(cx);
        }
        let shows_insights = self.jobs(cx).show_insights();
        if !shows_insights {
            self.insights = None;
        } else if self.insights.is_none() {
            self.insights = Some(cx.new(|cx| InsightsPanel::new(window, cx)));
            self.fit_insights(cx);
        }
        self.say_exported(cx);
        cx.notify();
    }

    fn sync_rows(&mut self, cx: &mut Context<Self>) {
        let hide = hide_duplicates(cx);
        let jobs = self.models.jobs.read(cx);
        let made_for = Some((jobs.page_index_revision(), hide));
        if self.rows.made_for == made_for {
            return;
        }
        let index = Arc::clone(jobs.page_index());
        let selection = jobs.selection().map(str::to_owned);
        let rows: Vec<Arc<Job>> = if hide {
            index.without_possible_duplicates.clone()
        } else {
            index
                .all_keys
                .iter()
                .filter_map(|k| index.by_key.get(k).cloned())
                .collect()
        };
        let notes = source_attribution::deduplicated_notes(rows.iter().map(Arc::as_ref));
        let old = std::mem::replace(
            &mut self.rows,
            Rows {
                made_for,
                jobs: rows,
                notes,
            },
        );
        if old
            .jobs
            .iter()
            .map(|j| &j.key)
            .eq(self.rows.jobs.iter().map(|j| &j.key))
        {
            self.list.remeasure();
        } else {
            // The row at the top stays at the top when it is still listed.
            let top = self.list.logical_scroll_top();
            let kept = old
                .jobs
                .get(top.item_ix)
                .and_then(|j| self.rows.index_of(&j.key))
                .filter(|_| top.item_ix > 0);
            self.list
                .reset_with_uniform_height(self.rows.jobs.len(), px(ROW_HEIGHT));
            if let Some(item_ix) = kept {
                self.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: top.offset_in_item,
                });
            }
        }
        // A reload rebuilds the list; keep the selected role in view.
        if let Some(ix) = selection.and_then(|key| self.rows.index_of(&key)) {
            self.list.scroll_to_reveal_item(ix);
        }
    }

    // MARK: Search

    fn typed(&mut self, cx: &mut Context<Self>) {
        let text = self.search.read(cx).value();
        if self.jobs(cx).query() == text.as_ref() {
            return;
        }
        self.models.jobs.update(cx, |m, cx| m.set_query(&text, cx));
        self.list_for_query(cx);
    }

    /// Lists for the search text once the typing paused; at once for an empty one.
    fn list_for_query(&mut self, cx: &mut Context<Self>) {
        let pause = (!self.jobs(cx).query().is_empty()).then_some(TYPING_PAUSE);
        let jobs = self.models.jobs.downgrade();
        self.typing = Some(cx.spawn(async move |_, cx| {
            if let Some(pause) = pause {
                cx.background_executor().timer(pause).await;
            }
            let _ = jobs.update(cx, |m, cx| drop(m.refresh(false, cx)));
        }));
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.typed(cx);
    }

    // MARK: Keys and selection

    fn press(&mut self, key: JobsKey, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            JobsKey::TopTriage => self.ask_top_triage(window, cx),
            JobsKey::Insights => self.toggle_insights(cx),
            JobsKey::Refresh => self.models.jobs.update(cx, JobsModel::reload),
        }
    }

    fn toggle_insights(&mut self, cx: &mut Context<Self>) {
        self.models
            .jobs
            .update(cx, |m, cx| m.set_show_insights(!m.show_insights(), cx));
    }

    fn select(&mut self, keys: BTreeSet<String>, cx: &mut Context<Self>) {
        self.models
            .jobs
            .update(cx, |m, cx| m.set_selected_keys(keys, cx));
    }

    /// A click selects the row, a click with Cmd (Ctrl elsewhere) adds or drops it, one with Shift selects up to it.
    fn click_row(&mut self, key: &str, modifiers: Modifiers, cx: &mut Context<Self>) {
        if modifiers.shift {
            if let Some(ix) = self.rows.index_of(key) {
                self.extend_to(ix, cx);
            }
            return;
        }
        let mut keys = BTreeSet::from([key.to_owned()]);
        if modifiers.secondary(cx) {
            let selected = self.jobs(cx).selected_keys();
            keys = if selected.contains(key) {
                selected - &keys
            } else {
                selected | &keys
            };
        }
        self.cursor = Some(key.to_owned());
        self.anchor = Some(key.to_owned());
        self.select(keys, cx);
    }

    /// Selects from the anchor to this row.
    fn extend_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        let anchor = self
            .anchor
            .clone()
            .or_else(|| self.jobs(cx).selection().map(str::to_owned));
        let from = anchor
            .as_deref()
            .and_then(|key| self.rows.index_of(key))
            .unwrap_or(ix);
        self.anchor = self.rows.jobs.get(from).map(|j| j.key.clone());
        self.cursor = self.rows.jobs.get(ix).map(|j| j.key.clone());
        let keys = self.rows.jobs[from.min(ix)..=from.max(ix)]
            .iter()
            .map(|j| j.key.clone())
            .collect();
        self.select(keys, cx);
    }

    fn list_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let Some(last) = self.rows.jobs.len().checked_sub(1) else {
            return;
        };
        if modifiers.number_of_modifiers() > u8::from(modifiers.shift) {
            return;
        }
        // One role opened from elsewhere (Insights, a role that took a hidden one's place) is where the keys go on.
        let selection = self.jobs(cx).selection().map(str::to_owned);
        let at = selection
            .or_else(|| self.cursor.clone())
            .and_then(|key| self.rows.index_of(&key));
        let page =
            (f32::from(self.list.viewport_bounds().size.height) / ROW_HEIGHT).max(1.) as usize;
        let to = match (event.keystroke.key.as_str(), at) {
            ("home", _) => 0,
            ("end", _) => last,
            ("up" | "down" | "pageup" | "pagedown", None) => 0,
            ("up", Some(at)) => at.saturating_sub(1),
            ("down", Some(at)) => (at + 1).min(last),
            ("pageup", Some(at)) => at.saturating_sub(page),
            ("pagedown", Some(at)) => (at + page).min(last),
            _ => return,
        };
        cx.stop_propagation();
        if modifiers.shift {
            self.extend_to(to, cx);
        } else {
            let key = self.rows.jobs[to].key.clone();
            self.click_row(&key, Modifiers::default(), cx);
        }
        self.list.scroll_to_reveal_item(to);
        cx.notify();
    }

    // MARK: Questions

    /// The rows the top-triage key and the Triage menu act on: the list as it is drawn.
    fn top_triage_prompt(&self) -> RetriageBatchPresentationTopPrompt {
        retriage_batch::top_prompt(self.rows.jobs.len())
    }

    fn select_top(&mut self, count: usize, cx: &mut Context<Self>) {
        let shown: Vec<Job> = self
            .rows
            .jobs
            .iter()
            .take(RetriageBatchClient::MAX_KEYS)
            .map(|j| Job::clone(j))
            .collect();
        self.models
            .jobs
            .update(cx, |m, cx| m.select_top_for_triage(count, &shown, cx));
    }

    /// Asks which slice of the top of the list to re-triage. It is not the system's Select All.
    fn ask_top_triage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.top_triage_prompt();
        if prompt.choices.is_empty() || self.asking_top_triage {
            return;
        }
        self.asking_top_triage = true;
        let choices = prompt
            .choices
            .into_iter()
            .map(|c| (format!("jobs.triage.top.{}", c.count), c.label, c.count));
        let question = Question {
            id: "jobs.triage.top",
            title: prompt.title,
            message: prompt.message,
            choices: choices.collect(),
            primary: None,
        };
        let answer = question.ask(window, cx);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.asking_top_triage = false;
                if let Some(count) = answer {
                    this.select_top(count, cx);
                }
            });
        })
        .detach();
    }

    /// An export ended: say what the file holds, and offer to show it.
    fn say_exported(&mut self, cx: &mut Context<Self>) {
        let Some((path, summary)) = self.jobs(cx).exported().cloned() else {
            return;
        };
        self.models.jobs.update(cx, JobsModel::clear_exported);
        let reveal: Action = Rc::new(move |cx| {
            external::reveal(std::slice::from_ref(&path), cx);
            Completion::ready(())
        });
        let mut item = FeedbackAlertItem::new(summary);
        item.title = "Exported to Excel".into();
        item.retry_label = SHOW_IN_FILES.into();
        item.on_retry = Some(reveal);
        self.models
            .feedback
            .update(cx, |f, cx| f.present_alert(item, cx));
    }

    // MARK: Toolbar

    fn toolbar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let shortcut = |keys: &str| shortcut_text(keys, cx);
        let (insights_help, refresh_help) = (
            format!(
                "Charts over the roles in this list ({})",
                shortcut("secondary-i")
            ),
            format!("Reload the list ({})", shortcut("secondary-r")),
        );
        let shows_insights = self.jobs(cx).show_insights();
        h_flex()
            .id("jobs.toolbar")
            .role(Role::Toolbar)
            .aria_label("Jobs")
            .flex_shrink_0()
            .w_full()
            .flex_wrap()
            .gap(px(6.))
            .px_3()
            .pt_2()
            .child(
                div().flex_1().min_w(px(200.)).child(
                    Input::new(&self.search)
                        .id("jobs.search")
                        .small()
                        .prefix(
                            Icon::new(IconName::Search)
                                .small()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .aria_label("Search jobs")
                        .cleanable(true),
                ),
            )
            .child(self.sort_menu(cx))
            .child(self.filter_menu(cx))
            .child(self.location_menu(cx))
            .child(self.export_menu(window, cx))
            .child(self.triage_top_menu(window, cx))
            .child(
                AccessibleIconButton::new("jobs.insights", "Insights", IconName::ChartScatter)
                    .help(insights_help)
                    .selected(shows_insights)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_insights(cx))),
            )
            .child(
                AccessibleIconButton::new("jobs.refresh", "Refresh", IconName::RefreshCw)
                    .help(refresh_help)
                    .on_click(
                        cx.listener(|this, _, _, cx| {
                            this.models.jobs.update(cx, JobsModel::reload)
                        }),
                    ),
            )
    }

    fn sort_menu(&self, cx: &App) -> impl IntoElement + use<> {
        let jobs = self.models.jobs.clone();
        // The title stays "Sort": the active order is spelled out in words above the list, and in this tooltip.
        toolbar_button("jobs.sort", "Sort", IconName::ArrowUpDown)
            .tooltip(format!("Sort: {}", self.jobs(cx).sort().title()))
            .dropdown_menu(move |menu, _, cx| {
                let (view, sort) = {
                    let jobs = jobs.read(cx);
                    (jobs.view(), jobs.sort())
                };
                JobSort::options(view).iter().fold(menu, |menu, s| {
                    let (s, jobs) = (*s, jobs.clone());
                    menu.item(
                        PopupMenuItem::new(s.title())
                            .checked(s == sort)
                            .on_click(move |_, _, cx| jobs.update(cx, |m, cx| m.set_sort(s, cx))),
                    )
                })
            })
    }

    /// Filters on triage readings, age and closed roles. Each is a `vani jobs` flag; the view counts ignore them,
    /// the list and Insights do not.
    fn filter_menu(&self, cx: &App) -> impl IntoElement + use<> {
        let jobs = self.models.jobs.clone();
        let filter = self.jobs(cx).filter();
        let (title, help) = if filter.is_empty() {
            (
                "Filter".to_owned(),
                "Filter by fit, work mode, sponsorship, pay, seniority, relevance or age"
                    .to_owned(),
            )
        } else {
            (
                format!("Filter ({})", filter.active_count()),
                format!("{} filters on", filter.active_count()),
            )
        };
        toolbar_button("jobs.filter_button", title, IconName::ListFilter)
            .when(!filter.is_empty(), |b| b.text_color(cx.theme().primary))
            .tooltip(help)
            .dropdown_menu(move |menu, window, cx| filter_items(menu, &jobs, window, cx))
    }

    /// Country, state, area and remote, in one searchable popover. Export writes the countries ticked here.
    fn location_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let filter = self.jobs(cx).filter();
        let count = location_count(filter);
        let title = if count == 0 {
            "Location".to_owned()
        } else {
            format!("Location ({count})")
        };
        let button =
            toolbar_button("jobs.location", title, IconName::MapPin).tooltip(location_help(filter));
        let (content, this) = (self.location.clone(), cx.weak_entity());
        Popover::new("jobs.location.popover")
            .open(self.location_open)
            .track_focus(&self.location.read(cx).search.focus_handle(cx))
            .on_open_change(move |open, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.location_open = *open;
                    if !open {
                        this.location.update(cx, |l, cx| l.clear_search(window, cx));
                    }
                    cx.notify();
                });
            })
            .trigger(button)
            .content(move |_, _, _| content.clone())
    }

    /// Save roles to an Excel workbook: the first 100, 250, … of the list as it is sorted and filtered, all of it
    /// when it is no longer than the largest size, or the selected roles.
    fn export_menu(&self, window: &Window, cx: &App) -> AnyElement {
        let jobs = self.jobs(cx);
        // Names the countries this export will write, so the menu says what the file holds.
        let names = jobs.filter().export_country_names();
        let mut help =
            "Save roles from this list, in its order and with its filters, to an Excel workbook"
                .to_owned();
        if !names.is_empty() {
            help += &format!(". Includes {}.", listed_places(&names));
        }
        let button = toolbar_button("jobs.export", "Export", IconName::Sheet).tooltip(help);
        if jobs.exporting() || jobs.page().is_none() {
            return button.disabled(true).into_any_element();
        }
        let (model, window) = (self.models.jobs.clone(), window.window_handle());
        button
            .dropdown_menu(move |menu, _, cx| export_items(menu, &model, window, cx))
            .into_any_element()
    }

    /// Re-triage the first 100, 250, 500 or 1000 roles of the list. The top-triage key asks the same question.
    fn triage_top_menu(&self, _: &Window, cx: &Context<Self>) -> AnyElement {
        let choices = self.top_triage_prompt().choices;
        let button = toolbar_button("triage.top", "Triage", IconName::Sparkles).tooltip(format!(
            "Re-triage the first of these many roles in this list, in its current order ({})",
            shortcut_text("secondary-a", cx)
        ));
        if choices.is_empty() {
            return button.disabled(true).into_any_element();
        }
        let this = cx.weak_entity();
        button
            .dropdown_menu(move |menu, _, cx| {
                // The list may have changed since this button was drawn.
                let choices = this
                    .update(cx, |this, _| this.top_triage_prompt().choices)
                    .unwrap_or_default();
                choices.into_iter().fold(menu, |menu, choice| {
                    let this = this.clone();
                    menu.item(PopupMenuItem::new(choice.label).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.select_top(choice.count, cx));
                    }))
                })
            })
            .into_any_element()
    }

    // MARK: Above the list

    /// New / Saved / Applied / Hidden / All with a count beside each. An empty view is dimmed, and a count vani did
    /// not send is left off rather than shown as 0.
    fn view_switcher(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let compact = self.pane_size.width < px(SWITCHER_WIDTH);
        h_flex().w_full().flex_shrink_0().px_3().py_2().child(
            div()
                .id("jobs.view_scroll")
                .min_w_0()
                .overflow_x_scroll()
                .child(
                    h_flex()
                        .id("jobs.view_picker")
                        .test_support()
                        .role(Role::TabList)
                        .aria_label("View")
                        .flex_shrink_0()
                        .gap(px(2.))
                        .p(px(2.))
                        .rounded_full()
                        .bg(cx.theme().tab_bar_segmented)
                        .children(JobView::ALL_CASES.map(|view| self.tab(view, compact, cx))),
                ),
        )
    }

    fn tab(&self, view: JobView, compact: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let jobs = self.jobs(cx);
        let selected = jobs.view() == view;
        let n = job_list_presentation::count(jobs.page(), view);
        let title = view.title();
        let help = match n {
            _ if !view.is_ranked() => format!(
                "{}: read from the boards, not yet triaged, so unranked and not mixed into the other views",
                view.label(n)
            ),
            Some(n) => format!("{title}: {n} {}", if n == 1 { "role" } else { "roles" }),
            None => title.to_owned(),
        };
        let theme = cx.theme();
        let color = if selected {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let content = h_flex()
            .gap(px(if compact { 4. } else { 5. }))
            .text_color(color)
            .when(n == Some(0) && !selected, |this| this.opacity(0.75))
            .when(!compact, |this| {
                this.child(Icon::new(JobBadge::symbol_for_view(view)).with_size(px(13.)))
            })
            .child(div().whitespace_nowrap().child(title))
            .children(n.map(|n| {
                let fill = if selected {
                    SemanticTone::Accent
                } else {
                    SemanticTone::Neutral
                };
                div()
                    .px(px(if compact { 4. } else { 5. }))
                    .rounded_full()
                    .bg(fill.surface_fill(cx))
                    .font_caption2()
                    .font_medium()
                    .child(formatted(n))
            }));
        Button::new(SharedString::from(format!(
            "jobs.view.{}",
            view.raw_value()
        )))
        .ghost()
        .small()
        .rounded_full()
        .role(Role::Tab)
        .accessibility_label(view.label(n))
        .aria_selected(selected)
        .px(px(if compact { 7. } else { 10. }))
        .when(selected, |b| b.bg(theme.tab_active).shadow_xs())
        .child(content)
        .tooltip(help)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.models.jobs.update(cx, |m, cx| m.set_view(view, cx))
        }))
    }

    fn impressions_banner(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let jobs = self.jobs(cx);
        let message = jobs.impressions_error()?;
        let error = jobs
            .impressions_user_error()
            .cloned()
            .unwrap_or_else(|| UserFacingError::new(message, None, true, None));
        let (retry, dismiss) = (self.models.jobs.clone(), self.models.jobs.clone());
        Some(
            div().flex_shrink_0().px_3().py(px(6.)).child(
                InlineErrorBanner::new("jobs.impressionsError", error)
                    .on_retry(move |_, _, cx| {
                        drop(retry.update(cx, |m, cx| m.retry_impressions(cx)))
                    })
                    .on_dismiss(move |_, _, cx| {
                        dismiss.update(cx, JobsModel::dismiss_impressions_error)
                    }),
            ),
        )
    }

    /// The boards Vani searches (`vani watchlist list --json`), including pages saved from the browser extension.
    /// Closed until opened; a failed read shows its reason, not an empty list. A page board's URL came from a browser
    /// page, so only an https one gets an Open button.
    fn saved_searches(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let jobs = self.jobs(cx);
        let open = jobs.show_searches();
        let title = if open && jobs.searches_error().is_none() && !jobs.searches_loading() {
            format!("Saved searches ({})", jobs.searches().len())
        } else {
            "Saved searches".to_owned()
        };
        let model = self.models.jobs.clone();
        v_flex()
            .flex_shrink_0()
            .w_full()
            .child(
                div().px_3().py(px(6.)).child(
                    Disclosure::new("jobs.saved_searches", title, open, move |_, _, cx| {
                        model.update(cx, |m, cx| m.set_show_searches(!m.show_searches(), cx));
                    })
                    .when(open, |this| this.child(self.saved_searches_content(cx))),
                ),
            )
            .child(divider(cx))
    }

    fn saved_searches_content(&self, cx: &Context<Self>) -> AnyElement {
        let jobs = self.jobs(cx);
        if let Some(message) = jobs.searches_error() {
            return h_flex()
                .gap(px(6.))
                .child(warning_icon(cx))
                .child(
                    Label::new(format!("Couldn't read the saved searches: {message}"))
                        .id("jobs.saved_searches.error")
                        .flex_1()
                        .min_w_0()
                        .font_callout()
                        .text_secondary(cx)
                        .selectable(true),
                )
                .child(
                    Button::new("jobs.saved_searches.retry")
                        .outline()
                        .small()
                        .label("Retry")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.models.jobs.update(cx, JobsModel::reload_searches)
                        })),
                )
                .into_any_element();
        }
        if jobs.searches().is_empty() {
            if jobs.searches_loading() {
                return AccessibleSpinner::new(
                    "jobs.saved_searches.loading",
                    "Loading saved searches",
                )
                .into_any_element();
            }
            let app = self.models.app.clone();
            return h_flex()
                .gap_2()
                .child(
                    Label::new(
                        "Nothing saved yet. Add a board in guided setup, save a listing page from the browser extension, or run “vani watchlist add”.",
                    )
                    .id("jobs.saved_searches.empty")
                    .flex_1()
                    .min_w_0()
                    .font_callout()
                    .text_secondary(cx),
                )
                .child(
                    Button::new("jobs.saved_searches.setup")
                        .outline()
                        .small()
                        .label("Start guided setup")
                        .on_click(move |_, _, cx| {
                            app.update(cx, |app, cx| app.open_onboarding_wizard(Some(0), cx));
                        }),
                )
                .into_any_element();
        }
        let rows: Vec<_> = jobs
            .searches()
            .iter()
            .enumerate()
            .map(|(ix, s)| saved_search_row(ix, s, cx))
            .collect();
        div()
            .id("jobs.saved_searches.list")
            .max_h(px(140.))
            .overflow_y_scrollbar()
            .child(v_flex().w_full().gap_1().pr_3().children(rows))
            .into_any_element()
    }

    /// A row of chips, one for each active filter.
    fn active_filters(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let filter = self.jobs(cx).filter();
        if filter.is_empty() {
            return None;
        }
        let chips = filter_chips(filter).into_iter().map(|chip| {
            let id = format!("jobs.filter_chip.{}", chip.id);
            let (jobs, remove) = (self.models.jobs.clone(), chip.remove);
            h_flex()
                .flex_shrink_0()
                .gap(px(2.))
                .pl_2()
                .pr(px(2.))
                .rounded_full()
                .bg(SemanticTone::Neutral.surface_fill(cx))
                .font_caption()
                .whitespace_nowrap()
                .child(chip.label.clone())
                .child(
                    AccessibleIconButton::new(
                        SharedString::from(id),
                        format!("Remove filter: {}", chip.label),
                        IconName::X,
                    )
                    .hit_target(24.)
                    .on_click(move |_, _, cx| edit_filter(&jobs, |f| remove(f), cx)),
                )
        });
        Some(
            v_flex()
                .flex_shrink_0()
                .w_full()
                .child(
                    div()
                        .id("jobs.active_filters")
                        .test_support()
                        .w_full()
                        .overflow_x_scroll()
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .px_3()
                                .py(px(6.))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_caption()
                                        .text_secondary(cx)
                                        .child("Filters:"),
                                )
                                .children(chips)
                                .child(
                                    Button::new("jobs.clear_all_filters")
                                        .link()
                                        .small()
                                        .flex_shrink_0()
                                        .label("Clear All")
                                        .tooltip("Clear all active filters")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.models.jobs.update(cx, JobsModel::clear_filter);
                                        })),
                                ),
                        ),
                )
                .child(divider(cx)),
        )
    }

    // MARK: The list

    fn job_list(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let jobs = self.jobs(cx);
        let stale = jobs
            .last_good_load()
            .zip(jobs.error())
            .map(|(at, error)| self.stale_banner(at, error, cx));
        let page = jobs.page();
        let header = page
            .filter(|_| !jobs.jobs().is_empty())
            .map(|page| self.list_header(page, cx));
        let footer = page.map(|page| self.footer(page, cx));
        v_flex()
            .id("jobs.list")
            .test_support()
            .size_full()
            .min_w_0()
            .child(self.batch_banner.clone())
            .children(stale)
            .children(header)
            // Each state fills the column, so an empty tab keeps the list's height and the footer stays at the
            // bottom.
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.list_body(window, cx)),
            )
            .children(footer)
    }

    /// Shown over rows that a failed refresh left in place: they are from `read_at`, not current.
    fn stale_banner(
        &self,
        read_at: OffsetDateTime,
        error: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        h_flex()
            .id("jobs.stale")
            .test_support()
            .role(Role::Group)
            .aria_label("Couldn't refresh")
            .flex_shrink_0()
            .w_full()
            .items_start()
            .gap_2()
            .px_3()
            .py_2()
            .semantic_surface(SemanticTone::Warning, false, cx)
            .child(warning_icon(cx).mt(px(2.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        Label::new(format!(
                            "Couldn't refresh. These roles are from {} and may be out of date.",
                            local_time(read_at)
                        ))
                        .id("jobs.stale.title")
                        .font_callout()
                        .font_semibold(),
                    )
                    .child(
                        Label::new(prefix(error, 240))
                            .id("jobs.stale.error")
                            .font_caption()
                            .text_secondary(cx)
                            .line_clamp(3)
                            .selectable(true),
                    ),
            )
            .child(self.try_again("jobs.stale.retry", cx))
    }

    fn try_again(&self, id: &'static str, cx: &Context<Self>) -> Button {
        Button::new(id)
            .outline()
            .small()
            .label("Try Again")
            .on_click(cx.listener(|this, _, _, cx| this.models.jobs.update(cx, JobsModel::reload)))
    }

    /// What the list is ordered by, and the states that change what it holds: postings waiting for triage, a capped
    /// list, a run still writing.
    fn list_header(&self, page: &JobsPage, cx: &Context<Self>) -> impl IntoElement + use<> {
        let jobs = self.jobs(cx);
        // In the Awaiting triage view the list itself is the backlog: no pill for it.
        let pending = page
            .pending
            .as_ref()
            .filter(|_| jobs.view() != JobView::Pending);
        let triage =
            job_list_presentation::triage_banner(pending).zip(pending.map(|p| p.footer_help()));
        let cap = job_list_presentation::cap_notice(page.shown, page.total);
        let waiting = page.pending.as_ref().map_or(0, |p| p.total);
        let torn = page.torn == Some(true);
        let has_pills = triage.is_some() || cap.is_some() || torn || waiting > 0;
        let model = self.models.jobs.clone();
        let triage = triage.map(|(text, help)| {
            // A button, so the backlog is one click from the ranked views.
            Button::new("jobs.pending_pill")
                .ghost()
                .small()
                .p_0()
                .rounded_full()
                .max_w_full()
                .accessibility_label(text.clone())
                .child(StatePill::new(
                    IconName::Hourglass,
                    text,
                    SemanticTone::Warning,
                ))
                .tooltip(help)
                .on_click(move |_, _, cx| {
                    model.update(cx, |m, cx| m.set_view(JobView::Pending, cx))
                })
        });
        let cap = cap.map(|cap| {
            let help = format!(
                "The list is capped at {} roles; {} match. Search or filter to see the rest.",
                page.shown, page.total
            );
            helped(
                "jobs.cap_pill",
                help,
                StatePill::new(
                    IconName::Funnel,
                    format!("{cap} · search for more"),
                    SemanticTone::Info,
                ),
            )
        });
        let warning =
            job_list_presentation::insight_warning(page.insight.as_ref()).map(|warning| {
                // The same warning Insights shows.
                helped(
                    "jobs.insight_warning",
                    warning.clone(),
                    h_flex()
                        .items_start()
                        .gap(px(5.))
                        .child(warning_icon(cx))
                        .child(
                            Label::new(warning)
                                .id("text")
                                .flex_1()
                                .min_w_0()
                                .font_caption()
                                .line_clamp(2),
                        ),
                )
            });
        v_flex()
            .flex_shrink_0()
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .gap(px(6.))
                    .px_3()
                    .py_2()
                    .child(
                        Label::new(job_list_presentation::sort_caption(
                            jobs.sort(),
                            jobs.view(),
                        ))
                        .id("jobs.sort_caption")
                        .font_caption()
                        .text_secondary(cx),
                    )
                    .children(warning)
                    .when(has_pills, |this| {
                        this.child(
                            wrap_layout(6.)
                                .w_full()
                                .when(waiting > 0, |this| this.child(TriageNowButton { waiting }))
                                .children(triage)
                                .children(cap)
                                .when(torn, |this| {
                                    this.child(StatePill::new(
                                        IconName::RefreshCw,
                                        "A run is writing: refresh soon",
                                        SemanticTone::Warning,
                                    ))
                                }),
                        )
                    }),
            )
            .child(divider(cx))
    }

    fn list_body(&self, _: &Window, cx: &Context<Self>) -> AnyElement {
        let jobs = self.jobs(cx);
        let Some(page) = jobs.page() else {
            return match jobs.error() {
                Some(error) => {
                    Unavailable::new("jobs.failed", IconName::TriangleAlert, "Couldn't load jobs")
                        .line(error.to_owned())
                        .line("Check the Vani config and state folder in Settings.")
                        .action(self.try_again("jobs.failed.retry", cx))
                        .into_any_element()
                }
                None => v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(AccessibleSpinner::new("jobs.loading", "Loading jobs"))
                    .child(
                        div()
                            .font_callout()
                            .text_secondary(cx)
                            .child("Loading jobs…"),
                    )
                    .into_any_element(),
            };
        };
        if page.records == Some(0) {
            let ledger = page.ledger.as_deref().unwrap_or("the default location");
            return Unavailable::new("jobs.no_postings", IconName::FolderSearch, "No postings in this Vani state folder")
                .line(format!("The ledger at {ledger} is empty."))
                .line("If Vani runs with another state folder (VANI_STATE_DIR), choose it under Settings › Vani, or run “vani run-once” to retrieve roles here.")
                .into_any_element();
        }
        if jobs.jobs().is_empty() {
            return self.no_matches(page, cx);
        }
        if self.rows.jobs.is_empty() {
            return Unavailable::new("jobs.only_duplicates", IconName::Copy, "Only possible duplicates here")
                .line("Every role in this list may repeat another one, and “Hide possible duplicates” is on.")
                .action(
                    Button::new("jobs.show_duplicates")
                        .outline()
                        .small()
                        .label("Show Them")
                        .on_click(|_, _, cx| set_hide_duplicates(false, cx)),
                )
                .into_any_element();
        }
        self.rows_element(cx)
    }

    fn no_matches(&self, page: &JobsPage, cx: &Context<Self>) -> AnyElement {
        let jobs = self.jobs(cx);
        let (has_filter, has_query) = (!jobs.filter().is_empty(), !jobs.query().is_empty());
        let symbol = if has_filter || has_query {
            IconName::Search
        } else {
            JobBadge::symbol_for_view(jobs.view())
        };
        let waiting = page.pending.as_ref().map_or(0, |p| p.total);
        let small =
            |id: &'static str, label: &'static str| Button::new(id).outline().small().label(label);
        Unavailable::new("jobs.empty", symbol, empty_title(jobs))
            .line(empty_text(jobs, cx))
            .actions(has_filter.then(|| {
                small("jobs.empty.clear_filters", "Clear Filters").on_click(cx.listener(
                    |this, _, _, cx| this.models.jobs.update(cx, JobsModel::clear_filter),
                ))
            }))
            .actions(has_query.then(|| {
                small("jobs.empty.clear_search", "Clear Search")
                    .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
            }))
            .actions((waiting > 0).then_some(TriageNowButton { waiting }))
            .into_any_element()
    }

    /// Rows stay one per posting, so the mark shortcuts keep acting on the one open job key; a repost is noted on
    /// its rows and listed in the detail. Several selected rows open the selection pane instead, whose action is the
    /// batch re-triage.
    fn rows_element(&self, cx: &Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let rows = list(self.list.clone(), move |ix, _, cx| {
            this.update(cx, |this, cx| this.row(ix, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .size_full();
        let (scroll, target) = (self.list.clone(), Rc::clone(&self.menu_target));
        // A right click acts on the selection when the row is in it, else on the row; so does the keyboard's.
        let (view, menu_target) = (cx.weak_entity(), Rc::clone(&self.menu_target));
        let shown_past_top = self.list.logical_scroll_top().item_ix > 0;
        let view_id = cx.entity_id();
        let sized = cx.weak_entity();
        div()
            .size_full()
            .relative()
            .on_prepaint(move |bounds, window, cx| {
                let sized = sized.clone();
                window.defer(cx, move |_, cx| {
                    let _ = sized.update(cx, |this, cx| {
                        if this.list_width != bounds.size.width {
                            this.list_width = bounds.size.width;
                            // Without a height for every row, no scroll goes past the ones drawn so far.
                            this.list = this.list.clone().with_uniform_item_height(px(ROW_HEIGHT));
                            cx.notify();
                        }
                    });
                });
            })
            .child(
                div()
                    .id("jobs.rows")
                    .test_support()
                    .role(Role::ListBox)
                    .aria_label("Jobs")
                    .track_focus(&self.list_focus)
                    .size_full()
                    .border_1()
                    .border_color(cx.theme().transparent)
                    .focus_visible(|s| s.border_color(cx.theme().ring))
                    .on_key_down(cx.listener(Self::list_key))
                    .capture_any_mouse_down(move |event, _, _| {
                        if event.button == MouseButton::Right {
                            target.set(Some(MenuTarget::Nothing));
                        }
                    })
                    .child(rows)
                    .context_menu(move |menu, window, cx| {
                        let picked = view
                            .update(cx, |this, cx| this.menu_jobs(menu_target.take(), cx))
                            .unwrap_or_default();
                        match picked.as_slice() {
                            [] => menu,
                            [job] => job_menu(menu, job, window, cx),
                            _ => selection_menu(menu, &picked, window, cx),
                        }
                    }),
            )
            .vertical_scrollbar(&self.list)
            .child(BackToTopButton::new(
                "jobs.back_to_top",
                shown_past_top,
                move |_, cx| {
                    scroll.scroll_to(ListOffset::default());
                    cx.notify(view_id);
                },
            ))
            .into_any_element()
    }

    /// The jobs a context menu is for.
    fn menu_jobs(&self, target: Option<MenuTarget>, cx: &App) -> Vec<Job> {
        let jobs = self.jobs(cx);
        match target {
            Some(MenuTarget::Nothing) => Vec::new(),
            Some(MenuTarget::Row(key)) if !jobs.selected_keys().contains(&key) => jobs
                .page_index()
                .by_key
                .get(&key)
                .map(|j| Job::clone(j))
                .into_iter()
                .collect(),
            _ => jobs.selected_jobs(),
        }
    }

    fn row(&self, ix: usize, cx: &Context<Self>) -> AnyElement {
        let Some(job) = self.rows.jobs.get(ix) else {
            return div().into_any_element();
        };
        let selected = self.jobs(cx).selected_keys().contains(&job.key);
        let theme = cx.theme();
        let content = div()
            .id(row_id(&job.key))
            .test_support()
            .role(Role::ListBoxOption)
            .aria_label(row_accessibility_text(job, self.jobs(cx)))
            .aria_selected(selected)
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(self.rows.jobs.len())
            .w_full()
            .rounded(px(6.))
            .px_2()
            .py(px(6.))
            .map(|row| {
                if selected {
                    row.bg(theme.list_active)
                } else {
                    row.hover(|row| row.bg(theme.list_hover))
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.list_focus.focus(window, cx)),
            )
            .on_mouse_down(MouseButton::Right, {
                let (target, key) = (Rc::clone(&self.menu_target), job.key.clone());
                move |_, _, _| target.set(Some(MenuTarget::Row(key.clone())))
            })
            .on_click({
                let key = job.key.clone();
                cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.click_row(&key, event.modifiers(), cx)
                })
            })
            .child(job_row(job, self.jobs(cx), cx));
        div()
            .when(ix == 0, |this| this.pt_1())
            .px_2()
            .w_full()
            .child(if ix == 0 {
                div()
                    .id("jobs.first_row")
                    .test_support()
                    .child(content)
                    .into_any_element()
            } else {
                content.into_any_element()
            })
            .into_any_element()
    }

    fn footer(&self, page: &JobsPage, cx: &App) -> impl IntoElement + use<> {
        let jobs = self.jobs(cx);
        let count = if page.shown < page.total {
            format!("{} of {} roles", page.shown, page.total)
        } else {
            format!(
                "{} {}",
                page.total,
                if page.total == 1 { "role" } else { "roles" }
            )
        };
        let error = jobs.error().map(|error| {
            helped(
                "jobs.footer.error",
                error.to_owned(),
                h_flex()
                    .gap_1()
                    .child(warning_icon(cx))
                    .child(div().min_w_0().line_clamp(2).child(prefix(error, 180))),
            )
        });
        let built_in = jobs.labels_note().map(|note| {
            helped(
                "jobs.footer.labels",
                note.to_owned(),
                h_flex()
                    .gap_1()
                    .semantic_foreground(SemanticTone::Warning, cx)
                    .child(Icon::new(IconName::Type).with_size(px(12.)))
                    .child("Built-in labels"),
            )
        });
        let ledger = page.ledger.as_ref().map(|ledger| {
            // A count vani did not send is unknown, not zero postings.
            let label = match page.records {
                Some(n) => format!("Reading {ledger} ({n} postings)"),
                None => format!("Reading {ledger}"),
            };
            let icon = div()
                .id("icon")
                .role(Role::Image)
                .aria_label(label.clone())
                .child(Icon::new(IconName::HardDrive).with_size(px(13.)));
            helped("jobs.footer.ledger", label, icon)
        });
        v_flex()
            .flex_shrink_0()
            .w_full()
            .child(divider(cx))
            .children(source_attribution_footer(&self.rows.notes, cx))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(6.))
                    .font_caption()
                    .text_secondary(cx)
                    .when(jobs.loading(), |this| {
                        this.child(
                            AccessibleSpinner::new("jobs.refreshing", "Refreshing jobs").size(12.),
                        )
                    })
                    .child(
                        Label::new(count)
                            .id("jobs.count")
                            .flex_shrink_0()
                            .font_caption(),
                    )
                    .children(error)
                    .children(built_in)
                    .child(div().flex_1())
                    .children(ledger),
            )
    }

    fn fit_insights(&self, cx: &mut Context<Self>) {
        let most = self.max_expanded_insights_height();
        if let Some(insights) = &self.insights {
            insights.update(cx, |panel, cx| panel.set_max_expanded_height(most, cx));
        }
    }

    fn max_expanded_insights_height(&self) -> f32 {
        let height = f32::from(self.pane_size.height);
        if height <= 0. {
            360.
        } else {
            (height * 0.48).clamp(180., 480.)
        }
    }
}

impl Render for JobsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let insights = self.insights.clone().map(|insights| {
            v_flex()
                .flex_shrink_0()
                .w_full()
                .child(insights)
                .child(divider(cx))
        });
        let this = cx.weak_entity();
        v_flex()
            .size_full()
            .min_h_0()
            .font_body()
            .on_prepaint(move |bounds, window, cx| {
                let this = this.clone();
                window.defer(cx, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.pane_size != bounds.size {
                            this.pane_size = bounds.size;
                            this.fit_insights(cx);
                            cx.notify();
                        }
                    });
                });
            })
            .child(self.toolbar(window, cx))
            .child(self.view_switcher(cx))
            .child(divider(cx))
            .children(self.impressions_banner(cx))
            .children(insights)
            .child(self.saved_searches(cx))
            .children(self.active_filters(cx))
            .child(
                div().flex_1().min_h(px(160.)).w_full().child(
                    h_resizable("jobs.split")
                        .child(
                            resizable_panel()
                                .size(px(340.))
                                .size_range(px(260.)..px(560.))
                                .child(self.job_list(window, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(340.)..Pixels::MAX)
                                .child(div().size_full().min_w_0().child(self.detail.clone())),
                        ),
                ),
            )
    }
}

// MARK: - Small helpers

/// Below this width the switcher leaves its symbols out.
const SWITCHER_WIDTH: f32 = 760.;

const SHOW_IN_FILES: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(target_os = "windows") {
    "Show in Explorer"
} else {
    "Show in Folder"
};

fn toolbar_button(id: &'static str, label: impl Into<SharedString>, icon: IconName) -> Button {
    Button::new(id).outline().small().icon(icon).label(label)
}

fn warning_icon(cx: &App) -> Icon {
    Icon::new(IconName::TriangleAlert)
        .with_size(px(13.))
        .flex_shrink_0()
        .text_color(SemanticTone::Warning.foreground(cx))
}

fn row_id(key: &str) -> SharedString {
    SharedString::from(format!("jobs.row.{key}"))
}

/// "12,345".
fn formatted(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::from(if n < 0 { "-" } else { "" });
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn prefix(text: &str, characters: usize) -> String {
    text.chars().take(characters).collect()
}

/// "Oct 14, 2026".
fn local_date(at: OffsetDateTime) -> String {
    let whole = local_date_time(at);
    whole
        .split_once(" at ")
        .map_or(whole.clone(), |(date, _)| date.to_owned())
}

/// "5:46 AM".
fn local_time(at: OffsetDateTime) -> String {
    let whole = local_date_time(at);
    whole
        .split_once(" at ")
        .map_or(whole.clone(), |(_, time)| time.to_owned())
}

/// The first few place names, then how many more, for a tooltip.
fn listed_places(names: &[String]) -> String {
    const LIMIT: usize = 6;
    if names.len() <= LIMIT {
        return names.join(", ");
    }
    format!(
        "{}, and {} more",
        names[..LIMIT].join(", "),
        names.len() - LIMIT
    )
}

fn edit_filter(jobs: &Entity<JobsModel>, change: impl FnOnce(&mut JobFilter), cx: &mut App) {
    jobs.update(cx, |m, cx| {
        let mut filter = m.filter().clone();
        change(&mut filter);
        m.set_filter(filter, cx);
    });
}

fn saved_search_row(ix: usize, s: &WatchlistEntry, cx: &App) -> impl IntoElement + use<> {
    let terms = s.terms();
    let shown = if terms.is_empty() {
        "no search terms".to_owned()
    } else {
        terms.join(", ")
    };
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            div()
                .max_w(px(260.))
                .font_callout()
                .font_medium()
                .child(one_line(("title", ix), s.title().to_owned())),
        )
        .child(Chip::new(s.kind().to_owned(), SemanticTone::Neutral))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_caption()
                .text_secondary(cx)
                .child(one_line(("terms", ix), shown)),
        )
        .children(s.open_url().map(|url| {
            Button::new(("jobs.saved_searches.open", ix))
                .outline()
                .small()
                .label("Open")
                .tooltip(url.clone())
                .on_click(move |_, _, cx| {
                    external::open(&url, cx);
                })
        }))
}

/// Board notices, outside the rows so they stay visible however the list is scrolled.
fn source_attribution_footer(notes: &[String], cx: &App) -> Option<impl IntoElement + use<>> {
    (!notes.is_empty()).then(|| {
        v_flex()
            .flex_shrink_0()
            .w_full()
            .child(
                v_flex()
                    .id("jobs.sourceAttributionFooter")
                    .test_support()
                    .role(Role::Note)
                    .aria_label(format!("Job board notices: {}", notes.join(" ")))
                    .w_full()
                    .gap_1()
                    .px(px(10.))
                    .py(px(6.))
                    .bg(cx.theme().muted)
                    .font_caption2()
                    .text_secondary(cx)
                    .children(
                        notes
                            .iter()
                            .map(|note| Label::new(note.clone()).selectable(true)),
                    ),
            )
            .child(divider(cx))
    })
}

/// Why there is nothing to show, in the middle of the space: Swift's `ContentUnavailableView`.
#[derive(IntoElement)]
struct Unavailable {
    id: &'static str,
    symbol: IconName,
    title: SharedString,
    lines: Vec<SharedString>,
    actions: Vec<AnyElement>,
}

impl Unavailable {
    fn new(id: &'static str, symbol: IconName, title: impl Into<SharedString>) -> Self {
        Self {
            id,
            symbol,
            title: title.into(),
            lines: Vec::new(),
            actions: Vec::new(),
        }
    }

    fn line(mut self, line: impl Into<SharedString>) -> Self {
        self.lines.push(line.into());
        self
    }

    fn action(self, action: impl IntoElement) -> Self {
        self.actions([action])
    }

    fn actions<E: IntoElement>(mut self, actions: impl IntoIterator<Item = E>) -> Self {
        self.actions
            .extend(actions.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl gpui_kit::RenderOnce for Unavailable {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        div()
            .id(id)
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_4()
                    .text_center()
                    .child(
                        Icon::new(self.symbol)
                            .with_size(px(32.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        heading(SharedString::from(format!("{id}.title")), self.title, 2)
                            .font_title3()
                            .font_semibold(),
                    )
                    .children(self.lines.into_iter().enumerate().map(|(ix, line)| {
                        Label::new(line)
                            .id(SharedString::from(format!("{id}.line{ix}")))
                            .max_w(px(420.))
                            .font_callout()
                            .text_secondary(cx)
                            .selectable(true)
                    }))
                    .when(!self.actions.is_empty(), |this| {
                        this.child(
                            wrap_layout(8.)
                                .justify_center()
                                .pt_1()
                                .children(self.actions),
                        )
                    }),
            )
    }
}

fn empty_title(jobs: &JobsModel) -> &'static str {
    if !jobs.query().is_empty() || !jobs.filter().is_empty() {
        return "No matches";
    }
    match jobs.view() {
        JobView::New => "Nothing new",
        JobView::Saved => "No saved roles",
        JobView::Applied => "No applications yet",
        JobView::Hidden => "Nothing hidden",
        JobView::All => "No roles yet",
        JobView::Pending => "Nothing awaiting triage",
    }
}

fn empty_text(jobs: &JobsModel, cx: &App) -> String {
    let pending = jobs.page().and_then(|p| p.pending.as_ref());
    let with = |text: String, note: Option<String>| match note {
        Some(note) => format!("{text} {note}"),
        None => text,
    };
    let waiting = pending.and_then(|p| p.empty_search_note(jobs.query(), jobs.view()));
    if !jobs.filter().is_empty() {
        return with(
            "No role in this view passes the filters. Clear them from the Filter menu.".into(),
            waiting,
        );
    }
    if !jobs.query().is_empty() {
        return with(
            format!("No role in this view matches “{}”.", jobs.query()),
            waiting,
        );
    }
    match jobs.view() {
        JobView::New => with(
            "Every role Vani kept has been saved, applied to or hidden. New ones arrive with the daily run.".into(),
            pending.and_then(|p| p.empty_list_note(jobs.view())),
        ),
        JobView::Saved => format!("Save a role ({}) to keep it here.", shortcut_text("secondary-s", cx)),
        JobView::Applied => {
            format!("Mark a role Applied ({}) to track it here with the date.", shortcut_text("secondary-shift-a", cx))
        }
        JobView::Hidden => {
            format!("Hidden roles ({}) leave New and wait here.", shortcut_text("secondary-backspace", cx))
        }
        JobView::All => "Run “vani run-once” to retrieve roles.".into(),
        JobView::Pending => {
            "Every posting Vani read from the boards has been triaged. New ones wait here until a run reads them."
                .into()
        }
    }
}

// MARK: - The filter menu

type Codes = fn(&mut JobFilter) -> &mut BTreeSet<String>;

fn filter_items(
    menu: PopupMenu,
    jobs: &Entity<JobsModel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (filter, note) = {
        let jobs = jobs.read(cx);
        (jobs.filter().clone(), jobs.labels_note().map(str::to_owned))
    };
    // Each section of the Swift menu is a submenu, named and ordered as there.
    let menu = code_section(
        menu,
        "Category folder",
        Job::category_options(),
        |f| &mut f.categories,
        jobs,
        window,
        cx,
    );
    let menu = code_section(
        menu,
        "Role fit",
        Job::role_fit_order(),
        |f| &mut f.fits,
        jobs,
        window,
        cx,
    );
    let menu = code_section(
        menu,
        "Work mode",
        Job::work_mode_options(),
        |f| &mut f.work_modes,
        jobs,
        window,
        cx,
    );
    let menu = code_section(
        menu,
        "Sponsorship",
        Job::sponsorship_options(),
        |f| &mut f.sponsorships,
        jobs,
        window,
        cx,
    );
    let pay = jobs.clone();
    let menu = menu.submenu(
        "Pay (as the posting states it)",
        window,
        cx,
        move |menu, window, cx| pay_items(menu, &pay, window, cx),
    );
    let menu = code_section(
        menu,
        "Seniority",
        Job::seniority_options(),
        |f| &mut f.seniorities,
        jobs,
        window,
        cx,
    );
    let menu = choice_section(
        menu,
        "Relevance",
        [None, Some(25), Some(50), Some(75)],
        |r| r.map_or("Any relevance".into(), |r| format!("At least {r}")),
        |f| &mut f.min_relevance,
        jobs,
        window,
        cx,
    );
    let menu = choice_section(
        menu,
        "Age",
        [None, Some(3), Some(7), Some(14), Some(30), Some(60)],
        |d| d.map_or("Any age".into(), |d| format!("Posted within {d} days")),
        |f| &mut f.max_age_days,
        jobs,
        window,
        cx,
    );
    let (open_only, clear) = (jobs.clone(), jobs.clone());
    let hides = hide_duplicates(cx);
    menu.separator()
        .item(
            explained_item(
                "Hide closed roles",
                "Leaves out roles the board has marked closed.",
            )
            .checked(filter.open_only)
            .on_click(move |_, _, cx| edit_filter(&open_only, |f| f.open_only = !f.open_only, cx)),
        )
        .item(
            explained_item(
                "Hide possible duplicates",
                "Hides a role that looks like another one in this list. The role stays saved.",
            )
            .checked(hides)
            .on_click(move |_, _, cx| set_hide_duplicates(!hides, cx)),
        )
        .item(
            PopupMenuItem::new("Clear Filters")
                .disabled(filter.is_empty())
                .on_click(move |_, _, cx| clear.update(cx, JobsModel::clear_filter)),
        )
        .when_some(note, |menu, note| menu.separator().label(note))
}

/// A menu item that says more in a tooltip, and in its name for a screen reader.
fn explained_item(label: impl Into<SharedString>, help: impl Into<SharedString>) -> PopupMenuItem {
    let (label, help) = (label.into(), help.into());
    let name = format!("{label}. {help}");
    PopupMenuItem::element(move |_, _| {
        helped(
            "explained",
            help.clone(),
            div().w_full().child(label.clone()),
        )
    })
    .accessibility_label(name)
}

/// One toggle for each option value, and for no reading at all.
fn code_section(
    menu: PopupMenu,
    title: &'static str,
    options: Vec<String>,
    codes: Codes,
    jobs: &Entity<JobsModel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let jobs = jobs.clone();
    menu.submenu(title, window, cx, move |menu, _, cx| {
        let mut filter = jobs.read(cx).filter().clone();
        let on = codes(&mut filter);
        options
            .iter()
            .map(String::as_str)
            .chain(["none"])
            .fold(menu, |menu, code| {
                let (jobs, code) = (jobs.clone(), code.to_owned());
                menu.item(
                    PopupMenuItem::new(Job::label(&code))
                        .checked(on.contains(&code))
                        .on_click(move |_, _, cx| {
                            edit_filter(&jobs, |f| toggle(codes(f), &code), cx);
                        }),
                )
            })
    })
}

fn toggle(codes: &mut BTreeSet<String>, code: &str) {
    if !codes.remove(code) {
        codes.insert(code.to_owned());
    }
}

/// One of a few bounds, or none.
#[expect(
    clippy::too_many_arguments,
    reason = "a menu is built from its title, its choices and where they go"
)]
fn choice_section<const N: usize>(
    menu: PopupMenu,
    title: impl Into<SharedString>,
    choices: [Option<i64>; N],
    label: fn(Option<i64>) -> String,
    bound: fn(&mut JobFilter) -> &mut Option<i64>,
    jobs: &Entity<JobsModel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let jobs = jobs.clone();
    menu.submenu(title, window, cx, move |menu, _, cx| {
        let now = *bound(&mut jobs.read(cx).filter().clone());
        choices.into_iter().fold(menu, |menu, choice| {
            let jobs = jobs.clone();
            menu.item(
                PopupMenuItem::new(label(choice))
                    .checked(now == choice)
                    .on_click(move |_, _, cx| edit_filter(&jobs, |f| *bound(f) = choice, cx)),
            )
        })
    })
}

fn salary_label(salary: Option<i64>) -> String {
    salary.map_or("Any salary".into(), |s| {
        format!("At least {} a year", JobPay::short(s as f64))
    })
}

fn pay_items(
    menu: PopupMenu,
    jobs: &Entity<JobsModel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let filter = jobs.read(cx).filter().clone();
    let thousands = [50, 75, 100, 125, 150, 175, 200, 250, 300].map(|k| Some(k * 1000));
    let mut salaries = [None; 10];
    salaries[1..].copy_from_slice(&thousands);
    let menu = choice_section(
        menu,
        salary_label(filter.min_salary),
        salaries,
        salary_label,
        |f| &mut f.min_salary,
        jobs,
        window,
        cx,
    );
    let (listed, currency) = (jobs.clone(), jobs.clone());
    menu.label("By the top of the stated range. Roles that state no pay stay.")
        .item(
            explained_item(
                "Only roles that state pay",
                "Off keeps roles that state no pay. On leaves those out. Pay stated only in another currency is left out either way.",
            )
            .checked(filter.salary_listed)
            .on_click(move |_, _, cx| edit_filter(&listed, |f| f.salary_listed = !f.salary_listed, cx)),
        )
        .submenu(format!("Currency: {}", filter.currency), window, cx, move |menu, _, cx| {
            let now = currency.read(cx).filter().currency.clone();
            Job::PAY_CURRENCIES.into_iter().fold(menu.scrollable(true), |menu, c| {
                let jobs = currency.clone();
                menu.item(
                    PopupMenuItem::new(c)
                        .checked(now == c)
                        .on_click(move |_, _, cx| edit_filter(&jobs, |f| f.currency = c.to_owned(), cx)),
                )
            })
        })
        .label("The currency of the salary filter, the salary sort and the pay chart.")
}

// MARK: - The active filters

struct FilterChip {
    id: String,
    label: String,
    remove: Rc<dyn Fn(&mut JobFilter)>,
}

fn filter_chips(f: &JobFilter) -> Vec<FilterChip> {
    let mut chips = Vec::new();
    let mut add = |id: String, label: String, remove: Rc<dyn Fn(&mut JobFilter)>| {
        chips.push(FilterChip { id, label, remove });
    };
    let groups: [(&str, &BTreeSet<String>, Codes, fn(&str) -> String); 8] = [
        (
            "category",
            &f.categories,
            |f| &mut f.categories,
            |c| Job::label(c),
        ),
        ("fit", &f.fits, |f| &mut f.fits, |c| Job::label(c)),
        (
            "workMode",
            &f.work_modes,
            |f| &mut f.work_modes,
            |c| Job::label(c),
        ),
        (
            "sponsorship",
            &f.sponsorships,
            |f| &mut f.sponsorships,
            |c| Job::label(c),
        ),
        (
            "seniority",
            &f.seniorities,
            |f| &mut f.seniorities,
            |c| Job::label(c),
        ),
        (
            "country",
            &f.countries,
            |f| &mut f.countries,
            |c| {
                if c == "none" {
                    "No country".into()
                } else {
                    c.into()
                }
            },
        ),
        (
            "state",
            &f.states,
            |f| &mut f.states,
            |c| {
                if c == "none" {
                    "No state".into()
                } else {
                    format!("State: {c}")
                }
            },
        ),
        ("area", &f.areas, |f| &mut f.areas, |c| c.into()),
    ];
    for (kind, on, codes, label) in groups {
        for code in on {
            let removed = code.clone();
            add(
                format!("{kind}:{code}"),
                label(code),
                Rc::new(move |f| _ = codes(f).remove(&removed)),
            );
        }
    }
    if f.remote_only {
        add(
            "remoteOnly".into(),
            "Remote only".into(),
            Rc::new(|f| f.remote_only = false),
        );
    }
    if f.widens_to_remote() {
        add(
            "orRemote".into(),
            "Or remote".into(),
            Rc::new(|f| f.or_remote = false),
        );
    }
    if let Some(s) = f.min_salary {
        add(
            "minSalary".into(),
            format!("≥ {}/yr", JobPay::short(s as f64)),
            Rc::new(|f| f.min_salary = None),
        );
    }
    if f.salary_listed {
        add(
            "salaryListed".into(),
            "Stating pay".into(),
            Rc::new(|f| f.salary_listed = false),
        );
    }
    if let Some(r) = f.min_relevance {
        add(
            "minRelevance".into(),
            format!("Relevance ≥ {r}"),
            Rc::new(|f| f.min_relevance = None),
        );
    }
    if let Some(d) = f.max_age_days {
        add(
            "maxAge".into(),
            format!("≤ {d} days"),
            Rc::new(|f| f.max_age_days = None),
        );
    }
    if f.open_only {
        add(
            "openOnly".into(),
            "Hide closed".into(),
            Rc::new(|f| f.open_only = false),
        );
    }
    chips
}

// MARK: - Location

/// Selected places, plus remote when it narrows the list. An or-remote with nothing to widen counts as nothing.
fn location_count(f: &JobFilter) -> usize {
    f.countries.len()
        + f.states.len()
        + f.areas.len()
        + usize::from(f.remote_only)
        + usize::from(f.widens_to_remote())
}

fn location_help(f: &JobFilter) -> String {
    let names = f.export_country_names();
    let mut help = if names.is_empty() {
        "Tick countries to include them when you export.".to_owned()
    } else {
        format!("Export includes {}.", listed_places(&names))
    };
    if f.remote_only {
        help += " Remote roles only.";
    } else if f.widens_to_remote() {
        help += " Remote roles anywhere are included too.";
    }
    help
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaceKind {
    Country,
    State,
    Area,
}

impl PlaceKind {
    fn codes(self) -> Codes {
        match self {
            Self::Country => |f| &mut f.countries,
            Self::State => |f| &mut f.states,
            Self::Area => |f| &mut f.areas,
        }
    }

    /// The list's places before the location filters. Insights stats are the fallback when this vani does not send
    /// them.
    fn rows(self, jobs: &JobsModel, query: &str) -> Vec<PlacePickerRow> {
        let (filter, stats) = (jobs.filter(), jobs.stats());
        let choices = jobs.page().and_then(|p| p.place_choices.as_ref());
        let none = |ours: Option<&std::collections::BTreeMap<String, i64>>| {
            ours.and_then(|c| c.get("none")).copied()
        };
        match self {
            Self::Country => {
                let counts = choices.map_or_else(
                    || stats.map(|s| s.countries_by_count()),
                    |c| Some(c.countries_by_count()),
                );
                let n = none(
                    choices
                        .and_then(|c| c.country.as_ref())
                        .or(stats.and_then(|s| s.country.as_ref())),
                );
                jobs::rows(
                    &counts.unwrap_or_default(),
                    &filter.countries,
                    query,
                    Some("No country listed"),
                    n,
                )
            }
            Self::State => {
                let counts = choices.map_or_else(
                    || stats.map(|s| s.states_by_count()),
                    |c| Some(c.states_by_count()),
                );
                let n = none(
                    choices
                        .and_then(|c| c.state.as_ref())
                        .or(stats.and_then(|s| s.state.as_ref())),
                );
                jobs::rows(
                    &counts.unwrap_or_default(),
                    &filter.states,
                    query,
                    Some("No state listed"),
                    n,
                )
            }
            Self::Area => {
                let areas = choices
                    .and_then(|c| c.area.as_ref())
                    .or(stats.and_then(|s| s.area.as_ref()));
                // A comma would split `--area` into two filters, so those names are not offered.
                let ranked: Vec<_> = areas
                    .into_iter()
                    .flatten()
                    .filter(|a| !a.area.contains(','))
                    .map(|a| (a.area.clone(), a.n))
                    .collect();
                jobs::rows(&ranked, &filter.areas, query, None, None)
            }
        }
    }
}

/// What the Location button opens. The search filters this list only; it does not ask vani again.
struct LocationPopover {
    jobs: Entity<JobsModel>,
    search: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl LocationPopover {
    fn new(jobs: Entity<JobsModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search countries, states, areas"));
        let subscriptions = [
            cx.observe(&jobs, |_, _, cx| cx.notify()),
            cx.observe(&search, |_, _, cx| cx.notify()),
        ];
        Self {
            jobs,
            search,
            _subscriptions: subscriptions,
        }
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
    }

    fn clear_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        edit_filter(
            &self.jobs,
            |f| {
                f.countries.clear();
                f.states.clear();
                f.areas.clear();
                f.remote_only = false;
                f.or_remote = false;
            },
            cx,
        );
        self.clear_search(window, cx);
    }

    fn section(
        &self,
        title: &'static str,
        kind: PlaceKind,
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        let jobs = self.jobs.read(cx);
        if kind.rows(jobs, "").is_empty() {
            return None;
        }
        let shown = kind.rows(jobs, &self.search.read(cx).value());
        let mut filter = jobs.filter().clone();
        let selected = kind.codes()(&mut filter);
        let rows = shown.iter().map(|row| {
            let (model, token) = (self.jobs.clone(), row.token.clone());
            let name = match row.count {
                Some(n) => format!("{}, {n}", row.title),
                None => row.title.clone(),
            };
            Checkbox::new(SharedString::from(format!(
                "jobs.location.{title}.{}",
                row.token
            )))
            .w_full()
            .checked(selected.contains(&row.token))
            .aria_label(name)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(row.title.clone()),
                    )
                    .children(row.count.map(|n| {
                        div()
                            .flex_shrink_0()
                            .font_caption()
                            .text_secondary(cx)
                            .child(formatted(n))
                    })),
            )
            .on_click(move |on, _, cx| {
                edit_filter(
                    &model,
                    |f| {
                        let codes = kind.codes()(f);
                        if *on {
                            codes.insert(token.clone())
                        } else {
                            codes.remove(&token)
                        };
                    },
                    cx,
                );
            })
        });
        Some(
            v_flex()
                .w_full()
                .gap_1()
                .child(heading(title, title, 3).font_caption().text_secondary(cx))
                .when(shown.is_empty(), |this| {
                    this.child(div().font_caption().text_secondary(cx).child("No matches"))
                })
                .children(rows),
        )
    }
}

impl Render for LocationPopover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.jobs.read(cx).filter().clone();
        let names = filter.export_country_names();
        let explains = if names.is_empty() {
            "Tick the countries export should write. Counts are this search, before the location filter, so choosing one country keeps the others.".to_owned()
        } else {
            format!(
                "Export includes {}. Counts ignore the location filter, so the other countries stay listed.",
                listed_places(&names)
            )
        };
        let has_place =
            !(filter.states.is_empty() && filter.areas.is_empty() && filter.countries.is_empty());
        let is_clear = !has_place && !filter.remote_only && !filter.or_remote;
        let (remote, or_remote) = (self.jobs.clone(), self.jobs.clone());
        let small = |text: String| div().font_caption2().text_secondary(cx).child(text);
        // The popover stays in the window: what does not fit scrolls.
        let room = (f32::from(window.viewport_size().height) - 120.).clamp(200., 640.);
        v_flex()
            .id("jobs.location.content")
            .test_support()
            .role(Role::Group)
            .aria_label("Location")
            .w(px(340.))
            .max_h(px(room))
            .gap(px(8.))
            .child(heading("jobs.location.title", "Location", 2).font_headline())
            .child(
                Input::new(&self.search)
                    .id("jobs.location.search")
                    .small()
                    .aria_label("Search countries, states, areas")
                    .cleanable(true),
            )
            .child(
                div().id("jobs.location.places").flex_1().min_h_0().overflow_y_scrollbar().child(
                    v_flex()
                        .w_full()
                        .pr_3()
                        .gap(px(8.))
                        .child(
                            Label::new(explains).id("jobs.location.explains").font_caption().text_secondary(cx),
                        )
                        .child(
                            Checkbox::new("jobs.location.remote_only")
                                .label("Listed as remote")
                                .checked(filter.remote_only)
                                .on_click(move |on, _, cx| edit_filter(&remote, |f| f.set_remote_only(*on), cx)),
                        )
                        .child(small("Only roles the posting lists as remote.".into()))
                        // Widens the chosen countries, states and areas: remote, or in these places.
                        .child(
                            Checkbox::new("jobs.location.or_remote")
                                .label("Or remote anywhere")
                                .checked(filter.or_remote && !filter.remote_only)
                                .disabled(!has_place)
                                .on_click(move |on, _, cx| edit_filter(&or_remote, |f| f.set_or_remote(*on), cx)),
                        )
                        .child(small("The places you tick, plus remote roles wherever they are. Choose a country, state or area first. A remote role counts when its scope names a country. A region such as Europe does not.".into()))
                        .child(divider(cx))
                        .children(self.section("Countries", PlaceKind::Country, cx))
                        .children(self.section("States", PlaceKind::State, cx))
                        .children(self.section("Areas", PlaceKind::Area, cx)),
                ),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("jobs.location.clear")
                        .ghost()
                        .small()
                        .label("Clear Location")
                        .disabled(is_clear)
                        .on_click(cx.listener(|this, _, window, cx| this.clear_location(window, cx))),
                ),
            )
    }
}

// MARK: - Export

fn export_items(
    menu: PopupMenu,
    jobs: &Entity<JobsModel>,
    window: AnyWindowHandle,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let hide = hide_duplicates(cx);
    let (keys, page_total, selected) = {
        let m = jobs.read(cx);
        let index = m.page_index();
        let keys = if hide {
            &index.without_possible_duplicates_keys
        } else {
            &index.all_keys
        };
        let page_total = m
            .page()
            .map_or(0, |p| usize::try_from(p.total).unwrap_or(0));
        (
            keys.clone(),
            page_total,
            m.selected_jobs()
                .into_iter()
                .map(|j| j.key)
                .collect::<Vec<_>>(),
        )
    };
    let total = OnScreenExport::menu_total(hide, keys.len(), page_total);
    let item = |label: String, choice: ExportMenuChoice| {
        let (jobs, scope) = (jobs.clone(), OnScreenExport::scope(hide, &keys, choice));
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            drop(export_jobs(
                &jobs,
                scope.clone(),
                export_panels(&jobs, window),
                cx,
            ));
        })
    };
    let menu = JobsClient::EXPORT_SIZES
        .into_iter()
        .filter(|n| *n < total)
        .fold(menu, |menu, n| {
            menu.item(item(
                format!("Top {}", formatted(n as i64)),
                ExportMenuChoice::Top(n),
            ))
        });
    menu.when(total <= JobsClient::MAX_EXPORT_ROWS, |menu| {
        let label = format!("All {} Roles", formatted(total as i64));
        menu.item(item(label, ExportMenuChoice::All).disabled(total == 0))
    })
    .separator()
    .item(
        item(
            format!("Selected Roles ({})", formatted(selected.len() as i64)),
            ExportMenuChoice::Selected(selected.clone()),
        )
        .disabled(selected.is_empty()),
    )
}

/// The app's own question and save panel, over `window`.
pub fn export_panels(jobs: &Entity<JobsModel>, window: AnyWindowHandle) -> ExportPanels {
    let jobs = jobs.downgrade();
    ExportPanels {
        ask: Rc::new(move |prompt, cx| ask_about_exported(prompt, window, cx)),
        save: Rc::new(move |scope, cx| {
            let Some(jobs) = jobs.upgrade() else {
                return Completion::ready(None);
            };
            let now = OffsetDateTime::now_utc();
            let suggested =
                JobsExport::suggested_name(jobs.read(cx).view(), scope, now, local_offset(now));
            save_in_downloads(suggested, cx)
        }),
    }
}

/// Downloads, not the panel's last folder, under a name that is free there. The file is whatever the panel returns,
/// so choosing another folder still saves only there.
fn save_in_downloads(suggested: String, cx: &mut App) -> Completion<Option<PathBuf>> {
    let downloads = home_directory().join("Downloads");
    let read = blocking(cx, move || {
        let entries = std::fs::read_dir(&downloads).ok()?;
        let names: Vec<String> = entries
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        Some((downloads, names))
    });
    run_app(cx, async move |cx| {
        let (folder, name) = match read.await {
            Some((folder, names)) => (folder, JobsExport::available_name(&suggested, names)),
            None => (home_directory(), suggested),
        };
        cx.update(|cx| external::save_path_in(&folder, &name, cx))
            .await
    })
}

/// Skip (the default button), include, or nothing for Cancel. A demo has nobody to ask and includes.
fn ask_about_exported(
    prompt: &JobsExportRepeatPrompt,
    window: AnyWindowHandle,
    cx: &mut App,
) -> Completion<Option<JobsAlreadyExported>> {
    if !external::may_present("already exported", cx) {
        return Completion::ready(Some(JobsAlreadyExported::Include));
    }
    let choice = |id: &str, label: &str, answer| (id.to_owned(), label.to_owned(), answer);
    let question = Question {
        id: "jobs.export.repeat",
        title: prompt.title.clone(),
        message: prompt.message.clone(),
        choices: vec![
            choice(
                "jobs.export.skip",
                JobsExportRepeatPrompt::SKIP,
                JobsAlreadyExported::Skip,
            ),
            choice(
                "jobs.export.include",
                JobsExportRepeatPrompt::INCLUDE,
                JobsAlreadyExported::Include,
            ),
        ],
        primary: Some(0),
    };
    // A window that is gone has nobody to answer.
    window
        .update(cx, |_, window, cx| question.ask(window, cx))
        .unwrap_or_else(|_| Completion::ready(None))
}

/// A question with a few answers and Cancel.
struct Question<T> {
    id: &'static str,
    title: String,
    message: String,
    /// Each answer's id, words and value.
    choices: Vec<(String, String, T)>,
    /// The answer Enter gives.
    primary: Option<usize>,
}

/// The one answer to a question. Going away unanswered, as with its window, is Cancel.
struct Answer<T>(Cell<Option<Ending<Option<T>>>>);

impl<T> Answer<T> {
    fn give(&self, answer: Option<T>) {
        if let Some(ending) = self.0.take() {
            ending.finish(answer);
        }
    }
}

impl<T> Drop for Answer<T> {
    fn drop(&mut self) {
        self.give(None);
    }
}

impl<T: Clone + 'static> Question<T> {
    fn ask(self, window: &mut Window, cx: &mut App) -> Completion<Option<T>> {
        let (done, ending) = Completion::pending();
        let answer = Rc::new(Answer(Cell::new(Some(ending))));
        let id = self.id;
        window.open_dialog(cx, move |dialog, _, cx| {
            let choices = self
                .choices
                .iter()
                .enumerate()
                .map(|(ix, (id, label, value))| {
                    let (answer, value) = (Rc::clone(&answer), value.clone());
                    Button::new(SharedString::from(id.clone()))
                        .map(|b| {
                            if self.primary == Some(ix) {
                                b.primary()
                            } else {
                                b.outline()
                            }
                        })
                        .w_full()
                        .label(label.clone())
                        .on_click(move |_, window, cx| {
                            answer.give(Some(value.clone()));
                            window.close_dialog(cx);
                        })
                });
            let entered = self.primary.map(|ix| self.choices[ix].2.clone());
            let (cancelled, escaped, chosen) =
                (Rc::clone(&answer), Rc::clone(&answer), Rc::clone(&answer));
            dialog
                .w(px(380.))
                .centered()
                .close_button(false)
                .overlay_closable(false)
                .on_cancel(move |_, _, _| {
                    escaped.give(None);
                    true
                })
                .on_ok(move |_, _, _| {
                    if let Some(value) = &entered {
                        chosen.give(Some(value.clone()));
                    }
                    entered.is_some()
                })
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            heading(
                                SharedString::from(format!("{id}.title")),
                                self.title.clone(),
                                1,
                            )
                            .font_headline(),
                        )
                        .child(
                            Label::new(self.message.clone())
                                .id(SharedString::from(format!("{id}.message")))
                                .font_callout()
                                .text_secondary(cx),
                        )
                        .child(
                            v_flex().gap(px(6.)).children(choices).child(
                                Button::new(SharedString::from(format!("{id}.cancel")))
                                    .ghost()
                                    .w_full()
                                    .label("Cancel")
                                    .on_click(move |_, window, cx| {
                                        cancelled.give(None);
                                        window.close_dialog(cx);
                                    }),
                            ),
                        ),
                )
        });
        done
    }
}

// MARK: - A row

fn job_row(job: &Job, jobs: &JobsModel, cx: &App) -> impl IntoElement + use<> {
    let index = jobs.page_index();
    let others = index.posting_groups.others(&job.key);
    let duplicates = job.duplicate_badges(&index.by_key);
    let currency = &jobs.filter().currency;
    let secondary = cx.theme().muted_foreground;
    let dot = || div().flex_shrink_0().child("·");
    let line = |text: String| {
        div()
            .min_w_0()
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(text)
    };

    let title = h_flex()
        .items_start()
        .gap_1()
        .when(job.mark().is_some(), |this| {
            this.child(
                div()
                    .flex_shrink_0()
                    .mt(px(4.))
                    .child(JobBadge { mark: job.mark() }),
            )
        })
        .child(
            div()
                .min_w_0()
                .font_headline()
                .line_clamp(2)
                .text_ellipsis()
                .child(job.title.clone()),
        );
    let place = job
        .where_label()
        .map(|w| h_flex().min_w_0().gap_1().child(dot()).child(line(w)));
    let subtitle = h_flex()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .gap_x_2()
        .font_subheadline()
        .text_color(secondary)
        .child(
            h_flex()
                .max_w_full()
                .min_w_0()
                .gap_1()
                .child(line(job.company.clone()))
                .children(place),
        )
        // Never cut mid-range: it moves to a line of its own first.
        .children(job.pay_label(currency).map(|pay| {
            helped(
                "pay",
                "Pay as the posting states it",
                div().whitespace_nowrap().child(pay),
            )
        }));
    let reason = job
        .reasons()
        .into_iter()
        .next()
        .filter(|r| r.kind != JobReasonKind::Other);
    let also = job_list_presentation::also_posted(&others).map(|note| {
        let times = if others.len() == 1 {
            "once".to_owned()
        } else {
            format!("{} times", others.len())
        };
        helped(
            "also",
            format!(
                "The same company and title is listed {times} more; open the role to see where"
            ),
            noted_line(IconName::Copy, note),
        )
    });
    let duplicates = duplicates.into_iter().enumerate().map(|(ix, d)| {
        let (icon, color) = match d.kind {
            DuplicateBadgeKind::Candidate => {
                (IconName::CircleAlert, SemanticTone::Warning.foreground(cx))
            }
            DuplicateBadgeKind::Sibling => (IconName::MapPin, secondary),
        };
        div()
            .text_color(color)
            .child(helped(("duplicate", ix), d.help, noted_line(icon, d.text)))
    });
    let score = JobScore::for_row(job, jobs.sort()).map(|score| ScoreBadge { score });
    let age = job.age_label().map(|age| {
        helped(
            "age",
            age_help(job),
            div()
                .font_caption()
                .text_color(fresh_tint(job, cx))
                .child(age),
        )
    });

    h_flex()
        .w_full()
        .items_start()
        .gap(px(10.))
        .child(CompanyAvatar::new(
            job.company.clone(),
            job.logo_path(),
            CompanyAvatar::DEFAULT_SIZE,
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(title)
                .child(subtitle)
                .child(row_chips(job, jobs, cx))
                .children(reason.map(|r| {
                    div()
                        .font_caption()
                        .text_color(secondary)
                        .child(line(format!("{}: {}", r.kind.label(), r.text)))
                }))
                .children(also.map(|also| div().text_color(secondary).child(also)))
                .children(duplicates),
        )
        .child(
            v_flex()
                .flex_shrink_0()
                .max_w(px(120.))
                .items_end()
                .gap_1()
                .children(score)
                .children(age)
                .children(source_attribution_badge(job, cx)),
        )
}

fn noted_line(icon: IconName, text: String) -> impl IntoElement {
    h_flex()
        .min_w_0()
        .gap_1()
        .font_caption()
        .child(Icon::new(icon).with_size(px(12.)).flex_shrink_0())
        .child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(text),
        )
}

/// The board the posting came through, and the notice it asks for. Shown, not kept for a tooltip.
fn source_attribution_badge(job: &Job, cx: &App) -> Option<impl IntoElement + use<>> {
    let label = source_attribution::row_label(job.source());
    let note = source_attribution::row_note(job.source_note());
    (label.is_some() || note.is_some()).then(|| {
        v_flex()
            .items_end()
            .gap(px(2.))
            .font_caption2()
            .text_secondary(cx)
            .children(label.map(|label| div().font_medium().text_right().child(label)))
            .children(note.map(|note| div().text_right().line_clamp(2).child(note)))
    })
}

fn row_chips(job: &Job, jobs: &JobsModel, cx: &App) -> impl IntoElement + use<> {
    let strongest = Job::role_fit_order();
    let fit = job.triage.as_ref().and_then(|t| t.get("role_fit"));
    let mut chips = wrap_layout(4.);
    if let Some(category) = job.category_label() {
        chips = chips.child(Chip::new(category, SemanticTone::Accent));
    }
    // The strongest fit is the expectation, so it gets no chip.
    if let Some(label) = job
        .fit_label()
        .filter(|_| fit.is_none() || fit != strongest.first())
    {
        chips = chips.child(Chip::new(label, fit_tone(job)));
    }
    if let Some(rank) = job.rank.filter(|r| r.is_finite()) {
        chips = chips.child(Chip::new(
            format!("Rank {}", rank.round() as i64),
            SemanticTone::Info,
        ));
    }
    if job.closed == Some(true) {
        chips = chips.child(Chip::new("Closed", SemanticTone::Problem));
    }
    // No fit, rank or score for these: say so where they would be.
    if job.is_untriaged() {
        chips = chips.child(
            Chip::new("Not triaged yet", SemanticTone::Warning)
                .help("untriaged", Job::UNTRIAGED_NOTE),
        );
    }
    if let Some(drop) = job.prefilter_note() {
        chips = chips
            .child(Chip::new("Next run drops it", SemanticTone::Neutral).help("prefilter", drop));
    }
    // A batch re-triage's state for this row, else whether the triage model has read it.
    if let Some(state) = jobs.batch.read(cx).rows().get(&job.key) {
        let (text, help) = retriage_batch::row_label(state);
        chips = chips.child(Chip::new(text, batch_tone(state)).help("batch", help));
    } else if let Some(m) = job.manual_triage().filter(|m| m.current) {
        let help = retriage::header(m.at, m.model.as_deref(), OffsetDateTime::now_utc());
        chips = chips.child(Chip::new("Manual", SemanticTone::Accent).help("manual", help));
    }
    // Up to three keywords your target summary names.
    let named = job
        .keyword_list()
        .iter()
        .filter(|k| k.target == Some(true))
        .take(3);
    chips.children(named.map(|k| Chip::new(k.term.clone(), SemanticTone::Neutral)))
}

fn fresh_tint(job: &Job, cx: &App) -> gpui_kit::Hsla {
    match job.age_days {
        Some(..4) => SemanticTone::Healthy.foreground(cx),
        Some(4..15) => cx.theme().foreground,
        _ => cx.theme().muted_foreground,
    }
}

fn age_help(job: &Job) -> String {
    let Some(at) = job.fresh_at else {
        return String::new();
    };
    let when = local_date(at);
    if job.fresh_source() == Some(JobFreshSource::Seen) {
        format!("First seen {when}; the board gives no posted date, so it may be older")
    } else {
        format!("Posted {when}")
    }
}

fn row_accessibility_text(job: &Job, jobs: &JobsModel) -> String {
    let subtitle = [Some(job.company.clone()), job.where_label()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let mut parts = vec![job.title.clone(), subtitle];
    parts.extend(job.fit_label());
    if job.is_untriaged() {
        parts.push("not triaged yet".into());
    }
    parts.extend(
        job.pay_label(&jobs.filter().currency)
            .map(|pay| format!("pay {pay}")),
    );
    if let Some(age) = job.age_days {
        let seen = job.fresh_source() == Some(JobFreshSource::Seen);
        parts.push(format!(
            "{} {age} days ago",
            if seen { "first seen" } else { "posted" }
        ));
    }
    parts.extend(JobScore::display(job.priority).map(|p| format!("priority {p}")));
    parts.extend(job_list_presentation::also_posted(
        &jobs.page_index().posting_groups.others(&job.key),
    ));
    parts.extend(source_attribution::accessibility_label(
        job.source(),
        job.source_note(),
    ));
    parts.extend(job.mark().map(|mark| mark.raw_value().to_owned()));
    if job.closed == Some(true) {
        parts.push("closed".into());
    }
    parts.join(", ")
}

// MARK: - The menus of a row

/// The actions of one role, shared by the row's context menu and the detail pane.
///
/// There is no Share: GPUI has no system share menu (see `demo_external`). Copy Link stays.
pub fn job_menu(
    menu: PopupMenu,
    job: &Job,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let AppModels {
        jobs,
        exclusions,
        feedback,
        ..
    } = cx.global::<AppModels>().clone();
    let is = |mark| job.mark() == Some(mark);
    let mark_item = |mark: JobMark, on: &'static str, off: &'static str| {
        let (jobs, job) = (jobs.clone(), job.clone());
        PopupMenuItem::new(if is(mark) { off } else { on })
            .icon(JobBadge::symbol_for_mark(mark))
            .on_click(move |_, _, cx| drop(jobs.update(cx, |m, cx| m.toggle(&job, mark, cx))))
    };
    let menu = menu
        .item(mark_item(JobMark::Saved, "Save", "Unsave"))
        .item(mark_item(
            JobMark::Applied,
            "Mark Applied",
            "Unmark Applied",
        ));
    let menu = if is(JobMark::Applied) {
        stage_menu(menu, job, &jobs, window, cx)
    } else {
        menu
    };
    let menu = menu.item(mark_item(JobMark::Hidden, "Hide", "Unhide"));

    let (retriage, resume) = (jobs.read(cx).retriage.clone(), jobs.read(cx).resume.clone());
    // Shows the cost first and spends only on confirmation; not offered for a posting no run has triaged.
    let menu = menu.when(retriage.read(cx).is_available(), |menu| {
        let reason = retriage.read(cx).blocked_reason(job, cx);
        let title = if job.manual_triage().is_none() {
            "Re-triage posting…"
        } else {
            "Re-run manual triage…"
        };
        let (jobs, job) = (jobs.clone(), job.clone());
        blockable_item(
            menu,
            title,
            IconName::Sparkles,
            reason,
            "Ask the triage model to read this posting again. The cost is shown first.",
            move |cx| jobs.update(cx, |m, cx| m.start_retriage(&job, cx)),
        )
    });
    // Picks this posting's bullets; the cost is shown first and nothing is spent until confirmed.
    let menu = menu.when(resume.read(cx).is_available(), |menu| {
        let reason = resume.read(cx).blocked_reason(job).map(str::to_owned);
        let (build, studio) = ((jobs.clone(), job.clone()), (jobs.clone(), job.clone()));
        let menu = blockable_item(
            menu,
            "Build Tailored Resume…",
            IconName::FileCog,
            reason,
            &format!(
                "Ask {} to pick this posting's bullets for a tailored resume. The cost is shown first.",
                resume_studio_words::MODEL_NAME
            ),
            move |cx| build.0.update(cx, |m, cx| m.start_resume(&build.1, cx)),
        );
        // The Studio window itself spends nothing: it shows the job's versions and edits them (a redraft, inside
        // it, shows its own cost first). A window already open for this job is brought forward.
        let blocked = resume
            .read(cx)
            .open_studio
            .is_none()
            .then(|| "The Studio window cannot be opened from here.".to_owned());
        blockable_item(
            menu,
            "Open Resume Studio",
            IconName::FileSearch,
            blocked,
            "Open the Resume Studio window for this job: its versions, the bullets, the page and how well it covers the posting.",
            move |cx| studio.0.update(cx, |m, cx| m.open_studio(&studio.1, cx)),
        )
    });
    // Every role at the company, not just this one; undone in Settings › Exclude postings. Roles you saved, applied
    // to or hid stay.
    let menu = menu.when(!job.company.trim().is_empty(), |menu| {
        let (jobs, exclusions, feedback, job) = (jobs.clone(), exclusions, feedback, job.clone());
        blockable_item(
            menu,
            &format!("Exclude “{}”", job.company),
            IconName::Ban,
            None,
            "Add this company to Settings › Exclude postings: Jobs hides its roles and the next run drops them.",
            move |cx| confirm_exclusion(&job, &jobs, &exclusions, &feedback, cx),
        )
    });
    let details = {
        let description = jobs
            .read(cx)
            .detail()
            .filter(|d| d.key == job.key)
            .and_then(|d| d.description.clone());
        let job = job.clone();
        PopupMenuItem::new("Copy Job Details")
            .icon(IconName::Copy)
            .on_click(move |_, _, cx| {
                copy_job_details_to_pasteboard(&job, description.as_deref(), cx)
            })
    };
    menu.separator()
        .item(details)
        .item(copy_item(
            "Copy Job Title",
            IconName::TextCursor,
            job.title.clone(),
        ))
        .when_some(
            job.share_link().or_else(|| job.posting_link()),
            |menu, link| menu.item(copy_item("Copy Link", IconName::Link, link)),
        )
        .when_some(job.posting_link(), |menu, link| {
            menu.item(
                PopupMenuItem::new("Open Posting")
                    .icon(IconName::Compass)
                    .on_click(move |_, _, cx| {
                        external::open(&link, cx);
                    }),
            )
        })
}

fn confirm_exclusion(
    job: &Job,
    jobs: &Entity<JobsModel>,
    exclusions: &Entity<crate::exclusions_model::ExclusionsModel>,
    feedback: &Entity<crate::feedback_coordinator::FeedbackCoordinator>,
    cx: &mut App,
) {
    let company = &job.company;
    let (title, message) = (
        format!("Exclude “{company}”?"),
        format!(
            "Jobs will hide unmarked roles from {company} and future runs will drop them. Roles you saved, applied to, or hid will stay."
        ),
    );
    let action: Action = {
        let (jobs, exclusions, via, job) = (
            jobs.clone(),
            exclusions.clone(),
            feedback.clone(),
            job.clone(),
        );
        Rc::new(move |cx| {
            jobs.update(cx, |m, cx| {
                m.exclude_company(&job, &exclusions, Some(via.clone()), cx)
            })
        })
    };
    feedback.update(cx, |f, cx| {
        f.confirm(title, message, "Exclude Company", action, cx)
    });
}

/// An item with its help, or off with the reason under it: what is off cannot be pointed at for a tooltip.
fn blockable_item(
    menu: PopupMenu,
    title: &str,
    icon: IconName,
    blocked: Option<String>,
    help: &str,
    perform: impl Fn(&mut App) + 'static,
) -> PopupMenu {
    let title = title.to_owned();
    match blocked {
        Some(reason) => menu
            .item(PopupMenuItem::new(title).icon(icon).disabled(true))
            .label(reason),
        None => menu.item(
            explained_item(title, help.to_owned())
                .icon(icon)
                .on_click(move |_, _, cx| perform(cx)),
        ),
    }
}

fn copy_item(label: impl Into<SharedString>, icon: IconName, text: String) -> PopupMenuItem {
    PopupMenuItem::new(label)
        .icon(icon)
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

/// Where the application is, as `JobStageRow` in the detail.
fn stage_menu(
    menu: PopupMenu,
    job: &Job,
    jobs: &Entity<JobsModel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (jobs, key, current) = (jobs.clone(), job.key.clone(), job.stage());
    menu.submenu_with_icon(
        Some(Icon::new(IconName::Flag)),
        "Stage",
        window,
        cx,
        move |menu, _, _| {
            let set = |stage: Option<JobStage>| {
                let (jobs, key) = (jobs.clone(), key.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    drop(jobs.update(cx, |m, cx| m.set_stage(&key, stage, cx)));
                }
            };
            let menu = JobStage::ALL_CASES.into_iter().fold(menu, |menu, stage| {
                menu.item(
                    PopupMenuItem::new(stage.title())
                        .checked(current == Some(stage))
                        .disabled(stage_blocked(stage, current))
                        .on_click(set(Some(stage))),
                )
            });
            menu.when(current.is_some(), |menu| {
                menu.separator().item(
                    PopupMenuItem::new("Set Back to Applied")
                        .icon(IconName::Undo2)
                        .on_click(set(None)),
                )
            })
        },
    )
}

/// vani refuses to swap rejected and withdrawn (marks.CheckTransition); the menu says so up front.
fn stage_blocked(next: JobStage, current: Option<JobStage>) -> bool {
    current.is_some_and(|current| current.is_terminal() && next.is_terminal() && current != next)
}

/// The actions of several roles.
fn selection_menu(
    menu: PopupMenu,
    picked: &[Job],
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let jobs = cx.global::<AppModels>().jobs.clone();
    let batch = jobs.read(cx).batch.clone();
    let n = picked.len();
    let keys: Vec<String> = picked.iter().map(|j| j.key.clone()).collect();
    let menu = menu.when(batch.read(cx).is_available(), |menu| {
        let reason = batch.read(cx).blocked_reason(picked, cx);
        let title = retriage_batch::action_title(&retriage_batch::selection(picked), None);
        let (jobs, picked, keys) = (jobs.clone(), picked.to_vec(), keys.clone());
        blockable_item(
            menu,
            &title,
            IconName::Sparkles,
            reason,
            "Ask the triage model to read these roles again. The cost is shown first.",
            move |cx| {
                jobs.update(cx, |m, cx| {
                    m.set_selected_keys(keys.iter().cloned().collect(), cx)
                });
                batch.update(cx, |m, cx| m.start(&picked, cx));
            },
        )
        .separator()
    });
    let titles: Vec<_> = picked
        .iter()
        .map(|j| format!("{} · {}", j.title, j.company))
        .collect();
    let links: Vec<_> = picked
        .iter()
        .filter_map(|j| j.share_link().or_else(|| j.posting_link()))
        .collect();
    let (exporting, window) = (jobs.read(cx).exporting(), window.window_handle());
    menu.item(copy_item(
        format!("Copy {n} Titles"),
        IconName::TextCursor,
        titles.join("\n"),
    ))
    .when(!links.is_empty(), |menu| {
        menu.item(copy_item(
            format!("Copy {} Links", links.len()),
            IconName::Link,
            links.join("\n"),
        ))
    })
    .item(
        PopupMenuItem::new(format!("Export {n} to Excel…"))
            .icon(IconName::Sheet)
            .disabled(exporting)
            .on_click(move |_, _, cx| {
                let scope = JobsExportScope::Keys(keys.clone());
                drop(export_jobs(&jobs, scope, export_panels(&jobs, window), cx));
            }),
    )
}

#[cfg(test)]
mod tests;
