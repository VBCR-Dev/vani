//! The models a provider serves now, searchable. Choosing one closes the sheet; nothing is saved until Settings'
//! own Save.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, ParentElement as _, Render, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use vani_kit::model_catalog::{ModelCatalog, ModelCatalogClient};
use vani_kit::model_price;
use vani_kit::model_switch::{ModelChoicesLLMModel, ModelChoicesLLMProvider};
use vani_kit::user_facing_error::UserFacingError;

use crate::accessibility_controls::InlineLoadingStatus;
use crate::feedback_coordinator::InlineErrorBanner;
use crate::model_work::{blocking, run};
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, close_sheet};
use crate::settings_view::form::{
    caption, confirming, empty_state, focus_first, in_words, text_input,
};
use crate::vani_chrome::TextStyles as _;

type Choose = Rc<dyn Fn(ModelChoicesLLMModel, &mut App)>;

const ROW_HEIGHT: f32 = 44.;

pub struct ModelCatalogSheet {
    provider: ModelChoicesLLMProvider,
    client: ModelCatalogClient,
    choose: Choose,
    catalog: Option<ModelCatalog>,
    problem: Option<UserFacingError>,
    query: String,
    search: Entity<InputState>,
    /// The models the query leaves.
    shown: Rc<Vec<ModelChoicesLLMModel>>,
    selected: Option<String>,
    /// The try whose answer counts.
    attempt: u64,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
}

