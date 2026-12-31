//! The landing pane: what is new, what needs doing and whether the daily run is healthy, with every card a way into
//! the pane that owns the detail. All text and ranking come from `vani_kit::home_overview`; this file lays them out.
//! A source that is still loading, or could not be read, has its own look on every card: it never reads as zero or
//! as fine.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, RenderOnce, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, px,
};
use time::OffsetDateTime;
use vani_kit::home_overview::{
    self, HomeOverviewSetupInputs, HomeOverviewSetupItem, HomeOverviewSetupItemState, HomeTarget,
    JobCounts, Reading,
};
use vani_kit::jobs::{Job, JobMark, JobView};
use vani_kit::pipeline::{
    PipelineHealth, PipelineIssueSeverity, PipelineStatus, local_date_time, local_offset,
};
use vani_kit::pipeline_board::PipelineBoard;

use crate::AppModels;
use crate::accessibility_controls::{
    AccessibleSectionCard, AccessibleSpinner, InlineLoadingStatus, accessible_busy_button, heading,
};
use crate::app_model::AppModel;
use crate::jobs_model::JobsModel;
use crate::model_work;
use crate::pipeline_board_view::PipelineBoardView;
use crate::responsive_layout::AdaptiveMetricGrid;
use crate::vani_apply_app::{Pane, show_pane};
use crate::vani_chrome::{
    Chrome as _, MetricValueStyle, PaneScroll, SemanticTone, TextStyles as _, divider,
    metric_value, pane_column, status,
};

const TOP_ROLE_COUNT: usize = 5;
const ACTIVITY_COUNT: usize = 6;
const FIT_NOTE_LENGTH: usize = 80;

