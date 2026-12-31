//! Ports `SourceAttributionView.swift`: where a posting came from ("via Dice"), and the notice its board asks for,
//! in plain sight and not in a tooltip.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, StyledExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, px,
};
use vani_kit::source_attribution;

use crate::vani_chrome::{TextStyles, divider};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceAttributionBadgeStyle {
    /// Compact, in a row of the Jobs list.
    Card,
    /// In full, in the header of the detail.
    Detail,
}

/// Nothing for a posting that says neither a source nor a notice.
#[derive(IntoElement)]
pub struct SourceAttributionBadge {
    source: Option<String>,
    note: Option<String>,
    style: SourceAttributionBadgeStyle,
}

impl SourceAttributionBadge {
    pub fn new(
        source: Option<&str>,
        note: Option<&str>,
        style: SourceAttributionBadgeStyle,
    ) -> Self {
        Self {
            source: source.map(str::to_owned),
            note: note.map(str::to_owned),
            style,
        }
    }
}

impl RenderOnce for SourceAttributionBadge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (source, note) = (self.source.as_deref(), self.note.as_deref());
        let is_card = self.style == SourceAttributionBadgeStyle::Card;
        let spoken = source_attribution::accessibility_label(source, note);
        v_flex()
            .id("source_attribution")
            .test_support()
            .min_w_0()
            .when_some(spoken, |this, spoken| {
                this.role(Role::Group)
                    .aria_label(spoken)
                    .gap(px(2.))
                    .when(is_card, |this| this.items_end().text_right())
                    .children(source_attribution::row_label(source).map(|label| {
                        let label = Label::new(label)
                            .id("source_attribution.source")
                            .text_secondary(cx);
                        if is_card {
                            label.font_caption2().font_medium()
                        } else {
                            label.font_caption().font_semibold()
                        }
                    }))
                    .children(source_attribution::row_note(note).map(|note| {
                        let note = Label::new(note)
                            .id("source_attribution.note")
                            .selectable(true)
                            .w_full()
                            .text_secondary(cx);
                        if is_card {
                            note.font_caption2().line_clamp(2)
                        } else {
                            note.font_caption()
                        }
                    }))
            })
    }
}

/// The notices of the boards in the list, each once, under it and outside what scrolls, so they are on the screen as
/// long as any row they are about is in the list.
#[derive(IntoElement)]
pub struct SourceAttributionFooter {
    pub notes: Vec<String>,
}

impl RenderOnce for SourceAttributionFooter {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        v_flex()
            .w_full()
            .flex_shrink_0()
            .when(!self.notes.is_empty(), |this| {
                let spoken =
                    SharedString::from(format!("Job board notices: {}", self.notes.join(" ")));
                this.child(
                    v_flex()
                        .id("jobs.sourceAttributionFooter")
                        .role(Role::Group)
                        .aria_label(spoken)
                        .w_full()
                        .gap_1()
                        .px(px(10.))
                        .py(px(6.))
                        .bg(cx.theme().muted_foreground.opacity(0.06))
                        .children(self.notes.into_iter().enumerate().map(|(i, note)| {
                            let id = ElementId::from(("jobs.sourceAttributionFooter.note", i));
                            Label::new(note)
                                .id(id)
                                .selectable(true)
                                .w_full()
                                .font_caption2()
                                .text_secondary(cx)
                        })),
                )
                .child(divider(cx))
            })
    }
}

#[cfg(test)]
mod tests;
