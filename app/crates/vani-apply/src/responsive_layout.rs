//! Layouts that follow the window's width, and the modal sheet.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, ElementExt, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Context, Div, ElementId, Entity, EntityId, Global,
    InteractiveElement, IntoElement, ParentElement, Pixels, Render, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::accessibility_controls::{AccessibleSectionCard, heading};
use crate::feedback_coordinator::{self, InlineErrorBanner};
use crate::vani_chrome::{TextStyles, divider};

/// A row that wraps at the width it gets, each row centred on its own height. Give its children
/// `flex_shrink_0` when they must not be squeezed.
pub fn wrap_layout(spacing: f32) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .w_full()
        .min_w_0()
        .gap(px(spacing))
}

/// How many columns fit. Four step down to two and one, never three, so no tile is left alone on a second row.
pub fn column_count(
    available_width: f32,
    min_item_width: f32,
    max_columns: usize,
    spacing: f32,
) -> usize {
    let cap = max_columns.max(1);
    if !available_width.is_finite() {
        return cap;
    }
    if available_width <= 0. {
        return 1;
    }
    let gap = spacing.max(0.);
    let fit = ((available_width + gap) / (min_item_width.max(1.) + gap)).floor() as usize;
    let bounded = fit.clamp(1, cap);
    if cap == 4 && bounded == 3 { 2 } else { bounded }
}

/// Tiles in equal columns and equal row heights, with fewer columns in a narrow window.
#[derive(IntoElement)]
pub struct AdaptiveMetricGrid {
    id: ElementId,
    min_item_width: f32,
    max_columns: usize,
    spacing: f32,
    children: Vec<AnyElement>,
}

impl AdaptiveMetricGrid {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            min_item_width: 140.,
            max_columns: 4,
            spacing: 12.,
            children: Vec::new(),
        }
    }

    pub fn min_item_width(mut self, width: f32) -> Self {
        self.min_item_width = width;
        self
    }

    pub fn max_columns(mut self, columns: usize) -> Self {
        self.max_columns = columns;
        self
    }

    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing;
        self
    }
}

impl ParentElement for AdaptiveMetricGrid {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for AdaptiveMetricGrid {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The width is known only once laid out: the first frame guesses, and a change of columns draws again.
        let columns = window.use_keyed_state(self.id.clone(), cx, |window, _| {
            let guess = f32::from(window.viewport_size().width) - 240.;
            column_count(guess, self.min_item_width, self.max_columns, self.spacing)
        });
        let count = *columns.read(cx);
        let (min, max, spacing) = (self.min_item_width, self.max_columns, self.spacing);
        div()
            .id(self.id)
            .w_full()
            .grid()
            .grid_cols(count as u16)
            .gap(px(spacing))
            .children(
                self.children
                    .into_iter()
                    .map(|child| v_flex().min_w_0().h_full().child(child)),
            )
            .on_prepaint(move |bounds, _, cx| {
                let now = column_count(bounds.size.width.into(), min, max, spacing);
                if *columns.read(cx) != now {
                    // GPUI drops a notification made while it draws, so the change waits until it has drawn.
                    let columns = columns.clone();
                    cx.defer(move |cx| {
                        columns.update(cx, |columns, cx| {
                            *columns = now;
                            cx.notify();
                        });
                    });
                }
            })
    }
}

/// An analytics card: fixed in a strip, or filling its grid cell when expanded.
#[derive(IntoElement)]
pub struct ScaledAnalyticsCard {
    id: SharedString,
    title: SharedString,
    help: SharedString,
    expanded: bool,
    strip: (f32, f32),
    expanded_height: (f32, Option<f32>),
    trailing: Option<AnyElement>,
    children: Vec<AnyElement>,
}

impl ScaledAnalyticsCard {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        help: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            help: help.into(),
            expanded: false,
            strip: (260., 150.),
            expanded_height: (150., None),
            trailing: None,
            children: Vec::new(),
        }
    }

    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    pub fn strip_size(mut self, width: f32, height: f32) -> Self {
        self.strip = (width, height);
        self
    }

    pub fn expanded_height(mut self, min: f32, max: Option<f32>) -> Self {
        self.expanded_height = (min, max);
        self
    }

    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }
}

