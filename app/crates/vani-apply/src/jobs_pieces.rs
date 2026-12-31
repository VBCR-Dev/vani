//! The pieces of `JobsView.swift` that the list and the detail share: chips, badges, the company's icon, the score
//! bar, the Back to top button and the copied text of a job.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read as _;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, ClipboardItem, ElementId, EntityId, Global, Hsla, Image, ImageFormat, InteractiveElement,
    IntoElement, ParentElement, RenderImage, RenderOnce, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, SvgRenderer, Window, div, hsla, img, px, relative,
};
use vani_kit::job_list_presentation::{CompanyMonogram, JobScore, JobScoreGrade};
use vani_kit::jobs::{Job, JobMark, JobView};
use vani_kit::manual_run::{ManualRunOptions, RunSheetSource};
use vani_kit::retriage_batch::RetriageRowState;

use crate::AppModels;
use crate::accessibility_controls::AccessibleIconButton;
use crate::model_work::{Completion, Ending, blocking};
use crate::vani_apply_app::{Pane, show_pane};
use crate::vani_chrome::{Chrome, SemanticTone, TextStyles, status};

/// `element` with a tooltip, as Swift's `.help(…)`. `id` is the element's own among its siblings.
pub fn helped(
    id: impl Into<ElementId>,
    help: impl Into<SharedString>,
    element: impl IntoElement,
) -> impl IntoElement {
    let help = help.into();
    div()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .max_w_full()
        .min_w_0()
        .when(!help.is_empty(), |this| {
            this.tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
        })
        .child(element)
}

/// A short word on its tone's surface.
///
/// A selected row keeps the window's colour behind a light tint here, so a chip needs no second look for it.
#[derive(IntoElement)]
pub struct Chip {
    pub text: SharedString,
    pub tone: SemanticTone,
}

impl Chip {
    pub fn new(text: impl Into<SharedString>, tone: SemanticTone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }

    /// The chip with a tooltip that says more.
    pub fn help(self, id: impl Into<ElementId>, help: impl Into<SharedString>) -> impl IntoElement {
        helped(id, help, self)
    }
}

impl RenderOnce for Chip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .flex_shrink_0()
            .max_w_full()
            .min_w_0()
            .px(px(6.))
            .py(px(2.))
            .rounded_full()
            .semantic_surface(self.tone, false, cx)
            .font_caption()
            .semantic_foreground(self.tone, cx)
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(self.text)
    }
}

/// A company's icon, cached by Vani (`Job::logo_path`), on a light tile; without one, its rounded monogram,
/// coloured by a stable hash of the name.
#[derive(IntoElement)]
pub struct CompanyAvatar {
    pub company: SharedString,
    pub logo: Option<String>,
    pub size: f32,
}

impl CompanyAvatar {
    pub const DEFAULT_SIZE: f32 = 34.;

    pub fn new(company: impl Into<SharedString>, logo: Option<String>, size: f32) -> Self {
        Self {
            company: company.into(),
            logo,
            size,
        }
    }
}

impl RenderOnce for CompanyAvatar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let size = self.size;
        let image = self
            .logo
            .and_then(|path| match CompanyLogoImages::cached_image(&path, cx) {
                CompanyLogoImagesLookup::Hit(image) => Some(image),
                CompanyLogoImagesLookup::Missing => None,
                CompanyLogoImagesLookup::Uncached => {
                    // The monogram stands until the icon is read; then the view that drew this draws again.
                    CompanyLogoImages::load_for(&path, window.current_view(), cx);
                    None
                }
            });
        let tile = div()
            .flex_shrink_0()
            .size(px(size))
            .rounded(px(size * 0.28))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();
        match image {
            Some(image) => tile
                .bg(gpui_kit::white())
                .border(px(0.5))
                .border_color(cx.theme().foreground.opacity(0.12))
                .p(px(size * 0.1))
                .child(
                    img(image)
                        .size_full()
                        .object_fit(gpui_kit::ObjectFit::Contain),
                ),
            None => {
                let m = CompanyMonogram::new(&self.company);
                tile.bg(monogram_fill(m.hue))
                    .text_size(px(size * 0.4))
                    .line_height(relative(1.))
                    .font_semibold()
                    .text_color(gpui_kit::white())
                    .child(SharedString::from(m.initials))
            }
        }
    }
}

