//! The Studio window's two pages: the PDF a fitted version printed, and the page rkb draws for an unfitted render.
//!
//! Swift shows them with PDFKit and WebKit. Here the PDF's pages are pictures made by poppler's `pdftoppm`, which rkb's
//! own checks need anyway, bounded in time, pages and bytes; without it the view says so and offers to open the file
//! outside. The unfitted page is drawn by `resume_page`, which has nothing in it that could load or run anything.
//! Swift's close guard is `ResumeStudioWindow`'s, on `Window::on_window_should_close`.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, ElementExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, Image, ImageFormat, InteractiveElement as _, IntoElement,
    ParentElement as _, PinchEvent, Render, Role, ScrollDelta, ScrollEvent, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, img, px,
};
use vani_kit::vani_process::{self, CancelFlag};

use crate::accessibility_controls::InlineLoadingStatus;
use crate::model_work::blocking;
use crate::resume_page::{self, ResumePage, SharedPage};
use crate::vani_chrome::{SemanticTone, TextStyles as _};

// MARK: - A page in a pane

/// The room left around a page.
const MARGIN: f32 = 16.;

/// How large the pages are drawn: as wide as the pane, times what the reader zoomed to (a pinch, or the wheel with the
/// command or control key held, as PDFKit has it).
struct PageFit {
    pane: f32,
    zoom: f32,
    scroll: ScrollHandle,
}

impl Default for PageFit {
    fn default() -> Self {
        Self {
            pane: 0.,
            zoom: 1.,
            scroll: ScrollHandle::new(),
        }
    }
}

impl PageFit {
    const MAX_ZOOM: f32 = 4.;

    /// The drawn width of a page `natural` wide: never narrower than half of that, which nobody could read.
    fn width(&self, natural: f32) -> f32 {
        let fitted = (self.pane - 2. * MARGIN).clamp(natural * 0.5, natural * 1.5);
        fitted * self.zoom
    }

    fn zoom_by(&mut self, factor: f32) {
        self.zoom = (self.zoom * factor).clamp(1., Self::MAX_ZOOM);
    }

    fn wheel(event: &ScrollEvent, cx: &App) -> Option<f32> {
        if !event.modifiers.secondary(cx) {
            return None;
        }
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / 40.,
        };
        Some(1.1_f32.powf(lines.clamp(-5., 5.)))
    }
}

/// A scrolling pane with `pages` in the middle of it, for a view that keeps its `PageFit`.
fn pane<V: 'static>(
    view: &Entity<V>,
    id: &'static str,
    label: &'static str,
    fit: &PageFit,
    fit_of: fn(&mut V) -> &mut PageFit,
    pages: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    let (sized, wheeled, pinched) = (view.clone(), view.clone(), view.clone());
    let known = fit.pane;
    div()
        .size_full()
        .relative()
        .bg(cx.theme().muted)
        .child(
            div()
                .id(id)
                .test_support()
                .role(Role::Document)
                .aria_label(label)
                .size_full()
                .overflow_scroll()
                .track_scroll(&fit.scroll)
                .child(
                    v_flex()
                        .min_w_full()
                        .items_center()
                        .gap_3()
                        .p(px(MARGIN))
                        // On what is inside, so the pane does not scroll by the same turn of the wheel.
                        .on_scroll(move |event: &ScrollEvent, _, cx| {
                            let Some(factor) = PageFit::wheel(event, cx) else {
                                return;
                            };
                            cx.stop_propagation();
                            wheeled.update(cx, |v, cx| {
                                fit_of(v).zoom_by(factor);
                                cx.notify();
                            });
                        })
                        .on_pinch(move |event: &PinchEvent, _, cx| {
                            pinched.update(cx, |v, cx| {
                                fit_of(v).zoom_by(1. + event.delta);
                                cx.notify();
                            });
                        })
                        .child(pages),
                ),
        )
        .scrollbar(
            &fit.scroll,
            gpui_kit::component::scroll::ScrollbarAxis::Both,
        )
        .on_prepaint(move |bounds, _, cx| {
            let now = f32::from(bounds.size.width);
            if (known - now).abs() > 0.5 {
                // After this frame: a change made while it is drawn asks for no other one.
                let sized = sized.clone();
                cx.defer(move |cx| {
                    sized.update(cx, |v, cx| {
                        fit_of(v).pane = now;
                        cx.notify();
                    });
                });
            }
        })
}

