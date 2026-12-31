//! Ports `JobStageViews.swift`: one click for how far an application got, in the detail and in a row's menu.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable as _, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, Context, FontWeight, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled,
    Window, px,
};
use vani_kit::jobs::{Job, JobStage};

use crate::AppModels;
use crate::accessibility_controls::AccessibleStatusTone;
use crate::responsive_layout::wrap_layout;
use crate::vani_chrome::{SemanticTone, TextStyles, increased_contrast};

/// The stages of an applied job (screening to withdrawn): a button for each, the current one tinted, and one that
/// sets the stage back to plain applied. The job stays Applied at every stage.
#[derive(IntoElement)]
pub struct JobStageRow {
    key: String,
    stage: Option<JobStage>,
    furthest: Option<JobStage>,
}

impl JobStageRow {
    pub fn new(job: &Job) -> Self {
        Self {
            key: job.key.clone(),
            stage: job.stage(),
            furthest: job.furthest_stage(),
        }
    }
}

fn set_stage(key: &str, stage: Option<JobStage>, cx: &mut App) {
    let jobs = cx.global::<AppModels>().jobs.clone();
    drop(jobs.update(cx, |m, cx| m.set_stage(key, stage, cx)));
}

impl RenderOnce for JobStageRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            key,
            stage,
            furthest,
        } = self;
        wrap_layout(6.)
            .child(
                Label::new("Stage")
                    .id("jobs.stage.title")
                    .font_callout()
                    .text_secondary(cx),
            )
            .children(JobStage::ALL_CASES.map(|s| {
                let is_active = stage == Some(s);
                let is_blocked = blocked(s, stage);
                let help = if is_blocked {
                    let now = stage.map_or("", JobStage::raw_value);
                    format!("This application is already {now}; set it back first.")
                } else {
                    format!("Record that this application is {}", s.raw_value())
                };
                let key = key.clone();
                Button::new(SharedString::from(format!("jobs.stage.{}", s.raw_value())))
                    .outline()
                    .small()
                    .when(is_active, |b| {
                        // A check, a heavier word and a border: the tint is not what tells it.
                        b.icon(Icon::new(IconName::Check).with_size(px(12.)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tint(s, cx))
                            .border_color(active_border_color(s, cx))
                            .when(increased_contrast(cx), |b| b.border_2())
                    })
                    .label(s.title())
                    .selected(is_active)
                    .aria_selected(is_active)
                    .disabled(is_blocked)
                    .tooltip(help)
                    .on_click(move |_, _, cx| set_stage(&key, Some(s), cx))
            }))
            .when(stage.is_some(), |this| {
                this.child(
                    Button::new("jobs.stage.undo")
                        .ghost()
                        .small()
                        .icon(IconName::Undo2)
                        .label("Undo")
                        .tooltip("Set the stage back to Applied")
                        .on_click(move |_, _, cx| set_stage(&key, None, cx)),
                )
            })
            .when_some(
                furthest.filter(|_| stage.is_some_and(JobStage::is_terminal)),
                |this, reached| {
                    let text = format!("Reached {}", reached.raw_value());
                    this.child(
                        Label::new(text)
                            .id("jobs.stage.reached")
                            .font_callout()
                            .text_secondary(cx),
                    )
                },
            )
    }
}

/// The same actions as a submenu, for the menu of the job's row.
pub fn job_stage_menu(
    menu: PopupMenu,
    job: &Job,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (key, stage) = (job.key.clone(), job.stage());
    menu.submenu_with_icon(
        Some(Icon::new(IconName::Flag)),
        "Stage",
        window,
        cx,
        move |menu, _, _| {
            let menu = JobStage::ALL_CASES.into_iter().fold(menu, |menu, s| {
                let key = key.clone();
                let icon = if stage == Some(s) {
                    IconName::Check
                } else {
                    IconName::Circle
                };
                menu.item(
                    PopupMenuItem::new(s.title())
                        .icon(icon)
                        .disabled(blocked(s, stage))
                        .on_click(move |_, _, cx| set_stage(&key, Some(s), cx)),
                )
            });
            if stage.is_none() {
                return menu;
            }
            let key = key.clone();
            menu.separator().item(
                PopupMenuItem::new("Set Back to Applied")
                    .icon(IconName::Undo2)
                    .on_click(move |_, _, cx| set_stage(&key, None, cx)),
            )
        },
    )
}

/// vani refuses to swap rejected and withdrawn (marks.CheckTransition); the buttons say so up front.
pub fn blocked(next: JobStage, current: Option<JobStage>) -> bool {
    current.is_some_and(|now| now.is_terminal() && next.is_terminal() && now != next)
}

pub fn tint(stage: JobStage, cx: &App) -> Hsla {
    let tone = match stage {
        JobStage::Screening | JobStage::Interview => SemanticTone::Info,
        JobStage::Offer => SemanticTone::Healthy,
        JobStage::Rejected => SemanticTone::Problem,
        JobStage::Withdrawn => SemanticTone::Neutral,
    };
    tone.foreground(cx)
}

/// The border of the current stage's button, strong enough that every stage, withdrawn too, stands apart from the
/// others' buttons.
pub fn active_border_color(stage: JobStage, cx: &App) -> Hsla {
    match stage {
        JobStage::Screening | JobStage::Interview => AccessibleStatusTone::Info.border_color(cx),
        JobStage::Offer => AccessibleStatusTone::Success.border_color(cx),
        JobStage::Rejected => AccessibleStatusTone::Error.border_color(cx),
        JobStage::Withdrawn => cx.theme().foreground,
    }
}

#[cfg(test)]
mod tests;