/// The monogram's tile: Swift's hue at saturation 0.5 and brightness 0.66, here as hue, saturation and lightness.
fn monogram_fill(hue: f64) -> Hsla {
    hsla(hue as f32, 1. / 3., 0.495, 1.)
}

/// What the icon cache knows of a path.
#[derive(Clone)]
pub enum CompanyLogoImagesLookup {
    Hit(Arc<RenderImage>),
    /// Read once and not an icon.
    Missing,
    Uncached,
}

/// Reads and decodes the icon at a path, off the UI thread.
pub type CompanyLogoImagesDecoder =
    Arc<dyn Fn(&str, SvgRenderer) -> Option<Arc<RenderImage>> + Send + Sync>;

/// Decoded company icons by file path, so a list of a thousand rows reads each file once, off the UI thread. A file
/// that does not decode is remembered as absent. Icons are refetched monthly at the same path; a running app keeps the
/// one it read in a bounded cache that drops the least recently used.
pub struct CompanyLogoImages {
    max_entries: usize,
    /// Each entry with the tick of its last use.
    entries: HashMap<String, (Option<Arc<RenderImage>>, u64)>,
    by_use: BTreeMap<u64, String>,
    tick: u64,
    in_flight: HashMap<String, InFlight>,
    generation: u64,
    decoder: CompanyLogoImagesDecoder,
}

#[derive(Default)]
struct InFlight {
    waiting: Vec<Ending<Option<Arc<RenderImage>>>>,
    /// The views that drew a monogram meanwhile.
    views: HashSet<EntityId>,
}

/// The app's one cache.
#[derive(Clone, Default)]
struct SharedLogos(Rc<RefCell<CompanyLogoImages>>);
impl Global for SharedLogos {}

fn shared_logos(cx: &mut App) -> Rc<RefCell<CompanyLogoImages>> {
    if let Some(shared) = cx.try_global::<SharedLogos>() {
        return Rc::clone(&shared.0);
    }
    Rc::clone(&cx.default_global::<SharedLogos>().0)
}

impl Default for CompanyLogoImages {
    fn default() -> Self {
        Self {
            max_entries: Self::DEFAULT_MAX_ENTRIES,
            entries: HashMap::new(),
            by_use: BTreeMap::new(),
            tick: 0,
            in_flight: HashMap::new(),
            generation: 0,
            decoder: Arc::new(Self::decode_image),
        }
    }
}

impl CompanyLogoImages {
    pub const DEFAULT_MAX_ENTRIES: usize = 1024;
    /// More than vani keeps of any icon; a larger file at the path is not one it wrote.
    const MAX_FILE_BYTES: u64 = 8 << 20;

    pub fn count(cx: &mut App) -> usize {
        shared_logos(cx).borrow().entries.len()
    }

    /// What is known now. It never reads the disk.
    pub fn cached_image(path: &str, cx: &mut App) -> CompanyLogoImagesLookup {
        let shared = shared_logos(cx);
        let mut guard = shared.borrow_mut();
        let this = &mut *guard;
        this.tick += 1;
        let Some((image, used)) = this.entries.get_mut(path) else {
            return CompanyLogoImagesLookup::Uncached;
        };
        this.by_use.remove(used);
        *used = this.tick;
        this.by_use.insert(this.tick, path.to_owned());
        image.clone().map_or(
            CompanyLogoImagesLookup::Missing,
            CompanyLogoImagesLookup::Hit,
        )
    }

    /// The icon at `path`, read once however many ask for it.
    pub fn load(path: &str, cx: &mut App) -> Completion<Option<Arc<RenderImage>>> {
        match Self::cached_image(path, cx) {
            CompanyLogoImagesLookup::Hit(image) => Completion::ready(Some(image)),
            CompanyLogoImagesLookup::Missing => Completion::ready(None),
            CompanyLogoImagesLookup::Uncached => {
                let (done, end) = Completion::pending();
                Self::fly(path, |flight| flight.waiting.push(end), cx);
                done
            }
        }
    }

