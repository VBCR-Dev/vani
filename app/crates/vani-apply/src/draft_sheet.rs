//! Ports `DraftSheet.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, ParentElement as _, Render, Window};

use crate::responsive_layout::{AdaptiveModalSheet, Sheet};

pub struct DraftSheet;

impl DraftSheet {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Sheet for DraftSheet {}

impl Render for DraftSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = crate::not_ported("DraftSheet", cx);
        AdaptiveModalSheet::new("draft", "DraftSheet", self, cx).child(body)
    }
}
