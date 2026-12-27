//! Ports `ModelCatalogSheet.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, ParentElement as _, Render, Window};

use crate::responsive_layout::{AdaptiveModalSheet, Sheet};

pub struct ModelCatalogSheet;

impl ModelCatalogSheet {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Sheet for ModelCatalogSheet {}

impl Render for ModelCatalogSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = crate::not_ported("ModelCatalogSheet", cx);
        AdaptiveModalSheet::new("model_catalog", "ModelCatalogSheet", self, cx).child(body)
    }
}
