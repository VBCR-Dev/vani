//! The résumé page drawn natively, in place of Swift's web view: rkb's own screen HTML for an unfitted render, read by a
//! small strict parser and laid out with the sizes the page itself carries. There is nothing here that could run a
//! script, follow a link, load a font, a style sheet or an image, or touch a file: only the text and the few tags and
//! classes `rkb/render.go` writes are known, and any other markup is shown as the text it is.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, FontStyle, FontWeight, HighlightStyle, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Rgba, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledText, div, px, relative,
};

/// What is read of a page; the rest is left out and said so. rkb's longest page is well under a tenth of it.
const MAX_BYTES: usize = 1 << 20;
const MAX_BLOCKS: usize = 2_000;
const MAX_DEPTH: usize = 16;
/// The longest tag that is read as one. A `<` with no end within it is text.
const MAX_TAG: usize = 1_024;

/// Points to CSS pixels.
const PT: f32 = 96. / 72.;
const INCH: f32 = 96.;

// MARK: - The page

/// Text of one style.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: RunStyle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    /// A figure the validator does not back: marked on a draft.
    pub unverified: bool,
    /// The label of a labeled line ("Languages:").
    pub label: bool,
}

pub type Runs = Vec<Run>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Name(Runs),
    Headline(Runs),
    Contact(Vec<Runs>),
    SectionTitle(Runs),
    SectionLead(Runs),
    /// `stack`: what stands at the end is the stack in italics, not the dates.
    Entry {
        title: Runs,
        end: Runs,
        stack: bool,
    },
    Sub(Runs),
    Lead(Runs),
    /// The first of a list has its list's own space above it.
    Bullet {
        runs: Runs,
        first: bool,
    },
    /// A line of a "lines" section; `labeled` puts its label in a column.
    Line {
        runs: Runs,
        labeled: bool,
    },
    Paragraph(Runs),
}

/// The sizes the page carries, in points and inches (`fit_pages` tunes them).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageStyle {
    pub font_size: f32,
    pub line_height: f32,
    pub section_gap: f32,
    pub entry_gap: f32,
    pub bullet_gap: f32,
    pub width: f32,
    pub height: f32,
    /// Top, right, bottom, left.
    pub margins: [f32; 4],
}

