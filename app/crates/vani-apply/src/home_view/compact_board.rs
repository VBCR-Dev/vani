//! The progress board as the Pipeline card shows it: the mark, the rail, the outcome bar and the four numbers,
//! without the board list.

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::label::Label;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px, relative,
};
use vani_kit::home_overview;
use vani_kit::pipeline_board::{
    PipelineBoard, PipelineBoardCount, PipelineBoardCountValue, PipelineBoardMarkTone, PipelineBoardSegment,
    PipelineBoardSegmentKind, PipelineBoardStep, PipelineBoardStepPhase,
};

use super::symbol_icon;
use crate::responsive_layout::{AdaptiveMetricGrid, wrap_layout};
use crate::vani_chrome::{Chrome as _, MetricValueStyle, SemanticTone, TextStyles as _, metric_value};

pub(super) fn compact_board(board: &PipelineBoard, cx: &App) -> impl IntoElement + use<> {
    let shown = v_flex().id("home.pipeline.board").test_support().w_full().gap_2().child(mark(board, cx));
    if !board.shows_visuals {
        return shown;
    }
    shown
        .when(!board.steps.is_empty(), |this| {
            let steps: Vec<_> = board.steps.iter().map(|s| step(s, cx).into_any_element()).collect();
            this.child(h_flex().w_full().items_start().children(steps))
        })
        .when(!board.stage_line.is_empty(), |this| {
            this.child(Label::new(board.stage_line.clone()).id("stage").font_caption().text_secondary(cx))
        })
        .when(!board.segments.is_empty(), |this| this.child(outcome(&board.segments, cx)))
        .when(board.shows_counts, |this| {
            this.child(
                AdaptiveMetricGrid::new("home.pipeline.counts")
                    .min_item_width(105.)
                    .max_columns(4)
                    .spacing(6.)
                    .children(board.counts.iter().map(|c| count_tile(c, cx).into_any_element())),
            )
        })
}

fn mark(board: &PipelineBoard, cx: &App) -> impl IntoElement + use<> {
    let tone = match board.mark.tone {
        PipelineBoardMarkTone::Running => SemanticTone::Accent,
        PipelineBoardMarkTone::Succeeded => SemanticTone::Healthy,
        PipelineBoardMarkTone::Cancelled => SemanticTone::Warning,
        PipelineBoardMarkTone::Failed => SemanticTone::Problem,
    };
    let badge = board.parallel_badge.clone().filter(|b| !b.is_empty()).map(|badge| {
        div()
            .flex_shrink_0()
            .px(px(6.))
            .py(px(1.))
            .rounded_full()
            .bg(cx.theme().muted)
            .child(Label::new(badge).id("parallel").font_caption2().text_secondary(cx))
    });
    h_flex()
        .w_full()
        .items_start()
        .gap(px(10.))
        .p_2()
        .rounded(px(12.))
        .semantic_surface(tone, false, cx)
        .child(
            Icon::new(symbol_icon(&board.mark.symbol))
                .with_size(px(16.))
                .flex_shrink_0()
                .mt(px(2.5))
                .text_color(tone.foreground(cx)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    h_flex()
                        .gap_2()
                        .child(Label::new(board.mark.title.clone()).id("mark").min_w_0().font_callout().font_semibold())
                        .children(badge),
                )
                .when(!board.mark.detail.is_empty(), |this| {
                    this.child(
                        Label::new(board.mark.detail.clone()).id("mark.detail").font_callout().text_secondary(cx),
                    )
                }),
        )
}

