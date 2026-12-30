//! The app's colours, text sizes and card shapes.

use std::rc::Rc;

use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, StyledExt as _, Theme, ThemeConfig, ThemeMode};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Div, ElementId, Global, Hsla, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, Rgba, SharedString, StatefulInteractiveElement, Styled, TextOverflow, Window, div,
    px, rems,
};

/// Semantic tone palette for light, dark, and increased contrast in both. Every foreground is readable on its own
/// tinted surface over the window and over a card: WCAG 2.2 SC 1.4.3, at least 4.5:1, and 7:1 with increased
/// contrast (tested).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SemanticTone {
    Healthy,
    Warning,
    Problem,
    Info,
    Accent,
    Neutral,
}

/// A tone's colours for one appearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SemanticToneVariant {
    pub foreground: Rgba,
    pub surface_fill: Rgba,
    pub border: Rgba,
}

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Rgba {
    Rgba { r, g, b, a }
}

impl SemanticTone {
    pub const ALL_CASES: [Self; 6] = [
        Self::Healthy,
        Self::Warning,
        Self::Problem,
        Self::Info,
        Self::Accent,
        Self::Neutral,
    ];

    pub fn variant(self, is_dark: bool, is_high_contrast: bool) -> SemanticToneVariant {
        #[rustfmt::skip]
        let (foreground, surface_fill, border) = match (self, is_dark, is_high_contrast) {
            // Light, standard contrast (>= 4.5:1)
            (Self::Healthy, false, false) => (rgba(0.04, 0.39, 0.14, 1.0), rgba(0.08, 0.50, 0.20, 0.11), rgba(0.04, 0.39, 0.14, 0.36)),
            (Self::Warning, false, false) => (rgba(0.55, 0.26, 0.00, 1.0), rgba(0.85, 0.45, 0.00, 0.12), rgba(0.55, 0.26, 0.00, 0.38)),
            (Self::Problem, false, false) => (rgba(0.68, 0.08, 0.08, 1.0), rgba(0.85, 0.15, 0.15, 0.10), rgba(0.68, 0.08, 0.08, 0.36)),
            (Self::Info, false, false) => (rgba(0.00, 0.37, 0.48, 1.0), rgba(0.04, 0.48, 0.58, 0.11), rgba(0.00, 0.37, 0.48, 0.36)),
            (Self::Accent, false, false) => (rgba(0.24, 0.20, 0.66, 1.0), rgba(0.30, 0.26, 0.78, 0.11), rgba(0.24, 0.20, 0.66, 0.36)),
            (Self::Neutral, false, false) => (rgba(0.28, 0.28, 0.31, 1.0), rgba(0.35, 0.35, 0.38, 0.11), rgba(0.28, 0.28, 0.31, 0.34)),
            // Light, increased contrast (>= 7.0:1)
            (Self::Healthy, false, true) => (rgba(0.01, 0.27, 0.08, 1.0), rgba(0.06, 0.45, 0.16, 0.09), rgba(0.01, 0.27, 0.08, 0.85)),
            (Self::Warning, false, true) => (rgba(0.40, 0.18, 0.00, 1.0), rgba(0.80, 0.40, 0.00, 0.09), rgba(0.40, 0.18, 0.00, 0.85)),
            (Self::Problem, false, true) => (rgba(0.50, 0.02, 0.02, 1.0), rgba(0.80, 0.12, 0.12, 0.08), rgba(0.50, 0.02, 0.02, 0.85)),
            (Self::Info, false, true) => (rgba(0.00, 0.26, 0.35, 1.0), rgba(0.02, 0.42, 0.52, 0.09), rgba(0.00, 0.26, 0.35, 0.85)),
            (Self::Accent, false, true) => (rgba(0.16, 0.12, 0.52, 1.0), rgba(0.25, 0.20, 0.70, 0.09), rgba(0.16, 0.12, 0.52, 0.85)),
            (Self::Neutral, false, true) => (rgba(0.18, 0.18, 0.20, 1.0), rgba(0.30, 0.30, 0.34, 0.09), rgba(0.18, 0.18, 0.20, 0.80)),
            // Dark, standard contrast (>= 4.5:1)
            (Self::Healthy, true, false) => (rgba(0.38, 0.86, 0.50, 1.0), rgba(0.20, 0.72, 0.34, 0.15), rgba(0.38, 0.86, 0.50, 0.42)),
            (Self::Warning, true, false) => (rgba(1.00, 0.74, 0.28, 1.0), rgba(0.95, 0.58, 0.10, 0.15), rgba(1.00, 0.74, 0.28, 0.42)),
            (Self::Problem, true, false) => (rgba(1.00, 0.58, 0.56, 1.0), rgba(0.92, 0.28, 0.26, 0.15), rgba(1.00, 0.58, 0.56, 0.42)),
            (Self::Info, true, false) => (rgba(0.40, 0.84, 0.96, 1.0), rgba(0.20, 0.68, 0.82, 0.15), rgba(0.40, 0.84, 0.96, 0.42)),
            (Self::Accent, true, false) => (rgba(0.72, 0.70, 1.00, 1.0), rgba(0.50, 0.48, 0.95, 0.16), rgba(0.72, 0.70, 1.00, 0.42)),
            (Self::Neutral, true, false) => (rgba(0.78, 0.78, 0.82, 1.0), rgba(0.65, 0.65, 0.70, 0.15), rgba(0.78, 0.78, 0.82, 0.38)),
            // Dark, increased contrast (>= 7.0:1)
            (Self::Healthy, true, true) => (rgba(0.60, 0.98, 0.70, 1.0), rgba(0.20, 0.72, 0.34, 0.11), rgba(0.60, 0.98, 0.70, 0.85)),
            (Self::Warning, true, true) => (rgba(1.00, 0.86, 0.50, 1.0), rgba(0.95, 0.58, 0.10, 0.11), rgba(1.00, 0.86, 0.50, 0.85)),
            (Self::Problem, true, true) => (rgba(1.00, 0.78, 0.76, 1.0), rgba(0.92, 0.28, 0.26, 0.11), rgba(1.00, 0.78, 0.76, 0.85)),
            (Self::Info, true, true) => (rgba(0.62, 0.94, 1.00, 1.0), rgba(0.20, 0.68, 0.82, 0.11), rgba(0.62, 0.94, 1.00, 0.85)),
            (Self::Accent, true, true) => (rgba(0.86, 0.84, 1.00, 1.0), rgba(0.50, 0.48, 0.95, 0.12), rgba(0.86, 0.84, 1.00, 0.85)),
            (Self::Neutral, true, true) => (rgba(0.90, 0.90, 0.94, 1.0), rgba(0.65, 0.65, 0.70, 0.11), rgba(0.90, 0.90, 0.94, 0.80)),
        };
        SemanticToneVariant {
            foreground,
            surface_fill,
            border,
        }
    }