// MARK: - The unfitted page

/// rkb's screen HTML for an unfitted render. The page is text the editor already read and deleted from disk
/// (`resume_preview_file`), so nothing here touches a file.
pub struct ResumeHTMLView {
    /// The render that is shown: the same page is not read twice, and a new one always is.
    id: Option<u64>,
    page: SharedPage,
    typeface: Option<SharedString>,
    fit: PageFit,
}

impl Default for ResumeHTMLView {
    fn default() -> Self {
        Self::new()
    }
}

impl ResumeHTMLView {
    pub const ACCESSIBILITY_LABEL_TEXT: &str = "Unfitted resume HTML preview";

    pub fn new() -> Self {
        Self {
            id: None,
            page: Rc::new(ResumePage::parse("")),
            typeface: None,
            fit: PageFit::default(),
        }
    }

    pub fn show(&mut self, id: u64, page: &str, cx: &mut Context<Self>) {
        if self.id == Some(id) {
            return;
        }
        self.id = Some(id);
        self.page = Rc::new(ResumePage::parse(page));
        cx.notify();
    }
}

impl Render for ResumeHTMLView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.page.blocks.is_empty() {
            return centered(
                "studio.html.empty",
                "The page rkb drew has no text on it.",
                cx,
            )
            .into_any_element();
        }
        let typeface = self
            .typeface
            .get_or_insert_with(|| resume_page::typeface(cx))
            .clone();
        let natural = self.page.style.width * 96.;
        let zoom = self.fit.width(natural) / natural;
        let page = v_flex()
            .gap_2()
            .when(self.page.truncated, |this| {
                this.child(
                    Label::new("The page is longer than is drawn here. Fit it and open the PDF to see all of it.")
                        .id("studio.html.cut")
                        .font_callout()
                        .semantic_foreground(SemanticTone::Warning, cx),
                )
            })
            .child(resume_page::draw(&self.page, typeface, zoom));
        let label = Self::ACCESSIBILITY_LABEL_TEXT;
        pane(
            &cx.entity(),
            "studio.html",
            label,
            &self.fit,
            |v| &mut v.fit,
            page,
            cx,
        )
        .into_any_element()
    }
}

fn centered(id: &'static str, text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .p_6()
        .child(
            Label::new(text)
                .id(id)
                .max_w(px(460.))
                .text_center()
                .font_callout()
                .text_secondary(cx),
        )
}

// MARK: - The PDF

/// What a fitted version's PDF is drawn from. A page is `PIXELS` wide whatever paper it names.
#[derive(Clone, Copy, Debug)]
pub struct PDFLimits {
    pub timeout: Duration,
    pub pages: usize,
    pub bytes: usize,
}

impl PDFLimits {
    pub const STANDARD: Self = Self {
        timeout: Duration::from_secs(20),
        pages: 10,
        bytes: 48 << 20,
    };
}

const PIXELS: u32 = 1632;

/// One page's picture, with its size in pixels.
#[derive(Clone)]
pub struct PDFPage {
    pub image: Arc<Image>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone)]
pub struct PDFPages {
    pub pages: Vec<PDFPage>,
    /// There are more than `PDFLimits::pages`.
    pub more: bool,
}

/// Why the PDF could not be drawn here. The file itself may be fine, so each is said with a way to open it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PDFProblem {
    NoTool,
    TimedOut,
    TooLarge,
    Failed,
    Cancelled,
}

impl PDFProblem {
    pub fn text(self) -> &'static str {
        match self {
            Self::NoTool => {
                "The PDF cannot be drawn here: pdftoppm, from the poppler package, was not found. Install poppler, or \
                 open the PDF outside."
            }
            Self::TimedOut => {
                "Drawing the PDF took too long, so it was stopped. You can open it outside."
            }
            Self::TooLarge => "The PDF is too large to draw here. You can open it outside.",
            Self::Failed | Self::Cancelled => {
                "The PDF could not be drawn here. You can open it outside."
            }
        }
    }
}

