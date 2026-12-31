//! The Studio window's right pane (the page, the coverage, the versions) and the Redraft sheet. Logic is
//! `ResumeStudioEditor` and the pure types of `resume_versions`; this only draws it.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::Confirm;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use time::OffsetDateTime;
use time::macros::format_description;
use vani_kit::pipeline::local_offset;
use vani_kit::resume_studio::ResumeFailure;
use vani_kit::resume_studio_words as words;
use vani_kit::resume_versions::{
    self as versions, ResumeCoverageHitRow, ResumeCoverageView, ResumeDiffBullet, ResumeDiffView,
    ResumeRedraftFormScope as Scope, ResumeRedraftTargets, ResumeVersionRow,
};

use crate::accessibility_controls::{
    AccessibleIconButton, AccessibleLabeledField, Disclosure, InlineLoadingStatus, heading,
};
use crate::external;
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize, wrap_layout};
use crate::resume_phase_view::{
    chip, group, help_tooltip, line, note, part_heading, plain_button, toned_line, toned_note,
    warning_line,
};
use crate::resume_studio_editor::{
    ResumeStudioEditor, ResumeStudioEditorComparison as Comparison,
    ResumeStudioEditorCoverageState as Coverage, ResumeStudioEditorHandOff as HandOff,
    ResumeStudioEditorLoading as Loading, ResumeStudioEditorRightPane as RightPane,
};
use crate::resume_studio_model::{ResumeStudioModel, ResumeStudioModelPhase as Phase};
use crate::resume_studio_views::preview_banner;
use crate::resume_studio_web::{ResumeHTMLView, ResumePDFView};
use crate::vani_chrome::{Chrome as _, SemanticTone, TextStyles as _, divider};

/// Runs `f` on the editor from a button.
fn on_editor(
    editor: &Entity<ResumeStudioEditor>,
    f: impl Fn(&mut ResumeStudioEditor, &mut Context<ResumeStudioEditor>) + 'static,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    let editor = editor.clone();
    move |_, _, cx| editor.update(cx, |e, cx| f(e, cx))
}

/// A borderless button, for a row that has several.
fn quiet_button(id: impl Into<gpui_kit::ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).ghost().small().label(label)
}

fn failure_words(failure: &ResumeFailure) -> Option<String> {
    words::failure(failure, None).map(|text| text.message)
}

// MARK: - The right pane

pub struct ResumeRightPane {
    editor: Entity<ResumeStudioEditor>,
    /// The terms whose bullets are open.
    expanded: HashSet<String>,
    /// The version the coverage was asked for since the pane was last shown. `Some(None)` is the base selection.
    measured: Option<Option<i64>>,
    pdf: Entity<ResumePDFView>,
    html: Entity<ResumeHTMLView>,
    /// Why the PDF was not opened outside, when the view offered it.
    open_problem: Option<String>,
    _editor: Subscription,
}