impl ModelCatalogSheet {
    pub fn new(
        provider: ModelChoicesLLMProvider,
        client: ModelCatalogClient,
        choose: impl Fn(ModelChoicesLLMModel, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = text_input(
            "",
            "Search models",
            window,
            cx,
            |this: &mut Self, text, cx| {
                this.query = text;
                this.filter(cx);
            },
        );
        let focus = cx.focus_handle();
        let taking = focus.clone();
        window.defer(cx, move |window, cx| taking.focus(window, cx));
        let mut this = Self {
            provider,
            client,
            choose: Rc::new(choose),
            catalog: None,
            problem: None,
            query: String::new(),
            search,
            shown: Rc::default(),
            selected: None,
            attempt: 0,
            focus,
            scroll: UniformListScrollHandle::new(),
        };
        this.load(window, cx);
        this
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        self.attempt += 1;
        let attempt = self.attempt;
        let (client, provider) = (self.client.clone(), self.provider.clone());
        let loading = blocking(cx, move || client.load(&provider));
        let window = window.window_handle();
        // Dropped: the sheet shows the answer when it comes.
        drop(run(cx, async move |this, cx| {
            let result = loading.await;
            let shown = this.update(cx, |this, cx| {
                if this.attempt != attempt {
                    return None;
                }
                match result {
                    Ok(catalog) => this.catalog = Some(catalog),
                    Err(e) => this.problem = Some(in_words(&e)),
                }
                this.filter(cx);
                this.problem.is_none().then(|| this.search.clone())
            });
            // The list is here: the cursor goes to its search field.
            if let Ok(Some(search)) = shown {
                let _ = window.update(cx, |_, window, cx| focus_first(&search, window, cx));
            }
        }));
        cx.notify();
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        self.shown = Rc::new(
            self.catalog
                .as_ref()
                .map(|c| c.matching(&self.query))
                .unwrap_or_default(),
        );
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// The chosen model, while the search leaves it in the list.
    fn selected_index(&self) -> Option<usize> {
        self.shown
            .iter()
            .position(|m| Some(&m.id) == self.selected.as_ref())
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(model) = self.shown.get(ix) {
            self.selected = Some(model.id.clone());
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn choose_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.selected_index().map(|ix| self.shown[ix].clone()) else {
            return;
        };
        let choose = Rc::clone(&self.choose);
        let id = cx.entity_id();
        window.defer(cx, move |window, cx| {
            choose(model, cx);
            close_sheet(id, window, cx);
        });
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let last = self.shown.len().saturating_sub(1);
        let next = match (event.keystroke.key.as_str(), self.selected_index()) {
            ("down", None) => 0,
            ("down", Some(ix)) => (ix + 1).min(last),
            ("up", None) => last,
            ("up", Some(ix)) => ix.saturating_sub(1),
            _ => return,
        };
        self.select(next, cx);
        cx.stop_propagation();
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (shown, selected, view) = (
            Rc::clone(&self.shown),
            self.selected.clone(),
            cx.entity().downgrade(),
        );
        let count = shown.len();
        uniform_list(
            "settings.models.catalog.list",
            count,
            move |range, _, cx| {
                range
                    .filter_map(|ix| shown.get(ix).map(|m| (ix, m)))
                    .map(|(ix, model)| {
                        let is_selected = selected.as_ref() == Some(&model.id);
                        let (picked, used) = (view.clone(), view.clone());
                        let detail = detail(model);
                        div()
                            .id(SharedString::from(format!(
                                "settings.models.catalog.model.{ix}"
                            )))
                            .test_support()
                            .role(Role::ListBoxOption)
                            .aria_label(format!("{}, {detail}", model.name()))
                            .aria_selected(is_selected)
                            .aria_position_in_set(ix + 1)
                            .aria_size_of_set(count)
                            .w_full()
                            .h(px(ROW_HEIGHT))
                            .px_3()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .when(is_selected, |this| this.bg(cx.theme().list_active))
                            .when(!is_selected, |this| {
                                this.hover(|this| this.bg(cx.theme().list_hover))
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                // The sheet is there as long as its rows are.
                                let _ = picked.update(cx, |this, cx| this.select(ix, cx));
                            })
                            .on_click(move |event, window, cx| {
                                if event.click_count() == 2 {
                                    let _ = used
                                        .update(cx, |this, cx| this.choose_selected(window, cx));
                                }
                            })
                            .child(Label::new(model.name().to_owned()).id("name").truncate())
                            .child(
                                Label::new(detail)
                                    .id("detail")
                                    .truncate()
                                    .font_caption()
                                    .text_secondary(cx),
                            )
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .size_full()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(problem) = &self.problem {
            return InlineErrorBanner::new("settings.models.catalog.problem", problem.clone())
                .on_retry(cx.listener(|this, _, window, cx| this.load(window, cx)))
                .on_dismiss(cx.listener(|_, _, window, cx| {
                    let id = cx.entity_id();
                    close_sheet(id, window, cx);
                }))
                .into_any_element();
        }
        let label = &self.provider.label;
        let Some(catalog) = &self.catalog else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(InlineLoadingStatus::new(
                    "settings.models.catalog.loading",
                    &format!("Loading {label}'s models"),
                ))
                .into_any_element();
        };
        let (shown, all) = (self.shown.len(), catalog.models.len());
        let count = if catalog.truncated {
            format!(
                "Showing {shown} of the first {all} models. {label} lists more; type an ID that is not here."
            )
        } else {
            format!("Showing {shown} of {all} models.")
        };
        let list = if shown == 0 {
            let words = "Check the spelling or try a new search.";
            let title = if self.query.trim().is_empty() {
                "No Results".to_owned()
            } else {
                format!("No Results for “{}”", self.query.trim())
            };
            empty_state(
                "settings.models.catalog.empty",
                IconName::Search,
                title,
                words,
                cx,
            )
            .into_any_element()
        } else {
            self.list(cx).into_any_element()
        };
        v_flex()
            .size_full()
            .gap_3()
            .child(
                Input::new(&self.search)
                    .id("settings.models.catalog.search")
                    .aria_label("Search models"),
            )
            .child(
                div()
                    .id("settings.models.catalog.frame")
                    .role(Role::ListBox)
                    .aria_label(format!("{label} models"))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(list),
            )
            .child(caption("settings.models.catalog.count", count, cx))
            .into_any_element()
    }
}

/// The id under a name of its own, and the price when it is known.
fn detail(m: &ModelChoicesLLMModel) -> String {
    let id = (!m.label.is_empty()).then(|| m.id.clone());
    let price = model_price::summary(m.input_nano_usd, m.output_nano_usd);
    id.into_iter()
        .chain(price)
        .collect::<Vec<_>>()
        .join(" \u{00B7} ")
}

impl Sheet for ModelCatalogSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(520., 520.)
    }
}

impl Render for ModelCatalogSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.body(cx);
        let choose = Button::new("settings.models.catalog.use")
            .primary()
            .label("Use Model")
            .disabled(self.selected_index().is_none())
            .on_click(cx.listener(|this, _, window, cx| this.choose_selected(window, cx)));
        confirming(cx, Self::choose_selected)
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::on_key))
            .child(
                AdaptiveModalSheet::new(
                    "settings.models.catalog",
                    format!("{} models", self.provider.label),
                    self,
                    cx,
                )
                .scrolls_body(false)
                .dismiss_label("Cancel")
                .child(div().flex_1().min_h_0().w_full().p_5().child(body))
                .primary_action(choose),
            )
    }
}

#[cfg(test)]
mod tests;