impl Default for PageStyle {
    fn default() -> Self {
        Self {
            font_size: 10.,
            line_height: 1.2,
            section_gap: 7.,
            entry_gap: 3.,
            bullet_gap: 1.,
            width: 8.5,
            height: 11.,
            margins: [0.5; 4],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResumePage {
    pub style: PageStyle,
    pub blocks: Vec<Block>,
    /// The page was longer than is drawn.
    pub truncated: bool,
}

impl ResumePage {
    /// Never fails: a page in no known shape comes out as its text. `blocks` is empty only when there is no text.
    pub fn parse(html: &str) -> Self {
        let mut end = html.len().min(MAX_BYTES);
        while !html.is_char_boundary(end) {
            end -= 1;
        }
        let (read, truncated) = (&html[..end], end < html.len());
        let head = read.find("<body").map_or(read, |ix| &read[..ix]);
        let mut parser = Parser::new();
        parser.read(content(read));
        Self {
            style: PageStyle::read(head),
            truncated: truncated || parser.full,
            blocks: parser.blocks,
        }
    }

    /// The page as plain text, a line for each block.
    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .map(Block::text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// What the page says, without its head, its styles and the measuring script after its `<main>`.
fn content(html: &str) -> &str {
    let after = |open: &str| {
        let at = html.find(open)?;
        Some(at + html[at..].find('>')? + 1)
    };
    if let Some(start) = after("<main") {
        let end = html[start..]
            .find("</main>")
            .map_or(html.len(), |ix| start + ix);
        return &html[start..end];
    }
    if let Some(start) = after("<body") {
        let end = html[start..]
            .rfind("</body>")
            .map_or(html.len(), |ix| start + ix);
        return &html[start..end];
    }
    html
}

fn plain(runs: &Runs) -> String {
    runs.iter().map(|r| r.text.as_str()).collect()
}

impl Block {
    pub fn text(&self) -> String {
        match self {
            // Real capitals, as the page's text layer has them.
            Self::Name(r) | Self::SectionTitle(r) => plain(r).to_uppercase(),
            Self::Headline(r)
            | Self::SectionLead(r)
            | Self::Sub(r)
            | Self::Lead(r)
            | Self::Paragraph(r) => plain(r),
            Self::Bullet { runs, .. } | Self::Line { runs, .. } => plain(runs),
            Self::Contact(cells) => cells.iter().map(plain).collect::<Vec<_>>().join(" | "),
            Self::Entry { title, end, .. } => [plain(title), plain(end)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" | "),
        }
    }
}

impl PageStyle {
    /// Reads the variables and the paper from the page's own style sheet. A value out of the range rkb could write is
    /// left at its default, so no page can ask for a font nobody can see or one that fills the window.
    fn read(head: &str) -> Self {
        let mut style = Self::default();
        let var = |name: &str, unit: &str, range: Range<f32>, value: &mut f32| {
            // The last one wins, as in CSS: the fitted values come after the defaults.
            for (at, _) in head.match_indices(name) {
                let rest = head[at + name.len()..].trim_start();
                let Some(rest) = rest.strip_prefix(':') else {
                    continue;
                };
                let Some(end) = rest.find(';') else { continue };
                let Ok(v) = rest[..end]
                    .trim()
                    .trim_end_matches(unit)
                    .trim()
                    .parse::<f32>()
                else {
                    continue;
                };
                if range.contains(&v) {
                    *value = v;
                }
            }
        };
        var("--fs", "pt", 6. ..18., &mut style.font_size);
        var("--lh", "", 0.9..2.5, &mut style.line_height);
        var("--sec-gap", "pt", 0. ..60., &mut style.section_gap);
        var("--entry-gap", "pt", 0. ..60., &mut style.entry_gap);
        var("--bullet-gap", "pt", 0. ..30., &mut style.bullet_gap);
        if head.contains(r#"name="rkb-paper" content="a4""#) {
            (style.width, style.height) = (8.27, 11.69);
        }
        if let Some(rest) = head.split(".pagebox { padding:").nth(1)
            && let Some(end) = rest.find(';')
        {
            let sides: Vec<f32> = rest[..end]
                .split_whitespace()
                .filter_map(|side| side.strip_suffix("in")?.parse().ok())
                .filter(|side| (0. ..3.).contains(side))
                .collect();
            if let Ok(sides) = sides.try_into() {
                style.margins = sides;
            }
        }
        style
    }
}

// MARK: - The parser

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
    /// Holds blocks and says nothing itself.
    Box,
    ContactBox,
    EntryHead,
    List,
    Lines {
        labeled: bool,
    },
    /// Starts a block: what it holds is that block's text.
    Leaf,
    /// Changes the style of the text in it; the style before it is kept to go back to.
    Inline(RunStyle),
}

struct Open {
    name: &'static str,
    tag: Tag,
}

struct Parser {
    blocks: Vec<Block>,
    open: Vec<Open>,
    runs: Runs,
    style: RunStyle,
    /// What the text being read becomes.
    leaf: Option<Leaf>,
    /// An entry's head has been opened and its two sides are being read.
    entry: Option<(Runs, Runs, bool)>,
    contact: Option<Vec<Runs>>,
    first_bullet: bool,
    full: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaf {
    Name,
    Headline,
    Cell,
    SectionTitle,
    SectionLead,
    EntryTitle,
    EntryEnd { stack: bool },
    Sub,
    Lead,
    Bullet,
    Line { labeled: bool },
    Paragraph,
}

/// A tag as rkb writes it: a lower-case name and double-quoted attributes. `None` for anything else.
fn read_tag(raw: &str) -> Option<(bool, &str, Option<&str>)> {
    let inner = raw.strip_prefix('<')?.strip_suffix('>')?;
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, inner),
    };
    let end = inner
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(inner.len());
    let (name, mut rest) = inner.split_at(end);
    if name.is_empty() || name.contains(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let mut class = None;
    while !rest.is_empty() {
        rest = rest.strip_prefix(' ')?;
        let (key, after) = rest.split_once("=\"")?;
        let (value, after) = after.split_once('"')?;
        // An attribute rkb never writes (an event handler, a style) makes the tag an unknown one.
        match (name, key) {
            ("div" | "header" | "span" | "ul", "class") => class = Some(value),
            ("section", "data-kind") | ("li", "data-id") | ("a", "href") | ("span", "title") => {}
            _ => return None,
        }
        rest = after;
    }
    if closing && class.is_some() {
        return None;
    }
    Some((closing, name, class))
}

/// The five entities Go's `html.EscapeString` writes. Any other stays as it is.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let known = [
            ("&amp;", '&'),
            ("&lt;", '<'),
            ("&gt;", '>'),
            ("&#34;", '"'),
            ("&#39;", '\''),
        ];
        let (len, c) = known
            .iter()
            .find(|(e, _)| rest.starts_with(e))
            .map_or((1, '&'), |(entity, c)| (entity.len(), *c));
        out.push(c);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

impl Parser {
    fn new() -> Self {
        Self {
            blocks: Vec::new(),
            open: Vec::new(),
            runs: Vec::new(),
            style: RunStyle::default(),
            leaf: None,
            entry: None,
            contact: None,
            first_bullet: false,
            full: false,
        }
    }

    fn read(&mut self, mut rest: &str) {
        while !rest.is_empty() {
            if self.blocks.len() >= MAX_BLOCKS {
                self.full = true;
                return;
            }
            let Some(at) = rest.find('<') else { break };
            self.say(&unescape(&rest[..at]));
            rest = &rest[at..];
            // A page is read a tag at a time, so a `<` with no end cannot make each step look at all that follows.
            // rkb escapes every `<` it is given, so a second one ends the search too.
            let end = rest
                .bytes()
                .take(MAX_TAG)
                .skip(1)
                .position(|b| matches!(b, b'<' | b'>'));
            let end = end
                .map(|ix| ix + 2)
                .filter(|end| rest.as_bytes()[end - 1] == b'>');
            let raw = &rest[..end.unwrap_or(1)];
            if !self.tag(raw) {
                self.say(raw);
            }
            rest = &rest[raw.len()..];
        }
        self.say(&unescape(rest));
        while let Some(open) = self.open.pop() {
            self.close(open);
        }
        self.finish();
    }

    /// Whether `raw` was a tag this page may have here. When not, it is text.
    fn tag(&mut self, raw: &str) -> bool {
        let Some((closing, name, class)) = read_tag(raw) else {
            return false;
        };
        if closing {
            if self.open.last().is_none_or(|open| open.name != name) {
                return false;
            }
            if let Some(open) = self.open.pop() {
                self.close(open);
            }
            return true;
        }
        if self.open.len() >= MAX_DEPTH {
            return false;
        }
        let parent = self.open.last().map(|o| o.tag);
        let in_text = self.leaf.is_some();
        let inline = |change: fn(&mut RunStyle)| {
            let mut style = self.style;
            change(&mut style);
            (Tag::Inline(self.style), None, style)
        };
        let block = |leaf| (Tag::Leaf, Some(leaf), RunStyle::default());
        let holds = |tag| (tag, None, RunStyle::default());
        let bold = RunStyle {
            bold: true,
            ..RunStyle::default()
        };
        let (name, (tag, leaf, style)) = match (name, class) {
            ("b", None) => ("b", inline(|s| s.bold = true)),
            ("i", None) => ("i", inline(|s| s.italic = true)),
            // Where it goes is not kept: a link on the page is its visible text.
            ("a", None) => ("a", inline(|_| {})),
            ("span", Some("unverified")) => ("span", inline(|s| s.unverified = true)),
            ("span", Some("ttl")) if self.leaf == Some(Leaf::EntryTitle) => {
                ("span", inline(|s| s.bold = true))
            }
            ("span", Some("lbl")) if matches!(self.leaf, Some(Leaf::Line { .. })) => (
                "span",
                inline(|s| {
                    s.bold = true;
                    s.label = true;
                }),
            ),
            ("span", None) if in_text => ("span", inline(|_| {})),
            ("span", None) if parent == Some(Tag::ContactBox) => ("span", block(Leaf::Cell)),
            ("span", Some("t")) if parent == Some(Tag::EntryHead) => {
                ("span", block(Leaf::EntryTitle))
            }
            ("span", Some(class @ ("d" | "d stack"))) if parent == Some(Tag::EntryHead) => (
                "span",
                block(Leaf::EntryEnd {
                    stack: class == "d stack",
                }),
            ),
            // Everything below starts a block, which text cannot hold.
            _ if in_text => return false,
            ("h1", None) => ("h1", (Tag::Leaf, Some(Leaf::Name), bold)),
            ("h2", None) => ("h2", (Tag::Leaf, Some(Leaf::SectionTitle), bold)),
            ("h3", None) => ("h3", (Tag::Leaf, Some(Leaf::Paragraph), bold)),
            ("div", Some("headline")) => ("div", block(Leaf::Headline)),
            ("div", Some("seclead")) => ("div", block(Leaf::SectionLead)),
            ("div", Some("sub")) => ("div", block(Leaf::Sub)),
            ("div", Some("lead")) => ("div", block(Leaf::Lead)),
            ("li", None) if parent == Some(Tag::List) => ("li", block(Leaf::Bullet)),
            ("p", None) => match parent {
                Some(Tag::Lines { labeled }) => ("p", block(Leaf::Line { labeled })),
                _ => ("p", block(Leaf::Paragraph)),
            },
            ("header", Some("top")) => ("header", holds(Tag::Box)),
            ("section", None) => ("section", holds(Tag::Box)),
            ("div", None | Some("entry" | "namerule" | "pagebox")) => ("div", holds(Tag::Box)),
            ("div", Some("contact")) => ("div", holds(Tag::ContactBox)),
            ("div", Some("eh")) => ("div", holds(Tag::EntryHead)),
            ("div", Some("lines")) => ("div", holds(Tag::Lines { labeled: false })),
            ("div", Some("lines labeled")) => ("div", holds(Tag::Lines { labeled: true })),
            ("ul", None) => ("ul", holds(Tag::List)),
            _ => return false,
        };
        if !matches!(tag, Tag::Inline(_)) {
            self.finish();
            self.leaf = leaf;
        }
        match tag {
            Tag::ContactBox => self.contact = Some(Vec::new()),
            Tag::EntryHead => self.entry = Some((Vec::new(), Vec::new(), false)),
            Tag::List => self.first_bullet = true,
            _ => {}
        }
        self.style = style;
        self.open.push(Open { name, tag });
        true
    }

    fn close(&mut self, open: Open) {
        match open.tag {
            Tag::Inline(before) => {
                self.style = before;
                return;
            }
            Tag::ContactBox => {
                self.finish();
                let cells = self.contact.take().unwrap_or_default();
                if !cells.is_empty() {
                    self.blocks.push(Block::Contact(cells));
                }
            }
            Tag::EntryHead => {
                self.finish();
                if let Some((title, end, stack)) = self.entry.take()
                    && !(title.is_empty() && end.is_empty())
                {
                    self.blocks.push(Block::Entry { title, end, stack });
                }
            }
            _ => self.finish(),
        }
        self.style = RunStyle::default();
    }

    fn say(&mut self, text: &str) {
        for c in text.chars() {
            // As HTML lays it out: any run of white space is one space, and none starts a block. A control character
            // draws nothing a reader could see, so it is one too.
            let c = if c.is_ascii_whitespace() || c.is_control() {
                ' '
            } else {
                c
            };
            if c == ' ' && self.runs.last().is_none_or(|run| run.text.ends_with(' ')) {
                continue;
            }
            match self.runs.last_mut() {
                Some(run) if run.style == self.style => run.text.push(c),
                _ => self.runs.push(Run {
                    text: c.into(),
                    style: self.style,
                }),
            }
        }
    }

    /// Ends the block being read. Text that stood in none is a paragraph.
    fn finish(&mut self) {
        let mut runs = std::mem::take(&mut self.runs);
        while let Some(last) = runs.last_mut() {
            last.text.truncate(last.text.trim_end_matches(' ').len());
            if !last.text.is_empty() {
                break;
            }
            runs.pop();
        }
        let leaf = self.leaf.take();
        if runs.is_empty() {
            return;
        }
        let block = match leaf.unwrap_or(Leaf::Paragraph) {
            Leaf::Cell => {
                if let Some(cells) = &mut self.contact {
                    cells.push(runs);
                }
                return;
            }
            Leaf::EntryTitle => {
                if let Some(entry) = &mut self.entry {
                    entry.0 = runs;
                }
                return;
            }
            Leaf::EntryEnd { stack } => {
                if let Some(entry) = &mut self.entry {
                    (entry.1, entry.2) = (runs, stack);
                }
                return;
            }
            Leaf::Name => Block::Name(runs),
            Leaf::Headline => Block::Headline(runs),
            Leaf::SectionTitle => Block::SectionTitle(runs),
            Leaf::SectionLead => Block::SectionLead(runs),
            Leaf::Sub => Block::Sub(runs),
            Leaf::Lead => Block::Lead(runs),
            Leaf::Bullet => Block::Bullet {
                runs,
                first: std::mem::take(&mut self.first_bullet),
            },
            Leaf::Line { labeled } => Block::Line { runs, labeled },
            Leaf::Paragraph => Block::Paragraph(runs),
        };
        self.blocks.push(block);
    }
}

// MARK: - Drawing

// Paper: black on white in the light theme and in the dark one.
const PAPER: Rgba = Rgba {
    r: 1.,
    g: 1.,
    b: 1.,
    a: 1.,
};
const INK: Rgba = Rgba {
    r: 0.,
    g: 0.,
    b: 0.,
    a: 1.,
};
const UNVERIFIED: Rgba = Rgba {
    r: 1.,
    g: 0.945,
    b: 0.722,
    a: 1.,
};

/// The page's typeface: the first of the template's list this system has, else a serif most systems have.
pub fn typeface(cx: &App) -> SharedString {
    const LIST: [&str; 9] = [
        "Times New Roman",
        "Nimbus Roman",
        "Nimbus Roman No9 L",
        "TeX Gyre Termes",
        "Times",
        "Liberation Serif",
        "Tinos",
        "FreeSerif",
        "DejaVu Serif",
    ];
    let names = cx.text_system().all_font_names();
    LIST.iter()
        .copied()
        .find(|name| names.iter().any(|n| n == name))
        .unwrap_or("Times New Roman")
        .into()
}

struct Sheet {
    style: PageStyle,
    zoom: f32,
}

impl Sheet {
    fn pt(&self, points: f32) -> gpui_kit::Pixels {
        px(points * PT * self.zoom)
    }

    fn inches(&self, inches: f32) -> gpui_kit::Pixels {
        px(inches * INCH * self.zoom)
    }

    /// Text in this many times the page's font size.
    fn text(&self, runs: &Runs, scale: f32, upper: bool) -> gpui_kit::Div {
        div()
            .text_size(self.pt(self.style.font_size * scale))
            .child(styled(runs, upper))
    }
}

fn styled(runs: &Runs, upper: bool) -> StyledText {
    let mut text = String::new();
    let mut styles = Vec::new();
    for run in runs {
        let from = text.len();
        text.push_str(&if upper {
            run.text.to_uppercase()
        } else {
            run.text.clone()
        });
        let RunStyle {
            bold,
            italic,
            unverified,
            ..
        } = run.style;
        let style = HighlightStyle {
            font_weight: bold.then_some(FontWeight::BOLD),
            font_style: italic.then_some(FontStyle::Italic),
            background_color: unverified.then_some(UNVERIFIED.into()),
            ..HighlightStyle::default()
        };
        if style != HighlightStyle::default() {
            styles.push((from..text.len(), style));
        }
    }
    StyledText::new(text).with_highlights(styles)
}

/// The page as it is drawn on screen, `zoom` times its printed size.
pub fn draw(page: &ResumePage, typeface: SharedString, zoom: f32) -> impl IntoElement + use<> {
    let sheet = Sheet {
        style: page.style,
        zoom,
    };
    let [top, right, bottom, left] = page.style.margins;
    let ink = Hsla::from(INK);
    v_flex()
        .flex_shrink_0()
        .w(sheet.inches(page.style.width))
        .min_h(sheet.inches(page.style.height))
        .pt(sheet.inches(top))
        .pr(sheet.inches(right))
        .pb(sheet.inches(bottom))
        .pl(sheet.inches(left))
        .bg(PAPER)
        .text_color(ink)
        .font_family(typeface)
        .font_weight(FontWeight::NORMAL)
        .line_height(relative(page.style.line_height))
        .shadow_md()
        .children(
            page.blocks
                .iter()
                .enumerate()
                .map(|(ix, block)| sheet.block(ix, block)),
        )
}

impl Sheet {
    fn block(&self, ix: usize, block: &Block) -> AnyElement {
        let style = &self.style;
        let text = SharedString::from(block.text());
        let role = match block {
            Block::Name(_) | Block::SectionTitle(_) => Role::Heading,
            Block::Bullet { .. } => Role::ListItem,
            _ => Role::Paragraph,
        };
        let row = div()
            .id(("studio.html.block", ix))
            .test_support()
            .role(role)
            .aria_label(text)
            .w_full()
            .min_w_0()
            .when(matches!(block, Block::Name(_)), |this| this.aria_level(1))
            .when(matches!(block, Block::SectionTitle(_)), |this| {
                this.aria_level(2)
            });
        match block {
            Block::Name(runs) => row
                .child(
                    self.text(runs, 2.1, true)
                        .text_center()
                        .line_height(relative(1.05)),
                )
                // 14 cm wide.
                .child(
                    div()
                        .mx_auto()
                        .mt(self.pt(1.))
                        .mb(self.pt(3.))
                        .w(self.inches(14. / 2.54))
                        .max_w_full()
                        .h(self.pt(1.).max(px(1.)))
                        .bg(INK),
                ),
            Block::Headline(runs) => row
                .mb(self.pt(2.))
                .child(self.text(runs, 1., false).text_center()),
            Block::Contact(cells) => row.mb(self.pt(2.)).children(cells.chunks(3).map(|cells| {
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(self.pt(8.))
                    .children((0..3).map(|column| {
                        let cell = cells.get(column).map(|runs| self.text(runs, 0.92, false));
                        div()
                            .min_w_0()
                            .map(|this| match column {
                                0 => this.flex_1(),
                                1 => this.text_center(),
                                _ => this.flex_1().text_right(),
                            })
                            .children(cell)
                    }))
            })),
            Block::SectionTitle(runs) => row
                .mt(self.pt(style.section_gap))
                .mb(self.pt(3.))
                .pb(self.pt(0.5))
                .border_b(self.pt(0.6).max(px(1.)))
                .border_color(INK)
                .child(self.text(runs, 0.95, true)),
            Block::SectionLead(runs) => row
                .italic()
                .mb(self.pt(1.))
                .child(self.text(runs, 1., false)),
            Block::Entry { title, end, stack } => {
                // A long stack wraps at its own end of the line rather than run off the paper.
                let end = self
                    .text(end, if *stack { 0.9 } else { 1. }, false)
                    .max_w(relative(0.55))
                    .flex_shrink_0()
                    .text_right()
                    .map(|this| {
                        if *stack {
                            this.italic()
                        } else {
                            this.font_weight(FontWeight::BOLD)
                        }
                    });
                row.mt(self.pt(style.entry_gap)).child(
                    h_flex()
                        .w_full()
                        .items_baseline()
                        .justify_between()
                        .gap(self.pt(10.))
                        .child(self.text(title, 1., false).flex_1().min_w_0())
                        .child(end),
                )
            }
            Block::Sub(runs) => row.child(self.text(runs, 1., false)),
            Block::Lead(runs) => row.italic().child(self.text(runs, 1., false)),
            Block::Bullet { runs, first } => row
                .mt(self.pt(style.bullet_gap + if *first { 1. } else { 0. }))
                .flex()
                .items_start()
                .child(
                    self.text(
                        &vec![Run {
                            text: "•".into(),
                            style: RunStyle::default(),
                        }],
                        1.,
                        false,
                    )
                    .flex_shrink_0()
                    .w(self.inches(0.32))
                    .pr(self.pt(5.))
                    .text_right(),
                )
                .child(self.text(runs, 1., false).flex_1().min_w_0()),
            Block::Line { runs, labeled } => {
                let row = row.mt(self.pt(style.bullet_gap));
                let label: Runs = runs.iter().filter(|r| r.style.label).cloned().collect();
                if *labeled && !label.is_empty() {
                    let mut rest: Runs = runs.iter().filter(|r| !r.style.label).cloned().collect();
                    if let Some(first) = rest.first_mut() {
                        first.text = first.text.trim_start().to_owned();
                    }
                    row.flex()
                        .items_start()
                        .child(
                            self.text(&label, 1., false)
                                .flex_shrink_0()
                                .w(relative(0.2)),
                        )
                        .child(self.text(&rest, 1., false).flex_1().min_w_0())
                } else {
                    row.child(self.text(runs, 1., false))
                }
            }
            Block::Paragraph(runs) => row.child(self.text(runs, 1., false)),
        }
        .into_any_element()
    }
}

/// A parsed page that is drawn again and again.
pub type SharedPage = Rc<ResumePage>;

#[cfg(test)]
pub(crate) mod tests;