    /// Reads the icon and draws `view` again once it is known.
    fn load_for(path: &str, view: EntityId, cx: &mut App) {
        Self::fly(path, |flight| _ = flight.views.insert(view), cx);
    }

    fn fly(path: &str, join: impl FnOnce(&mut InFlight), cx: &mut App) {
        let shared = shared_logos(cx);
        let (starts, generation, decode) = {
            let mut this = shared.borrow_mut();
            let starts = !this.in_flight.contains_key(path);
            join(this.in_flight.entry(path.to_owned()).or_default());
            (starts, this.generation, Arc::clone(&this.decoder))
        };
        if !starts {
            return;
        }
        let (path, svg) = (path.to_owned(), cx.svg_renderer());
        let read = {
            let path = path.clone();
            blocking(cx, move || decode(&path, svg))
        };
        cx.spawn(async move |cx| {
            let image = read.await;
            cx.update(|cx| {
                let (flight, dropped) = {
                    let mut this = shared.borrow_mut();
                    if this.generation != generation {
                        return;
                    }
                    let flight = this.in_flight.remove(&path).unwrap_or_default();
                    (flight, this.store(path, image.clone()))
                };
                for dropped in dropped {
                    cx.drop_image(dropped, None);
                }
                for end in flight.waiting {
                    end.finish(image.clone());
                }
                for view in flight.views {
                    cx.notify(view);
                }
            });
        })
        .detach();
    }

    /// The icons a store pushed out.
    fn store(&mut self, path: String, image: Option<Arc<RenderImage>>) -> Vec<Arc<RenderImage>> {
        if self.max_entries == 0 {
            return Vec::new();
        }
        self.tick += 1;
        self.by_use.insert(self.tick, path.clone());
        let mut dropped = Vec::new();
        if let Some((old, used)) = self.entries.insert(path, (image, self.tick)) {
            self.by_use.remove(&used);
            dropped.extend(old);
        }
        while self.entries.len() > self.max_entries {
            let Some((_, oldest)) = self.by_use.pop_first() else {
                break;
            };
            dropped.extend(self.entries.remove(&oldest).and_then(|(image, _)| image));
        }
        dropped
    }

    /// The icon in the file, or nothing when it cannot be read or is not one. vani caches PNG, ICO and JPEG only, so
    /// nothing else is decoded; of an ICO's sizes the largest is taken.
    pub fn decode_image(path: &str, svg: SvgRenderer) -> Option<Arc<RenderImage>> {
        let file = std::fs::File::open(path).ok()?;
        let mut bytes = Vec::new();
        file.take(Self::MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > Self::MAX_FILE_BYTES {
            return None;
        }
        let format = match bytes.as_slice() {
            [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
            [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
            [0, 0, 1, 0, ..] => ImageFormat::Ico,
            _ => return None,
        };
        let image = Image::from_bytes(format, bytes).to_image_data(svg).ok()?;
        let size = image.size(0);
        (size.width.0 > 0 && size.height.0 > 0).then_some(image)
    }

    /// Forgets everything. What is being read then lands nowhere.
    pub fn reset(max_entries: usize, decoder: CompanyLogoImagesDecoder, cx: &mut App) {
        let shared = shared_logos(cx);
        let generation = shared.borrow().generation + 1;
        let old = shared.replace(Self {
            max_entries,
            decoder,
            generation,
            ..Self::default()
        });
        for image in old.entries.into_values().filter_map(|(image, _)| image) {
            cx.drop_image(image, None);
        }
    }
}

/// The 0-100 score as a number, graded by colour like Home's badge.
#[derive(IntoElement)]
pub struct ScoreBadge {
    pub score: JobScore,
}

impl RenderOnce for ScoreBadge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tone = grade_tone(self.score.grade);
        let badge = div()
            .min_w(px(38.))
            .px(px(7.))
            .py(px(2.))
            .rounded_full()
            .semantic_surface(tone, false, cx)
            .font_callout()
            .font_semibold()
            .text_center()
            .semantic_foreground(tone, cx)
            .child(SharedString::from(self.score.value.to_string()));
        helped("score", self.score.help_text(), badge)
    }
}

pub fn grade_tone(grade: JobScoreGrade) -> SemanticTone {
    match grade {
        JobScoreGrade::High => SemanticTone::Healthy,
        JobScoreGrade::Medium => SemanticTone::Info,
        JobScoreGrade::Low => SemanticTone::Neutral,
    }
}

pub fn grade_tint(grade: JobScoreGrade, cx: &App) -> Hsla {
    grade_tone(grade).foreground(cx)
}

/// Opens Pipeline's Run Now sheet prefilled for one advance of the backlog. Start Run is still required; this button
/// spends nothing.
#[derive(IntoElement)]
pub struct TriageNowButton {
    pub waiting: i64,
}

impl RenderOnce for TriageNowButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let pipeline = cx.global::<AppModels>().pipeline.clone();
        let (blocker, help) = {
            let pipeline = pipeline.read(cx);
            let schedule = pipeline.status().map(|s| &s.schedule);
            let blocker = pipeline.run_blocker();
            let help = blocker.map_or_else(
                || {
                    ManualRunOptions::backlog_help_for_schedule(
                        self.waiting,
                        schedule.and_then(|s| s.kept),
                        schedule
                            .and_then(|s| s.unkept.as_ref())
                            .and_then(|u| u.advance_per_run),
                    )
                },
                str::to_owned,
            );
            (blocker, help)
        };
        Button::new("jobs.triage_now")
            .outline()
            .small()
            .label("Triage now")
            .disabled(blocker.is_some())
            .tooltip(help)
            .on_click(move |_, _, cx| {
                pipeline.update(cx, |m, cx| m.propose_run(ManualRunOptions::BACKLOG, cx));
                let proposed = pipeline
                    .read(cx)
                    .run_sheet()
                    .is_some_and(|s| s.source == RunSheetSource::TriageNow);
                if proposed {
                    show_pane(Pane::Pipeline, cx);
                }
            })
    }
}

