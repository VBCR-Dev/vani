//! Ports `PipelineBoardView.swift`: one run as a state mark, a four-step rail, the outcome bar, the count tiles and
//! the boards.

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, Styled, Window, div, px, relative,
    uniform_list,
};
use time::OffsetDateTime;
use vani_kit::app_group::home_directory;
use vani_kit::demo_mode::DemoMode;
use vani_kit::home_overview;
use vani_kit::pipeline::PipelineStatusLastRunProgress;
use vani_kit::pipeline_board::{
    PipelineBoard, PipelineBoardBoardRow, PipelineBoardCount, PipelineBoardCountValue,
    PipelineBoardMarkTone, PipelineBoardSegmentKind, PipelineBoardStep, PipelineBoardStepPhase,
};

use crate::accessibility_controls::AccessibleSelectionChip;
use crate::pipeline_model::PipelineModel;
use crate::responsive_layout::{AdaptiveMetricGrid, wrap_layout};
use crate::vani_chrome::{
    Chrome, MetricValueStyle, SemanticTone, TextStyles, divider, increased_contrast, metric_value,
    one_line,
};
use crate::{AppModels, external};

/// The gap between two segments of the outcome bar, so neighbours are told apart without their colours.
pub const SEGMENT_DIVIDER_WIDTH: f32 = 2.;

/// More boards than this scroll in a list of their own, which draws only the rows on the screen.
const INLINE_ROWS: usize = 40;
const ROW_HEIGHT: f32 = 46.;

/// The progress board. `compact` is the Home card: the mark, the rail, the outcome bar and the four numbers, without
/// the board list.
#[derive(IntoElement)]
pub struct PipelineBoardView {
    board: PipelineBoard,
    compact: bool,
    shows_run_controls: bool,
}

impl PipelineBoardView {
    pub fn new(board: PipelineBoard) -> Self {
        Self {
            board,
            compact: false,
            shows_run_controls: false,
        }
    }

    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// Stop and Show Log, while this board is standing in for the running banner.
    pub fn shows_run_controls(mut self) -> Self {
        self.shows_run_controls = true;
        self
    }

