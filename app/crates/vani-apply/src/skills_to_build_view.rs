//! Ports `SkillsToBuildView.swift`.

use std::collections::BTreeSet;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, StyledExt as _, h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use vani_kit::jobs_gaps::{JobsGaps, JobsGapsGap};

use crate::AppModels;
use crate::accessibility_controls::AccessibleSpinner;
use crate::responsive_layout::ScaledAnalyticsCard;
use crate::vani_chrome::{SemanticTone, TextStyles};

const HELP: &str = "Skills the roles in this list ask for that you lack. DevPrism-found gaps come first, then skills your target summary does not name. Click a skill to see example roles; click a role to open it. This does not change the list.";

/// "Skills to build": the skills the roles in the list ask for that you lack, from `vani jobs gaps --json`. Vani ranks
/// them (skills DevPrism found missing first, then keywords your target summary does not name); this only shows them.
/// It never filters or reorders the list: clicking an example role just selects it, as clicking a dot in the scatter
/// does.
pub struct SkillsToBuildCard {
    /// Drawn at the pane's width, and not as a card of the strip.
    expanded: bool,
    /// The skills whose example roles are shown.
    open: BTreeSet<String>,
}

impl SkillsToBuildCard {
    const STRIP_WIDTH: f32 = 340.;

    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let jobs = cx.global::<AppModels>().jobs.clone();
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
        Self {
            expanded: false,
            open: BTreeSet::new(),
        }
    }

    pub fn set_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.expanded != expanded {
            self.expanded = expanded;
            cx.notify();
        }
    }

    fn list(&self, report: &JobsGaps, cx: &mut Context<Self>) -> AnyElement {
        let secondary = cx.theme().muted_foreground;
        let small =
            |id: &'static str, text: String| Label::new(text).id(id).w_full().font_caption2();
        v_flex()
            .id("skills-to-build-list")
            .size_full()
            .min_h_0()
            .gap(px(6.))
            .overflow_y_scrollbar()
            .child(small("skills-to-build-summary", report.summary_line()).text_color(secondary))
            .children(
                report
                    .insight
                    .as_ref()
                    .and_then(|i| i.warning.clone())
                    .map(|warning| {
                        let tint = SemanticTone::Warning.foreground(cx);
                        note(
                            "skills-to-build-warning",
                            warning,
                            IconName::TriangleAlert,
                            tint,
                            secondary,
                        )
                    }),
            )
            .children(report.target_note().map(|text| {
                note(
                    "skills-to-build-target",
                    text,
                    IconName::Info,
                    secondary,
                    secondary,
                )
            }))
            .children(report.status_text().map(|s| {
                Label::new(s)
                    .id("skills-to-build-status")
                    .w_full()
                    .font_caption()
            }))
            .children(report.gaps.iter().map(|gap| self.gap(gap, cx)))
            .children(
                report
                    .shown_note()
                    .map(|s| small("skills-to-build-shown", s).text_color(secondary)),
            )
            .into_any_element()
    }

    fn gap(&self, gap: &JobsGapsGap, cx: &mut Context<Self>) -> AnyElement {
        let open = self.open.contains(&gap.term);
        let (reach, basis) = (gap.reach_label(), gap.basis_label());
        let category = if gap.category.is_empty() {
            String::new()
        } else {
            format!("{}, ", gap.category)
        };
        let secondary = cx.theme().muted_foreground;
        let term = gap.term.clone();
        let head = Button::new(SharedString::from(format!(
            "skills-to-build.gap.{}",
            gap.term
        )))
        .ghost()
        .w_full()
        .h_auto()
        .min_h(px(24.))
        .px(px(2.))
        .py(px(2.))
        .accessibility_label(format!("{}, {category}{reach}, {basis}", gap.term))
        .aria_expanded(open)
        .tooltip(gap.weight_help())
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.open.remove(&term) {
                this.open.insert(term.clone());
            }
            cx.notify();
        }))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_start()
                .gap_1()
                .child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .with_size(px(12.))
                    .mt(px(2.))
                    .flex_shrink_0()
                    .text_color(secondary),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .items_start()
                        .child(
                            h_flex()
                                .w_full()
                                .gap_1()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_caption()
                                        .font_bold()
                                        .child(term_text(gap)),
                                )
                                .when(!gap.category.is_empty(), |this| {
                                    let category = SharedString::from(gap.category.clone());
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .font_caption2()
                                            .text_color(secondary)
                                            .child(category),
                                    )
                                })
                                .child(
                                    div()
                                        .ml_auto()
                                        .flex_shrink_0()
                                        .font_caption2()
                                        .text_color(secondary)
                                        .child(reach),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_left()
                                .truncate()
                                .font_caption2()
                                .text_color(if gap.missing > 0 {
                                    SemanticTone::Warning.foreground(cx)
                                } else {
                                    secondary
                                })
                                .child(basis),
                        ),
                ),
        );
        v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(2.))
            .child(head)
            .when(open, |this| {
                let jobs = cx.global::<AppModels>().jobs.clone();
                let selection = jobs.read(cx).selection().map(str::to_owned);
                let accent = SemanticTone::Accent.foreground(cx);
                this.children(gap.examples.iter().map(|ex| {
                    let is_selected = selection.as_deref() == Some(ex.key.as_str());
                    let (jobs, key) = (jobs.clone(), ex.key.clone());
                    Button::new(SharedString::from(format!(
                        "skills-to-build.role.{}.{}",
                        gap.term, ex.key
                    )))
                    .ghost()
                    .w_full()
                    .h(px(24.))
                    .pl(px(14.))
                    .pr(px(4.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if is_selected {
                        accent
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .when(is_selected, |b| b.bg(accent.opacity(0.1)))
                    .accessibility_label(format!("Open {} at {}", ex.title, ex.company))
                    .aria_selected(is_selected)
                    .tooltip("Open this role in the list")
                    .on_click(move |_, _, cx| {
                        jobs.update(cx, |m, cx| m.set_selection(Some(key.clone()), cx))
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_1()
                            .font_caption2()
                            .when(is_selected, |this| {
                                this.font_bold().text_color(accent).child(
                                    Icon::new(IconName::Check)
                                        .with_size(px(12.))
                                        .flex_shrink_0(),
                                )
                            })
                            .child(div().min_w_0().truncate().child(SharedString::from(format!(
                                "{}: {}",
                                ex.company, ex.title
                            )))),
                    )
                }))
            })
            .into_any_element()
    }
}

fn term_text(gap: &JobsGapsGap) -> SharedString {
    gap.term.clone().into()
}

fn note(
    id: &'static str,
    text: impl Into<SharedString>,
    icon: IconName,
    tint: Hsla,
    color: Hsla,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_start()
        .gap(px(5.))
        .child(
            Icon::new(icon)
                .with_size(px(12.))
                .mt(px(2.))
                .flex_shrink_0()
                .text_color(tint),
        )
        .child(
            Label::new(text)
                .id(id)
                .flex_1()
                .min_w_0()
                .font_caption2()
                .text_color(color),
        )
}

impl Render for SkillsToBuildCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let jobs = cx.global::<AppModels>().jobs.clone();
        // Cloned: the rows need `cx`, and vani cuts the list short.
        let (gaps, error) = {
            let jobs = jobs.read(cx);
            (jobs.gaps().cloned(), jobs.gaps_error().map(str::to_owned))
        };
        let content = if let Some(report) = gaps {
            self.list(&report, cx)
        } else if let Some(error) = error {
            let secondary = cx.theme().muted_foreground;
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .text_color(secondary)
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .with_size(px(14.))
                        .mt(px(1.))
                        .flex_shrink_0(),
                )
                .child(
                    Label::new(error)
                        .id("skills-to-build-error")
                        .flex_1()
                        .min_w_0()
                        .font_caption()
                        .text_color(secondary),
                )
                .into_any_element()
        } else {
            h_flex()
                .size_full()
                .justify_center()
                .child(AccessibleSpinner::new(
                    "skills-to-build-loading",
                    "Loading skills to build",
                ))
                .into_any_element()
        };
        div()
            .id("skills-to-build")
            .test_support()
            .role(Role::Group)
            .aria_label("Skills to build")
            .child(
                ScaledAnalyticsCard::new("skills-to-build.card", "Skills to build", HELP)
                    .expanded(self.expanded)
                    .strip_size(Self::STRIP_WIDTH, 150.)
                    .expanded_height(180., Some(240.))
                    .child(content),
            )
    }
}

#[cfg(test)]
mod tests;