    fn current(self, cx: &App) -> SemanticToneVariant {
        self.variant(cx.theme().is_dark(), increased_contrast(cx))
    }

    /// Text and icons of this tone, on the window, a card, or this tone's own surface.
    pub fn foreground(self, cx: &App) -> Hsla {
        self.current(cx).foreground.into()
    }

    /// The tinted surface that goes with `foreground`.
    pub fn surface_fill(self, cx: &App) -> Hsla {
        self.current(cx).surface_fill.into()
    }

    /// The border that goes with `surface_fill`.
    pub fn border(self, cx: &App) -> Hsla {
        self.current(cx).border.into()
    }
}

/// The status tokens of job marks and indicators.
pub mod status {
    use super::SemanticTone;

    pub const SAVED: SemanticTone = SemanticTone::Warning;
    pub const APPLIED: SemanticTone = SemanticTone::Healthy;
    pub const PROBLEM: SemanticTone = SemanticTone::Problem;
    pub const WARNING: SemanticTone = SemanticTone::Warning;
    pub const HEALTHY: SemanticTone = SemanticTone::Healthy;
}

struct IncreasedContrast(bool);
impl Global for IncreasedContrast {}

/// Whether the deeper palette is in use. GPUI reports no system's contrast setting, so it is on only when
/// `set_increased_contrast` says so.
pub fn increased_contrast(cx: &App) -> bool {
    cx.try_global::<IncreasedContrast>().is_some_and(|c| c.0)
}