    fn mark(&self, cx: &mut App) -> impl IntoElement + use<> {
        let mark = &self.board.mark;
        let tone = mark_tone(mark.tone);
        let badge = self.board.parallel_badge.clone().filter(|b| !b.is_empty());
        let title = Label::new(mark.title.clone()).id("pipeline.board.mark.title");
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(if self.compact {
                        title.font_callout().font_semibold()
                    } else {
                        title.font_headline()
                    })
                    .children(badge.map(|badge| {
                        Label::new(badge)
                            .id("pipeline.board.parallel")
                            .font_caption2()
                            .font_medium()
                            .text_secondary(cx)
                            .px(px(6.))
                            .py(px(2.))
                            .rounded_full()
                            .bg(cx.theme().muted)
                    })),
            )
            .when(!mark.detail.is_empty(), |this| {
                this.child(
                    Label::new(mark.detail.clone())
                        .id("pipeline.board.mark.detail")
                        .font_callout()
                        .text_secondary(cx),
                )
            });
        let icon = Icon::new(symbol_icon(&mark.symbol)).with_size(px(if self.compact {
            16.
        } else {
            20.
        }));
        h_flex()
            .w_full()
            .items_start()
            .gap(px(10.))
            .p(px(if self.compact { 8. } else { 10. }))
            .rounded(px(12.))
            .semantic_surface(tone, false, cx)
            .child(icon.flex_shrink_0().text_color(tone.foreground(cx)))
            .child(words)
            .when(self.shows_run_controls, |this| this.child(run_controls(cx)))
    }

    fn rail(&self, cx: &App) -> impl IntoElement + use<> {
        let compact = self.compact;
        let size = px(if compact { 14. } else { 18. });
        h_flex()
            .w_full()
            .items_start()
            .children(self.board.steps.iter().map(|step| {
                let (icon, tint) = step_look(step.phase, cx);
                let mark = if step.spinner {
                    Spinner::new()
                        .with_size(size)
                        .color(cx.theme().muted_foreground)
                        .into_any_element()
                } else {
                    Icon::new(icon)
                        .with_size(size)
                        .text_color(tint)
                        .into_any_element()
                };
                let heavy = matches!(
                    step.phase,
                    PipelineBoardStepPhase::Current | PipelineBoardStepPhase::Failed
                );
                let title = div()
                    .whitespace_nowrap()
                    .child(SharedString::from(step.title.clone()));
                v_flex()
                    .id(SharedString::from(format!(
                        "pipeline.board.step.{}",
                        step.kind.raw_value()
                    )))
                    .test_support()
                    .role(Role::Label)
                    .aria_label(step_accessibility(step))
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .child(mark)
                    .child(
                        if compact {
                            title.font_caption2()
                        } else {
                            title.font_caption()
                        }
                        .when(heavy, |this| this.font_semibold())
                        .when(step.phase == PipelineBoardStepPhase::Later, |this| {
                            this.text_secondary(cx)
                        }),
                    )
            }))
    }

    fn fraction(&self, cx: &App) -> impl IntoElement + use<> {
        let caption = &self.board.place_caption;
        v_flex()
            .w_full()
            .gap_1()
            .children(self.board.fraction.as_ref().map(|fraction| {
                progress_bar("pipeline.board.progress", fraction.done, fraction.total)
                    .accessibility_label(format!("Progress, {}", fraction.caption))
            }))
            .when(!caption.is_empty(), |this| {
                this.child(
                    Label::new(caption.clone())
                        .id("pipeline.board.place")
                        .font_callout()
                        .text_secondary(cx),
                )
            })
    }

    fn outcome(&self, cx: &App) -> impl IntoElement + use<> {
        let shown: Vec<_> = self.board.segments.iter().filter(|s| s.count > 0).collect();
        let sum = shown
            .iter()
            .fold(0i64, |sum, s| sum.saturating_add(s.count))
            .max(1);
        let radius = px(if self.compact { 3. } else { 4. });
        let contrast = increased_contrast(cx);
        let bar = h_flex()
            .w_full()
            .h(px(if self.compact { 8. } else { 12. }))
            .items_stretch()
            .gap(px(SEGMENT_DIVIDER_WIDTH))
            .rounded(radius)
            .overflow_hidden()
            .when(contrast, |this| {
                this.border_1().border_color(cx.theme().border)
            })
            .children(shown.iter().map(|segment| {
                // The gaps come off every segment in proportion: each may shrink.
                div()
                    .w(relative(segment.count as f32 / sum as f32))
                    .min_w_0()
                    .h_full()
                    .bg(segment_color(segment.kind, cx))
            }));
        let legend = wrap_layout(4.)
            .gap_x(px(10.))
            .children(self.board.segments.iter().map(|segment| {
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .child(
                        Icon::new(segment_symbol(segment.kind))
                            .with_size(px(12.))
                            .text_color(segment_color(segment.kind, cx)),
                    )
                    .child(
                        div()
                            .font_caption2()
                            .when(!contrast, |this| this.text_secondary(cx))
                            .child(SharedString::from(segment.caption.clone())),
                    )
            }));
        let read = self
            .board
            .segments
            .iter()
            .map(|s| s.caption.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        v_flex()
            .id("pipeline.board.outcome")
            .test_support()
            .role(Role::Label)
            .aria_label(read)
            .w_full()
            .gap(px(6.))
            .child(bar)
            .child(legend)
    }

    fn tiles(&self, cx: &App) -> impl IntoElement + use<> {
        let compact = self.compact;
        AdaptiveMetricGrid::new("pipeline.board.tiles")
            .min_item_width(if compact { 105. } else { 135. })
            .spacing(if compact { 6. } else { 8. })
            .children(
                self.board
                    .counts
                    .iter()
                    .map(|count| tile(count, compact, cx)),
            )
    }

    fn list(&self, problems_only: &Entity<Option<bool>>, cx: &App) -> impl IntoElement + use<> {
        let problems = problems_only
            .read(cx)
            .unwrap_or(self.board.problems_default);
        let rows: Vec<PipelineBoardBoardRow> = self
            .board
            .rows
            .iter()
            .filter(|row| !problems || row.problem)
            .cloned()
            .collect();
        let chip = |id: &'static str, title: &'static str, only: bool| {
            let state = problems_only.clone();
            AccessibleSelectionChip::new(id, title, problems == only, move |_, _, cx| {
                state.update(cx, |state, cx| {
                    *state = Some(only);
                    cx.notify();
                })
            })
        };
        let quiet = |id: &'static str, text: &str| {
            (!text.is_empty()).then(|| Label::new(text.to_owned()).id(id).text_secondary(cx))
        };
        v_flex()
            .w_full()
            .gap_2()
            .when(!self.board.rows.is_empty(), |this| {
                this.child(
                    wrap_layout(8.)
                        .child(chip("pipeline.board.all", "All", false))
                        .child(chip("pipeline.board.problems_only", "Problems", true)),
                )
                .child(if rows.is_empty() {
                    Label::new("No boards in this filter.")
                        .id("pipeline.board.none")
                        .font_callout()
                        .text_secondary(cx)
                        .into_any_element()
                } else {
                    board_rows(rows, cx)
                })
            })
            .children(quiet("pipeline.board.note", &self.board.list_note).map(|l| l.font_callout()))
            .children(quiet("pipeline.board.footer", &self.board.footer).map(|l| l.font_caption()))
    }
}