pub struct HomeView {
    models: AppModels,
    /// The role whose Save is on its way to vani. One at a time.
    saving: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let models = cx.global::<AppModels>().clone();
        let subscriptions = vec![
            cx.observe(&models.app, |_, _, cx| cx.notify()),
            cx.observe(&models.jobs, |_, _, cx| cx.notify()),
            cx.observe(&models.pipeline, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.models
                        .jobs
                        .update(cx, |jobs, cx| jobs.reload_after_activation(cx));
                }
            }),
        ];
        models.jobs.update(cx, |jobs, cx| {
            if jobs.page().is_none() && !jobs.loading() {
                drop(jobs.refresh(false, cx));
            }
        });
        drop(models.app.update(cx, |app, cx| app.refresh_agent(cx)));
        Self {
            models,
            saving: None,
            _subscriptions: subscriptions,
        }
    }

    // MARK: Readings

    fn jobs_reading(&self, cx: &App) -> Reading<JobCounts> {
        let jobs = self.models.jobs.read(cx);
        match (jobs.error(), jobs.page()) {
            (Some(e), _) => Reading::Failed(e.to_owned()),
            (None, Some(page)) => Reading::Ready(JobCounts::from_page(page)),
            (None, None) => Reading::Pending,
        }
    }

    fn pipeline_reading(&self, cx: &App) -> Reading<PipelineStatus> {
        let pipeline = self.models.pipeline.read(cx);
        match (pipeline.error(), pipeline.status()) {
            (Some(e), _) => Reading::Failed(e.to_owned()),
            (None, Some(status)) => Reading::Ready(status.clone()),
            (None, None) => Reading::Pending,
        }
    }

    fn setup_items(
        &self,
        pipeline: &Reading<PipelineStatus>,
        cx: &App,
    ) -> Vec<HomeOverviewSetupItem> {
        let app = self.models.app.read(cx);
        let chrome: Vec<_> = app.chrome_status().values().cloned().collect();
        // Where Safari is not offered it is off, not unread.
        let safari = if AppModel::SAFARI_IS_OFFERED {
            app.safari_enabled()
        } else {
            Some(false)
        };
        let agent = app.agent_answers() == Some(true);
        let mut items = home_overview::setup_items(&HomeOverviewSetupInputs::new(
            app.store_error().map(str::to_owned),
            app.answers().count(),
            pipeline.clone(),
            home_overview::browser_link(&chrome, safari),
            agent,
        ));
        // An agent that starts when a browser asks is nothing to do.
        let starts = app.agent_starts_on_demand();
        items.retain(|item| item.id != "agent" || agent || !starts);
        items
    }

    // MARK: Actions

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.models.jobs.update(cx, |jobs, cx| jobs.reload(cx));
        drop(
            self.models
                .pipeline
                .update(cx, |pipeline, cx| pipeline.refresh(true, cx)),
        );
        drop(self.models.app.update(cx, |app, cx| app.reload(cx)));
    }

    fn save(&mut self, key: String, cx: &mut Context<Self>) {
        if self.saving.is_some() {
            return;
        }
        self.saving = Some(key.clone());
        cx.notify();
        let saved = self
            .models
            .jobs
            .update(cx, |jobs, cx| jobs.set_mark(&key, Some(JobMark::Saved), cx));
        drop(model_work::run(cx, async move |this, cx| {
            saved.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = None;
                cx.notify();
            });
        }));
    }

    /// Changing the view clears the selection, so the view is set first and the selection after.
    fn open(&self, key: String, cx: &mut App) {
        self.models.jobs.update(cx, |jobs, cx| {
            if jobs.view() != JobView::New {
                jobs.set_view(JobView::New, cx);
            }
            jobs.set_selection(Some(key), cx);
        });
        show_pane(Pane::Jobs, cx);
    }

    // MARK: Header

    fn header(
        &self,
        now: OffsetDateTime,
        jobs: &Reading<JobCounts>,
        pipeline: &Reading<PipelineStatus>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let local = now.to_offset(local_offset(now));
        let refreshing =
            self.models.jobs.read(cx).loading() || self.models.pipeline.read(cx).loading();
        let line = home_overview::status_line(jobs, pipeline, now, &|at| time_text(at, now));
        h_flex()
            .w_full()
            .items_start()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        Label::new(date_line(local).to_uppercase())
                            .id("home.date")
                            .font_subheadline()
                            .text_secondary(cx),
                    )
                    .child(
                        heading(
                            "home.greeting",
                            home_overview::greeting(local.hour().into()),
                            1,
                        )
                        .font_large_title()
                        .font_bold(),
                    )
                    .child(
                        Label::new(line)
                            .id("home.status")
                            .font_title3()
                            .text_secondary(cx),
                    ),
            )
            .child(
                accessible_busy_button(
                    "home.refresh",
                    "Refresh",
                    "Refreshing",
                    IconName::RefreshCw,
                    refreshing,
                )
                .outline()
                .disabled(refreshing)
                .tooltip("Read roles, pipeline status and answers again")
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    // MARK: Setup

    fn guided_setup_banner(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .id("home.guided_setup")
            .w_full()
            .gap(px(14.))
            .p_4()
            .rounded(px(12.))
            .semantic_surface(SemanticTone::Accent, true, cx)
            .child(Icon::new(IconName::WandSparkles).with_size(px(22.)).text_color(SemanticTone::Accent.foreground(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(heading("home.guided_setup.title", "Set up Vani", 2).font_headline())
                    .child(
                        Label::new(
                            "Add starter boards, set your target summary and run a zero-spend test fetch in one \
                             guided flow.",
                        )
                        .id("home.guided_setup.text")
                        .font_callout()
                        .text_secondary(cx),
                    ),
            )
            .child(
                Button::new("home.guided_setup.start")
                    .primary()
                    .label("Start guided setup")
                    .on_click(cx.listener(|this, _, _, cx| this.start_guided_setup(cx))),
            )
    }

    fn start_guided_setup(&self, cx: &mut App) {
        self.models
            .app
            .update(cx, |app, cx| app.open_onboarding_wizard(None, cx));
    }

    /// Nothing once every item is done.
    fn setup_card(
        &self,
        items: Vec<HomeOverviewSetupItem>,
        cx: &mut Context<Self>,
    ) -> Option<AccessibleSectionCard> {
        let total = items.len();
        let mut open: Vec<_> = items
            .into_iter()
            .filter(|i| i.state != HomeOverviewSetupItemState::Done)
            .collect();
        if open.is_empty() {
            return None;
        }
        open.sort_by_key(|item| match item.state {
            HomeOverviewSetupItemState::Problem => 0,
            HomeOverviewSetupItemState::Todo => 1,
            HomeOverviewSetupItemState::Unknown => 2,
            HomeOverviewSetupItemState::Done => 3,
        });
        let trailing = h_flex()
            .gap(px(10.))
            .child(
                Label::new(format!("{} of {total} ready", total - open.len()))
                    .id("home.setup.ready")
                    .font_caption()
                    .text_secondary(cx),
            )
            .child(
                Button::new("home.setup.start")
                    .outline()
                    .small()
                    .label("Start guided setup")
                    .on_click(cx.listener(|this, _, _, cx| this.start_guided_setup(cx))),
            );
        let rows = open
            .into_iter()
            .enumerate()
            .map(|(i, item)| setup_row(i, item, cx).into_any_element());
        let rows: Vec<AnyElement> = rows.collect();
        Some(
            AccessibleSectionCard::new("home.setup", "Needs your attention")
                .icon(IconName::ListChecks)
                .trailing(trailing)
                .child(v_flex().w_full().children(rows)),
        )
    }

    // MARK: Tiles

    fn job_tile(&self, view: JobView, reading: &Reading<JobCounts>, cx: &App) -> Tile {
        let (id, title, icon, tone) = match view {
            JobView::Saved => (
                "home.tiles.saved",
                "Saved",
                IconName::Bookmark,
                status::SAVED,
            ),
            JobView::Applied => (
                "home.tiles.applied",
                "Applied",
                IconName::Send,
                status::APPLIED,
            ),
            _ => (
                "home.tiles.new",
                "New roles",
                IconName::Sparkles,
                SemanticTone::Info,
            ),
        };
        let (value, note) = match reading {
            Reading::Pending => (TileValue::Loading, None),
            Reading::Failed(_) => (TileValue::Unavailable("Could not read"), None),
            Reading::Ready(c) => {
                let n = match view {
                    JobView::Saved => c.saved,
                    JobView::Applied => c.applied,
                    _ => c.new,
                };
                (
                    TileValue::Number(home_overview::count(n)),
                    c.torn.then_some("Ledger was mid-write"),
                )
            }
        };
        let jobs = self.models.jobs.clone();
        let open = Rc::new(move |cx: &mut App| {
            show_view(&jobs, view, cx);
            show_pane(Pane::Jobs, cx);
        });
        Tile {
            id,
            title,
            icon,
            color: tone.foreground(cx),
            value,
            note,
            open,
        }
    }

    fn answers_tile(&self, cx: &App) -> Tile {
        let app = self.models.app.read(cx);
        let count = app.answers().count();
        let (value, note) = if app.store_error().is_some() {
            (TileValue::Unavailable("Bank unreadable"), None)
        } else {
            let n = home_overview::count(i64::try_from(count).unwrap_or(i64::MAX));
            (
                TileValue::Number(n),
                (count == 0).then_some("Nothing saved yet"),
            )
        };
        Tile {
            id: "home.tiles.answers",
            title: "Answers",
            icon: IconName::MessageSquareText,
            color: SemanticTone::Accent.foreground(cx),
            value,
            note,
            open: Rc::new(|cx| show_pane(Pane::Answers, cx)),
        }
    }

    // MARK: Top roles

    fn top_roles_card(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        AccessibleSectionCard::new("home.top_roles", "Top new roles")
            .icon(IconName::Sparkles)
            .trailing(link("home.top_roles.all", "All in Jobs", Pane::Jobs))
            .child(self.top_roles(cx))
    }

    fn top_roles(&self, cx: &mut Context<Self>) -> AnyElement {
        const ID: &str = "home.top_roles.placeholder";
        let model = self.models.jobs.clone();
        let jobs = model.read(cx);
        if let Some(e) = jobs.error() {
            let text = format!("Could not load roles: {}", home_overview::one_line(e, 160));
            let again = small_button("home.top_roles.retry", "Try again")
                .on_click(move |_, _, cx| model.update(cx, |jobs, cx| jobs.reload(cx)));
            return with_button(
                placeholder(
                    ID,
                    IconName::TriangleAlert,
                    text,
                    Some(SemanticTone::Warning),
                    cx,
                ),
                again,
            );
        }
        let Some(page) = jobs.page() else {
            return InlineLoadingStatus::new("home.top_roles.loading", "Loading roles…")
                .into_any_element();
        };
        if jobs.view() != JobView::New {
            let text = format!(
                "Jobs is showing “{}”, so the new roles are not loaded.",
                jobs.view().title()
            );
            let show = small_button("home.top_roles.show_new", "Show new roles")
                .on_click(move |_, _, cx| show_view(&model, JobView::New, cx));
            return with_button(placeholder(ID, IconName::ListFilter, text, None, cx), show);
        }
        let narrowed = !jobs.filter().is_empty() || !jobs.query().is_empty();
        let top = home_overview::top_roles(jobs.jobs(), TOP_ROLE_COUNT);
        if !top.is_empty() {
            let rows: Vec<_> = top
                .into_iter()
                .enumerate()
                .map(|(i, job)| self.role_row(i, &job, cx))
                .collect();
            return v_flex()
                .w_full()
                .children(rows)
                .when(narrowed, |this| {
                    this.child(
                        Label::new("Filtered by what Jobs has set.")
                            .id("home.top_roles.filtered")
                            .font_caption()
                            .text_secondary(cx),
                    )
                })
                .into_any_element();
        }
        let has_new = page.count(JobView::New) > 0;
        if has_new && narrowed {
            let text = "New roles exist, but the search or filters set in Jobs hide them.";
            let open = small_button("home.top_roles.open_jobs", "Open Jobs")
                .on_click(|_, _, cx| show_pane(Pane::Jobs, cx));
            return with_button(placeholder(ID, IconName::ListFilter, text, None, cx), open);
        }
        if has_new {
            let text = "None of the new roles is open and unmarked.";
            return placeholder(ID, IconName::Briefcase, text, None, cx);
        }
        let note = page
            .pending
            .as_ref()
            .and_then(|p| p.footer_note())
            .map(|n| format!(" {n}."));
        let text = format!("No new roles right now.{}", note.unwrap_or_default());
        placeholder(ID, IconName::Inbox, text, None, cx)
    }

    fn role_row(&self, i: usize, job: &Job, cx: &mut Context<Self>) -> AnyElement {
        let place = [
            Some(job.company.clone()),
            job.where_label(),
            job.age_label(),
        ];
        let place = place
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let title = home_overview::one_line(&job.title, 200);
        let score = job
            .priority
            .or(job.relevance)
            .filter(|s| s.is_finite())
            .map(|s| {
                let score = s.clamp(0., 100.).round() as i64;
                let (name, help) = if job.priority.is_some() {
                    ("Priority", "Priority: relevance discounted by age")
                } else {
                    ("Relevance", "Relevance to your target summary")
                };
                div()
                    .id("score")
                    .test_support()
                    .flex_shrink_0()
                    .role(Role::Label)
                    .aria_label(format!("{name} {score} out of 100"))
                    .tooltip(move |window, cx| Tooltip::new(help).build(window, cx))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded_full()
                    .bg(SemanticTone::Accent.surface_fill(cx))
                    .font_caption()
                    .font_semibold()
                    .child(score.to_string())
            });
        let (saved, opened) = (job.key.clone(), job.key.clone());
        let is_saving = self.saving.as_deref() == Some(job.key.as_str());
        let id = SharedString::from(format!("home.top_roles.{i}"));
        v_flex()
            .id(id)
            .test_support()
            .w_full()
            .when(i > 0, |this| this.child(divider(cx)))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .py_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                Label::new(title.clone())
                                    .id("title")
                                    .font_semibold()
                                    .line_clamp(2),
                            )
                            .child(
                                Label::new(home_overview::one_line(&place, 200))
                                    .id("place")
                                    .font_callout()
                                    .text_secondary(cx)
                                    .line_clamp(1),
                            )
                            .children(home_overview::fit_note(job, FIT_NOTE_LENGTH).map(|note| {
                                Label::new(note)
                                    .id("fit")
                                    .font_caption()
                                    .text_secondary(cx)
                                    .line_clamp(2)
                            })),
                    )
                    .children(score)
                    .child(
                        accessible_busy_button(
                            "save",
                            "Save",
                            "Saving",
                            IconName::Bookmark,
                            is_saving,
                        )
                        .outline()
                        .small()
                        // Every row has a Save: the name says whose this one is.
                        .accessibility_label(format!(
                            "{} {title}",
                            if is_saving { "Saving" } else { "Save" }
                        ))
                        .tooltip("Save this role")
                        .disabled(self.saving.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| this.save(saved.clone(), cx))),
                    )
                    .child(
                        Button::new("open")
                            .outline()
                            .small()
                            .icon(IconName::CircleArrowRight)
                            .label("Open")
                            .accessibility_label(format!("Open {title}"))
                            .tooltip("Open in Jobs")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open(opened.clone(), cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    // MARK: Pipeline

    fn pipeline_card(
        &self,
        reading: &Reading<PipelineStatus>,
        now: OffsetDateTime,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let card = AccessibleSectionCard::new("home.pipeline", "Pipeline")
            .icon(IconName::Activity)
            .trailing(link("home.pipeline.open", "Open Pipeline", Pane::Pipeline));
        let model = self.models.pipeline.clone();
        match reading {
            Reading::Pending => card.child(InlineLoadingStatus::new(
                "home.pipeline.loading",
                "Reading status…",
            )),
            Reading::Failed(why) => {
                let text = format!(
                    "vani could not report its status: {}",
                    home_overview::one_line(why, 200)
                );
                let again =
                    small_button("home.pipeline.retry", "Try again").on_click(move |_, _, cx| {
                        drop(model.update(cx, |pipeline, cx| pipeline.refresh(true, cx)))
                    });
                let tone = Some(SemanticTone::Problem);
                card.child(with_button(
                    placeholder(
                        "home.pipeline.placeholder",
                        IconName::OctagonX,
                        text,
                        tone,
                        cx,
                    ),
                    again,
                ))
            }
            Reading::Ready(status) => {
                let checked_at = model.read(cx).checked_at();
                card.child(health_line(status, now, cx))
                    .children(
                        PipelineBoard::present(&status.last_run)
                            .map(|b| PipelineBoardView::new(b).compact()),
                    )
                    .children(issue_lines(status, now, cx))
                    .children(schedule_line(status, cx))
                    .children(checked_at.map(|at| {
                        Label::new(format!("Checked {}", clock_text(at)))
                            .id("home.pipeline.checked")
                            .font_caption2()
                            .text_secondary(cx)
                    }))
            }
        }
    }

    // MARK: Activity

    fn activity_card(&self, now: OffsetDateTime, cx: &App) -> impl IntoElement + use<> {
        let app = self.models.app.read(cx);
        let card = AccessibleSectionCard::new("home.activity", "Recent activity")
            .icon(IconName::Clock)
            .trailing(link("home.activity.all", "See all", Pane::Activity));
        const ID: &str = "home.activity.placeholder";
        let rows = home_overview::recent_activity(app.activity(), ACTIVITY_COUNT);
        if rows.is_empty() {
            return card.child(if app.store_error().is_some() {
                let text = "The activity log is unavailable: the answer bank could not be read.";
                placeholder(ID, IconName::TriangleAlert, text, Some(SemanticTone::Warning), cx)
            } else {
                let text = "No activity yet. Saves, fills and edits from your browsers and this app appear here.";
                placeholder(ID, IconName::Clock, text, None, cx)
            });
        }
        card.child(v_flex().w_full().children(rows.into_iter().map(|row| {
            let when = match row.at {
                Some(at) => PipelineStatus::age((now - at).as_seconds_f64()),
                None => "time unknown".to_owned(),
            };
            v_flex()
                .id(SharedString::from(format!("home.activity.{}", row.id)))
                .test_support()
                .w_full()
                .when(row.id > 0, |this| this.child(divider(cx)))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(10.))
                        .py(px(6.))
                        .child(
                            Icon::new(symbol_icon(&row.symbol))
                                .with_size(px(16.))
                                .flex_shrink_0()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(Label::new(row.title).id("title").line_clamp(1))
                                .child(
                                    Label::new(row.detail)
                                        .id("detail")
                                        .font_caption()
                                        .text_secondary(cx)
                                        .line_clamp(1),
                                ),
                        )
                        .child(
                            Label::new(when)
                                .id("when")
                                .flex_shrink_0()
                                .font_caption()
                                .text_secondary(cx),
                        ),
                )
        })))
    }
}

