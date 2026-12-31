//! Ports `InsightsView.swift`: charts over the jobs the list currently selects.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, PathBuilder, Pixels,
    Point, Render, RenderOnce, Role, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, UniformListScrollHandle, Window, canvas, div, fill, point, px, relative, rems,
    size, uniform_list,
};
use vani_kit::job_list_presentation::JobsPageIndex;
use vani_kit::jobs::{self, Job, JobFilter, JobFreshSource, JobPay, JobsStats, JobsStatsSalary};

use crate::AppModels;
use crate::accessibility_controls::{AccessibleSpinner, heading};
use crate::jobs_model::JobsModel;
use crate::responsive_layout::{AdaptiveMetricGrid, ScaledAnalyticsCard};
use crate::skills_to_build_view::SkillsToBuildCard;
use crate::vani_chrome::{SemanticTone, TextStyles as _, one_line};

/// Presentation mode for `InsightsPanel`: a compact horizontal ribbon (`Strip`)
/// or an expanded adaptive multi-row grid (`Grid`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InsightsLayoutMode {
    #[default]
    Strip,
    Grid,
}

impl InsightsLayoutMode {
    pub const ALL_CASES: [Self; 2] = [Self::Strip, Self::Grid];

    pub fn title(self) -> &'static str {
        match self {
            Self::Strip => "Strip",
            Self::Grid => "Grid",
        }
    }
}

/// Presentation mode for the `Relevance × age` card: scatter plot (`Chart`) or
/// keyboard-navigable data table (`Table`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScatterPresentationMode {
    #[default]
    Chart,
    Table,
}

impl ScatterPresentationMode {
    pub const ALL_CASES: [Self; 2] = [Self::Chart, Self::Table];

    pub fn title(self) -> &'static str {
        match self {
            Self::Chart => "Chart",
            Self::Table => "Table",
        }
    }
}

/// The scatter's strip width: its six-word key needs more room than a bar list.
const SCATTER_WIDTH: f32 = 340.;
/// And a list whose rows say more than their count, or a chart of seven columns, more than a plain bar list.
const DETAILED_WIDTH: f32 = 300.;
const STRIP_HEIGHT: f32 = 150.;
const CHART_HEIGHT: f32 = 185.;

/// Charts over the jobs the list currently selects (view, search and
/// filters): where relevance and freshness fall, how triage read the roles,
/// which skills they ask for and who is hiring. The scores are Vani's
/// display-only ones (`vani jobs`); nothing here changes what the engine keeps.
pub struct InsightsPanel {
    jobs: Entity<JobsModel>,
    skills: Entity<SkillsToBuildCard>,
    max_expanded_height: f32,
    layout_mode: InsightsLayoutMode,
    scatter_mode: ScatterPresentationMode,
    plot_focus: FocusHandle,
    /// Where the scatter was last drawn, to place a click on it.
    plot: Rc<Cell<Bounds<Pixels>>>,
    table_scroll: UniformListScrollHandle,
    _jobs: Subscription,
}

