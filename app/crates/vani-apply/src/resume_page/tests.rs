//! In place of ResumeStudioViewsTests' web view cases (testTheWebViewBlocksEveryLoad and its like): there is no engine to
//! hold back here, so these show that a page's scripts, links and loads are nothing but text, or nothing at all.

use super::*;

/// The shape of `rkb/render.go`'s page, with rkb's head, on a made-up person.
pub(crate) const PAGE: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta name="rkb-paper" content="letter">
<title>Resume</title>
<style>
:root {
  --fs: 10pt;            /* body font size        (fit_pages tunes) */
  --lh: 1.2;
  --sec-gap: 7pt;
  --entry-gap: 3pt;
  --bullet-gap: 1pt;
  --fs: 9.6pt;
}
.pagebox { padding: 0.5in 0.6in 0.4in 0.7in; }
</style>
</head>
<body>
<div class="pagebox"><main>
<header class="top">
<h1>Robin Example</h1><div class="namerule"></div>
<div class="headline">Platform engineer</div>
<div class="contact"><span>Springfield</span><span><a href="mailto:robin@example.test">robin@example.test</a></span><span>example.test/robin</span></div>
</header>
<section data-kind="bullets"><h2>Summary</h2>
<ul>
<li data-id="s1">Builds <b>data</b> pipelines &amp; keeps them &lt;fast&gt;.</li>
<li data-id="s2">Saved <span class="unverified" title="fig-1">40%</span> of it.</li>
</ul>
</section>
<section data-kind="entries"><h2>Experience</h2>
<div class="seclead">Two teams.</div>
<div class="entry">
<div class="eh"><span class="t"><span class="ttl">ML Engineer</span>, Acme</span><span class="d">2022 – 2024</span></div>
<div class="sub">Springfield, Rust</div>
<div class="lead">Serving.</div>
<ul>
<li data-id="j1">Trained models.</li>
</ul>
</div>
<div class="entry">
<div class="eh"><span class="t"><span class="ttl">Compiler</span></span><span class="d stack">Rust, LLVM</span></div>
</div>
</section>
<section data-kind="lines"><h2>Skills</h2>
<div class="lines labeled">
<p><span class="lbl">Languages:</span> <span>Rust, Go</span></p>
<p><span>Everything else</span></p>
</div>
</section>
</main></div>
<script>
if (location.hash === '#measure') { document.body.appendChild(pre); }
</script>
</body>
</html>"##;

fn text(html: &str) -> String {
    ResumePage::parse(html).text()
}

#[test]
fn rkbs_page_is_read_in_its_order_with_its_styles() {
    let page = ResumePage::parse(PAGE);
    assert_eq!(
        page.text(),
        "ROBIN EXAMPLE\nPlatform engineer\nSpringfield | robin@example.test | example.test/robin\nSUMMARY\n\
         Builds data pipelines & keeps them <fast>.\nSaved 40% of it.\nEXPERIENCE\nTwo teams.\n\
         ML Engineer, Acme | 2022 – 2024\nSpringfield, Rust\nServing.\nTrained models.\nCompiler | Rust, LLVM\nSKILLS\n\
         Languages: Rust, Go\nEverything else"
    );
    assert!(!page.truncated);
    let bold = RunStyle {
        bold: true,
        ..RunStyle::default()
    };
    let run = |text: &str, style| Run {
        text: text.into(),
        style,
    };
    let Block::Bullet { runs, first: true } = &page.blocks[4] else {
        panic!("{:?}", page.blocks[4])
    };
    assert_eq!(
        runs[..2],
        [run("Builds ", RunStyle::default()), run("data", bold)]
    );
    let Block::Bullet { runs, first: false } = &page.blocks[5] else {
        panic!("{:?}", page.blocks[5])
    };
    assert!(runs[1].style.unverified && runs[1].text == "40%");
    assert!(
        matches!(&page.blocks[8], Block::Entry { title, stack: false, .. } if title[0].style.bold)
    );
    assert!(matches!(&page.blocks[12], Block::Entry { stack: true, .. }));
    assert!(matches!(&page.blocks[14], Block::Line { runs, labeled: true } if runs[0].style.label));
}

