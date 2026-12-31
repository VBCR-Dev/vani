//! ResumeStudioViewsTests' PDF and web view cases. Its web guard cases (no script, no network, no navigation, a rule that
//! did not compile) have no engine here to test: `resume_page`'s tests show that a page's markup does nothing. The close
//! guard's are in `resume_studio_views`.

use std::cell::Cell;
use std::time::Instant;

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AppContext as _, TestAppContext};

use super::*;
use crate::jobs_fixture::script;
use crate::resume_studio_editor::fixture::words;
use crate::test_app::{TestApp, act, shows, until_shown};

/// A picture of one pixel.
pub(crate) const PIXEL: &[u8] = &[
    0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0,
    0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 13, b'I', b'D', b'A', b'T',
    0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0, 5, 0, 1, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0, 0,
    0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
];

/// A `pdftoppm` that does what `body` says, with `$d` its folder.
fn tool(folder: &Path, body: &str) -> PathBuf {
    std::fs::write(folder.join("pixel"), PIXEL).unwrap();
    let path = folder.join("pdftoppm");
    script(
        &path,
        &format!("#!/bin/sh\nd='{}'\n{body}\n", folder.display()),
    );
    path
}

fn draw(body: &str, limits: PDFLimits) -> Result<PDFPages, PDFProblem> {
    let folder = tempfile::tempdir().unwrap();
    let tool = tool(folder.path(), body);
    rasterise(b"%PDF-1.4 in", Some(&tool), limits, &CancelFlag::new())
}

fn problem(body: &str) -> Option<PDFProblem> {
    draw(body, PDFLimits::STANDARD).err()
}

#[test]
fn the_pdf_goes_in_and_each_page_comes_out_through_a_pipe() {
    let folder = tempfile::tempdir().unwrap();
    let tool = tool(
        folder.path(),
        "echo \"$*\" > \"$d/args\"\ncat > \"$d/in\"\ncat \"$d/pixel\" \"$d/pixel\"",
    );
    let drawn = rasterise(
        b"%PDF-1.4 in",
        Some(&tool),
        PDFLimits::STANDARD,
        &CancelFlag::new(),
    )
    .ok()
    .unwrap();
    assert_eq!((drawn.pages.len(), drawn.more), (2, false));
    assert_eq!((drawn.pages[0].width, drawn.pages[0].height), (1, 1));
    assert_eq!(
        std::fs::read(folder.path().join("in")).unwrap(),
        b"%PDF-1.4 in"
    );
    let args = std::fs::read_to_string(folder.path().join("args")).unwrap();
    assert_eq!(args.trim(), "-png -l 11 -scale-to-x 1632 -scale-to-y -1 -");
}

#[test]
fn what_did_not_draw_the_whole_document_is_never_a_page() {
    assert_eq!(
        rasterise(b"x", None, PDFLimits::STANDARD, &CancelFlag::new()).err(),
        Some(PDFProblem::NoTool)
    );
    let gone = Path::new("/nowhere/pdftoppm");
    assert_eq!(
        rasterise(b"x", Some(gone), PDFLimits::STANDARD, &CancelFlag::new()).err(),
        Some(PDFProblem::NoTool)
    );
    assert_eq!(problem("exit 0"), Some(PDFProblem::Failed));
    assert_eq!(
        problem("cat \"$d/pixel\"; exit 1"),
        Some(PDFProblem::Failed)
    );
    assert_eq!(problem("echo not a picture"), Some(PDFProblem::Failed));
    assert_eq!(
        problem("cat \"$d/pixel\"; echo more"),
        Some(PDFProblem::Failed)
    );
    assert_eq!(problem("head -c 40 \"$d/pixel\""), Some(PDFProblem::Failed));
    let set = CancelFlag::new();
    set.set();
    assert_eq!(
        rasterise(b"x", Some(gone), PDFLimits::STANDARD, &set).err(),
        Some(PDFProblem::NoTool)
    );
}

#[test]
fn time_bytes_and_pages_are_bounded() {
    let started = Instant::now();
    let limits = PDFLimits {
        timeout: Duration::from_millis(300),
        ..PDFLimits::STANDARD
    };
    assert_eq!(
        draw("exec sleep 30", limits).err(),
        Some(PDFProblem::TimedOut)
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    let limits = PDFLimits {
        bytes: 100,
        ..PDFLimits::STANDARD
    };
    assert_eq!(
        draw("cat \"$d/pixel\" \"$d/pixel\" \"$d/pixel\"", limits).err(),
        Some(PDFProblem::TooLarge)
    );
    let limits = PDFLimits {
        pages: 1,
        ..PDFLimits::STANDARD
    };
    let drawn = draw("cat \"$d/pixel\" \"$d/pixel\"", limits).ok().unwrap();
    assert_eq!((drawn.pages.len(), drawn.more), (1, true));
}

#[test]
fn a_picture_that_lies_about_itself_is_refused() {
    let with = |at: usize, bytes: &[u8]| {
        let mut picture = PIXEL.to_vec();
        picture[at..at + bytes.len()].copy_from_slice(bytes);
        pictures(&picture).is_some()
    };
    assert!(with(16, &[0, 0, 0, 1]));
    assert!(!with(16, &[0xff; 4]), "a width that would fill the memory");
    assert!(!with(20, &[0, 0, 0, 0]), "no height");
    assert!(!with(33, &[0xff; 4]), "a chunk longer than the file");
    assert!(pictures(b"").is_some_and(|p| p.is_empty()));
}

/// Run by hand (`--ignored`) where poppler is installed: the real tool on a real document.
#[test]
#[ignore = "needs poppler"]
fn poppler_draws_a_two_page_document() {
    let pdf = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R 4 0 R]/Count 2>>\
        endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]>>endobj\n4 0 obj<</Type/Page/Parent 2 0 R\
        /MediaBox[0 0 612 792]>>endobj\ntrailer<</Root 1 0 R>>\n";
    let tool = pdftoppm().expect("pdftoppm");
    let drawn = rasterise(pdf, Some(&tool), PDFLimits::STANDARD, &CancelFlag::new())
        .ok()
        .unwrap();
    assert_eq!((drawn.pages.len(), drawn.more), (2, false));
    assert_eq!((drawn.pages[0].width, drawn.pages[0].height), (1632, 2112));
    let broken = rasterise(
        b"not a pdf",
        Some(&tool),
        PDFLimits::STANDARD,
        &CancelFlag::new(),
    );
    assert_eq!(broken.err(), Some(PDFProblem::Failed));
}