impl InsightsPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let jobs = cx.global::<AppModels>().jobs.clone();
        Self {
            _jobs: cx.observe(&jobs, |_, _, cx| cx.notify()),
            skills: cx.new(|cx| SkillsToBuildCard::new(window, cx)),
            jobs,
            max_expanded_height: 360.,
            layout_mode: InsightsLayoutMode::default(),
            scatter_mode: ScatterPresentationMode::default(),
            plot_focus: cx.focus_handle(),
            plot: Rc::default(),
            table_scroll: UniformListScrollHandle::new(),
        }
    }

    /// Maximum height of the expanded grid's scroll region. The Jobs pane gives it from the window's height, so the
    /// list and the detail stay visible.
    pub fn set_max_expanded_height(&mut self, points: f32, cx: &mut Context<Self>) {
        if self.max_expanded_height != points {
            self.max_expanded_height = points;
            cx.notify();
        }
    }

    fn is_grid(&self) -> bool {
        self.layout_mode == InsightsLayoutMode::Grid
    }

    fn summary(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let jobs = self.jobs.read(cx);
        let is_filtered = !jobs.filter().is_empty();
        let words = jobs.stats().map(|s| {
            let roles = format!(
                "{} {}",
                s.total,
                if s.total == 1 { "role" } else { "roles" }
            );
            (
                roles,
                basis_text(s),
                s.insight.as_ref().and_then(|i| i.warning.clone()),
            )
        });
        let mode = self.layout_mode;
        let picker = segmented(
            "insights.layout",
            "Insights layout",
            match mode {
                InsightsLayoutMode::Strip => "Switch to expanded grid to view all chart rows",
                InsightsLayoutMode::Grid => "Switch to compact horizontal strip",
            },
            InsightsLayoutMode::ALL_CASES.map(InsightsLayoutMode::title),
            mode as usize,
            cx.listener(|this, index: &usize, _, cx| {
                this.layout_mode = InsightsLayoutMode::ALL_CASES[*index];
                cx.notify();
            }),
        );
        h_flex()
            .w_full()
            .gap_2()
            .font_callout()
            .map(|this| match words {
                None => this.child(div().flex_1()),
                Some((roles, basis, warning)) => this
                    .child(
                        heading("insights.total", roles, 2)
                            .flex_shrink_0()
                            .font_headline(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_secondary(cx)
                            .child(one_line("insights.basis", basis).into_any_element()),
                    )
                    .children(warning.map(|w| {
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .small()
                                    .flex_shrink_0()
                                    .text_color(SemanticTone::Warning.foreground(cx)),
                            )
                            .child(one_line("insights.warning", w))
                    })),
            })
            .child(
                div()
                    .id("jobs.insights.layout")
                    .flex_shrink_0()
                    .child(picker),
            )
            .when(is_filtered, |this| {
                this.child(
                    Button::new("insights.clearFilters")
                        .outline()
                        .small()
                        .label("Clear Filters")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.jobs.update(cx, |jobs, cx| jobs.clear_filter(cx));
                        })),
                )
            })
    }

    fn cards(&self, stats: &JobsStats, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let grid = self.is_grid();
        let scrolls = !grid;
        let chart_height = if grid { CHART_HEIGHT } else { STRIP_HEIGHT };
        let card = |id: &'static str, title: &str, help: &'static str, content: AnyElement| {
            ScaledAnalyticsCard::new(id, title.to_owned(), help)
                .expanded(grid)
                .strip_size(DETAILED_WIDTH, STRIP_HEIGHT)
                .child(content)
                .into_any_element()
        };
        let mode = self.scatter_mode;
        let scatter_picker = segmented(
            "insights.scatter.presentation",
            "Relevance × age presentation",
            match mode {
                ScatterPresentationMode::Chart => "Switch to accessible data table",
                ScatterPresentationMode::Table => "Switch to scatter chart",
            },
            ScatterPresentationMode::ALL_CASES.map(ScatterPresentationMode::title),
            mode as usize,
            cx.listener(|this, index: &usize, _, cx| {
                this.scatter_mode = ScatterPresentationMode::ALL_CASES[*index];
                cx.notify();
            }),
        );
        let mut cards = vec![
            ScaledAnalyticsCard::new(
                "jobs.insights.scatter",
                "Relevance × age",
                "Each dot is a role in the list: up is more relevant, left is newer. Triangles are dated by when Vani first saw them; the board gave no date. Click a dot or switch to Table mode to inspect and open roles.",
            )
            .expanded(grid)
            .strip_size(SCATTER_WIDTH, STRIP_HEIGHT)
            .expanded_height(CHART_HEIGHT, None)
            .trailing(div().id("jobs.insights.scatter.mode").child(scatter_picker))
            .child(div().w_full().h(px(chart_height)).child(self.scatter(window, cx)))
            .into_any_element(),
            card(
                "jobs.insights.fit",
                "Role fit",
                "How triage read each role against your target roles. Click a bar to filter by it.",
                self.fit_bars(stats, scrolls, cx).into_any_element(),
            ),
            div()
                .id("jobs.insights.skills")
                .when(grid, |this| this.w_full())
                .when(!grid, |this| this.flex_shrink_0())
                .child(self.skills.clone())
                .into_any_element(),
            card(
                "jobs.insights.age",
                "Age",
                "How long ago roles were posted. The lighter part is dated by first sight, an upper bound on age.",
                age_bars(stats, chart_height, cx).into_any_element(),
            ),
            card(
                "jobs.insights.keywords",
                "Top keywords",
                "Skills and tools the most roles mention, without each company's standard blurb. Rows marked with a Target badge are named in your target summary.",
                keyword_bars(stats, scrolls, cx),
            ),
            card(
                "jobs.insights.companies",
                "Companies",
                "Roles per company, with each row's total count and strong-fit count shown beside the bar.",
                company_bars(stats, scrolls, cx),
            ),
        ];
        if let Some(pay) = &stats.salary {
            cards.push(
                ScaledAnalyticsCard::new(
                    "jobs.insights.pay",
                    format!("Pay ({})", pay.currency),
                    "Roles by the middle of the yearly pay their posting states, in the filter's currency. Roles stating no pay, or pay only in another currency, are counted below, not charted.",
                )
                .expanded(grid)
                .strip_size(SCATTER_WIDTH, STRIP_HEIGHT)
                .child(pay_bars(pay, chart_height, cx))
                .into_any_element(),
            );
        }
        if stats.state.is_some() {
            cards.push(card(
                "jobs.insights.places",
                "Where",
                "Roles the board lists as remote, then roles per US state, as the board's location names them (not triage's work-mode reading). Click a bar to filter by it.",
                self.where_bars(stats, scrolls, cx),
            ));
        }
        cards
    }

    fn fit_bars(&self, stats: &JobsStats, scrolls: bool, cx: &mut Context<Self>) -> LabeledBars {
        let fits = &self.jobs.read(cx).filter().fits;
        let rows = fit_rows(&stats.fit, fits, cx);
        LabeledBars::new("insights.fit", rows, scrolls)
            .on_tap("Toggles fit filter", self.filtering(toggle_fit))
    }

    fn where_bars(&self, stats: &JobsStats, scrolls: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = where_rows(stats, self.jobs.read(cx).filter(), cx);
        if rows.is_empty() {
            return unavailable(
                "insights.places.empty",
                "No locations",
                IconName::MapPinOff,
                cx,
            )
            .into_any_element();
        }
        LabeledBars::new("insights.places", rows, scrolls)
            .on_tap("Toggles location filter", self.filtering(toggle_place))
            .into_any_element()
    }

    /// A row's click: the list's filter with that row's value turned over.
    fn filtering(&self, change: fn(&mut JobFilter, &str)) -> impl Fn(&str, &mut App) + 'static {
        let jobs = self.jobs.clone();
        move |id, cx| {
            jobs.update(cx, |jobs, cx| {
                let mut filter = jobs.filter().clone();
                change(&mut filter, id);
                jobs.set_filter(filter, cx);
            });
        }
    }

    // MARK: Relevance × age

    fn scatter(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let index = self.jobs.read(cx).page_index().clone();
        if index.scatter_points.is_empty() {
            unavailable(
                "insights.scatter.empty",
                "No dated roles",
                IconName::CircleDashed,
                cx,
            )
            .into_any_element()
        } else if self.scatter_mode == ScatterPresentationMode::Table {
            self.scatter_table(&index).into_any_element()
        } else {
            self.scatter_chart(&index, window, cx).into_any_element()
        }
    }

    /// The dots, the selected role's highlight, and what makes them work by click and by key.
    fn scatter_chart(
        &self,
        index: &Arc<JobsPageIndex>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let points = &index.scatter_points;
        let selection = self.jobs.read(cx).selection().map(str::to_owned);
        let selected = selection
            .as_ref()
            .and_then(|key| index.by_key.get(key))
            .map(|job| Dot::new(job, cx));
        let dots: Vec<Dot> = points.iter().map(|job| Dot::new(job, cx)).collect();
        let grid = cx.theme().border;
        let outline = cx.theme().background;
        let plot = self.plot.clone();
        let is_focused = self.plot_focus.is_focused(window);
        let drawing = canvas(
            move |bounds, _, _| plot.set(bounds),
            move |bounds, (), window, _| {
                for day in AGE_TICKS {
                    let x = bounds.left() + bounds.size.width * age_place(day);
                    window.paint_quad(fill(
                        Bounds::new(point(x, bounds.top()), size(px(1.), bounds.size.height)),
                        grid,
                    ));
                }
                for value in RELEVANCE_TICKS {
                    let y = bounds.top() + bounds.size.height * (1. - value as f32 / 100.);
                    window.paint_quad(fill(
                        Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.))),
                        grid,
                    ));
                }
                for dot in dots {
                    dot.paint(bounds, 3., None, window);
                }
                if let Some(dot) = selected {
                    dot.paint(bounds, 6., Some(outline), window);
                }
            },
        )
        .size_full();
        // Assistive technology gets each dot as a button. They are made only for it: a page holds up to a thousand.
        let buttons = window.is_a11y_active().then(|| {
            points
                .iter()
                .filter_map(|job| {
                    let (x, y) = place(job)?;
                    let (key, jobs) = (job.key.clone(), self.jobs.clone());
                    Some(
                        div()
                            .id(SharedString::from(format!("insights.scatter.point.{key}")))
                            .absolute()
                            .left(relative(x))
                            .top(relative(y))
                            .size(px(8.))
                            .m(px(-4.))
                            .test_support()
                            .role(Role::Button)
                            .aria_label(point_accessibility_label(job))
                            .aria_selected(selection.as_deref() == Some(key.as_str()))
                            .on_click(move |_, _, cx| select(&jobs, &key, cx)),
                    )
                })
                .collect::<Vec<_>>()
        });
        let label = format!("Relevance against age for {} roles", points.len());
        let current = selection
            .and_then(|key| index.by_key.get(&key))
            .map(|job| point_accessibility_label(job));
        let tick = |text: String| {
            div()
                .absolute()
                .whitespace_nowrap()
                .font_caption2()
                .line_height(rems(0.75))
                .child(text)
        };
        v_flex()
            .size_full()
            .text_secondary(cx)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .justify_between()
                    .font_caption2()
                    .line_height(rems(0.875))
                    .child("relevance")
                    .child("days old"),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_stretch()
                    .child(
                        div()
                            .w(rems(1.375))
                            .flex_shrink_0()
                            .relative()
                            .my(PLOT_INSET)
                            .children(RELEVANCE_TICKS.map(|v| {
                                tick(v.to_string())
                                    .right(px(2.))
                                    .top(relative(1. - v as f32 / 100.))
                                    .mt(rems(-0.375))
                            })),
                    )
                    .child(
                        div()
                            .id("insights.scatter.plot")
                            .test_support()
                            .track_focus(&self.plot_focus.clone().tab_index(0).tab_stop(true))
                            .role(Role::Group)
                            .aria_label(label)
                            .when_some(current, |this, current| this.aria_description(current))
                            .flex_1()
                            .min_w_0()
                            .p(PLOT_INSET)
                            .rounded(px(6.))
                            .border_1()
                            .border_color(if is_focused {
                                cx.theme().ring
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .on_click(cx.listener(|this, event: &gpui_kit::ClickEvent, _, cx| {
                                if !event.is_keyboard() {
                                    this.select_nearest(event.position(), cx);
                                }
                            }))
                            .on_key_down(cx.listener(Self::plot_key))
                            .child(
                                div()
                                    .relative()
                                    .size_full()
                                    .child(drawing)
                                    .children(buttons.into_iter().flatten()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .relative()
                    .h(rems(1.))
                    .ml(rems(1.375))
                    .left(PLOT_INSET)
                    .mr(PLOT_INSET * 2.)
                    .children(AGE_TICKS.map(|day| {
                        let tick = tick(day.to_string());
                        if day == MAX_AGE {
                            tick.right_0()
                        } else {
                            tick.left(relative(age_place(day)))
                                .w(rems(2.))
                                .ml(rems(-1.))
                                .text_center()
                        }
                    })),
            )
            .child(fit_key(points, cx))
    }

    fn plot_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "left" | "up" => self.step_selection(-1, cx),
            "right" | "down" => self.step_selection(1, cx),
            "enter" | "space" => {
                let jobs = self.jobs.read(cx);
                let first = jobs
                    .page_index()
                    .scatter_points
                    .first()
                    .map(|job| job.key.clone());
                if let (None, Some(first)) = (jobs.selection(), first) {
                    select(&self.jobs, &first, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn step_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let jobs = self.jobs.read(cx);
        let points = &jobs.page_index().scatter_points;
        let count = points.len() as isize;
        if count == 0 {
            return;
        }
        let current = jobs
            .selection()
            .and_then(|key| points.iter().position(|job| job.key == key));
        let next = match current {
            Some(at) => (at as isize + delta).rem_euclid(count),
            None if delta >= 0 => 0,
            None => count - 1,
        };
        let job = points[next as usize].clone();
        select(&self.jobs, &job.key, cx);
        // The dots are not told one by one as the arrows move over them.
        let feedback = cx.global::<AppModels>().feedback.clone();
        feedback.update(cx, |f, cx| {
            f.announce_status(&point_accessibility_label(&job), cx)
        });
    }

    /// Selects the role whose dot is nearest the click (the kit's rule).
    fn select_nearest(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let bounds = self.plot.get();
        let index = self.jobs.read(cx).page_index().clone();
        let placed: Vec<_> = index
            .scatter_points
            .iter()
            .map(|job| {
                let at = position(place(job)?, bounds);
                Some((f64::from(at.x), f64::from(at.y)))
            })
            .collect();
        if let Some(i) = jobs::nearest(
            (f64::from(at.x), f64::from(at.y)),
            &placed,
            jobs::DEFAULT_RADIUS,
        ) {
            select(&self.jobs, &index.scatter_points[i].key, cx);
        }
    }

    /// Synchronized, keyboard-navigable table alternative for the scatter, with selectable rows of title, fit tier,
    /// relevance, age, and date source.
    fn scatter_table(&self, index: &Arc<JobsPageIndex>) -> impl IntoElement + use<> {
        let count = index.scatter_points.len();
        let (index, jobs) = (index.clone(), self.jobs.clone());
        let list = uniform_list("insights.scatter.table", count, move |range, _, cx| {
            let selection = jobs.read(cx).selection().map(str::to_owned);
            range
                .filter_map(|i| index.scatter_points.get(i))
                .map(|job| {
                    scatter_row(
                        job,
                        selection.as_deref() == Some(job.key.as_str()),
                        &jobs,
                        cx,
                    )
                })
                .collect()
        })
        .track_scroll(&self.table_scroll)
        .size_full();
        div()
            .id("insights.scatter.tableRegion")
            .test_support()
            .role(Role::Group)
            .aria_label(format!("Relevance against age table for {count} roles"))
            .relative()
            .size_full()
            .child(list)
            .vertical_scrollbar(&self.table_scroll)
    }
}

impl Render for InsightsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = v_flex()
            .id("insights.panel")
            .test_support()
            .w_full()
            .min_w_0()
            .px_3()
            .py_2();
        let jobs = self.jobs.read(cx);
        if !jobs.view().is_ranked() {
            // Vani refuses stats of postings no run has triaged (no fit or score to chart).
            return root.child(notice(
                "insights.unranked",
                "These charts show fit, relevance and priority, which postings awaiting triage do not have yet. Open another view to chart ranked roles.",
                IconName::Hourglass,
                cx,
            ));
        }
        let content = match (jobs.stats().cloned(), jobs.stats_error().map(str::to_owned)) {
            (Some(stats), _) if self.is_grid() => div()
                .id("jobs.insights.charts")
                .test_support()
                .w_full()
                .max_h(px(self.max_expanded_height))
                .overflow_y_scrollbar()
                .child(
                    div().w_full().pb(px(6.)).pr_4().child(
                        AdaptiveMetricGrid::new("insights.grid")
                            .min_item_width(320.)
                            .max_columns(3)
                            .spacing(12.)
                            .children(self.cards(&stats, window, cx)),
                    ),
                )
                .into_any_element(),
            (Some(stats), _) => div()
                .id("jobs.insights.charts")
                .test_support()
                .w_full()
                .overflow_x_scrollbar()
                .child(
                    h_flex()
                        .items_start()
                        .gap_3()
                        .pb_4()
                        .children(self.cards(&stats, window, cx)),
                )
                .into_any_element(),
            (None, Some(error)) => {
                notice("insights.error", error, IconName::TriangleAlert, cx).into_any_element()
            }
            (None, None) => h_flex()
                .w_full()
                .min_h(px(120.))
                .justify_center()
                .child(AccessibleSpinner::new(
                    "insights.loading",
                    "Loading insights",
                ))
                .into_any_element(),
        };
        root.gap_2().child(self.summary(cx)).child(content)
    }
}

/// Says what relevance rests on, so a sparse rank is not mistaken for a
/// low one.
pub(crate) fn basis_text(s: &JobsStats) -> String {
    let count = |of: &BTreeMap<String, i64>, name: &str| of.get(name).copied().unwrap_or(0);
    let parts: Vec<String> = [
        ("rank", "by DevPrism rank"),
        ("fit", "by triage fit"),
        ("none", "unread"),
    ]
    .into_iter()
    .map(|(name, words)| (count(&s.basis, name), words))
    .filter(|(n, _)| *n > 0)
    .map(|(n, words)| format!("{n} {words}"))
    .collect();
    let (dated, seen) = (
        count(&s.fresh_source, "posted"),
        count(&s.fresh_source, "seen"),
    );
    format!(
        "relevance: {} · dated by board {dated}, by first sight {seen}",
        parts.join(", ")
    )
}

// MARK: - Small pieces

fn segmented(
    id: &'static str,
    label: &'static str,
    help: &'static str,
    titles: [&'static str; 2],
    selected: usize,
    on_click: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("{id}.group")))
        .test_support()
        .role(Role::Group)
        .aria_label(label)
        .tooltip(move |window, cx| Tooltip::new(help).build(window, cx))
        .child(
            TabBar::new(id)
                .segmented()
                .xsmall()
                .selected_index(selected)
                .children(titles.map(|title| Tab::new().label(title)))
                .on_click(on_click),
        )
}

/// A line that says why there is nothing to chart.
fn notice(
    id: &'static str,
    text: impl Into<SharedString>,
    icon: IconName,
    cx: &App,
) -> gpui_kit::Div {
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .text_secondary(cx)
        .child(Icon::new(icon).small().mt(px(2.)).flex_shrink_0())
        .child(Label::new(text).id(id).flex_1().min_w_0().font_callout())
}

/// What a card shows when its part of the stats is empty.
fn unavailable(
    id: &'static str,
    title: &'static str,
    icon: IconName,
    cx: &App,
) -> impl IntoElement + use<> {
    v_flex()
        .size_full()
        .min_h(px(100.))
        .items_center()
        .justify_center()
        .gap_2()
        .text_secondary(cx)
        .child(Icon::new(icon).with_size(px(24.)))
        .child(Label::new(title).id(id).font_callout().font_semibold())
}

fn select(jobs: &Entity<JobsModel>, key: &str, cx: &mut App) {
    jobs.update(cx, |jobs, cx| jobs.set_selection(Some(key.to_owned()), cx));
}

// MARK: - The scatter's geometry

/// Ages past a year are drawn at the edge, and the axis is square-root
/// scaled, so the recent weeks spread out while months-old roles bunch up.
pub(crate) const MAX_AGE: i64 = 365;
const AGE_TICKS: [i64; 6] = [0, 7, 30, 90, 180, 365];
const RELEVANCE_TICKS: [i64; 3] = [0, 50, 100];
/// Room for half a dot at each edge.
const PLOT_INSET: Pixels = px(7.);

fn age_place(days: i64) -> f32 {
    (days.clamp(0, MAX_AGE) as f32 / MAX_AGE as f32).sqrt()
}

/// Where the role's dot is, as parts of the plot from its top left. Nothing for one that cannot be placed.
fn place(job: &Job) -> Option<(f32, f32)> {
    let relevance = job.relevance.filter(|r| r.is_finite())?;
    Some((
        age_place(job.age_days?),
        1. - (relevance.clamp(0., 100.) / 100.) as f32,
    ))
}

fn position((x, y): (f32, f32), plot: Bounds<Pixels>) -> Point<Pixels> {
    point(
        plot.left() + plot.size.width * x,
        plot.top() + plot.size.height * y,
    )
}

struct Dot {
    at: Option<(f32, f32)>,
    seen: bool,
    color: Hsla,
}

impl Dot {
    fn new(job: &Job, cx: &App) -> Self {
        Self {
            at: place(job),
            seen: is_seen(job),
            color: fit_color(fit_code(job), cx),
        }
    }

    fn paint(&self, plot: Bounds<Pixels>, radius: f32, outline: Option<Hsla>, window: &mut Window) {
        let Some(at) = self.at else { return };
        let at = position(at, plot);
        if let Some(outline) = outline {
            self.shape(at, radius + 1.5, outline, window);
        }
        self.shape(
            at,
            radius,
            if outline.is_some() {
                self.color
            } else {
                self.color.opacity(0.8)
            },
            window,
        );
    }

    fn shape(&self, at: Point<Pixels>, radius: f32, color: Hsla, window: &mut Window) {
        if self.seen {
            let r = px(radius * 1.2);
            let mut path = PathBuilder::fill();
            path.move_to(point(at.x, at.y - r));
            path.line_to(point(at.x + r, at.y + r * 0.8));
            path.line_to(point(at.x - r, at.y + r * 0.8));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        } else {
            let r = px(radius);
            let square = Bounds::new(point(at.x - r, at.y - r), size(r * 2., r * 2.));
            window.paint_quad(fill(square, color).corner_radii(r));
        }
    }
}

fn fit_code(job: &Job) -> &str {
    job.triage
        .as_ref()
        .and_then(|t| t.get("role_fit"))
        .map_or("none", String::as_str)
}

fn is_seen(job: &Job) -> bool {
    job.fresh_source() == Some(JobFreshSource::Seen)
}

fn fit_codes() -> Vec<String> {
    let mut codes = Job::role_fit_order();
    codes.push("none".to_owned());
    codes
}

/// The colours' key, for the tiers that are on the chart.
fn fit_key(points: &[Arc<Job>], cx: &App) -> impl IntoElement + use<> {
    let shown: BTreeSet<&str> = points.iter().map(|job| fit_code(job)).collect();
    let entries = fit_codes()
        .into_iter()
        .filter(|code| shown.contains(code.as_str()))
        .map(|code| {
            h_flex()
                .gap_1()
                .flex_shrink_0()
                .child(div().size(px(7.)).rounded_full().bg(fit_color(&code, cx)))
                .child(Job::label(&code))
        });
    h_flex()
        .flex_shrink_0()
        .flex_wrap()
        .gap_x_2()
        .font_caption2()
        .line_height(rems(0.9375))
        .children(entries.collect::<Vec<_>>())
}

/// Relevance as it is shown: a whole number from 0 to 100, or nothing when there is none to show.
fn shown_relevance(job: &Job) -> Option<i64> {
    job.relevance
        .filter(|r| r.is_finite())
        .map(|r| r.clamp(0., 100.).round() as i64)
}

/// The description of a scatter point or table row for assistive technology, always including role fit,
/// relevance, age, and date source.
pub fn point_accessibility_label(job: &Job) -> String {
    let mut parts = vec![
        job.title.clone(),
        job.company.clone(),
        format!("fit {}", Job::label(fit_code(job))),
    ];
    parts.extend(shown_relevance(job).map(|r| format!("relevance {r}")));
    parts.extend(job.age_days.map(|age| match age {
        0 => "today".to_owned(),
        1 => "1 day old".to_owned(),
        _ => format!("{age} days old"),
    }));
    parts.push(
        if is_seen(job) {
            "dated by first sight"
        } else {
            "dated by board"
        }
        .to_owned(),
    );
    parts.join(", ")
}

fn scatter_row(
    job: &Arc<Job>,
    is_selected: bool,
    jobs: &Entity<JobsModel>,
    cx: &App,
) -> impl IntoElement + use<> {
    let code = fit_code(job);
    let tint = fit_color(code, cx);
    let accent = SemanticTone::Accent.foreground(cx);
    let relevance = shown_relevance(job).map_or("—".to_owned(), |r| r.to_string());
    let age = job.age_days.map_or("—".to_owned(), |age| {
        if age == 0 {
            "today".into()
        } else {
            format!("{age}d")
        }
    });
    let (source, symbol) = if is_seen(job) {
        ("First seen", IconName::Triangle)
    } else {
        ("Board date", IconName::Circle)
    };
    let (key, jobs) = (job.key.clone(), jobs.clone());
    let words = v_flex()
        .flex_1()
        .min_w_0()
        .items_start()
        .child(
            div()
                .w_full()
                .font_caption()
                .line_height(rems(1.))
                .when(is_selected, |this| this.font_semibold())
                .text_ellipsis()
                .overflow_hidden()
                .child(job.title.clone()),
        )
        .child(
            h_flex()
                .gap_1p5()
                .font_caption2()
                .line_height(rems(0.875))
                .text_secondary(cx)
                .child(
                    div()
                        .px_1()
                        .rounded_full()
                        .border_1()
                        .border_color(tint.opacity(0.6))
                        .bg(tint.opacity(0.15))
                        .text_color(cx.theme().foreground)
                        .font_semibold()
                        .child(Job::label(code)),
                )
                .child(format!("Rel {relevance}"))
                .child(age)
                .child(
                    h_flex()
                        .gap(px(2.))
                        .child(Icon::new(symbol).with_size(px(8.)))
                        .child(source),
                ),
        );
    div().w_full().pb_1().pr_4().child(
        row_button(
            SharedString::from(format!("insights.scatter.row.{key}")),
            point_accessibility_label(job),
            is_selected,
            accent,
        )
        .h(rems(2.625))
        .when(!is_selected, |this| this.border_color(cx.theme().border))
        .on_click(move |_, _, cx| select(&jobs, &key, cx))
        .child(words),
    )
}

/// A list row that is a button: a check and a border as well as a tint when it is selected.
fn row_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    is_selected: bool,
    accent: Hsla,
) -> Button {
    Button::new(id.into())
        .ghost()
        .w_full()
        .px_1p5()
        .rounded(px(4.))
        .border_1()
        .border_color(if is_selected {
            accent
        } else {
            gpui_kit::transparent_black()
        })
        .when(is_selected, |this| this.bg(accent.opacity(0.1)))
        .accessibility_label(label)
        .aria_selected(is_selected)
        .when(is_selected, |this| this.child(check(accent)))
}