pub fn set_increased_contrast(on: bool, cx: &mut App) {
    if increased_contrast(cx) == on {
        return;
    }
    cx.set_global(IncreasedContrast(on));
    install(cx);
}

/// The neutral colours of one appearance: what the tones are laid on.
pub(crate) struct Neutrals {
    pub window: Rgba,
    pub card: Rgba,
    pub text: Rgba,
    pub secondary: Rgba,
    pub separator: Rgba,
    field_border: Rgba,
    sidebar: Rgba,
    hover: Rgba,
    pressed: Rgba,
}

pub(crate) fn neutrals(is_dark: bool, is_high_contrast: bool) -> Neutrals {
    let mut n = if is_dark {
        Neutrals {
            window: rgba(0.118, 0.118, 0.125, 1.0),
            card: rgba(0.157, 0.157, 0.169, 1.0),
            text: rgba(0.94, 0.94, 0.95, 1.0),
            secondary: rgba(0.70, 0.70, 0.73, 1.0),
            separator: rgba(0.24, 0.24, 0.26, 1.0),
            field_border: rgba(0.36, 0.36, 0.39, 1.0),
            sidebar: rgba(0.137, 0.137, 0.145, 1.0),
            hover: rgba(0.20, 0.20, 0.215, 1.0),
            pressed: rgba(0.25, 0.25, 0.27, 1.0),
        }
    } else {
        Neutrals {
            window: rgba(1.0, 1.0, 1.0, 1.0),
            card: rgba(0.965, 0.965, 0.97, 1.0),
            text: rgba(0.10, 0.10, 0.12, 1.0),
            secondary: rgba(0.36, 0.36, 0.39, 1.0),
            separator: rgba(0.86, 0.86, 0.875, 1.0),
            field_border: rgba(0.74, 0.74, 0.76, 1.0),
            sidebar: rgba(0.945, 0.945, 0.953, 1.0),
            hover: rgba(0.92, 0.92, 0.93, 1.0),
            pressed: rgba(0.87, 0.87, 0.885, 1.0),
        }
    };
    if is_high_contrast {
        n.secondary = if is_dark {
            rgba(0.86, 0.86, 0.88, 1.0)
        } else {
            rgba(0.22, 0.22, 0.24, 1.0)
        };
        n.separator = n.secondary;
        n.field_border = n.secondary;
    }
    n
}

fn hex(c: Rgba) -> Option<SharedString> {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(
        format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            byte(c.r),
            byte(c.g),
            byte(c.b),
            byte(c.a)
        )
        .into(),
    )
}

/// `c` drawn over `under`, which is opaque.
pub(crate) fn over(c: Rgba, under: Rgba) -> Rgba {
    let mix = |a: f32, b: f32| a * c.a + b * (1.0 - c.a);
    rgba(mix(c.r, under.r), mix(c.g, under.g), mix(c.b, under.b), 1.0)
}

fn shade(c: Rgba, toward: f32, by: f32) -> Rgba {
    over(rgba(toward, toward, toward, by), c)
}

