//! Ports `DuplicatesSheet.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, ParentElement as _, Render, Window};

use crate::responsive_layout::{AdaptiveModalSheet, Sheet};

pub struct DuplicatesSheet;

impl DuplicatesSheet {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Sheet for DuplicatesSheet {}

impl Render for DuplicatesSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = crate::not_ported("DuplicatesSheet", cx);
        AdaptiveModalSheet::new("duplicates", "DuplicatesSheet", self, cx).child(body)
    }
}