fn check(accent: Hsla) -> Icon {
    Icon::new(IconName::Check)
        .with_size(px(11.))
        .flex_shrink_0()
        .text_color(accent)
}

// MARK: - Bars

/// One row of a labeled bar list: segments stack left to right.
/// Multi-segment or highlighted rows must supply non-color metadata (`badge` or `detail_text`)
/// and an explicit `accessibility_detail` so information is never conveyed by color alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarRow {
    pub id: String,
    pub label: String,
    pub segments: Vec<(i64, Hsla)>,
    pub is_selected: bool,
    pub badge: Option<String>,
    pub detail_text: Option<String>,
    pub accessibility_detail: Option<String>,
}

impl BarRow {
    pub fn total(&self) -> i64 {
        self.segments.iter().map(|(n, _)| n).sum()
    }

    /// Full accessibility label combining the row label, total count, and any structured detail.
    pub fn accessibility_label(&self) -> String {
        let line = format!("{}: {}", self.label, self.total());
        match self
            .accessibility_detail
            .as_deref()
            .filter(|d| !d.is_empty())
        {
            Some(detail) => format!("{line}, {detail}"),
            None => line,
        }
    }

    /// Room for the badge and the detail, in letters; the badge's outline counts as two.
    fn extra_letters(&self) -> usize {
        let letters = |text: &Option<String>| text.as_ref().map_or(0, |t| t.chars().count());
        letters(&self.badge) + if self.badge.is_some() { 2 } else { 0 } + letters(&self.detail_text)
    }