/// gpui-component's theme for one appearance, made of the app's own palette, so a stock widget and an own one match.
pub(crate) fn theme_config(is_dark: bool, is_high_contrast: bool) -> ThemeConfig {
    let n = neutrals(is_dark, is_high_contrast);
    let tone = |t: SemanticTone| t.variant(is_dark, is_high_contrast);
    let accent = tone(SemanticTone::Accent).foreground;
    // Text on a filled button: the tone itself is light in the dark theme and dark in the light one.
    let on_fill = if is_dark {
        rgba(0.07, 0.07, 0.10, 1.0)
    } else {
        rgba(1.0, 1.0, 1.0, 1.0)
    };
    let away = if is_dark { 0.0 } else { 1.0 };

    let mut theme = ThemeConfig::default();
    theme.name = if is_dark { "Vani Dark" } else { "Vani Light" }.into();
    theme.mode = if is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    theme.radius = Some(6);
    theme.radius_lg = Some(10);

    let c = &mut theme.colors;
    c.background = hex(n.window);
    c.foreground = hex(n.text);
    c.border = hex(n.separator);
    c.input = hex(n.field_border);
    c.caret = hex(n.text);
    c.ring = hex(accent);
    c.muted = hex(n.hover);
    c.muted_foreground = hex(n.secondary);
    c.accent = hex(n.hover);
    c.accent_foreground = hex(n.text);
    c.popover = hex(if is_dark { n.card } else { n.window });
    c.popover_foreground = hex(n.text);
    c.group_box = hex(n.card);
    c.group_box_foreground = hex(n.text);
    c.secondary = hex(n.hover);
    c.secondary_hover = hex(n.pressed);
    c.secondary_active = hex(n.pressed);
    c.secondary_foreground = hex(n.text);
    c.link = hex(accent);
    c.link_hover = hex(accent);
    c.link_active = hex(accent);
    c.progress_bar = hex(accent);
    c.slider_bar = hex(accent);
    c.skeleton = hex(n.hover);
    c.switch = hex(n.field_border);
    c.window_border = hex(n.separator);
    c.overlay = hex(rgba(0.0, 0.0, 0.0, if is_dark { 0.5 } else { 0.28 }));
    c.selection = hex(Rgba { a: 0.3, ..accent });
    c.drag_border = hex(accent);

    c.list = hex(n.window);
    c.list_even = hex(n.card);
    c.list_head = hex(n.card);
    c.list_hover = hex(n.hover);
    c.list_active = hex(Rgba { a: 0.16, ..accent });
    c.list_active_border = hex(accent);
    c.list_highlight_foreground = hex(accent);
    c.table = hex(n.window);
    c.table_even = hex(n.card);
    c.table_head = hex(n.card);
    c.table_head_foreground = hex(n.secondary);
    c.table_hover = hex(n.hover);
    c.table_active = hex(Rgba { a: 0.16, ..accent });
    c.table_active_border = hex(accent);
    c.table_row_border = hex(n.separator);

    c.sidebar = hex(n.sidebar);
    c.sidebar_foreground = hex(n.text);
    c.sidebar_border = hex(n.separator);
    c.sidebar_accent = hex(n.pressed);
    c.sidebar_accent_foreground = hex(n.text);
    c.sidebar_primary = hex(accent);
    c.sidebar_primary_foreground = hex(on_fill);
    c.title_bar = hex(n.sidebar);
    c.title_bar_border = hex(n.separator);
    c.status_bar = hex(n.sidebar);
    c.status_bar_border = hex(n.separator);
    c.tab_bar = hex(n.card);
    c.tab_bar_segmented = hex(n.hover);
    c.tab_active = hex(n.window);
    c.tab_active_foreground = hex(n.text);
    c.tab_foreground = hex(n.secondary);

    macro_rules! fill {
        ($tone:expr, $base:ident, $hover:ident, $active:ident, $text:ident) => {
            let fill = tone($tone).foreground;
            c.$base = hex(fill);
            c.$hover = hex(shade(fill, away, 0.10));
            c.$active = hex(shade(fill, away, 0.20));
            c.$text = hex(on_fill);
        };
    }
    fill!(
        SemanticTone::Accent,
        primary,
        primary_hover,
        primary_active,
        primary_foreground
    );
    fill!(
        SemanticTone::Problem,
        danger,
        danger_hover,
        danger_active,
        danger_foreground
    );
    fill!(
        SemanticTone::Warning,
        warning,
        warning_hover,
        warning_active,
        warning_foreground
    );
    fill!(
        SemanticTone::Healthy,
        success,
        success_hover,
        success_active,
        success_foreground
    );
    fill!(
        SemanticTone::Info,
        info,
        info_hover,
        info_active,
        info_foreground
    );
    fill!(
        SemanticTone::Accent,
        button_primary,
        button_primary_hover,
        button_primary_active,
        button_primary_foreground
    );
    fill!(
        SemanticTone::Problem,
        button_danger,
        button_danger_hover,
        button_danger_active,
        button_danger_foreground
    );
    fill!(
        SemanticTone::Warning,
        button_warning,
        button_warning_hover,
        button_warning_active,
        button_warning_foreground
    );
    fill!(
        SemanticTone::Healthy,
        button_success,
        button_success_hover,
        button_success_active,
        button_success_foreground
    );
    fill!(
        SemanticTone::Info,
        button_info,
        button_info_hover,
        button_info_active,
        button_info_foreground
    );

    c.chart_1 = hex(accent);
    c.chart_2 = hex(tone(SemanticTone::Info).foreground);
    c.chart_3 = hex(tone(SemanticTone::Healthy).foreground);
    c.chart_4 = hex(tone(SemanticTone::Warning).foreground);
    c.chart_5 = hex(tone(SemanticTone::Problem).foreground);
    c.chart_grid = hex(n.separator);
    theme
}