/// A state line above the list ("1,186 awaiting triage"), not fine print.
#[derive(IntoElement)]
pub struct StatePill {
    pub symbol: IconName,
    pub text: SharedString,
    pub tone: SemanticTone,
}

impl StatePill {
    pub fn new(symbol: IconName, text: impl Into<SharedString>, tone: SemanticTone) -> Self {
        Self {
            symbol,
            text: text.into(),
            tone,
        }
    }
}

impl RenderOnce for StatePill {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .flex_shrink_0()
            .max_w_full()
            .min_w_0()
            .gap(px(5.))
            .px(px(8.))
            .py(px(3.))
            .rounded_full()
            .semantic_surface(self.tone, false, cx)
            .semantic_foreground(self.tone, cx)
            .child(Icon::new(self.symbol).with_size(px(12.)).flex_shrink_0())
            .child(
                Label::new(self.text)
                    .id("text")
                    .min_w_0()
                    .font_caption()
                    .font_medium()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
    }
}

/// The mark of a role, as a small symbol before its title. Nothing for a role with none.
#[derive(IntoElement)]
pub struct JobBadge {
    pub mark: Option<JobMark>,
}

impl JobBadge {
    pub fn symbol_for_mark(mark: JobMark) -> IconName {
        match mark {
            JobMark::Saved => IconName::Bookmark,
            JobMark::Applied => IconName::BadgeCheck,
            JobMark::Hidden => IconName::EyeOff,
        }
    }

    pub fn symbol_for_view(view: JobView) -> IconName {
        match view {
            JobView::New => IconName::Inbox,
            JobView::Saved => IconName::Bookmark,
            JobView::Applied => IconName::BadgeCheck,
            JobView::Hidden => IconName::EyeOff,
            JobView::All => IconName::Briefcase,
            JobView::Pending => IconName::Hourglass,
        }
    }

    pub fn tint(mark: JobMark, cx: &App) -> Hsla {
        match mark {
            JobMark::Saved => status::SAVED.foreground(cx),
            JobMark::Applied => status::APPLIED.foreground(cx),
            JobMark::Hidden => cx.theme().muted_foreground,
        }
    }
}

impl RenderOnce for JobBadge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div().flex_shrink_0().children(self.mark.map(|mark| {
            let word = mark.raw_value();
            let capitalized = word[..1].to_uppercase() + &word[1..];
            let symbol = Icon::new(Self::symbol_for_mark(mark))
                .with_size(px(15.))
                .text_color(Self::tint(mark, cx));
            helped("mark", capitalized, symbol)
        }))
    }
}

