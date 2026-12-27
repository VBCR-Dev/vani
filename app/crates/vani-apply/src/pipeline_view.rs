//! Ports `PipelineView.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, Render, Window};

pub struct PipelineView;

impl PipelineView {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for PipelineView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::not_ported("PipelineView", cx)
    }
}