impl RenderOnce for PipelineBoardView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = if self.shows_run_controls {
            "pipeline.running"
        } else {
            "pipeline.board"
        };
        let problems_only =
            window.use_keyed_state("pipeline.board.filter", cx, |_, _| None::<bool>);
        let mark = self.mark(cx).into_any_element();
        let board = &self.board;
        let full = !self.compact;
        let mut content: Vec<AnyElement> = vec![mark];
        if board.shows_visuals {
            if !board.steps.is_empty() {
                content.push(self.rail(cx).into_any_element());
            }
            if !board.stage_line.is_empty() {
                let line = Label::new(board.stage_line.clone())
                    .id("pipeline.board.stage")
                    .text_secondary(cx);
                content.push(
                    if full {
                        line.font_callout()
                    } else {
                        line.font_caption()
                    }
                    .into_any_element(),
                );
            }
            if full && (board.fraction.is_some() || !board.place_caption.is_empty()) {
                content.push(self.fraction(cx).into_any_element());
            }
            if !board.segments.is_empty() {
                content.push(self.outcome(cx).into_any_element());
            }
            if board.shows_counts {
                content.push(self.tiles(cx).into_any_element());
            }
            if full {
                content.extend(
                    board
                        .current
                        .as_ref()
                        .map(|row| board_line("current", row, true, cx)),
                );
                if !board.rows.is_empty() || !board.list_note.is_empty() || !board.footer.is_empty()
                {
                    content.push(self.list(&problems_only, cx).into_any_element());
                }
                content.extend(board.ledger_line.clone().map(|line| {
                    let line = Label::new(line).id("pipeline.board.ledger");
                    line.font_callout().text_secondary(cx).into_any_element()
                }));
                content.extend(updated_note(board).map(|note| {
                    let note = Label::new(note).id("pipeline.board.updated");
                    note.font_caption().text_secondary(cx).into_any_element()
                }));
            }
        }
        v_flex()
            .id(id)
            .test_support()
            .role(Role::Group)
            .w_full()
            .min_w_0()
            .gap(px(if full { 12. } else { 8. }))
            .when(full, |this| this.card_style_with(12., 12., cx))
            .children(content)
    }
}

/// Show Log, and Stop for a run this app started. The running banner has the same two.
pub(crate) fn run_controls(cx: &App) -> impl IntoElement + use<> {
    let pipeline = cx.global::<AppModels>().pipeline.clone();
    let model = pipeline.read(cx);
    let log = model
        .last_log()
        .filter(|_| model.manual_run().is_some())
        .map(|p| p.to_owned());
    let stops = model.manual_run().is_some_and(|job| job.is_running());
    h_flex()
        .flex_shrink_0()
        .gap_2()
        .children(log.map(|log| {
            Button::new("pipeline.run.show_log")
                .outline()
                .small()
                .label("Show Log")
                .tooltip(shown(&log.to_string_lossy()))
                .on_click(move |_, _, cx| external::reveal(std::slice::from_ref(&log), cx))
        }))
        .when(stops, |this| {
            this.child(
                Button::new("pipeline.run.stop")
                    .outline()
                    .small()
                    .label("Stop")
                    .text_color(SemanticTone::Problem.foreground(cx))
                    .tooltip("Cancel this run; what it already wrote to the ledger stays")
                    .on_click(move |_, _, cx| PipelineModel::stop_run(pipeline.read(cx))),
            )
        })
}

/// `text` with this computer's folders out of it in a demo.
pub(crate) fn shown(text: &str) -> String {
    DemoMode::shown(text, DemoMode::root(), &home_directory().to_string_lossy())
}

/// A bar of `done` in `total`. Its caller names it.
pub(crate) fn progress_bar(id: &'static str, done: i64, total: i64) -> Progress {
    Progress::new(id)
        .small()
        .value((done as f64 / total.max(1) as f64 * 100.) as f32)
}