/// The tone of a `role_fit` option value ("none" for no reading).
pub fn fit_tone_code(code: &str) -> SemanticTone {
    match code {
        "strong_fit" => SemanticTone::Healthy,
        "partial_fit" => SemanticTone::Info,
        "adjacent" => SemanticTone::Accent,
        "mismatch_seniority" => SemanticTone::Warning,
        _ => SemanticTone::Neutral,
    }
}

pub fn fit_tone(job: &Job) -> SemanticTone {
    fit_tone_code(
        job.triage
            .as_ref()
            .and_then(|t| t.get("role_fit"))
            .map_or("none", String::as_str),
    )
}

pub fn batch_tone(state: &RetriageRowState) -> SemanticTone {
    match state {
        RetriageRowState::Queued | RetriageRowState::NotAsked => SemanticTone::Neutral,
        RetriageRowState::Done { changed: true } => SemanticTone::Info,
        RetriageRowState::Done { changed: false } => SemanticTone::Accent,
        RetriageRowState::Failed(_) => SemanticTone::Warning,
    }
}

/// A 0-100 score as a thin bar. Its height is its parent's.
#[derive(IntoElement)]
pub struct ScoreBar {
    pub value: f64,
}

impl ScoreBar {
    /// Nothing for a score that is not a number.
    fn fraction(&self) -> f32 {
        if self.value.is_finite() {
            (self.value.clamp(0., 100.) / 100.) as f32
        } else {
            0.
        }
    }

    fn tint(&self, cx: &App) -> Hsla {
        match self.value {
            60.0.. => SemanticTone::Healthy.foreground(cx),
            35.0.. => SemanticTone::Info.foreground(cx),
            _ => cx.theme().muted_foreground,
        }
    }
}

impl RenderOnce for ScoreBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .size_full()
            .rounded_full()
            .overflow_hidden()
            .bg(cx.theme().muted)
            .child(
                div()
                    .h_full()
                    .w(relative(self.fraction()))
                    .rounded_full()
                    .bg(self.tint(cx)),
            )
    }
}

/// The round button the job list and the detail pane float at their bottom-trailing corner once scrolled past their
/// top. No keyboard shortcut: the note editor has the usual one, and the two panes would claim one key.
///
/// Its parent is `relative()`.
#[derive(IntoElement)]
pub struct BackToTopButton {
    id: ElementId,
    shown: bool,
    scroll: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl BackToTopButton {
    pub fn new(
        id: impl Into<ElementId>,
        shown: bool,
        scroll: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            shown,
            scroll: Rc::new(scroll),
        }
    }
}

impl RenderOnce for BackToTopButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = self.scroll;
        div()
            .absolute()
            .bottom(px(12.))
            .right(px(16.))
            .when(self.shown, |this| {
                this.child(
                    div()
                        .rounded_full()
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .shadow_md()
                        .occlude()
                        .child(
                            AccessibleIconButton::new(self.id, "Back to top", IconName::ArrowUp)
                                .hit_target(32.)
                                .tint(cx.theme().foreground)
                                .on_click(move |_, window, cx| scroll(window, cx)),
                        ),
                )
            })
    }
}

/// A job as text for the clipboard: the title and company, the place, the link, and the description when known.
pub fn job_details_text(job: &Job, description: Option<&str>) -> String {
    let mut heading = job.title.clone();
    if !job.company.is_empty() {
        heading += &format!(" at {}", job.company);
    }
    let mut lines = vec![heading];
    lines.extend(job.where_label().filter(|w| !w.is_empty()));
    lines.extend(job.share_link().or_else(|| job.posting_link()));
    let description = description
        .or(job.description.as_deref())
        .unwrap_or_default();
    if !description.is_empty() {
        lines.push(String::new());
        lines.push(description.to_owned());
    }
    lines.join("\n")
}

/// Puts a job's details on the clipboard.
pub fn copy_job_details_to_pasteboard(job: &Job, description: Option<&str>, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(job_details_text(
        job,
        description,
    )));
}

#[cfg(test)]
mod tests;
