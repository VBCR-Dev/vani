//! Ports `ResumeStudioViews.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, Render, SharedString, Window};

/// One job's Resume Studio, in its own window (`vani_apply_app::open_studio`).
pub struct ResumeStudioWindow {
    pub key: SharedString,
}

impl ResumeStudioWindow {
    pub fn new(key: SharedString, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { key }
    }
}

impl Render for ResumeStudioWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::not_ported("ResumeStudioWindow", cx)
    }
}