    /// Whether what the colours say is in words too.
    pub(crate) fn is_told_without_color(&self) -> bool {
        let has = |text: &Option<String>| text.as_deref().is_some_and(|t| !t.is_empty());
        let marked = has(&self.badge) || has(&self.detail_text);
        (self.segments.len() < 2 || marked) && (!marked || has(&self.accessibility_detail))
    }
}

type Tap = Rc<dyn Fn(&str, &mut App)>;

/// Horizontal bars with the label beside each bar and the count after it:
/// legible at card size, and each row is one accessible element. With `on_tap`,
/// rows are 24pt minimum-target buttons with non-color selection cues.
#[derive(IntoElement)]
pub struct LabeledBars {
    id: &'static str,
    rows: Vec<BarRow>,
    scrolls_vertically: bool,
    on_tap: Option<(SharedString, Tap)>,
}

impl LabeledBars {
    /// `id` gets "." and the row's id for each row.
    pub fn new(id: &'static str, rows: Vec<BarRow>, scrolls_vertically: bool) -> Self {
        debug_assert!(
            rows.iter().all(BarRow::is_told_without_color),
            "{id}: a colour is not told in words"
        );
        Self {
            id,
            rows,
            scrolls_vertically,
            on_tap: None,
        }
    }

    pub fn on_tap(
        mut self,
        hint: impl Into<SharedString>,
        action: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        self.on_tap = Some((hint.into(), Rc::new(action)));
        self
    }
}