impl Render for HomeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = OffsetDateTime::now_utc();
        let jobs = self.jobs_reading(cx);
        let pipeline = self.pipeline_reading(cx);
        // The guided setup is offered on its own while the config has no boards.
        let has_no_boards = matches!(&pipeline, Reading::Ready(s) if s.config.ok && s.config.boards.unwrap_or(0) == 0);
        let items = self.setup_items(&pipeline, cx);
        PaneScroll::new("home")
            .column(pane_column().gap_5())
            .child(self.header(now, &jobs, &pipeline, cx))
            .children(has_no_boards.then(|| self.guided_setup_banner(cx)))
            .children(self.setup_card(items, cx))
            .child(
                // Pipeline health has its own card below, so it is not repeated as a tile.
                AdaptiveMetricGrid::new("home.tiles")
                    .min_item_width(140.)
                    .max_columns(4)
                    .spacing(12.)
                    .child(self.job_tile(JobView::New, &jobs, cx))
                    .child(self.job_tile(JobView::Saved, &jobs, cx))
                    .child(self.job_tile(JobView::Applied, &jobs, cx))
                    .child(self.answers_tile(cx)),
            )
            .child(self.top_roles_card(cx))
            .child(
                // Side by side from 640 points, one over the other below that.
                AdaptiveMetricGrid::new("home.status_cards")
                    .min_item_width(314.)
                    .max_columns(2)
                    .spacing(12.)
                    .child(self.pipeline_card(&pipeline, now, cx))
                    .child(self.activity_card(now, cx)),
            )
    }
}