#[gpui_kit::test]
async fn the_pdf_view_draws_its_pages_and_draws_again_only_for_another_document(
    cx: &mut TestAppContext,
) {
    let app = TestApp::new(cx).await;
    let tool = tool(
        &app.path(""),
        "echo run >> \"$d/runs\"; cat \"$d/pixel\" \"$d/pixel\"",
    );
    let build = move |_: &mut Window, cx: &mut App| {
        cx.new(|cx| ResumePDFView::with(Some(tool), PDFLimits::STANDARD, |_, _| {}, cx))
    };
    let (window, view) = app.window((820., 520.), cx, build).await;
    let data = Arc::new(b"%PDF-1.4 A".to_vec());
    act(window, cx, |_, cx| {
        view.update(cx, |v, cx| v.show("v3-10", &data, cx))
    });
    until_shown(window, "studio.pdf", cx).await;
    act(window, cx, |window, cx| {
        assert_eq!(
            window.find("studio.pdf").label(),
            Some("Fitted resume PDF preview")
        );
        assert!(
            window.try_find_by_label("Page 1 of 2").is_some()
                && window.try_find_by_label("Page 2 of 2").is_some()
        );
        view.update(cx, |v, cx| v.show("v3-10", &data, cx));
    });
    assert!(
        shows(window, "studio.pdf", cx),
        "the same document is not drawn again"
    );
    act(window, cx, |_, cx| {
        view.update(cx, |v, cx| v.show("v4-10", &data, cx))
    });
    until_shown(window, "studio.pdf", cx).await;
    assert_eq!(
        std::fs::read_to_string(app.path("runs"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[gpui_kit::test]
async fn without_poppler_the_view_says_so_and_offers_to_open_the_pdf_outside(
    cx: &mut TestAppContext,
) {
    let app = TestApp::new(cx).await;
    let opened = Rc::new(Cell::new(0));
    let count = Rc::clone(&opened);
    let build = move |_: &mut Window, cx: &mut App| {
        cx.new(|cx| {
            ResumePDFView::with(
                None,
                PDFLimits::STANDARD,
                move |_, _| count.set(count.get() + 1),
                cx,
            )
        })
    };
    let (window, view) = app.window((820., 520.), cx, build).await;
    act(window, cx, |_, cx| {
        view.update(cx, |v, cx| v.show("v3", &Arc::new(b"%PDF-".to_vec()), cx))
    });
    until_shown(window, "studio.pdf.problem", cx).await;
    assert!(words(window, cx).contains(PDFProblem::NoTool.text()));
    act(window, cx, |window, cx| window.click("studio.pdf.open", cx));
    assert_eq!(opened.get(), 1);
}

#[gpui_kit::test]
async fn the_unfitted_page_is_drawn_as_a_page_and_an_empty_one_says_so(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let (window, view) = app
        .window((1180., 760.), cx, |_, cx| cx.new(|_| ResumeHTMLView::new()))
        .await;
    act(window, cx, |_, cx| {
        view.update(cx, |v, cx| v.show(1, resume_page::tests::PAGE, cx))
    });
    act(window, cx, |window, _| {
        assert_eq!(
            window.find("studio.html").label(),
            Some("Unfitted resume HTML preview")
        );
        assert_eq!(
            window.find_by_label("ROBIN EXAMPLE").role(),
            Some(Role::Heading)
        );
        assert!(
            window
                .try_find_by_label("ML Engineer, Acme | 2022 – 2024")
                .is_some()
        );
    });
    // The same render is not read again, another one is.
    act(window, cx, |_, cx| {
        view.update(cx, |v, cx| v.show(1, "<main></main>", cx))
    });
    assert!(shows(window, "studio.html", cx));
    act(window, cx, |_, cx| {
        view.update(cx, |v, cx| v.show(2, "<main></main>", cx))
    });
    assert!(words(window, cx).contains("The page rkb drew has no text on it."));
}

#[test]
fn a_page_is_as_wide_as_its_pane_within_reason_and_zooms() {
    let mut fit = PageFit {
        pane: 832.,
        ..PageFit::default()
    };
    assert_eq!(fit.width(816.), 800.);
    fit.pane = 100.;
    assert_eq!(fit.width(816.), 408., "never too small to read");
    fit.pane = 9_000.;
    assert_eq!(fit.width(816.), 1224.);
    fit.zoom_by(100.);
    assert_eq!(fit.zoom, PageFit::MAX_ZOOM);
    fit.zoom_by(0.001);
    assert_eq!(fit.zoom, 1.);
}