impl RenderOnce for LabeledBars {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let top = self
            .rows
            .iter()
            .map(BarRow::total)
            .max()
            .unwrap_or(0)
            .max(1);
        let accent = SemanticTone::Accent.foreground(cx);
        // As wide in every row as the longest, so bars of the same length stand for the same count.
        let extra = self
            .rows
            .iter()
            .map(BarRow::extra_letters)
            .max()
            .unwrap_or(0) as f32
            * 0.4375;
        let rows = self.rows.into_iter().map(|row| {
            let id = SharedString::from(format!("{}.{}", self.id, row.id));
            let label = row.accessibility_label();
            let is_selected = row.is_selected;
            let content = bar_row_content(&row, top, extra, cx);
            match &self.on_tap {
                Some((hint, action)) => {
                    let action = action.clone();
                    row_button(id, label, is_selected, accent)
                        .px_1()
                        .h(rems(1.5))
                        .min_h(px(24.))
                        .tooltip(hint.clone())
                        .on_click(move |_, _, cx| action(&row.id, cx))
                        .child(content)
                        .into_any_element()
                }
                None => h_flex()
                    .id(id)
                    .test_support()
                    .role(Role::Label)
                    .aria_label(label)
                    .w_full()
                    .h(rems(1.375))
                    .px_1()
                    .child(content)
                    .into_any_element(),
            }
        });
        let rows = v_flex()
            .w_full()
            .gap(px(2.))
            .children(rows.collect::<Vec<_>>());
        if self.scrolls_vertically {
            div()
                .id(SharedString::from(format!("{}.rows", self.id)))
                .size_full()
                .overflow_y_scrollbar()
                .child(rows.pr_4())
                .into_any_element()
        } else {
            rows.into_any_element()
        }
    }
}