fn show_view(jobs: &Entity<JobsModel>, view: JobView, cx: &mut App) {
    jobs.update(cx, |jobs, cx| {
        if jobs.view() != view {
            jobs.set_view(view, cx);
        }
    });
}

// MARK: - Times

/// "Sunday, December 27".
fn date_line(local: OffsetDateTime) -> String {
    format!("{}, {} {}", local.weekday(), local.month(), local.day())
}

/// "6:02 AM", in the machine's zone.
fn clock_text(at: OffsetDateTime) -> String {
    let whole = local_date_time(at);
    whole
        .split_once(" at ")
        .map_or(whole.clone(), |(_, clock)| clock.to_owned())
}

/// Today's times as "6:02 AM"; earlier ones with their date.
fn time_text(at: OffsetDateTime, now: OffsetDateTime) -> String {
    let day = |t: OffsetDateTime| t.to_offset(local_offset(t)).date();
    if day(at) == day(now) {
        clock_text(at)
    } else {
        local_date_time(at)
    }
}

// MARK: - Pieces

/// The icon for a symbol name of the kit's, which are SF Symbols names.
pub(crate) fn symbol_icon(name: &str) -> IconName {
    match name {
        "globe" => IconName::Globe,
        "safari" => IconName::Compass,
        "macwindow" => IconName::AppWindow,
        "checkmark.circle.fill" => IconName::CircleCheck,
        "exclamationmark.triangle.fill" => IconName::TriangleAlert,
        "xmark.octagon.fill" => IconName::OctagonX,
        "xmark.circle.fill" => IconName::CircleX,
        "stop.circle.fill" => IconName::CircleStop,
        "arrow.triangle.2.circlepath" => IconName::RefreshCw,
        "doc.text.magnifyingglass" => IconName::FileSearch,
        "hourglass" => IconName::Hourglass,
        "list.bullet" => IconName::List,
        "plus.circle" => IconName::CirclePlus,
        _ => IconName::CircleQuestionMark,
    }
}

