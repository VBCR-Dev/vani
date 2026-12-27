//! Ports `OnboardingWizardSheet.swift`. A stub so far.

use gpui_kit::{Context, IntoElement, ParentElement as _, Render, Window};

use crate::AppModels;
use crate::responsive_layout::{AdaptiveModalSheet, Sheet};

pub struct OnboardingWizardSheet;

impl OnboardingWizardSheet {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }
}

impl Sheet for OnboardingWizardSheet {
    /// The main window shows this sheet while `AppModel::show_onboarding_wizard` says so; saying no here lets it
    /// close the sheet once the model has changed.
    fn dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let app = cx.global::<AppModels>().app.clone();
        app.update(cx, |app, cx| app.close_onboarding_wizard(cx));
        false
    }
}

impl Render for OnboardingWizardSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = crate::not_ported("OnboardingWizardSheet", cx);
        AdaptiveModalSheet::new("onboarding_wizard", "OnboardingWizardSheet", self, cx).child(body)
    }
}
