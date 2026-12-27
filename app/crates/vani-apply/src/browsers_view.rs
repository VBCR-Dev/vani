//! Ports `BrowsersView.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, Render, Window};

pub struct BrowsersView;

impl BrowsersView {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for BrowsersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::not_ported("BrowsersView", cx)
    }
}