fn link(id: &'static str, title: &'static str, pane: Pane) -> Button {
    Button::new(id)
        .link()
        .small()
        .label(title)
        .on_click(move |_, _, cx| show_pane(pane, cx))
}

fn small_button(id: &'static str, title: &'static str) -> Button {
    Button::new(id).outline().small().label(title)
}

/// A line under a card's title that says why there is nothing to show.
fn placeholder(
    id: &'static str,
    icon: IconName,
    text: impl Into<SharedString>,
    tone: Option<SemanticTone>,
    cx: &App,
) -> AnyElement {
    let color = tone.map_or(cx.theme().muted_foreground, |tone| tone.foreground(cx));
    icon_line(id, icon, text, color)
        .font_callout()
        .py(px(6.))
        .into_any_element()
}

fn icon_line(id: &'static str, icon: IconName, text: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(
            Icon::new(icon)
                .with_size(px(15.))
                .flex_shrink_0()
                .mt(px(2.5))
                .text_color(color),
        )
        .child(Label::new(text).id(id).flex_1().min_w_0().text_color(color))
}

fn with_button(line: AnyElement, button: Button) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(6.))
        .child(line)
        .child(h_flex().child(button))
        .into_any_element()
}

fn setup_row(i: usize, item: HomeOverviewSetupItem, cx: &App) -> AnyElement {
    let (icon, tone, action) = match item.state {
        HomeOverviewSetupItemState::Problem => (IconName::OctagonX, SemanticTone::Problem, "Fix"),
        HomeOverviewSetupItemState::Unknown => {
            (IconName::CircleQuestionMark, SemanticTone::Warning, "Check")
        }
        HomeOverviewSetupItemState::Todo | HomeOverviewSetupItemState::Done => {
            (IconName::CircleDashed, SemanticTone::Info, "Set up")
        }
    };
    let pane = match item.target {
        HomeTarget::Jobs => Pane::Jobs,
        HomeTarget::Pipeline => Pane::Pipeline,
        HomeTarget::Answers => Pane::Answers,
        HomeTarget::Activity => Pane::Activity,
        HomeTarget::Browsers => Pane::Browsers,
        HomeTarget::Settings => Pane::Settings,
    };
    let muted = cx.theme().muted_foreground;
    v_flex()
        .w_full()
        .when(i > 0, |this| this.child(divider(cx)))
        .child(
            Button::new(SharedString::from(format!("home.setup.{}", item.id)))
                .ghost()
                .w_full()
                .h_auto()
                .px(px(4.))
                .accessibility_label(format!("{}, {}, {action}", item.title, item.detail))
                .on_click(move |_, _, cx| show_pane(pane, cx))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(10.))
                        .py_2()
                        .whitespace_normal()
                        .child(
                            Icon::new(icon)
                                .with_size(px(16.))
                                .flex_shrink_0()
                                .text_color(tone.foreground(cx)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(div().font_body().font_medium().child(item.title))
                                .child(
                                    div()
                                        .font_caption()
                                        .text_secondary(cx)
                                        .line_clamp(2)
                                        .child(item.detail),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_callout()
                                .text_color(cx.theme().link)
                                .child(action),
                        )
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .with_size(px(12.))
                                .flex_shrink_0()
                                .text_color(muted),
                        ),
                ),
        )
        .into_any_element()
}