impl ResumeRightPane {
    pub fn new(editor: Entity<ResumeStudioEditor>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let open = move |_: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.open_outside(cx));
        };
        let pdf = cx.new(|cx| ResumePDFView::new(open, cx));
        let html = cx.new(|_| ResumeHTMLView::new());
        let observed = cx.observe(&editor, |this: &mut Self, _, cx| {
            this.follow(cx);
            cx.notify();
        });
        let mut this = Self {
            editor,
            expanded: HashSet::new(),
            measured: None,
            pdf,
            html,
            open_problem: None,
            _editor: observed,
        };
        this.follow(cx);
        this
    }

    /// Gives the pages to their views, and measures the coverage when its pane is shown and again when another
    /// version is: one pool read, no model.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let (pane, version) = (editor.right_pane(), editor.shown_version());
        let loaded = *editor.loading() != Loading::Loading;
        if let Some(html) = editor.html().cloned() {
            self.html
                .update(cx, |view, cx| view.show(html.id, &html.page, cx));
        } else if let Some(pdf) = editor.pdf().cloned() {
            let token = format!("v{}-{}", pdf.version, pdf.data.len());
            self.pdf
                .update(cx, |view, cx| view.show(token, &pdf.data, cx));
        }
        if pane != RightPane::Coverage {
            self.measured = None;
        } else if loaded && self.measured != Some(version) {
            self.measured = Some(version);
            // Not from inside the editor's own change.
            let editor = self.editor.clone();
            cx.defer(move |cx| drop(editor.update(cx, |e, cx| e.load_coverage(false, cx))));
        }
    }

    fn open_outside(&mut self, cx: &mut Context<Self>) {
        self.open_problem = None;
        let copy = self.editor.update(cx, |e, cx| e.preview_copy(cx));
        cx.spawn(async move |this, cx| {
            let copy = copy.await;
            let _ = this.update(cx, |this, cx| {
                match copy {
                    Ok(path) => external::open_file(&path, cx),
                    Err(f) => this.open_problem = Some(f.text().to_owned()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn picker(&self, cx: &App) -> impl IntoElement + use<> {
        let shown = self.editor.read(cx).right_pane();
        let index = RightPane::ALL_CASES
            .iter()
            .position(|p| *p == shown)
            .unwrap_or(0);
        let editor = self.editor.clone();
        let help = "The page as drawn, how well the version covers the posting's keywords, or the saved versions and \
                    what changed between them.";
        h_flex().w_full().justify_center().p_2().child(
            div()
                .id("studio.rightPane.help")
                .tooltip(move |window, cx| help_tooltip(help, window, cx))
                .child(
                    TabBar::new("studio.rightPane")
                        .segmented()
                        .small()
                        .selected_index(index)
                        .children(
                            RightPane::ALL_CASES.map(|p| Tab::new().label(p.raw_value()).px_4()),
                        )
                        .on_click(move |ix, _, cx| {
                            if let Some(pane) = RightPane::ALL_CASES.get(*ix) {
                                editor.update(cx, |e, cx| e.set_right_pane(*pane, cx));
                            }
                        }),
                ),
        )
    }

    fn page(&self, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.editor.read(cx);
        let shown = if editor.html().is_some() {
            self.html.clone().into_any_element()
        } else if editor.pdf().is_some() {
            self.pdf.clone().into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .p_6()
                .child(
                    Label::new(placeholder(editor))
                        .id("studio.page.none")
                        .max_w(px(460.))
                        .text_center()
                        .font_callout()
                        .text_secondary(cx),
                )
                .into_any_element()
        };
        v_flex()
            .size_full()
            .min_h_0()
            .bg(cx.theme().group_box)
            .children(preview_banner(&self.editor, cx))
            .children(self.open_problem.clone().map(|m| {
                div().w_full().px(px(10.)).pb(px(6.)).child(toned_note(
                    m,
                    SemanticTone::Warning,
                    cx,
                ))
            }))
            .child(div().flex_1().min_h_0().w_full().child(shown))
            .into_any_element()
    }
}

fn placeholder(editor: &ResumeStudioEditor) -> String {
    if let Some(e) = editor.preview_error() {
        return e.to_owned();
    }
    if *editor.loading() == Loading::Loading {
        return "Loading…".into();
    }
    match editor.version().filter(|v| !v.has_pdf()) {
        Some(v) => format!(
            "v{} was never fitted to pages, so it has no PDF. Preview draws your draft; Fit saves it as a fitted version.",
            v.version
        ),
        None => {
            "Nothing to show yet. Preview draws your draft as a page; Fit saves it as a version with a PDF.".to_owned()
        }
    }
}

impl Render for ResumeRightPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.editor.read(cx).right_pane() {
            RightPane::Page => self.page(cx),
            RightPane::Coverage => scrolled("studio.coverage", self.coverage(cx), cx),
            RightPane::Versions => scrolled("studio.versionsPanel", self.versions(cx), cx),
        };
        v_flex()
            .size_full()
            .min_h_0()
            .child(self.picker(cx))
            .child(divider(cx))
            .child(
                div()
                    .id("studio.pane.content")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(content),
            )
    }
}

fn scrolled(id: &'static str, content: gpui_kit::Div, cx: &App) -> AnyElement {
    div()
        .size_full()
        .bg(cx.theme().background)
        .child(
            div()
                .id(SharedString::from(format!("{id}.scroll")))
                .size_full()
                .overflow_y_scrollbar()
                .child(
                    group(id)
                        .flex_shrink_0()
                        .p(px(14.))
                        .pr(px(18.))
                        .child(content.w_full().min_w_0().gap_3()),
                ),
        )
        .into_any_element()
}

// MARK: - Coverage

impl ResumeRightPane {
    fn coverage(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let editor = self.editor.read(cx);
        match editor.coverage() {
            Coverage::Idle | Coverage::Loading { .. } => v_flex().child(InlineLoadingStatus::new(
                "studio.coverage.loading",
                "Measuring which keywords this version covers…",
            )),
            Coverage::Failed(f) => v_flex().children(failure_words(f).map(|message| {
                group("studio.coverage.error")
                    .gap(px(6.))
                    .child(warning_line(message, cx))
                    .child(note(
                        "No coverage is shown: a measurement that did not run is not a pass.",
                        cx,
                    ))
                    .child(h_flex().child(
                        plain_button("studio.coverage.retry", "Try again", "").on_click(on_editor(
                            &self.editor,
                            |e, cx| {
                                drop(e.load_coverage(true, cx));
                            },
                        )),
                    ))
            })),
            Coverage::Loaded(_) => match editor.coverage_view() {
                Some(view) => self.covered(&view, cx),
                None => v_flex(),
            },
        }
    }

    fn covered(&self, v: &ResumeCoverageView, cx: &mut Context<Self>) -> gpui_kit::Div {
        let refresh = AccessibleIconButton::new(
            "studio.coverage.refresh",
            "Refresh coverage",
            IconName::RotateCw,
        )
        .help("Measure again.")
        .on_click(on_editor(&self.editor, |e, cx| {
            drop(e.load_coverage(true, cx))
        }));
        let top = v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        heading("studio.coverage.headline", v.headline.clone(), 2)
                            .flex_1()
                            .min_w_0()
                            .font_headline(),
                    )
                    .child(refresh),
            )
            .child(note(v.scope_line.clone(), cx))
            .child(note(v.source_line.clone(), cx))
            .children(v.notes.iter().map(|n| {
                toned_line(IconName::Info, SemanticTone::Warning, n.clone(), cx).font_caption()
            }));
        let hits = (!v.hits.is_empty()).then(|| {
            let rows: Vec<_> = v.hits.iter().map(|hit| self.hit(hit, cx)).collect();
            part(
                "covered",
                IconName::CircleCheck,
                "Covered",
                Some(SemanticTone::Healthy),
                None,
                cx,
            )
            .children(rows)
        });
        let missed = [
            (
                "swappable",
                IconName::ArrowLeftRight,
                "Missed, and a swap could fix it",
                Some(SemanticTone::Warning),
                Some(
                    "Your knowledge base has an eligible bullet that says these. Swap one in from the outline.",
                ),
                &v.swappable,
            ),
            (
                "uncovered",
                IconName::CircleX,
                "Missed, and no eligible bullet says it",
                Some(SemanticTone::Problem),
                Some("Your knowledge base lacks these, so no swap can fix them."),
                &v.uncovered,
            ),
            (
                "unjudged",
                IconName::CircleQuestionMark,
                "Could not be matched",
                None,
                Some("Phrases the matcher cannot hold. They are not counted as hits or misses."),
                &v.unjudged,
            ),
            (
                "unresolved",
                IconName::TriangleAlert,
                "Chosen bullets no longer offered",
                Some(SemanticTone::Warning),
                Some(
                    "These cover nothing here (the knowledge base changed). Revalidate the version.",
                ),
                &v.unresolved,
            ),
            (
                "gapMissing",
                IconName::Flag,
                "Flagged missing by DevPrism",
                None,
                None,
                &v.gap_missing,
            ),
        ];
        let missed: Vec<_> = missed
            .into_iter()
            .filter(|(.., terms)| !terms.is_empty())
            .map(|(id, icon, title, tone, said, terms)| {
                part(id, icon, title, tone, said, cx).child(term_chips(terms, cx))
            })
            .collect();
        v_flex()
            .child(top)
            .children(hits)
            .children(missed)
            .child(divider(cx))
            .child(self.hand_off(cx))
    }

    fn hit(&self, hit: &ResumeCoverageHitRow, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let term = hit.term.clone();
        let toggle = cx.listener(move |this, _, _, cx| {
            if !this.expanded.remove(&term) {
                this.expanded.insert(term.clone());
            }
            cx.notify();
        });
        let bullets = i64::try_from(hit.bullets.len()).unwrap_or(i64::MAX);
        let title = format!(
            "{} · {} bullet{}",
            hit.term,
            hit.count,
            if hit.count == 1 { "" } else { "s" }
        );
        Disclosure::new(
            SharedString::from(format!("studio.coverage.hit.{}", hit.term)),
            title,
            self.expanded.contains(&hit.term),
            toggle,
        )
        .children(hit.bullets.iter().map(|b| {
            let id = b.id.clone();
            let text = b.text.clone();
            let text = text
                .unwrap_or_else(|| format!("{} (no longer offered by your knowledge base)", b.id));
            let hover = cx.theme().muted;
            let help = "Show this bullet in the outline.";
            // A button whose text wraps, which the stock one does not.
            div()
                .id(SharedString::from(format!(
                    "studio.coverage.bullet.{}.{}",
                    hit.term, b.id
                )))
                .test_support()
                .role(gpui_kit::Role::Button)
                .aria_label(SharedString::from(text.clone()))
                .tab_stop(true)
                .focusable()
                .w_full()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(move |this| this.bg(hover))
                .focus_visible(|this| this.border_1().border_color(cx.theme().ring))
                .font_callout()
                .tooltip(move |window, cx| help_tooltip(help, window, cx))
                .child(Label::new(text).min_w_0())
                .on_click(on_editor(&self.editor, move |e, cx| {
                    e.select_bullet(&id, cx)
                }))
        }))
        .when(hit.count > bullets, |this| {
            this.child(div().pl_2().child(note(
                format!("and {} more bullets", hit.count - bullets),
                cx,
            )))
        })
    }

    /// "Send uncovered terms to the career session": which terms first (a dry run), written only on confirmation.
    fn hand_off(&self, cx: &App) -> impl IntoElement + use<> {
        let editor = self.editor.read(cx);
        let dismiss = |id: &'static str, label: &'static str| {
            plain_button(id, label, "")
                .on_click(on_editor(&self.editor, |e, cx| e.dismiss_hand_off(cx)))
        };
        let block = v_flex().w_full().gap_2();
        match editor.hand_off() {
            HandOff::Idle => block
                .child(
                    h_flex().child(
                        plain_button(
                            "studio.handoff",
                            "Send uncovered terms to the career session…",
                            "Shows which terms would go first. Nothing is written until you confirm.",
                        )
                        .on_click(on_editor(&self.editor, |e, cx| drop(e.start_hand_off(cx)))),
                    ),
                )
                .child(note(
                    "The terms your knowledge base has no bullet for, so your career session can work them into the \
                     bank.",
                    cx,
                )),
            HandOff::Asking => {
                block.child(InlineLoadingStatus::new("studio.handoff.asking", "Asking Vani which terms…"))
            }
            HandOff::Confirming(g) if g.terms.is_empty() => block
                .child(Label::new(words::hand_off(g)).id("studio.handoff.none").min_w_0().font_callout())
                .child(h_flex().child(dismiss("studio.handoff.close", "Close"))),
            HandOff::Confirming(g) => {
                let count = g.terms.len();
                let send = format!("Send {count} term{}", if count == 1 { "" } else { "s" });
                let said = format!("These {count} terms would be written for your career session to read:");
                block
                    .child(Label::new(said).min_w_0().font_callout().font_weight(gpui_kit::FontWeight::SEMIBOLD))
                    .child(term_chips(&g.terms, cx))
                    .children(editor.hand_off_note().map(|n| toned_note(n, SemanticTone::Warning, cx)))
                    .when(g.terms_truncated, |this| {
                        let said = "Only the first terms fit one hand-off line; the rest are left out.";
                        this.child(toned_note(said, SemanticTone::Warning, cx))
                    })
                    .child(note("Nothing has been written yet.", cx))
                    .child(
                        h_flex().gap_2().child(dismiss("studio.handoff.cancel", "Cancel")).child(
                            Button::new("studio.handoff.confirm")
                                .primary()
                                .small()
                                .label(send)
                                .on_click(on_editor(&self.editor, |e, cx| drop(e.confirm_hand_off(cx)))),
                        ),
                    )
            }
            HandOff::Sending(_) => {
                block.child(InlineLoadingStatus::new("studio.handoff.sending", "Writing the hand-off…"))
            }
            HandOff::Done(g) => {
                let (icon, tone) = if g.written {
                    (IconName::Send, SemanticTone::Healthy)
                } else {
                    (IconName::Info, SemanticTone::Warning)
                };
                block
                    .child(group("studio.handoff.done").child(line(icon, tone, words::hand_off(g), cx)))
                    .child(h_flex().child(dismiss("studio.handoff.dismiss", "Done")))
            }
            HandOff::Failed(f) => match failure_words(f) {
                Some(message) => block
                    .child(group("studio.handoff.error").child(warning_line(message, cx)))
                    .child(note("Nothing was written.", cx))
                    .child(h_flex().child(dismiss("studio.handoff.dismiss", "Dismiss"))),
                None => block,
            },
        }
    }
}

/// A titled part of the coverage.
fn part(
    id: &str,
    icon: IconName,
    title: &'static str,
    tone: Option<SemanticTone>,
    said: Option<&'static str>,
    cx: &App,
) -> gpui_kit::Div {
    let id = SharedString::from(format!("studio.coverage.{id}"));
    v_flex()
        .w_full()
        .min_w_0()
        .gap(px(6.))
        .child(part_heading(id, icon, title, tone, cx))
        .children(said.map(|s| note(s, cx)))
}

fn term_chips(terms: &[String], cx: &App) -> gpui_kit::Div {
    wrap_layout(6.).children(
        terms
            .iter()
            .map(|t| chip(t.clone(), SemanticTone::Neutral, cx)),
    )
}

// MARK: - Versions

/// "Oct 25, 2:30 PM", where the owner is.
fn created_text(at: OffsetDateTime) -> String {
    at.to_offset(local_offset(at))
        .format(format_description!(
            "[month repr:short] [day padding:none], [hour repr:12 padding:none]:[minute] [period]"
        ))
        .unwrap_or_default()
}

impl ResumeRightPane {
    fn versions(&self, cx: &App) -> gpui_kit::Div {
        let editor = self.editor.read(cx);
        let dismiss = |id: &'static str, label: &'static str| {
            quiet_button(id, label).on_click(on_editor(&self.editor, |e, cx| {
                e.dismiss_versions_message(cx)
            }))
        };
        let rows = editor.version_rows();
        v_flex()
            .children(editor.versions_note().map(|said| {
                group("studio.versions.note").child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap_2()
                        .child(
                            line(
                                IconName::CircleCheck,
                                SemanticTone::Healthy,
                                said.to_owned(),
                                cx,
                            )
                            .flex_1(),
                        )
                        .child(dismiss("studio.versions.ok", "OK")),
                )
            }))
            .children(
                editor
                    .versions_failure()
                    .and_then(failure_words)
                    .map(|message| {
                        group("studio.versions.error").child(
                            h_flex()
                                .w_full()
                                .items_start()
                                .gap_2()
                                .child(warning_line(message, cx).flex_1())
                                .child(dismiss("studio.versions.dismiss", "Dismiss")),
                        )
                    }),
            )
            .when(rows.is_empty(), |this| {
                let said = if *editor.loading() == Loading::Loading {
                    "Loading…"
                } else {
                    "No saved version yet. Fit a draft, or build one from the Jobs tab."
                };
                this.child(
                    Label::new(said)
                        .id("studio.versions.none")
                        .min_w_0()
                        .font_callout()
                        .text_secondary(cx),
                )
            })
            .children(rows.iter().map(|row| self.version(row, cx)))
            .children(self.comparison(cx))
    }

    fn version(&self, row: &ResumeVersionRow, cx: &App) -> impl IntoElement + use<> {
        let editor = self.editor.read(cx);
        let version = row.version;
        let named = |what: &str| SharedString::from(format!("studio.{what}.{version}"));
        let all = editor.shown().map_or(&[][..], |s| &s.versions);
        let has_parent = row.parent >= 1 && all.iter().any(|v| v.version == row.parent);
        let is_shown = editor.shown_version() == Some(version);
        let blocked = editor.make_current_blocked_reason(version, cx);
        let others = versions::comparable(version, all);

        let title = h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(6.))
            .child(
                Label::new(row.title.clone())
                    .min_w_0()
                    .font_subheadline()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD),
            )
            .children(row.badges.iter().map(|badge| {
                let tone = if badge == "current" {
                    SemanticTone::Info
                } else {
                    SemanticTone::Healthy
                };
                chip(badge.clone(), tone, cx)
            }))
            .when(is_shown, |this| {
                this.child(chip("shown", SemanticTone::Neutral, cx))
            })
            .child(div().flex_1())
            .child(note(created_text(row.created), cx).flex_shrink_0());
        let instruction = row.instruction.as_ref().map(|said| {
            let help = match said.from {
                None => "What this version was asked with. It is never printed on the page.",
                Some(_) => "This page was not shaped by a model; this is what the version it came from was asked with.",
            };
            div()
                .id(SharedString::from(format!("studio.version.instruction.{version}.help")))
                .tooltip(move |window, cx| help_tooltip(help, window, cx))
                .child(
                    Label::new(said.display())
                        .id(named("version.instruction"))
                        .selectable(true)
                        .min_w_0()
                        .font_callout()
                        .italic()
                        .when(said.from.is_some(), |this| this.text_secondary(cx)),
                )
        });
        let compare_help = if has_parent {
            format!(
                "What this version changed against v{}, the one it was made from.",
                row.parent
            )
        } else {
            "This version was not made from another one.".to_owned()
        };
        let make_help = blocked.clone().unwrap_or_else(|| {
            "Make this the version the Studio shows and a redraft starts from. Nothing is deleted and the version in \
             use does not change."
                .into()
        });
        let menu_editor = self.editor.clone();
        let actions = wrap_layout(4.)
            .when(!is_shown, |this| {
                this.child(
                    quiet_button(named("version.show"), "Show")
                        .disabled(editor.step().is_some())
                        .tooltip("Show this version in the outline and the page. Unsaved edits ask first.")
                        .on_click(on_editor(&self.editor, move |e, cx| drop(e.request_switch(version, cx)))),
                )
            })
            .child(
                quiet_button(named("compareParent"), "Compare with parent")
                    .disabled(!has_parent)
                    .tooltip(compare_help)
                    .on_click(on_editor(&self.editor, move |e, cx| drop(e.compare_with_parent(version, cx)))),
            )
            .child(
                quiet_button(named("compareWith"), "Compare with…")
                    .dropdown_caret(true)
                    .disabled(others.is_empty())
                    .tooltip("What this version changed against another one you choose.")
                    .dropdown_menu(move |menu, _, _| {
                        others.iter().fold(menu.scrollable(true).max_h(px(280.)), |menu, &other| {
                            let editor = menu_editor.clone();
                            menu.item(PopupMenuItem::new(format!("v{other}")).on_click(move |_, _, cx| {
                                drop(editor.update(cx, |e, cx| e.compare(other, version, cx)));
                            }))
                        })
                    }),
            )
            .child(
                quiet_button(named("makeCurrent"), "Make current")
                    .disabled(blocked.is_some())
                    .tooltip(make_help)
                    .on_click(on_editor(&self.editor, move |e, cx| drop(e.make_current(version, cx)))),
            );
        group(named("version"))
            .gap_1()
            .card_style_with(10., 8., cx)
            .child(title)
            .when(row.parent >= 1, |this| {
                this.child(note(format!("made from v{}", row.parent), cx))
            })
            .children(row.kept.clone().map(|kept| note(kept, cx)))
            .children(instruction)
            // The buttons' own inset, so their words stand under the lines above.
            .child(div().ml(px(-8.)).child(actions))
    }

    fn comparison(&self, cx: &App) -> Option<AnyElement> {
        let editor = self.editor.read(cx);
        Some(match editor.comparison()? {
            Comparison::Loading { from, to } => InlineLoadingStatus::new(
                "studio.compare.loading",
                &format!("Comparing v{from} with v{to}…"),
            )
            .into_any_element(),
            Comparison::Failed { from, to, failure } => {
                let message = failure_words(failure)?;
                group("studio.compare.error")
                    .gap_1()
                    .child(warning_line(
                        format!("v{from} and v{to} could not be compared: {message}"),
                        cx,
                    ))
                    .child(
                        h_flex().child(
                            plain_button("studio.compare.close", "Close", "")
                                .on_click(on_editor(&self.editor, |e, cx| e.clear_comparison(cx))),
                        ),
                    )
                    .into_any_element()
            }
            Comparison::Loaded(_) => self.diff(&editor.comparison_view()?, cx).into_any_element(),
        })
    }

    fn diff(&self, view: &ResumeDiffView, cx: &App) -> impl IntoElement + use<> {
        let text = |s: &str| Label::new(s.to_owned()).min_w_0().font_callout();
        let part = |id: &'static str, icon, title: &'static str, tone| {
            v_flex()
                .w_full()
                .gap_1()
                .child(part_heading(id, icon, title, tone, cx))
        };
        let bullets = |id, icon, title, tone, list: &[ResumeDiffBullet]| {
            (!list.is_empty()).then(|| {
                part(id, icon, title, Some(tone)).children(list.iter().map(|b| {
                    let gone = || format!("{} (not offered by your knowledge base now)", b.id);
                    v_flex()
                        .child(text(&b.text.clone().unwrap_or_else(gone)))
                        .child(note(b.place.clone(), cx))
                }))
            })
        };
        group("studio.compare")
            .gap_2()
            .card_style_with(12., 8., cx)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        heading("studio.compare.title", view.title.clone(), 2)
                            .flex_1()
                            .min_w_0()
                            .font_headline(),
                    )
                    .child(
                        quiet_button("studio.compare.close", "Close")
                            .on_click(on_editor(&self.editor, |e, cx| e.clear_comparison(cx))),
                    ),
            )
            .child(text(&view.headline))
            .child(note(format!("From: {}", view.from_line), cx))
            .child(note(format!("To: {}", view.to_line), cx))
            .children(bullets(
                "studio.compare.added",
                IconName::CirclePlus,
                "Added",
                SemanticTone::Healthy,
                &view.added,
            ))
            .children(bullets(
                "studio.compare.removed",
                IconName::CircleMinus,
                "Removed",
                SemanticTone::Problem,
                &view.removed,
            ))
            .when(!view.moved.is_empty(), |this| {
                let moved = part(
                    "studio.compare.moved",
                    IconName::ArrowUpDown,
                    "Moved",
                    Some(SemanticTone::Warning),
                );
                this.child(moved.children(view.moved.iter().map(|m| {
                    v_flex()
                        .child(text(m.text.as_ref().unwrap_or(&m.id)))
                        .child(note(m.change.clone(), cx))
                })))
            })
            .when(!view.overrides.is_empty(), |this| {
                let part = part(
                    "studio.compare.overrides",
                    IconName::SlidersHorizontal,
                    "Overrides",
                    None,
                );
                this.child(part.children(view.overrides.iter().map(|o| text(o))))
            })
            .children(view.section_order.as_ref().map(|order| {
                part(
                    "studio.compare.order",
                    IconName::ListOrdered,
                    "Section order",
                    None,
                )
                .child(text(order))
            }))
            .when(
                !view.keywords_added.is_empty() || !view.keywords_removed.is_empty(),
                |this| {
                    let added = view
                        .keywords_added
                        .iter()
                        .map(|k| (format!("+ {k}"), SemanticTone::Healthy));
                    let removed = view
                        .keywords_removed
                        .iter()
                        .map(|k| (format!("− {k}"), SemanticTone::Problem));
                    this.child(
                        part("studio.compare.keywords", IconName::Tag, "Keywords", None).child(
                            wrap_layout(6.)
                                .children(added.chain(removed).map(|(k, tone)| chip(k, tone, cx))),
                        ),
                    )
                },
            )
    }
}