impl ParentElement for ScaledAnalyticsCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ScaledAnalyticsCard {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let help = self.help;
        let (width, height) = self.strip;
        let (min, max) = self.expanded_height;
        let content = v_flex()
            .min_w_0()
            .overflow_hidden()
            .children(self.children)
            .map(|this| {
                if self.expanded {
                    this.w_full()
                        .min_h(px(min))
                        .when_some(max, |this, max| this.max_h(px(max)))
                } else {
                    this.w(px(width)).h(px(height))
                }
            });
        let card = AccessibleSectionCard::new(self.id.clone(), self.title)
            .heading_level(3)
            .child(content);
        let card = match self.trailing {
            Some(trailing) => card.trailing(trailing),
            None => card,
        };
        div()
            .id(SharedString::from(format!("{}.card", self.id)))
            .when(self.expanded, |this| this.w_full())
            .when(!self.expanded, |this| this.flex_shrink_0())
            .when(!help.is_empty(), |this| {
                this.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
                })
            })
            .child(card)
    }
}

/// The size a sheet asks for. A smaller window makes it smaller, and its body scrolls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetSize {
    pub width: f32,
    pub height: f32,
}

impl Default for SheetSize {
    fn default() -> Self {
        Self {
            width: 560.,
            height: 460.,
        }
    }
}

/// The room a sheet leaves free on each side of the window.
const SHEET_MARGIN: f32 = 24.;

impl SheetSize {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    /// What it gets in a window of this size.
    pub(crate) fn fitting(self, viewport: gpui_kit::Size<Pixels>) -> gpui_kit::Size<Pixels> {
        let fit = |ask: f32, room: Pixels| px(ask).min(room - px(SHEET_MARGIN * 2.)).max(px(0.));
        gpui_kit::size(
            fit(self.width, viewport.width),
            fit(self.height, viewport.height),
        )
    }
}

/// A view shown as a modal sheet (`open_sheet`). Its `render` gives an `AdaptiveModalSheet`.
pub trait Sheet: Render + Sized {
    fn size(&self) -> SheetSize {
        SheetSize::default()
    }

    /// The dismiss button or Escape was pressed. Returns whether the sheet closes; one that is saving, or that
    /// asks first, says no and calls `close_sheet` itself later.
    fn dismiss(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        true
    }