fn tile(count: &PipelineBoardCount, compact: bool, cx: &App) -> impl IntoElement + use<> {
    let small = |label: Label| {
        if compact {
            label.font_caption2()
        } else {
            label.font_caption()
        }
    };
    v_flex()
        .size_full()
        .gap(px(if compact { 2. } else { 4. }))
        .p(px(if compact { 6. } else { 10. }))
        .min_h(px(if compact { 52. } else { 72. }))
        .rounded(px(12.))
        .bg(cx.theme().muted.opacity(0.5))
        .border_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .gap_1()
                .min_w_0()
                .child(
                    Icon::new(symbol_icon(&count.symbol))
                        .with_size(px(if compact { 12. } else { 14. }))
                        .flex_shrink_0()
                        .text_color(count_color(&count.id, cx)),
                )
                .child(
                    small(
                        Label::new(count.title.clone())
                            .id(SharedString::from(format!("tile.{}.title", count.id))),
                    )
                    .text_secondary(cx)
                    .whitespace_nowrap(),
                ),
        )
        .child(count_value(
            format!("pipeline.board.count.{}", count.id),
            count.value,
            if compact {
                MetricValueStyle::Compact
            } else {
                MetricValueStyle::Prominent
            },
            cx,
        ))
}

fn board_rows(rows: Vec<PipelineBoardBoardRow>, cx: &App) -> AnyElement {
    if rows.len() <= INLINE_ROWS {
        let last = rows.len() - 1;
        return v_flex()
            .w_full()
            .children(rows.iter().enumerate().map(|(ix, row)| {
                v_flex()
                    .w_full()
                    .child(board_line("row", row, false, cx))
                    .when(ix != last, |this| this.child(divider(cx)))
            }))
            .into_any_element();
    }
    uniform_list("pipeline.board.rows", rows.len(), move |range, _, cx| {
        range
            .map(|ix| {
                let line = div().w_full().h(px(ROW_HEIGHT - 1.)).overflow_hidden();
                v_flex()
                    .w_full()
                    .child(line.child(board_line("row", &rows[ix], false, cx)))
                    .child(divider(cx))
            })
            .collect::<Vec<_>>()
    })
    .w_full()
    .h(px(ROW_HEIGHT * 9.))
    .into_any_element()
}

fn board_line(
    kind: &'static str,
    row: &PipelineBoardBoardRow,
    prominent: bool,
    cx: &App,
) -> AnyElement {
    let tint = if row.problem {
        SemanticTone::Problem.foreground(cx)
    } else {
        cx.theme().muted_foreground
    };
    let id = format!("pipeline.board.{kind}.{}", row.id);
    h_flex()
        .id(SharedString::from(id.clone()))
        .test_support()
        .w_full()
        .items_start()
        .gap_2()
        .py_1()
        .child(
            Icon::new(symbol_icon(&row.symbol))
                .with_size(px(15.))
                .mt(px(3.))
                .flex_shrink_0()
                .text_color(tint),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .map(|this| {
                            if prominent {
                                this.font_semibold()
                            } else {
                                this.font_medium()
                            }
                        })
                        .child(one_line("title", row.title.clone())),
                )
                .when(!row.token.is_empty(), |this| {
                    this.child(
                        div()
                            .font_caption()
                            .monospaced(cx)
                            .text_secondary(cx)
                            .child(one_line("token", row.token.clone())),
                    )
                })
                .when(!row.note.is_empty(), |this| {
                    this.child(
                        Label::new(row.note.clone())
                            .id("note")
                            .font_caption()
                            .text_secondary(cx),
                    )
                }),
        )
        .when(!prominent, |this| {
            this.children(
                [("listed", row.listed), ("added", row.added)].map(|(label, value)| {
                    v_flex()
                        .flex_shrink_0()
                        .items_end()
                        .min_w(px(44.))
                        .child(
                            Label::new(label)
                                .id(label)
                                .font_caption2()
                                .text_secondary(cx),
                        )
                        .child(count_value(
                            format!("{id}.{label}"),
                            value,
                            MetricValueStyle::Inline,
                            cx,
                        ))
                }),
            )
        })
        .into_any_element()
}

/// The number, or that there is none: a count that was not reported never shows as 0.
fn count_value(
    id: String,
    value: PipelineBoardCountValue,
    style: MetricValueStyle,
    cx: &App,
) -> AnyElement {
    match value {
        PipelineBoardCountValue::Number(n) => {
            metric_value(SharedString::from(id), home_overview::count(n), style).into_any_element()
        }
        PipelineBoardCountValue::Unavailable => {
            let tint = SemanticTone::Warning.foreground(cx);
            let words = Label::new("Not reported")
                .id(SharedString::from(id))
                .text_color(tint);
            h_flex()
                .gap_1()
                .child(
                    Icon::new(IconName::CircleQuestionMark)
                        .with_size(px(12.))
                        .flex_shrink_0()
                        .text_color(tint),
                )
                .child(if style == MetricValueStyle::Prominent {
                    words.font_caption()
                } else {
                    words.font_caption2()
                })
                .into_any_element()
        }
    }
}