// MARK: - Redraft

/// The Redraft sheet: the form, then (for the cost it asked) the confirmation, in this window. A refusal comes back to
/// the form, on it.
pub struct RedraftSheet {
    editor: Entity<ResumeStudioEditor>,
    instruction: Entity<InputState>,
    /// Has the keys while the cost is shown, which has no field.
    focus: FocusHandle,
    is_confirming: bool,
    last_enter: Option<Instant>,
    _kept: Vec<Subscription>,
}

/// Enter held down arrives again and again. One that comes this soon after the last is the same press: the press that
/// asked for the cost must not go on to spend it.
const ENTER_REPEAT_GAP: Duration = Duration::from_millis(600);

impl RedraftSheet {
    pub fn new(
        editor: Entity<ResumeStudioEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let written = editor.read(cx).redraft_form().instruction.clone();
        let instruction = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("One line, e.g. lead with the serving work")
                .default_value(written)
        });
        let typed = cx.subscribe(
            &instruction,
            |this: &mut Self, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.editor.update(cx, |e, cx| {
                        e.set_redraft_form(|form| form.instruction = text, cx)
                    });
                }
            },
        );
        let resume = editor.read(cx).resume().clone();
        let kept = vec![
            typed,
            cx.observe(&editor, |_, _, cx| cx.notify()),
            cx.observe_in(&resume, window, |this, _, window, cx| {
                let is_confirming = this.confirming(cx);
                if std::mem::replace(&mut this.is_confirming, is_confirming) != is_confirming {
                    this.take_focus(window, cx);
                }
                cx.notify();
            }),
        ];
        Self {
            editor,
            instruction,
            focus: cx.focus_handle(),
            is_confirming: false,
            last_enter: None,
            _kept: kept,
        }
    }

    /// Enter works at once: from the instruction, or from the sheet while it shows the cost.
    pub fn take_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = if self.is_confirming {
            self.focus.clone()
        } else {
            self.instruction.focus_handle(cx)
        };
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
    }

    fn confirming(&self, cx: &App) -> bool {
        let editor = self.editor.read(cx);
        editor
            .resume()
            .read(cx)
            .confirming_in_studio(editor.key())
            .is_some()
    }

    /// Enter: the button that is highlighted, when it may be pressed.
    fn press_primary(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self
            .last_enter
            .replace(now)
            .is_some_and(|at| now.saturating_duration_since(at) < ENTER_REPEAT_GAP)
        {
            return;
        }
        let resume = self.resume(cx);
        if self.confirming(cx) {
            let model = resume.read(cx);
            let can = model.confirming().is_some_and(|(_, dry)| {
                words::confirmation(dry, model.active_redraft()).can_confirm
            });
            if can {
                resume.update(cx, |m, cx| m.confirm(cx));
            }
        } else if self
            .editor
            .read(cx)
            .redraft_ask_blocked_reason(cx)
            .is_none()
        {
            self.editor.update(cx, |e, cx| e.ask_redraft_cost(cx));
        }
    }

    fn resume(&self, cx: &App) -> Entity<ResumeStudioModel> {
        self.editor.read(cx).resume().clone()
    }

    fn form(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.editor.read(cx);
        let title = format!("Redraft v{}", editor.shown_version().unwrap_or(0));
        let name = editor.job_name(cx);
        let blocked = editor.redraft_ask_blocked_reason(cx);
        let resume = editor.resume().read(cx);
        let own = resume.phase().key() == Some(editor.key());
        let is_estimating = own && matches!(resume.phase(), Phase::Estimating { .. });
        let refusal = match resume.phase() {
            Phase::Failed { failure, .. } if own => words::failure(failure, None),
            _ => None,
        };
        let targets = editor.redraft_targets();
        let problems = editor.redraft_problems();

        let ask = Button::new("redraft.estimate")
            .primary()
            .label("Estimate cost…")
            .disabled(blocked.is_some())
            .tooltip(blocked.unwrap_or_else(|| {
                "Ask Vani what the redraft would cost at most. Nothing is spent yet.".into()
            }))
            .on_click(on_editor(&self.editor, |e, cx| e.ask_redraft_cost(cx)));
        let about = format!(
            "{} picks the bullets again, starting from this version as saved. The cost is shown next; nothing is spent \
             until you confirm it.",
            words::sentence_model(None)
        );
        let dismiss = {
            let resume = self.resume(cx);
            quiet_button("redraft.refusal.dismiss", "Dismiss")
                .on_click(move |_, _, cx| resume.update(cx, |m, cx| m.dismiss(cx)))
        };
        AdaptiveModalSheet::new("redraft", title, self, cx)
            .when_some(name, AdaptiveModalSheet::subtitle)
            .header_accessory(
                Label::new(about)
                    .min_w_0()
                    .font_callout()
                    .text_secondary(cx),
            )
            .dismiss_id("redraft.cancel")
            .when(is_estimating, |this| {
                this.footer_leading(InlineLoadingStatus::new(
                    "redraft.asking",
                    "Asking Vani what this would cost…",
                ))
            })
            .primary_action(ask)
            .when_some(refusal, |this, text| {
                // What Vani refused, in its words: the instruction, the scope, or the model's own reply. First, since
                // the end of the form may be scrolled away.
                this.child(
                    group("redraft.refusal")
                        .gap_1()
                        .child(warning_line(text.message, cx))
                        .children(
                            text.cost_note
                                .map(|cost| Label::new(cost).min_w_0().font_caption()),
                        )
                        .child(h_flex().child(dismiss)),
                )
            })
            .when_some(targets, |this, targets| {
                this.child(self.scope_picker(&targets, cx))
                    .child(self.locks(&targets, cx))
            })
            .child(self.instruction(cx))
            .children(problems.into_iter().enumerate().map(|(ix, problem)| {
                group(("redraft.problem", ix))
                    .child(toned_line(
                        IconName::CircleAlert,
                        SemanticTone::Problem,
                        problem,
                        cx,
                    ))
                    .font_caption()
            }))
            .into_any_element()
    }

    fn scope_picker(&self, targets: &ResumeRedraftTargets, cx: &App) -> impl IntoElement + use<> {
        let mut choices = vec![("The whole page".to_owned(), Scope::Whole)];
        for section in &targets.sections {
            let title = &section.title;
            choices.push((
                format!("Only the section “{title}”"),
                Scope::Section(title.clone()),
            ));
            choices.extend(section.entries.iter().map(|entry| {
                (
                    format!("Only the entry “{}” (in {title})", entry.title),
                    Scope::Entry(entry.id.clone()),
                )
            }));
        }
        let scope = self.editor.read(cx).redraft_form().scope.clone();
        let chosen = choices
            .iter()
            .find(|(_, s)| *s == scope)
            .map_or_else(String::new, |(label, _)| label.clone());
        let editor = self.editor.clone();
        v_flex()
            .w_full()
            .gap_1()
            .child(small_heading("redraft.scope.title", "What to re-pick"))
            .child(
                Button::new("redraft.scope")
                    .outline()
                    .dropdown_caret(true)
                    .accessibility_label(format!("What to re-pick: {chosen}"))
                    .label(chosen)
                    .max_w_full()
                    .dropdown_menu(move |menu, _, _| {
                        choices.iter().fold(
                            menu.scrollable(true).max_h(px(280.)),
                            |menu, (label, choice)| {
                                let (editor, choice) = (editor.clone(), choice.clone());
                                let item =
                                    PopupMenuItem::new(label.clone()).checked(choice == scope);
                                menu.item(item.on_click(move |_, _, cx| {
                                    let choice = choice.clone();
                                    editor.update(cx, |e, cx| {
                                        e.set_redraft_form(|form| form.scope = choice, cx)
                                    });
                                }))
                            },
                        )
                    }),
            )
            .child(note(
                "The rest of the page stays exactly as it is in this version.",
                cx,
            ))
    }

    fn locks(&self, targets: &ResumeRedraftTargets, cx: &App) -> impl IntoElement + use<> {
        let form = self.editor.read(cx).redraft_form();
        v_flex()
            .w_full()
            .gap_1()
            .child(small_heading("redraft.locks.title", "Keep as it is"))
            .children(targets.sections.iter().map(|section| {
                let title = section.title.clone();
                let lockable = form.is_lockable(&title, targets);
                let help = if lockable {
                    format!("Keep “{title}” as it is in this version.")
                } else {
                    "This is the part being re-picked, so it cannot also be kept.".to_owned()
                };
                let editor = self.editor.clone();
                Checkbox::new(SharedString::from(format!("redraft.lock.{title}")))
                    .label(title.clone())
                    .checked(lockable && form.locked.contains(&title))
                    .disabled(!lockable)
                    .tooltip(help)
                    .on_click(move |on, _, cx| {
                        let (on, title) = (*on, title.clone());
                        editor.update(cx, |e, cx| {
                            e.set_redraft_form(
                                |form| {
                                    if on {
                                        form.locked.insert(title);
                                    } else {
                                        form.locked.remove(&title);
                                    }
                                },
                                cx,
                            );
                        });
                    })
            }))
    }

    fn instruction(&self, cx: &App) -> impl IntoElement + use<> {
        let text = &self.editor.read(cx).redraft_form().instruction;
        let is_long = versions::instruction_count(text) > versions::MAX_INSTRUCTION;
        let counter = Label::new(versions::counter(text))
            .id("redraft.counter")
            .font_caption();
        let counter = if is_long {
            counter.semantic_foreground(SemanticTone::Problem, cx)
        } else {
            counter.text_secondary(cx)
        };
        let about = format!(
            "Sent to {} with the posting and saved with the version, never printed on the page. Leave out your name, \
             email address, phone number and address: Vani refuses an email address or a phone number.",
            words::MODEL_NAME
        );
        v_flex()
            .w_full()
            .gap_1()
            .child(
                AccessibleLabeledField::new("Instruction (optional)", &self.instruction)
                    .field_identifier("redraft.instruction")
                    .trailing_label(counter),
            )
            .children(
                versions::instruction_problem(text)
                    .map(|p| toned_note(p, SemanticTone::Problem, cx)),
            )
            .child(note(about, cx))
    }

    /// The confirmation of a redraft this window started: what it would cost, what is sent, and the only buttons that
    /// build. The Jobs window's own is `ResumeConfirmContent`.
    fn confirmation(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let resume = self.resume(cx);
        let editor = self.editor.read(cx);
        let model = resume.read(cx);
        let (_, dry) = model.confirming_in_studio(editor.key())?;
        let said = words::confirmation(dry, model.active_redraft());
        let is_redraft = model.active_redraft().is_some() || dry.from.is_some();
        let spends = dry.opus_usable;
        let confirm = format!(
            "{} with {}",
            if is_redraft { "Redraft" } else { "Build" },
            words::display_model(dry.model.as_deref())
        );
        let subtitle = editor.job(cx).map(|job| {
            let parts: Vec<&str> = [&*job.title, &*job.company]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            parts.join(" · ")
        });
        let act = |f: fn(&mut ResumeStudioModel, &mut Context<ResumeStudioModel>)| {
            let resume = resume.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| resume.update(cx, f)
        };
        let buttons = h_flex()
            .gap_2()
            .when(said.offers_base, |this| {
                this.child(
                    Button::new("resume.confirmBase")
                        .outline()
                        .label("Build base selection anyway")
                        .tooltip("No model and no cost: your base choice of bullets, not tailored to this posting.")
                        .on_click(act(|m, cx| m.confirm_base(cx))),
                )
            })
            .child(
                Button::new("resume.confirm")
                    .primary()
                    .label(confirm)
                    .disabled(!said.can_confirm)
                    .on_click(act(|m, cx| m.confirm(cx))),
            );
        let quiet = |text: String| Label::new(text).min_w_0().font_callout().text_secondary(cx);
        let title = if is_redraft {
            "Redraft this resume"
        } else {
            "Build a tailored resume"
        };
        let source = said.price_source.clone().unwrap_or_default();
        Some(
            AdaptiveModalSheet::new("resume.sheet", title, self, cx)
                .when_some(subtitle, AdaptiveModalSheet::subtitle)
                .dismiss_id("resume.sheetCancel")
                .primary_action(buttons)
                .children(said.cost_text.map(|cost| {
                    div()
                        .id("resume.cost.help")
                        .when(!source.is_empty(), |this| {
                            this.tooltip(move |window, cx| help_tooltip(source.clone(), window, cx))
                        })
                        .child(Label::new(cost).id("resume.cost").min_w_0())
                }))
                .child(quiet(said.sent_text))
                .children(said.redraft_text.map(|t| Label::new(t).id("resume.redraftText").min_w_0().font_callout()))
                .children(said.made_from_text.map(quiet))
                .when(spends, |this| {
                    this.child(note("This spends from the same daily cap as drafts, re-triage and the daily run.", cx))
                })
                .children(said.blocked_reason.map(|reason| {
                    group("resume.blocked").child(toned_line(
                        IconName::TriangleAlert,
                        SemanticTone::Warning,
                        reason,
                        cx,
                    ))
                }))
                .children(said.base_note.map(|n| note(n, cx)))
                .into_any_element(),
        )
    }
}

fn small_heading(id: &'static str, title: &'static str) -> impl IntoElement {
    heading(id, title, 2)
        .font_subheadline()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
}

impl Sheet for RedraftSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(560., 560.)
    }

    /// The window closes it when the editor says the redraft is over.
    fn dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.confirming(cx) {
            self.resume(cx).update(cx, |m, cx| m.cancel(cx));
        } else {
            self.editor.update(cx, |e, cx| e.close_redraft(cx));
        }
        false
    }
}

impl Render for RedraftSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.confirmation(cx) {
            Some(confirmation) => confirmation,
            None => self.form(cx),
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            // The instruction's Enter comes as the dialog's action, and that of the sheet itself as a key. A button
            // that has the focus takes its own.
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.press_primary(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    this.press_primary(cx);
                }
            }))
            .child(content)
    }
}

#[cfg(test)]
mod tests;