/// Gives gpui-component the app's light and dark themes and applies the one of the system's appearance. Call it
/// once after `gpui_kit::init`; a window then keeps following the system (`follow_system_appearance`).
pub fn install(cx: &mut App) {
    let contrast = increased_contrast(cx);
    let theme = Theme::global_mut(cx);
    theme.light_theme = Rc::new(theme_config(false, contrast));
    theme.dark_theme = Rc::new(theme_config(true, contrast));
    Theme::sync_system_appearance(None, cx);
}

/// Changes the theme with the system's appearance for as long as `window` lives.
pub fn follow_system_appearance(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    window
        .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
        .detach();
}

/// The text sizes of the app, named as in Swift. In rems, so they grow with the text size.
pub trait TextStyles: Styled + Sized {
    fn font_large_title(self) -> Self {
        self.text_size(rems(1.75))
    }
    fn font_title(self) -> Self {
        self.text_size(rems(1.5))
    }
    fn font_title2(self) -> Self {
        self.text_size(rems(1.25))
    }
    fn font_title3(self) -> Self {
        self.text_size(rems(1.0625))
    }
    fn font_headline(self) -> Self {
        self.text_size(rems(0.9375)).font_semibold()
    }
    fn font_body(self) -> Self {
        self.text_size(rems(0.875))
    }
    fn font_callout(self) -> Self {
        self.text_size(rems(0.8125))
    }
    fn font_subheadline(self) -> Self {
        self.text_size(rems(0.78125))
    }
    fn font_caption(self) -> Self {
        self.text_size(rems(0.75))
    }
    fn font_caption2(self) -> Self {
        self.text_size(rems(0.6875))
    }
    /// Swift's `.foregroundStyle(.secondary)`.
    fn text_secondary(self, cx: &App) -> Self {
        self.text_color(cx.theme().muted_foreground)
    }
    /// Swift's `.font(….monospaced())`.
    fn monospaced(self, cx: &App) -> Self {
        self.font_family(cx.theme().mono_font_family.clone())
    }
    /// Swift's `.semanticForeground(tone)`.
    fn semantic_foreground(self, tone: SemanticTone, cx: &App) -> Self {
        self.text_color(tone.foreground(cx))
    }
}

impl<T: Styled> TextStyles for T {}

