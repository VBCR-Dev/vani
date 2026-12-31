use gpui_kit::base::test_support::texts;
use gpui_kit::{AppContext as _, Context, Render, TestAppContext, Window, div};
use serde_json::json;

use super::*;
use crate::job_detail::fixture::{Detail, in_own_process, posted};
use crate::test_app::{TestApp, act};

const NOTE: &str = "Jobs by Example Board";

#[gpui_kit::test]
async fn the_detail_names_the_board_and_shows_its_terms_as_plain_text(cx: &mut TestAppContext) {
    in_own_process!();
    let hostile = "Jobs by <a href=\"https://evil.example\">Example Board</a>";
    let row = json!({"row": {"v": 1, "key": "fx:alpha:1", "title": "Platform Engineer",
        "company": "Alpha Labs", "status": "digested", "status_label": "Digested", "similar": 0,
        "relevance": 85, "relevance_basis": "fit", "priority": 40, "fit": "strong_fit",
        "fit_label": "Strong fit", "reasons": [], "source": "Example Board", "source_note": hostile}});
    let d = Detail::new(&[posted(&row)], cx).await;
    let texts = d.texts(cx);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Example Board") && !t.contains("<a")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == hostile),
        "shown as it came, not followed: {texts:?}"
    );
}

#[gpui_kit::test]
async fn a_job_without_a_source_has_no_badge(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    assert!(!d.shows("source_attribution", cx));
}

struct Foot(Vec<String>);

impl Render for Foot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(300.)).child(SourceAttributionFooter {
            notes: self.0.clone(),
        })
    }
}

#[gpui_kit::test]
async fn the_footer_has_a_line_for_each_note_and_none_without_notes(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    for notes in [vec![], vec![NOTE.to_owned(), "x".repeat(5_000)]] {
        let shown = notes.clone();
        let (window, _) = app
            .window((320., 900.), cx, move |_, cx| cx.new(|_| Foot(shown)))
            .await;
        let seen: Vec<String> = act(window, cx, |window, _| {
            texts(window).iter().map(|t| t.text().to_owned()).collect()
        });
        assert_eq!(seen, notes);
    }
}