fn bar_row_content(row: &BarRow, top: i64, extra: f32, cx: &App) -> impl IntoElement + use<> {
    let part = |n: i64| relative((n.max(0) as f32 / top as f32).min(1.));
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_1p5()
        .text_color(cx.theme().foreground)
        .child(
            div()
                .w(rems(if extra > 0. { 6.5 } else { 7.5 }))
                .flex_shrink_0()
                .font_caption()
                .when(row.is_selected, |this| this.font_semibold())
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(row.label.clone()),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w(px(32.))
                .h(rems(0.5625))
                .rounded(px(2.))
                .overflow_hidden()
                .children(
                    row.segments
                        .iter()
                        .map(|(n, color)| div().h_full().w(part(*n)).bg(*color)),
                ),
        )
        .when(extra > 0., |this| {
            let badge = row.badge.as_ref().filter(|b| !b.is_empty()).map(|badge| {
                div()
                    .px_1()
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().muted_foreground.opacity(0.6))
                    .line_height(rems(0.875))
                    .font_semibold()
                    .child(badge.clone())
            });
            this.child(
                h_flex()
                    .w(rems(extra))
                    .flex_shrink_0()
                    .gap_1()
                    .justify_end()
                    .font_caption2()
                    .text_secondary(cx)
                    .whitespace_nowrap()
                    .children(badge)
                    .children(row.detail_text.clone()),
            )
        })
        .child(
            div()
                .w(rems(1.75))
                .flex_shrink_0()
                .text_right()
                .font_caption2()
                .text_secondary(cx)
                .child(row.total().to_string()),
        )
}