/// When the snapshot on screen was written.
fn updated_note(board: &PipelineBoard) -> Option<String> {
    let snapshot = PipelineStatusLastRunProgress {
        updated_at: Some(board.updated_at?),
        ..PipelineStatusLastRunProgress::new(true)
    };
    Some(snapshot.updated_text(OffsetDateTime::now_utc())).filter(|note| !note.is_empty())
}

fn mark_tone(tone: PipelineBoardMarkTone) -> SemanticTone {
    match tone {
        PipelineBoardMarkTone::Running => SemanticTone::Accent,
        PipelineBoardMarkTone::Succeeded => SemanticTone::Healthy,
        PipelineBoardMarkTone::Cancelled => SemanticTone::Warning,
        PipelineBoardMarkTone::Failed => SemanticTone::Problem,
    }
}

/// The icon for a name the kit gives as an SF Symbol. One that is not known here shows as a question, never as a
/// check.
pub fn symbol_icon(symbol: &str) -> IconName {
    match symbol {
        "checkmark.circle.fill" => IconName::CircleCheck,
        "xmark.circle.fill" => IconName::CircleX,
        "xmark.octagon.fill" => IconName::OctagonX,
        "exclamationmark.triangle.fill" => IconName::TriangleAlert,
        "minus.circle.fill" => IconName::CircleMinus,
        "stop.circle.fill" => IconName::CircleStop,
        "arrow.triangle.2.circlepath" => IconName::RefreshCw,
        "arrow.down.circle" => IconName::CircleArrowDown,
        "doc.text.magnifyingglass" => IconName::FileSearch,
        "hourglass" => IconName::Hourglass,
        "list.bullet" => IconName::List,
        "plus.circle" => IconName::CirclePlus,
        _ => IconName::CircleQuestionMark,
    }
}

fn step_look(phase: PipelineBoardStepPhase, cx: &App) -> (IconName, Hsla) {
    match phase {
        PipelineBoardStepPhase::Done => {
            (IconName::CircleCheck, SemanticTone::Healthy.foreground(cx))
        }
        PipelineBoardStepPhase::Current => {
            (IconName::CircleDot, SemanticTone::Accent.foreground(cx))
        }
        PipelineBoardStepPhase::Later => (IconName::Circle, cx.theme().muted_foreground),
        PipelineBoardStepPhase::Failed => (IconName::CircleX, SemanticTone::Problem.foreground(cx)),
    }
}

fn step_accessibility(step: &PipelineBoardStep) -> String {
    let state = match step.phase {
        PipelineBoardStepPhase::Done => "done",
        PipelineBoardStepPhase::Current => "current",
        PipelineBoardStepPhase::Later => "not yet",
        PipelineBoardStepPhase::Failed => "failed",
    };
    format!("{}, {state}", step.title)
}

/// Each kind has its own shape, so none is told by colour alone.
pub fn segment_symbol(kind: PipelineBoardSegmentKind) -> IconName {
    match kind {
        PipelineBoardSegmentKind::Scraped => IconName::CircleCheck,
        PipelineBoardSegmentKind::Broken => IconName::CircleX,
        PipelineBoardSegmentKind::Limited => IconName::TriangleAlert,
        PipelineBoardSegmentKind::Skipped => IconName::FastForward,
        PipelineBoardSegmentKind::Left => IconName::Clock,
    }
}

fn segment_color(kind: PipelineBoardSegmentKind, cx: &App) -> Hsla {
    match kind {
        PipelineBoardSegmentKind::Scraped => SemanticTone::Accent.foreground(cx),
        PipelineBoardSegmentKind::Broken => SemanticTone::Problem.foreground(cx),
        PipelineBoardSegmentKind::Limited => SemanticTone::Warning.foreground(cx),
        PipelineBoardSegmentKind::Skipped => cx.theme().muted_foreground,
        PipelineBoardSegmentKind::Left => SemanticTone::Info.foreground(cx),
    }
}

fn count_color(id: &str, cx: &App) -> Hsla {
    match id {
        "scraped" | "left" => SemanticTone::Accent.foreground(cx),
        "listed" => SemanticTone::Info.foreground(cx),
        "added" => SemanticTone::Healthy.foreground(cx),
        _ => cx.theme().muted_foreground,
    }
}

#[cfg(test)]
pub(crate) mod tests;