/// `pdftoppm` where `vani`'s own programs are looked for.
pub fn pdftoppm() -> Option<PathBuf> {
    let environment = vani_process::process_environment();
    // Windows has no usual place for it, so there it is looked for where the user's own programs are.
    let path = if cfg!(windows) {
        std::env::var_os("PATH")
    } else {
        environment.get("PATH").map(std::ffi::OsString::from)
    }?;
    let name = if cfg!(windows) {
        "pdftoppm.exe"
    } else {
        "pdftoppm"
    };
    std::env::split_paths(&path)
        .map(|folder| folder.join(name))
        .find(|file| file.is_file())
}

/// The PDF's pages as pictures. The PDF goes in and the pictures come out through pipes: no copy of it is left on disk.
/// Blocks.
pub fn rasterise(
    data: &[u8],
    tool: Option<&Path>,
    limits: PDFLimits,
    flag: &CancelFlag,
) -> Result<PDFPages, PDFProblem> {
    let tool = tool.ok_or(PDFProblem::NoTool)?;
    // One page more than is shown, to know that there is one.
    let (last, width) = ((limits.pages + 1).to_string(), PIXELS.to_string());
    let arguments = [
        "-png",
        "-l",
        last.as_str(),
        "-scale-to-x",
        width.as_str(),
        "-scale-to-y",
        "-1",
        "-",
    ];
    let environment = vani_process::process_environment();
    let outcome = vani_process::run(
        tool,
        &arguments,
        &environment,
        Some(data),
        limits.timeout,
        limits.bytes,
        Some(flag),
        None,
    );
    if outcome.cancelled {
        return Err(PDFProblem::Cancelled);
    }
    if outcome.launch_error.is_some() {
        return Err(PDFProblem::NoTool);
    }
    if outcome.timed_out {
        return Err(PDFProblem::TimedOut);
    }
    if outcome.truncated {
        return Err(PDFProblem::TooLarge);
    }
    let mut pages = pictures(&outcome.stdout).ok_or(PDFProblem::Failed)?;
    // A tool that failed part of the way left pages out: what it drew is not the whole document.
    if outcome.status != Some(0) || pages.is_empty() {
        return Err(PDFProblem::Failed);
    }
    let more = pages.len() > limits.pages;
    pages.truncate(limits.pages);
    Ok(PDFPages { pages, more })
}

/// The PNG files that follow each other in `bytes`. `None` when they are anything else.
fn pictures(mut bytes: &[u8]) -> Option<Vec<PDFPage>> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    let number = |bytes: &[u8]| Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?));
    let mut pages = Vec::new();
    while !bytes.is_empty() {
        let mut at = SIGNATURE.len();
        if !bytes.starts_with(SIGNATURE) || bytes.get(at + 4..at + 8)? != b"IHDR" {
            return None;
        }
        let (width, height) = (
            number(bytes.get(at + 8..)?)?,
            number(bytes.get(at + 12..)?)?,
        );
        // Paper is not a hundred times as long as it is wide; a picture that says so would fill the memory.
        if width == 0 || width > 2 * PIXELS || height == 0 || height > 20 * PIXELS {
            return None;
        }
        loop {
            let length = usize::try_from(number(bytes.get(at..)?)?).ok()?;
            let last = bytes.get(at + 4..at + 8)? == b"IEND";
            // The length, the name and the checksum are four bytes each.
            at = at.checked_add(length)?.checked_add(12)?;
            if at > bytes.len() {
                return None;
            }
            if last {
                break;
            }
        }
        let image = Arc::new(Image::from_bytes(ImageFormat::Png, bytes[..at].to_vec()));
        pages.push(PDFPage {
            image,
            width,
            height,
        });
        bytes = &bytes[at..];
    }
    Some(pages)
}

enum Drawing {
    None,
    Running,
    Drawn(PDFPages),
    Failed(PDFProblem),
}

type OpenOutside = Rc<dyn Fn(&mut Window, &mut App)>;

/// A fitted version's PDF, exactly what Chrome printed.
pub struct ResumePDFView {
    /// Changes when the document does, so it is not drawn again on every redraw.
    token: SharedString,
    drawing: Drawing,
    flag: Arc<CancelFlag>,
    fit: PageFit,
    tool: Option<PathBuf>,
    limits: PDFLimits,
    open_outside: OpenOutside,
}