fn health_line(status: &PipelineStatus, now: OffsetDateTime, cx: &App) -> impl IntoElement + use<> {
    let health = status.health(now);
    let tone = match health {
        PipelineHealth::Healthy => status::HEALTHY,
        PipelineHealth::Warning => status::WARNING,
        PipelineHealth::Problem => status::PROBLEM,
    };
    let icon = symbol_icon(home_overview::health_symbol(health));
    h_flex()
        .w_full()
        .gap_2()
        .child(
            Icon::new(icon)
                .with_size(px(20.))
                .flex_shrink_0()
                .text_color(tone.foreground(cx)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    heading(
                        "home.pipeline.health",
                        home_overview::health_title(health),
                        3,
                    )
                    .font_title3()
                    .font_semibold(),
                )
                .child(
                    Label::new(home_overview::run_headline(&status.last_run, now))
                        .id("home.pipeline.run")
                        .font_callout()
                        .text_secondary(cx),
                ),
        )
}

fn issue_lines(status: &PipelineStatus, now: OffsetDateTime, cx: &App) -> Vec<AnyElement> {
    const SHOWN: usize = 3;
    let issues = status.issues(now);
    let more = issues.len().saturating_sub(SHOWN);
    let mut lines: Vec<AnyElement> = issues
        .into_iter()
        .take(SHOWN)
        .enumerate()
        .map(|(i, issue)| {
            let (icon, tone) = match issue.severity {
                PipelineIssueSeverity::Problem => (IconName::CircleX, SemanticTone::Problem),
                PipelineIssueSeverity::Warning => (IconName::TriangleAlert, SemanticTone::Warning),
            };
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .child(
                    Icon::new(icon)
                        .with_size(px(15.))
                        .flex_shrink_0()
                        .mt(px(2.5))
                        .text_color(tone.foreground(cx)),
                )
                .child(
                    Label::new(issue.title)
                        .id(SharedString::from(format!("home.pipeline.issue.{i}")))
                        .flex_1()
                        .min_w_0()
                        .font_callout(),
                )
                .into_any_element()
        })
        .collect();
    if more > 0 {
        let more = Label::new(format!("and {more} more"))
            .id("home.pipeline.more")
            .font_caption()
            .text_secondary(cx);
        lines.push(more.into_any_element());
    }
    lines
}

