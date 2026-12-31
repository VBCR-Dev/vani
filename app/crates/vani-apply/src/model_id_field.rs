//! A model id: typed, taken from the known ids in the menu, or picked from the provider's live list. Any id is
//! accepted, so a model released today needs no update of this app.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Entity, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window,
    div, px,
};
use vani_kit::model_switch::ModelChoicesLLMModel;

use crate::settings_view::form::labeled_row;

type Browse = Rc<dyn Fn(&mut Window, &mut App)>;
type Pick = Rc<dyn Fn(&str, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct ModelIDField {
    id: SharedString,
    title: SharedString,
    state: Entity<InputState>,
    known: Vec<ModelChoicesLLMModel>,
    on_pick: Option<Pick>,
    browse: Option<Browse>,
}

impl ModelIDField {
    /// `id` is the field's own; the menu and the button get ".known" and ".browse".
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        state: &Entity<InputState>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            state: state.clone(),
            known: Vec::new(),
            on_pick: None,
            browse: None,
        }
    }

    /// The ids offered in the menu, and what to do with the one chosen.
    pub fn known(
        mut self,
        known: Vec<ModelChoicesLLMModel>,
        on_pick: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.known = known;
        self.on_pick = Some(Rc::new(on_pick));
        self
    }

    /// Opens the live list. Not set when the provider publishes none.
    pub fn browse(mut self, browse: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.browse = Some(Rc::new(browse));
        self
    }
}

impl RenderOnce for ModelIDField {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            id,
            title,
            state,
            known,
            on_pick,
            browse,
        } = self;
        labeled_row(
            title.clone(),
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(120.))
                        .max_w(px(300.))
                        .child(Input::new(&state).id(id.clone()).aria_label(title.clone())),
                )
                .when_some(on_pick.filter(|_| !known.is_empty()), |this, on_pick| {
                    this.child(
                        Button::new(SharedString::from(format!("{id}.known")))
                            .outline()
                            .icon(IconName::ChevronsUpDown)
                            .tooltip("Known models")
                            .accessibility_label(format!("Known models for {title}"))
                            .dropdown_menu(move |menu, _, _| {
                                known.iter().fold(
                                    menu.scrollable(true).max_h(px(320.)),
                                    |menu, model| {
                                        let (chosen, on_pick) =
                                            (model.id.clone(), Rc::clone(&on_pick));
                                        menu.item(
                                            PopupMenuItem::new(model.name().to_owned()).on_click(
                                                move |_, window, cx| on_pick(&chosen, window, cx),
                                            ),
                                        )
                                    },
                                )
                            }),
                    )
                })
                .when_some(browse, |this, browse| {
                    this.child(
                        Button::new(SharedString::from(format!("{id}.browse")))
                            .outline()
                            .label("Browse\u{2026}")
                            .tooltip("Pick from the models this provider serves now")
                            .accessibility_label(format!("Browse models for {title}"))
                            .on_click(move |_, window, cx| browse(window, cx)),
                    )
                }),
        )
    }
}