impl ResumePDFView {
    pub const ACCESSIBILITY_LABEL_TEXT: &str = "Fitted resume PDF preview";

    pub fn new(
        open_outside: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with(pdftoppm(), PDFLimits::STANDARD, open_outside, cx)
    }

    pub fn with(
        tool: Option<PathBuf>,
        limits: PDFLimits,
        open_outside: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| {
            this.flag.set();
            this.forget_pages(cx);
        })
        .detach();
        Self {
            token: SharedString::default(),
            drawing: Drawing::None,
            flag: Arc::new(CancelFlag::new()),
            fit: PageFit::default(),
            tool,
            limits,
            open_outside: Rc::new(open_outside),
        }
    }

    pub fn show(
        &mut self,
        token: impl Into<SharedString>,
        data: &Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        let token = token.into();
        if self.token == token && !matches!(self.drawing, Drawing::None) {
            return;
        }
        self.token = token.clone();
        self.flag.set();
        self.flag = Arc::new(CancelFlag::new());
        self.forget_pages(cx);
        self.drawing = Drawing::Running;
        let (data, tool, limits, flag) = (
            Arc::clone(data),
            self.tool.clone(),
            self.limits,
            Arc::clone(&self.flag),
        );
        let drawn = blocking(cx, move || rasterise(&data, tool.as_deref(), limits, &flag));
        cx.spawn(async move |this, cx| {
            let drawn = drawn.await;
            let _ = this.update(cx, |this, cx| {
                if this.token == token {
                    this.drawing = drawn.map_or_else(Drawing::Failed, Drawing::Drawn);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The pictures are large, and GPUI keeps a decoded one until it is told that nobody shows it.
    fn forget_pages(&mut self, cx: &mut App) {
        if let Drawing::Drawn(drawn) = std::mem::replace(&mut self.drawing, Drawing::None) {
            for page in drawn.pages {
                page.image.remove_asset(cx);
            }
        }
    }
}

impl Render for ResumePDFView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drawn = match &self.drawing {
            Drawing::None => return div().size_full().into_any_element(),
            Drawing::Running => {
                return v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(InlineLoadingStatus::new(
                        "studio.pdf.drawing",
                        "Drawing the PDF…",
                    ))
                    .into_any_element();
            }
            Drawing::Failed(problem) => {
                let open = Rc::clone(&self.open_outside);
                return v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .p_6()
                    .child(
                        Label::new(problem.text())
                            .id("studio.pdf.problem")
                            .max_w(px(460.))
                            .text_center()
                            .font_callout()
                            .semantic_foreground(SemanticTone::Warning, cx),
                    )
                    .child(
                        Button::new("studio.pdf.open")
                            .label("Open the PDF")
                            .on_click(move |_, window, cx| open(window, cx)),
                    )
                    .into_any_element();
            }
            Drawing::Drawn(drawn) => drawn,
        };
        // US letter's width at 96 to the inch.
        let width = self.fit.width(816.);
        let count = drawn.pages.len();
        let pages = v_flex()
            .gap_3()
            .children(drawn.pages.iter().enumerate().map(|(ix, page)| {
                div()
                    .id(("studio.pdf.page", ix))
                    .test_support()
                    .role(Role::Image)
                    .aria_label(SharedString::from(format!("Page {} of {count}", ix + 1)))
                    .flex_shrink_0()
                    .w(px(width))
                    .h(px(width * page.height as f32 / page.width as f32))
                    .bg(gpui_kit::white())
                    .shadow_md()
                    .child(img(Arc::clone(&page.image)).size_full())
            }))
            .when(drawn.more, |this| {
                this.child(
                    Label::new(format!(
                        "Only the first {count} pages are drawn here. Open the PDF outside to see the rest."
                    ))
                    .id("studio.pdf.more")
                    .font_callout()
                    .semantic_foreground(SemanticTone::Warning, cx),
                )
            });
        let label = Self::ACCESSIBILITY_LABEL_TEXT;
        pane(
            &cx.entity(),
            "studio.pdf",
            label,
            &self.fit,
            |v| &mut v.fit,
            pages,
            cx,
        )
        .into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests;