    /// Enter was pressed and neither the focused control nor a handler in the sheet took it: what the primary action
    /// does, when it can be done now.
    fn submit(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    /// Where an error of the app raised while the sheet is up is put, so it is shown in the sheet. A sheet with no
    /// slot leaves it to the main window's alert.
    fn error_slot(&mut self) -> Option<&mut Option<String>> {
        None
    }
}

struct OpenSheet {
    view: EntityId,
    window: AnyWindowHandle,
    dialog: DialogId,
    error_scope: Option<u64>,
}

/// The sheets that are up, so one closes whole: its dialog and its error scope.
#[derive(Default)]
struct OpenSheets(Vec<OpenSheet>);

impl Global for OpenSheets {}

/// Shows `view` as a modal sheet over `window`. It closes by its dismiss button, by Escape, or by `close_sheet`.
/// A view already up is not opened again.
pub fn open_sheet<V: Sheet>(view: &Entity<V>, window: &mut Window, cx: &mut App) {
    let id = view.entity_id();
    if is_sheet_open(id, cx) {
        return;
    }
    let shown = view.clone();
    let dialog = window.open_dialog(cx, move |dialog, window, cx| {
        let size = shown.read(cx).size().fitting(window.viewport_size());
        let (dismissed, submitted) = (shown.clone(), shown.clone());
        dialog
            .w(size.width)
            .p_0()
            .centered()
            .close_button(false)
            .overlay_closable(false)
            .on_cancel(move |_, window, cx| {
                request_dismiss(&dismissed, window, cx);
                false
            })
            // The sheet closes when its action is done, not because Enter was pressed.
            .on_ok(move |_, window, cx| {
                submitted.update(cx, |v, cx| v.submit(window, cx));
                false
            })
            .child(div().w_full().h(size.height).child(shown.clone()))
    });
    let has_slot = view.update(cx, |v, _| v.error_slot().is_some());
    let error_scope = feedback_coordinator::shared(cx)
        .filter(|_| has_slot)
        .map(|feedback| {
            let view = view.downgrade();
            feedback.update(cx, |f, _| {
                f.push_error_scope(move |message, cx| {
                    view.update(cx, |v, cx| {
                        if let Some(slot) = v.error_slot() {
                            *slot = Some(message.to_owned());
                            cx.notify();
                        }
                    })
                    .is_ok()
                })
            })
        });
    let window = window.window_handle();
    cx.default_global::<OpenSheets>().0.push(OpenSheet {
        view: id,
        window,
        dialog,
        error_scope,
    });
}

pub fn is_sheet_open(view: EntityId, cx: &App) -> bool {
    cx.try_global::<OpenSheets>()
        .is_some_and(|open| open.0.iter().any(|s| s.view == view))
}

/// Closes the sheet of this view (`cx.entity_id()` from inside it), whatever is above it.
pub fn close_sheet(view: EntityId, window: &mut Window, cx: &mut App) {
    let open = &mut cx.default_global::<OpenSheets>().0;
    let Some(ix) = open.iter().position(|s| s.view == view) else {
        return;
    };
    let sheet = open.remove(ix);
    if let (Some(scope), Some(feedback)) = (sheet.error_scope, feedback_coordinator::shared(cx)) {
        feedback.update(cx, |f, _| f.pop_error_scope(scope));
    }
    if sheet.window == window.window_handle() {
        window.close_dialog_by_id(sheet.dialog, cx);
    } else {
        // A window that is gone took its sheet with it.
        let _ = sheet.window.update(cx, |_, window, cx| {
            window.close_dialog_by_id(sheet.dialog, cx)
        });
    }
}

/// Forgets the sheets of a window that closed.
pub(crate) fn window_closed(window: gpui_kit::WindowId, cx: &mut App) {
    if !cx.has_global::<OpenSheets>() {
        return;
    }
    let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut cx.global_mut::<OpenSheets>().0)
        .into_iter()
        .partition(|s| s.window.window_id() == window);
    cx.global_mut::<OpenSheets>().0 = kept;
    if let Some(feedback) = feedback_coordinator::shared(cx) {
        feedback.update(cx, |f, _| {
            gone.iter()
                .filter_map(|s| s.error_scope)
                .for_each(|scope| f.pop_error_scope(scope))
        });
    }
}

fn request_dismiss<V: Sheet>(view: &Entity<V>, window: &mut Window, cx: &mut App) {
    if view.update(cx, |v, cx| v.dismiss(window, cx)) {
        close_sheet(view.entity_id(), window, cx);
    }
}

/// The chrome of a sheet: a heading, a body that scrolls, and a footer that stays, with the dismiss button before
/// the primary action. The body's children are what is added with `child`.
#[derive(IntoElement)]
pub struct AdaptiveModalSheet {
    id: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    scrolls_body: bool,
    dismiss_label: Option<SharedString>,
    dismiss_id: Option<ElementId>,
    dismiss_disabled: bool,
    error: Option<SharedString>,
    header_accessory: Option<AnyElement>,
    footer_leading: Option<AnyElement>,
    primary_action: Option<AnyElement>,
    on_dismiss: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
    on_clear_error: std::rc::Rc<dyn Fn(&mut App)>,
    children: Vec<AnyElement>,
}