fn accent_tint(is_on: bool, cx: &App) -> Hsla {
    SemanticTone::Accent
        .foreground(cx)
        .opacity(if is_on { 1. } else { 0.3 })
}

fn quiet_tint(opacity: f32, cx: &App) -> Hsla {
    cx.theme().muted_foreground.opacity(opacity)
}

fn fit_rows(fit: &BTreeMap<String, i64>, selected: &BTreeSet<String>, cx: &App) -> Vec<BarRow> {
    fit_codes()
        .into_iter()
        .map(|code| {
            let is_selected = selected.contains(&code);
            let is_on = selected.is_empty() || is_selected;
            BarRow {
                label: Job::label(&code),
                segments: vec![(
                    fit.get(&code).copied().unwrap_or(0),
                    fit_color(&code, cx).opacity(if is_on { 1. } else { 0.3 }),
                )],
                is_selected,
                id: code,
                ..BarRow::default()
            }
        })
        .collect()
}

fn turn_over(set: &mut BTreeSet<String>, value: &str) {
    if !set.remove(value) {
        set.insert(value.to_owned());
    }
}

fn toggle_fit(filter: &mut JobFilter, code: &str) {
    turn_over(&mut filter.fits, code);
}

const REMOTE_ID: &str = "\0remote";

fn toggle_place(filter: &mut JobFilter, id: &str) {
    if id == REMOTE_ID {
        filter.set_remote_only(!filter.remote_only);
    } else {
        turn_over(&mut filter.states, id);
    }
}

/// Remote first (stated scope vs unstated), then the states the
/// most roles name, then roles that name no state. Tapping filters.
fn where_rows(stats: &JobsStats, filter: &JobFilter, cx: &App) -> Vec<BarRow> {
    let remote = stats.remote_listed.unwrap_or(0);
    let unstated = stats
        .remote_scope
        .as_ref()
        .and_then(|s| s.get("unstated"))
        .copied()
        .unwrap_or(0);
    let is_clear = !filter.remote_only && filter.states.is_empty();
    // Remote roles are in the selection: only remote, widened to remote, or no place filter.
    let remote_in = filter.remote_only || filter.widens_to_remote() || is_clear;
    let mut rows = Vec::new();
    if remote > 0 {
        let stated = (remote - unstated).max(0);
        rows.push(BarRow {
            id: REMOTE_ID.to_owned(),
            label: "Remote".to_owned(),
            segments: vec![
                (stated, accent_tint(remote_in, cx)),
                (unstated, accent_tint(remote_in, cx).opacity(0.45)),
            ],
            is_selected: filter.remote_only,
            detail_text: Some(format!("{stated} scoped")),
            accessibility_detail: Some(format!("{stated} with stated scope, {unstated} unstated")),
            ..BarRow::default()
        });
    }
    let mut state = |code: String, label: String, n: i64, dimmed: f32| {
        let is_selected = filter.states.contains(&code);
        let tint = accent_tint(filter.states.is_empty() || is_selected, cx);
        rows.push(BarRow {
            id: code,
            label,
            segments: vec![(n, tint.opacity(dimmed))],
            is_selected,
            ..BarRow::default()
        });
    };
    for (code, n) in stats
        .states_by_count()
        .into_iter()
        .take(if remote > 0 { 5 } else { 6 })
    {
        state(code.clone(), code, n, 1.);
    }
    if let Some(none) = stats
        .state
        .as_ref()
        .and_then(|s| s.get("none"))
        .copied()
        .filter(|n| *n > 0)
    {
        state("none".to_owned(), "No state listed".to_owned(), none, 0.6);
    }
    rows
}

fn keyword_bars(stats: &JobsStats, scrolls: bool, cx: &App) -> AnyElement {
    if stats.keywords.is_empty() {
        return unavailable(
            "insights.keywords.empty",
            "No keywords",
            IconName::TextSearch,
            cx,
        )
        .into_any_element();
    }
    let rows = stats.keywords.iter().take(8).map(|keyword| {
        let is_target = keyword.target == Some(true);
        let tint = if is_target {
            SemanticTone::Healthy.foreground(cx)
        } else {
            quiet_tint(0.5, cx)
        };
        BarRow {
            id: keyword.term.clone(),
            label: keyword.term.clone(),
            segments: vec![(keyword.n, tint)],
            badge: is_target.then(|| "Target".to_owned()),
            accessibility_detail: is_target.then(|| "in target summary".to_owned()),
            ..BarRow::default()
        }
    });
    LabeledBars::new("insights.keywords", rows.collect(), scrolls).into_any_element()
}

fn company_bars(stats: &JobsStats, scrolls: bool, cx: &App) -> AnyElement {
    if stats.companies.is_empty() {
        return unavailable(
            "insights.companies.empty",
            "No companies",
            IconName::Building2,
            cx,
        )
        .into_any_element();
    }
    let rows = stats.companies.iter().take(8).map(|company| BarRow {
        id: company.company.clone(),
        label: company.company.clone(),
        segments: vec![
            (company.strong, SemanticTone::Healthy.foreground(cx)),
            (company.n - company.strong, quiet_tint(0.4, cx)),
        ],
        detail_text: Some(format!("{} strong", company.strong)),
        accessibility_detail: Some(format!(
            "{} strong {}",
            company.strong,
            if company.strong == 1 { "fit" } else { "fits" }
        )),
        ..BarRow::default()
    });
    LabeledBars::new("insights.companies", rows.collect(), scrolls).into_any_element()
}

