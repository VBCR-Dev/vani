use gpui_kit::TestAppContext;

use super::*;

/// WCAG 2.2 relative luminance.
fn luminance(c: Rgba) -> f32 {
    let linear = |v: f32| {
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

fn ratio(a: Rgba, b: Rgba) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

const APPEARANCES: [(bool, bool); 4] = [(false, false), (true, false), (false, true), (true, true)];

fn minimum(is_high_contrast: bool) -> f32 {
    if is_high_contrast { 7.0 } else { 4.5 }
}

fn at_least(minimum: f32, text: Rgba, under: Rgba, what: &str) {
    let got = ratio(text, under);
    assert!(got >= minimum, "{what}: {got:.2}:1 is under {minimum}:1");
}

#[test]
fn every_tone_is_readable_on_the_window_a_card_and_its_own_surface() {
    for (dark, high) in APPEARANCES {
        let n = neutrals(dark, high);
        for tone in SemanticTone::ALL_CASES {
            let v = tone.variant(dark, high);
            for (under, name) in [(n.window, "window"), (n.card, "card")] {
                let what = format!("{tone:?} on the {name}, dark {dark}, high contrast {high}");
                at_least(minimum(high), v.foreground, under, &what);
                at_least(
                    minimum(high),
                    v.foreground,
                    over(v.surface_fill, under),
                    &format!("{what}, tinted"),
                );
            }
            assert!(
                if high {
                    v.border.a >= 0.75
                } else {
                    v.border.a < 0.55
                },
                "{tone:?} border: {}",
                v.border.a
            );
        }
    }
}

#[test]
fn text_is_readable_on_every_neutral_surface() {
    for (dark, high) in APPEARANCES {
        let n = neutrals(dark, high);
        for (under, name) in [
            (n.window, "window"),
            (n.card, "card"),
            (n.sidebar, "sidebar"),
            (n.hover, "hover"),
        ] {
            let what = format!("on the {name}, dark {dark}, high contrast {high}");
            at_least(7.0, n.text, under, &format!("text {what}"));
            at_least(
                minimum(high),
                n.secondary,
                under,
                &format!("secondary text {what}"),
            );
        }
    }
}

/// The theme gpui-component draws its own widgets with: the text on filled buttons and on the sidebar's selection.
#[test]
fn the_component_theme_is_readable_in_every_appearance() {
    let color = |c: &Option<SharedString>| -> Rgba {
        Rgba::try_from(c.as_ref().expect("a colour").as_ref()).unwrap()
    };
    for (dark, high) in APPEARANCES {
        let theme = theme_config(dark, high);
        let c = &theme.colors;
        for (text, under, what) in [
            (&c.button_primary_foreground, &c.button_primary, "primary"),
            (
                &c.button_primary_foreground,
                &c.button_primary_hover,
                "primary, hovered",
            ),
            (
                &c.button_primary_foreground,
                &c.button_primary_active,
                "primary, pressed",
            ),
            (&c.button_danger_foreground, &c.button_danger, "danger"),
            (
                &c.button_danger_foreground,
                &c.button_danger_hover,
                "danger, hovered",
            ),
            (
                &c.button_danger_foreground,
                &c.button_danger_active,
                "danger, pressed",
            ),
            (
                &c.sidebar_accent_foreground,
                &c.sidebar_accent,
                "the sidebar's selection",
            ),
            (&c.popover_foreground, &c.popover, "a popover"),
            (&c.muted_foreground, &c.background, "secondary text"),
            (&c.link, &c.background, "a link"),
        ] {
            at_least(
                4.5,
                color(text),
                color(under),
                &format!("{what}, dark {dark}, high contrast {high}"),
            );
        }
        // What a control is seen by (SC 1.4.11).
        assert!(ratio(color(&c.ring), color(&c.background)) >= 3.0);
    }
}

#[test]
fn a_tone_has_one_colour_for_each_status() {
    assert_eq!(status::SAVED, SemanticTone::Warning);
    assert_eq!(status::APPLIED, SemanticTone::Healthy);
    let mut seen = std::collections::HashSet::new();
    assert!(
        SemanticTone::ALL_CASES
            .into_iter()
            .all(|t| seen.insert(format!("{:?}", t.variant(false, false).foreground)))
    );
}

#[gpui_kit::test]
fn a_tone_follows_the_theme_and_the_contrast(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        install(cx);
        for (dark, high) in APPEARANCES {
            Theme::change(
                if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                None,
                cx,
            );
            set_increased_contrast(high, cx);
            Theme::change(
                if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                None,
                cx,
            );
            let expected: Hsla = SemanticTone::Problem.variant(dark, high).foreground.into();
            assert_eq!(
                SemanticTone::Problem.foreground(cx),
                expected,
                "dark {dark}, high contrast {high}"
            );
            let background: Rgba = cx.theme().background.into();
            assert!(
                (background.r - neutrals(dark, high).window.r).abs() < 0.01,
                "dark {dark}: {background:?}"
            );
        }
    });
}