#[test]
fn the_pages_own_sizes_are_used_and_absurd_ones_are_not() {
    let style = ResumePage::parse(PAGE).style;
    assert_eq!(
        (style.font_size, style.section_gap, style.width),
        (9.6, 7., 8.5)
    );
    assert_eq!(style.margins, [0.5, 0.6, 0.4, 0.7]);
    let a4 = PAGE.replace(r#"content="letter""#, r#"content="a4""#);
    assert_eq!(ResumePage::parse(&a4).style.width, 8.27);
    let absurd = PAGE
        .replace("--fs: 9.6pt", "--fs: 4000pt")
        .replace("0.6in", "90in")
        .replace("--lh: 1.2", "--lh: NaN");
    let style = ResumePage::parse(&absurd).style;
    assert_eq!(
        (style.font_size, style.line_height, style.margins),
        (10., 1.2, [0.5; 4])
    );
    // The body cannot set them.
    let body = "<body><p>--fs: 17pt;</p></body>";
    assert_eq!(ResumePage::parse(body).style, PageStyle::default());
}

#[test]
fn a_script_an_image_a_frame_and_a_handler_are_only_text() {
    for hostile in [
        "<script>alert(1)</script>",
        r#"<img src="https://example.test/x.png">"#,
        r#"<iframe src="file:///etc/passwd"></iframe>"#,
        r#"<p onclick="go()">"#,
        r#"<div style="position:fixed">"#,
        "<!-- a comment -->",
        "<B>",
        "<a href='x'>",
    ] {
        let page = format!("<body><main><p>before</p>{hostile}<p>after</p></main></body>");
        let said = text(&page);
        assert!(
            said.starts_with("before\n") && said.contains("after"),
            "{said}"
        );
        assert!(
            said.contains(hostile),
            "{hostile} is not shown as text: {said}"
        );
    }
}

#[test]
fn the_measuring_script_and_the_style_sheet_are_not_part_of_the_page() {
    let said = text(PAGE);
    assert!(
        !said.contains("location.hash") && !said.contains("--fs") && !said.contains("padding"),
        "{said}"
    );
}

#[test]
fn a_link_is_its_text_and_where_it_goes_is_not_kept() {
    let page = ResumePage::parse(
        r#"<main><p>See <a href="https://example.test/secret">my site</a>.</p></main>"#,
    );
    assert_eq!(page.text(), "See my site.");
    assert!(!format!("{page:?}").contains("secret"));
}

#[test]
fn markup_in_the_wrong_place_is_shown_and_loses_no_text() {
    // Closed twice, never closed, crossed.
    assert_eq!(text("<main><p>a</p></p><p>b</main>"), "a\n</p>\nb");
    assert_eq!(text("<main><p><b>a<i>b</b>c</i></p></main>"), "ab</b>c</p>");
    // A bullet outside a list and a title inside a sentence.
    assert_eq!(
        text("<main><li>x</li><p>a<h1>b</h1></p></main>"),
        "<li>x</li>\na<h1>b</h1>"
    );
    // A cell with no table of its own.
    assert_eq!(
        text(r#"<main><span class="d">2024</span></main>"#),
        r#"<span class="d">2024</span>"#
    );
}

#[test]
fn a_page_in_no_known_shape_is_its_text() {
    assert_eq!(text("just words"), "just words");
    assert_eq!(
        text("<body><h1>Name</h1><p>One</p><h3>Two</h3></body>"),
        "NAME\nOne\nTwo"
    );
    for empty in [
        "",
        "   \n ",
        "<main></main>",
        "<body>\n</body>",
        "<main><p></p><ul></ul></main>",
    ] {
        assert!(ResumePage::parse(empty).blocks.is_empty(), "{empty:?}");
    }
}

#[test]
fn only_the_entities_go_writes_are_read() {
    assert_eq!(
        text("<p>&lt;b&gt; &amp;amp; &#34;q&#39; &copy; &#x41; & &</p>"),
        "<b> &amp; \"q' &copy; &#x41; & &"
    );
}

#[test]
fn a_huge_a_deep_and_a_broken_page_all_end() {
    let long = format!("<main>{}</main>", "<p>é</p>".repeat(300_000));
    let page = ResumePage::parse(&long);
    assert!(page.truncated);
    assert_eq!(page.blocks.len(), MAX_BLOCKS);

    let deep = format!("<main>{}x</main>", "<div>".repeat(5_000));
    assert!(ResumePage::parse(&deep).text().ends_with('x'));

    let started = std::time::Instant::now();
    let open = ResumePage::parse(&"<".repeat(MAX_BYTES * 2));
    assert!(open.truncated && open.blocks.len() == 1);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );

    // Cut in the middle of a character.
    let page = ResumePage::parse(&"é".repeat(MAX_BYTES));
    assert!(page.truncated && page.text().chars().all(|c| c == 'é'));
}

#[test]
fn control_characters_do_not_reach_the_screen() {
    assert_eq!(text("<p>a\u{0}b\u{1b}[31mc\r\n\td</p>"), "a b [31mc d");
}
