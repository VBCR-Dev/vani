//! Ports `ModelSettingsView.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, Render, Window};

pub struct ModelSettingsSection;

impl ModelSettingsSection {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Render for ModelSettingsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::not_ported("ModelSettingsSection", cx)
    }
}