fn step(step: &PipelineBoardStep, cx: &App) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let (icon, color, said) = match step.phase {
        PipelineBoardStepPhase::Done => (IconName::CircleCheck, SemanticTone::Healthy.foreground(cx), "done"),
        PipelineBoardStepPhase::Current => (IconName::CircleDot, SemanticTone::Accent.foreground(cx), "current"),
        PipelineBoardStepPhase::Later => (IconName::Circle, muted, "not yet"),
        PipelineBoardStepPhase::Failed => (IconName::CircleX, SemanticTone::Problem.foreground(cx), "failed"),
    };
    let is_here = matches!(step.phase, PipelineBoardStepPhase::Current | PipelineBoardStepPhase::Failed);
    v_flex()
        .id(SharedString::from(format!("step.{}", step.kind.raw_value())))
        .test_support()
        .role(Role::Label)
        .aria_label(format!("{}, {said}", step.title))
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_1()
        .child(if step.spinner {
            Spinner::new().with_size(px(14.)).color(color).into_any_element()
        } else {
            Icon::new(icon).with_size(px(14.)).text_color(color).into_any_element()
        })
        .child(
            div()
                .font_caption2()
                .when(is_here, |this| this.font_semibold())
                .when(step.phase == PipelineBoardStepPhase::Later, |this| this.text_secondary(cx))
                .child(step.title.clone()),
        )
}

fn segment_look(kind: PipelineBoardSegmentKind, cx: &App) -> (IconName, Hsla) {
    match kind {
        PipelineBoardSegmentKind::Scraped => (IconName::CircleCheck, SemanticTone::Accent.foreground(cx)),
        PipelineBoardSegmentKind::Broken => (IconName::CircleX, SemanticTone::Problem.foreground(cx)),
        PipelineBoardSegmentKind::Limited => (IconName::TriangleAlert, SemanticTone::Warning.foreground(cx)),
        PipelineBoardSegmentKind::Skipped => (IconName::SkipForward, cx.theme().muted_foreground),
        PipelineBoardSegmentKind::Left => (IconName::Clock, SemanticTone::Info.foreground(cx)),
    }
}

/// How the boards came out: a bar in proportion, and what each part of it is.
fn outcome(segments: &[PipelineBoardSegment], cx: &App) -> impl IntoElement + use<> {
    let total = segments.iter().map(|s| s.count.max(0) as f32).sum::<f32>().max(1.);
    let parts = segments
        .iter()
        .filter(|s| s.count > 0)
        .map(|s| div().h_full().min_w(px(2.)).w(relative(s.count as f32 / total)).bg(segment_look(s.kind, cx).1));
    let legend = segments.iter().map(|s| {
        let (icon, color) = segment_look(s.kind, cx);
        h_flex()
            .gap_1()
            .child(Icon::new(icon).with_size(px(11.)).flex_shrink_0().text_color(color))
            .child(div().font_caption2().text_secondary(cx).child(s.caption.clone()))
    });
    let said: Vec<&str> = segments.iter().map(|s| s.caption.as_str()).collect();
    v_flex()
        .id("outcome")
        .test_support()
        .role(Role::Label)
        .aria_label(said.join(", "))
        .w_full()
        .gap(px(6.))
        .child(h_flex().w_full().h(px(8.)).gap(px(2.)).rounded(px(3.)).overflow_hidden().children(parts))
        .child(wrap_layout(10.).gap_y(px(4.)).children(legend))
}

fn count_tile(count: &PipelineBoardCount, cx: &App) -> impl IntoElement + use<> {
    let color = match count.id.as_str() {
        "scraped" | "left" => SemanticTone::Accent.foreground(cx),
        "listed" => SemanticTone::Info.foreground(cx),
        "added" => SemanticTone::Healthy.foreground(cx),
        _ => cx.theme().muted_foreground,
    };
    let value = match count.value {
        PipelineBoardCountValue::Number(n) => {
            metric_value("value", home_overview::count(n), MetricValueStyle::Compact).into_any_element()
        }
        PipelineBoardCountValue::Unavailable => {
            { Label::new("Not reported").id("value").font_caption2().text_color(SemanticTone::Warning.foreground(cx)) }
                .into_any_element()
        }
    };
    v_flex()
        .id(SharedString::from(format!("count.{}", count.id)))
        .test_support()
        .size_full()
        .min_h(px(52.))
        .gap(px(2.))
        .p(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
        .child(
            h_flex()
                .gap_1()
                .child(Icon::new(symbol_icon(&count.symbol)).with_size(px(12.)).flex_shrink_0().text_color(color))
                .child(
                    Label::new(count.title.clone())
                        .id("title")
                        .min_w_0()
                        .font_caption2()
                        .text_secondary(cx)
                        .line_clamp(1),
                ),
        )
        .child(value)
}
