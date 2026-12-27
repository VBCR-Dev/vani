//! Ports `ActivityView.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, Render, Window};

pub struct ActivityView;

impl ActivityView {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for ActivityView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::not_ported("ActivityView", cx)
    }
}