fn schedule_line(status: &PipelineStatus, cx: &App) -> Option<impl IntoElement + use<>> {
    let schedule = &status.schedule;
    let (icon, text, tone) = if schedule.is_unkept() {
        let text = "Schedule not kept: no daemon is running".to_owned();
        (IconName::CalendarX, text, Some(SemanticTone::Warning))
    } else if let Some(next) = schedule.next_run {
        (
            IconName::Calendar,
            format!("Next run {}", local_date_time(next)),
            None,
        )
    } else if !schedule.ok {
        let text = "Next run unknown: the schedule could not be read".to_owned();
        (IconName::CalendarX, text, Some(SemanticTone::Warning))
    } else {
        return None;
    };
    let color = tone.map_or(cx.theme().muted_foreground, |tone| tone.foreground(cx));
    Some(icon_line("home.pipeline.schedule", icon, text, color).font_caption())
}

// MARK: - Tile

enum TileValue {
    Loading,
    Unavailable(&'static str),
    Number(String),
}

/// A count that opens the pane it counts.
#[derive(IntoElement)]
struct Tile {
    id: &'static str,
    title: &'static str,
    icon: IconName,
    color: Hsla,
    value: TileValue,
    note: Option<&'static str>,
    open: Rc<dyn Fn(&mut App)>,
}

impl RenderOnce for Tile {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let said = match &self.value {
            TileValue::Loading => format!("Loading {}", self.title),
            TileValue::Unavailable(why) => format!("{}, {why}", self.title),
            TileValue::Number(n) => format!("{}, {n}", self.title),
        };
        let said = self
            .note
            .map_or(said.clone(), |note| format!("{said}, {note}"));
        let value = match self.value {
            TileValue::Loading => {
                AccessibleSpinner::new("loading", &format!("Loading {}", self.title))
                    .into_any_element()
            }
            TileValue::Unavailable(why) => {
                let color = SemanticTone::Warning.foreground(cx);
                h_flex()
                    .gap(px(6.))
                    .font_headline()
                    .text_color(color)
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .with_size(px(15.))
                            .flex_shrink_0(),
                    )
                    .child(div().flex_1().min_w_0().child(why))
                    .into_any_element()
            }
            TileValue::Number(n) => {
                metric_value("value", n, MetricValueStyle::Hero).into_any_element()
            }
        };
        let open = self.open;
        Button::new(self.id)
            .outline()
            .rounded(px(12.))
            .w_full()
            .h_full()
            .min_h(px(112.))
            .p(px(14.))
            .bg(cx.theme().group_box)
            .border_color(cx.theme().border)
            .accessibility_label(said)
            .tooltip(format!("Opens {}", self.title))
            .on_click(move |_, _, cx| open(cx))
            .child(
                v_flex()
                    .size_full()
                    .justify_start()
                    .gap_2()
                    .whitespace_normal()
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(6.))
                            .child(
                                Icon::new(self.icon)
                                    .with_size(px(18.))
                                    .flex_shrink_0()
                                    .text_color(self.color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_subheadline()
                                    .font_medium()
                                    .text_secondary(cx)
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .child(self.title),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .with_size(px(12.))
                                    .flex_shrink_0()
                                    .text_color(muted),
                            ),
                    )
                    .child(h_flex().w_full().min_h(px(34.)).child(value))
                    .children(
                        self.note
                            .map(|note| div().font_caption().text_secondary(cx).child(note)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests;