// MARK: - Columns

struct Column {
    label: String,
    /// From the bottom up.
    segments: Vec<(i64, Hsla)>,
}

/// Columns with the count over each: it reads as one picture with every count in its name.
fn column_chart(
    id: &'static str,
    name: &str,
    columns: Vec<Column>,
    cx: &App,
) -> impl IntoElement + use<> {
    let total = |column: &Column| {
        column
            .segments
            .iter()
            .map(|(n, _)| (*n).max(0))
            .sum::<i64>()
    };
    let top = columns.iter().map(total).max().unwrap_or(0).max(1) as f32;
    let counts: Vec<String> = columns
        .iter()
        .map(|c| format!("{} {}", c.label, total(c)))
        .collect();
    let labels: Vec<_> = columns.iter().map(|c| tick_lines(&c.label)).collect();
    let bars = columns.iter().map(|column| {
        let n = total(column);
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_end()
            .items_center()
            .child(
                div()
                    .flex_shrink_0()
                    .font_caption2()
                    .line_height(rems(0.875))
                    .when(n == 0, |this| this.text_secondary(cx))
                    .child(n.to_string()),
            )
            // The count over the tallest column needs the rest of the height.
            .children(
                column
                    .segments
                    .iter()
                    .rev()
                    .filter(|(n, _)| *n > 0)
                    .map(|(n, color)| {
                        div()
                            .w(relative(0.62))
                            .max_w(px(44.))
                            .flex_shrink_0()
                            .h(relative(*n as f32 / top * 0.84))
                            .bg(*color)
                    }),
            )
    });
    v_flex()
        .id(id)
        .test_support()
        .role(Role::Image)
        .aria_label(format!("{name}: {}", counts.join(", ")))
        .flex_1()
        .min_h_0()
        .w_full()
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_stretch()
                .border_b_1()
                .border_color(cx.theme().muted_foreground.opacity(0.5))
                .children(bars.collect::<Vec<_>>()),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .w_full()
                .items_start()
                .pt(px(2.))
                .children(labels.into_iter().map(|lines| {
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .font_caption2()
                        .line_height(rems(0.8125))
                        .text_secondary(cx)
                        .children(
                            lines
                                .into_iter()
                                .map(|line| div().whitespace_nowrap().child(line)),
                        )
                })),
        )
}

/// A long range is told on two lines, so it does not run into the next column's: "150k–" and "200k".
fn tick_lines(label: &str) -> Vec<String> {
    match label.split_once('–') {
        Some((from, to)) if label.chars().count() > 6 => vec![format!("{from}–"), to.to_owned()],
        _ => vec![label.to_owned()],
    }
}

fn age_bars(stats: &JobsStats, height: f32, cx: &App) -> impl IntoElement + use<> {
    let accent = SemanticTone::Accent.foreground(cx);
    let seen = accent.opacity(0.35);
    let columns = stats
        .age
        .iter()
        .map(|b| Column {
            label: b.label.clone(),
            segments: vec![(b.posted, accent), (b.seen, seen)],
        })
        .collect();
    let key = [("Board date", accent), ("First seen", seen)];
    v_flex()
        .w_full()
        .h(px(height))
        .gap_1()
        .child(column_chart("insights.age", "Age", columns, cx))
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_3()
                .font_caption2()
                .line_height(rems(0.875))
                .text_secondary(cx)
                .children(key.map(|(name, color)| {
                    h_flex()
                        .gap_1()
                        .child(div().size(px(7.)).rounded(px(1.)).bg(color))
                        .child(name)
                })),
        )
}

/// Stated yearly pay, by the middle of each role's range.
fn pay_bars(salary: &JobsStatsSalary, height: f32, cx: &App) -> impl IntoElement + use<> {
    let content = if salary.listed == 0 {
        unavailable(
            "insights.pay.empty",
            "No stated pay",
            IconName::Banknote,
            cx,
        )
        .into_any_element()
    } else {
        let tint = SemanticTone::Info.foreground(cx);
        let columns = salary
            .buckets
            .iter()
            .map(|b| Column {
                label: b.label.clone(),
                segments: vec![(b.n, tint)],
            })
            .collect();
        column_chart("insights.pay", "Pay", columns, cx).into_any_element()
    };
    v_flex()
        .w_full()
        .h(px(height))
        .gap_1()
        .child(v_flex().flex_1().min_h_0().w_full().child(content))
        .child(
            Label::new(pay_caption(salary))
                .id("insights.pay.caption")
                .flex_shrink_0()
                .font_caption()
                .text_secondary(cx),
        )
}

pub(crate) fn pay_caption(salary: &JobsStatsSalary) -> String {
    let mut parts = vec![format!("{} state pay", salary.listed)];
    if salary.listed > 0 {
        parts[0].push_str(&format!(", median {}", JobPay::short(salary.median)));
    }
    if salary.other > 0 {
        parts.push(format!("{} in another currency", salary.other));
    }
    parts.push(format!("{} none", salary.unlisted));
    parts.join(" · ")
}

// MARK: - Shared tints

/// Semantic tone for a role_fit option value ("none" for no reading).
pub fn fit_tone(code: &str) -> SemanticTone {
    match code {
        "strong_fit" => SemanticTone::Healthy,
        "partial_fit" => SemanticTone::Info,
        "adjacent" => SemanticTone::Accent,
        "mismatch_seniority" => SemanticTone::Warning,
        _ => SemanticTone::Neutral,
    }
}

/// Tint for a role_fit option value ("none" for no reading).
pub fn fit_color(code: &str, cx: &App) -> Hsla {
    fit_tone(code).foreground(cx)
}

#[cfg(test)]
mod tests;
