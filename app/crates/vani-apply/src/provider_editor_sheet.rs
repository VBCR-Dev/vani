//! Ports `ProviderEditorSheet.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, ParentElement as _, Render, Window};

use crate::responsive_layout::{AdaptiveModalSheet, Sheet};

pub struct ProviderEditorSheet;

impl ProviderEditorSheet {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Sheet for ProviderEditorSheet {}

impl Render for ProviderEditorSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = crate::not_ported("ProviderEditorSheet", cx);
        AdaptiveModalSheet::new("provider_editor", "ProviderEditorSheet", self, cx).child(body)
    }
}