impl AdaptiveModalSheet {
    /// `id` names the sheet's elements: "<id>.title", "<id>.body", "<id>.dismiss". Make it in the view's `render`.
    pub fn new<V: Sheet>(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        view: &mut V,
        cx: &Context<V>,
    ) -> Self {
        let error = view
            .error_slot()
            .and_then(|slot| slot.clone())
            .map(SharedString::from);
        let (dismissed, cleared) = (cx.entity(), cx.entity());
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            scrolls_body: true,
            dismiss_label: None,
            dismiss_id: None,
            dismiss_disabled: false,
            error,
            header_accessory: None,
            footer_leading: None,
            primary_action: None,
            on_dismiss: std::rc::Rc::new(move |window, cx| request_dismiss(&dismissed, window, cx)),
            on_clear_error: std::rc::Rc::new(move |cx| {
                cleared.update(cx, |v, cx| {
                    if let Some(slot) = v.error_slot() {
                        *slot = None;
                        cx.notify();
                    }
                })
            }),
            children: Vec::new(),
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// Off for a body that scrolls itself, such as a list: it then gets the whole space with no padding.
    pub fn scrolls_body(mut self, scrolls: bool) -> Self {
        self.scrolls_body = scrolls;
        self
    }

    /// "Cancel" beside a primary action and "Done" without one, unless said here.
    pub fn dismiss_label(mut self, label: impl Into<SharedString>) -> Self {
        self.dismiss_label = Some(label.into());
        self
    }

    pub fn dismiss_id(mut self, id: impl Into<ElementId>) -> Self {
        self.dismiss_id = Some(id.into());
        self
    }

    pub fn dismiss_disabled(mut self, disabled: bool) -> Self {
        self.dismiss_disabled = disabled;
        self
    }

    /// Under the title and above the body.
    pub fn header_accessory(mut self, element: impl IntoElement) -> Self {
        self.header_accessory = Some(element.into_any_element());
        self
    }

    /// At the leading end of the footer.
    pub fn footer_leading(mut self, element: impl IntoElement) -> Self {
        self.footer_leading = Some(element.into_any_element());
        self
    }

    /// The last button of the footer, or several in an `h_flex`.
    pub fn primary_action(mut self, element: impl IntoElement) -> Self {
        self.primary_action = Some(element.into_any_element());
        self
    }
}

impl ParentElement for AdaptiveModalSheet {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for AdaptiveModalSheet {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let part = |name: &str| SharedString::from(format!("{}.{name}", self.id));
        let banner = self.error.map(|message| {
            let clear = self.on_clear_error;
            InlineErrorBanner::message(part("error"), message).on_dismiss(move |_, _, cx| clear(cx))
        });
        let body = div()
            .id(part("body"))
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full();
        let body = if self.scrolls_body {
            body.child(
                div().id("scroll").size_full().overflow_y_scrollbar().child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .gap_3()
                        .px_5()
                        .py_3()
                        .children(self.children),
                ),
            )
        } else {
            body.flex().flex_col().children(self.children)
        };
        let label = self.dismiss_label.unwrap_or_else(|| {
            if self.primary_action.is_some() {
                "Cancel"
            } else {
                "Done"
            }
            .into()
        });
        let on_dismiss = self.on_dismiss;
        v_flex()
            .id(self.id.clone())
            .test_support()
            .size_full()
            .font_body()
            .rounded(cx.theme().radius_lg)
            .overflow_hidden()
            .child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap_1p5()
                    .px_5()
                    .pt_4()
                    .pb_3()
                    .child(heading(part("title"), self.title, 1).font_headline())
                    .children(self.subtitle.filter(|s| !s.is_empty()).map(|s| {
                        Label::new(s)
                            .id(part("subtitle"))
                            .font_callout()
                            .text_secondary(cx)
                    }))
                    .children(self.header_accessory),
            )
            .child(divider(cx))
            .child(body)
            // Between the body and the footer, not in the scrolled body as in Swift: a save that failed is then seen
            // however long the form is.
            .children(banner.map(|banner| div().flex_shrink_0().px_5().py(px(10.)).child(banner)))
            .child(divider(cx))
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap_2()
                    .px_5()
                    .py_3()
                    .child(div().flex_1().min_w_0().children(self.footer_leading))
                    .child(
                        Button::new(self.dismiss_id.unwrap_or_else(|| part("dismiss").into()))
                            .outline()
                            .label(label)
                            .disabled(self.dismiss_disabled)
                            .on_click(move |_, window, cx| on_dismiss(window, cx)),
                    )
                    .children(self.primary_action),
            )
    }
}

#[cfg(test)]
mod tests;