/// Card and surface shapes for any element that takes styles.
pub trait Chrome: Styled + Sized {
    /// The bordered card: a quiet fill with a hairline border.
    fn card_style(self, cx: &App) -> Self {
        self.card_style_with(14., 12., cx)
    }

    fn card_style_with(self, padding: f32, corner_radius: f32, cx: &App) -> Self {
        let theme = cx.theme();
        self.p(px(padding))
            .rounded(px(corner_radius))
            .bg(theme.group_box)
            .border_1()
            .border_color(theme.border)
    }

    /// The tinted surface of a tone. It gets its border when `always_bordered`, or with increased contrast.
    fn semantic_surface(self, tone: SemanticTone, always_bordered: bool, cx: &App) -> Self {
        let this = self.bg(tone.surface_fill(cx));
        if always_bordered || increased_contrast(cx) {
            this.border_1().border_color(tone.border(cx))
        } else {
            this
        }
    }
}

impl<T: Styled> Chrome for T {}

/// The content column of a pane (Home, Pipeline, Audit): one inset for all of them, held to the leading edge, so
/// the content does not move sideways when the pane changes. Put children in it as in a `div`.
pub fn pane_column() -> Div {
    pane_column_of(1000.)
}

pub fn pane_column_of(max_width: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(max_width))
        .p(px(20.))
}

/// A pane's whole height, scrolling its column. `id` keeps the scroll position.
#[derive(IntoElement)]
pub struct PaneScroll {
    id: ElementId,
    column: Div,
}

impl PaneScroll {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            column: pane_column().gap_4(),
        }
    }

    /// The column to put the content in, when the common one does not fit.
    pub fn column(mut self, column: Div) -> Self {
        self.column = column;
        self
    }
}

impl ParentElement for PaneScroll {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.column.extend(elements);
    }
}

impl RenderOnce for PaneScroll {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        use gpui_kit::base::TestSupportExt as _;
        use gpui_kit::component::scroll::ScrollableElement;
        // Its children do not shrink to fit: the column is as high as what is in it, and scrolls.
        div().id(self.id).test_support().size_full().child(
            div()
                .id("scroll")
                .size_full()
                .overflow_y_scrollbar()
                .child(self.column.flex_shrink_0()),
        )
    }
}

/// The scale of a count or a short text shown as a number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetricValueStyle {
    /// Primary dashboard tile count (Home summary tiles).
    Hero,
    /// Standard board count (Pipeline board tiles).
    #[default]
    Prominent,
    /// Compact count (the Pipeline card on Home).
    Compact,
    /// Inline row count (Pipeline board list rows).
    Inline,
}

/// A count in its scale: bold, on one line, cut with an ellipsis when it does not fit.
pub fn metric_value(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    style: MetricValueStyle,
) -> Label {
    let label = Label::new(value)
        .id(id)
        .font_bold()
        .whitespace_nowrap()
        .overflow_hidden();
    let label = label.text_overflow(TextOverflow::Truncate("…".into()));
    match style {
        MetricValueStyle::Hero => label.font_large_title().line_height(rems(2.125)),
        MetricValueStyle::Prominent => label.font_title().line_height(rems(1.875)),
        MetricValueStyle::Compact => label.font_title3(),
        MetricValueStyle::Inline => label.font_callout(),
    }
}

/// A hairline across the width, as Swift's `Divider()`.
pub fn divider(cx: &App) -> Div {
    div()
        .h(px(1.))
        .w_full()
        .flex_shrink_0()
        .bg(cx.theme().border)
}

/// Text cut to one line with an ellipsis; the whole of it is in the tooltip.
pub fn one_line(id: impl Into<ElementId>, text: impl Into<SharedString>) -> impl IntoElement {
    let (id, text) = (id.into(), text.into());
    div()
        .id(id)
        .min_w_0()
        .overflow_hidden()
        .when(!text.is_empty(), |this| {
            let whole = text.clone();
            this.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(window, cx)
            })
        })
        .child(
            Label::new(text)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
}

#[cfg(test)]
mod tests;
