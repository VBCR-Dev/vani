//! The Resume Studio window: one for each job (`vani_apply_app::open_studio`, keyed by the posting's key, so opening the
//! same job again brings its window forward and another job gets its own). Logic is `ResumeStudioEditor`, `ResumeDraft`
//! and `resume_studio_words`; this only draws it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, ElementExt as _, Icon, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Context, Entity, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement, Keystroke, ParentElement as _, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, Subscription,
    WeakEntity, Window, div, point, px, relative,
};
use vani_kit::bank_store::atomic_write;
use vani_kit::resume_card::ResumeUseAction;
use vani_kit::resume_edit::{
    self, ResumeDraft, ResumeDraftBulletRow, ResumeDraftEntryRow, ResumeDraftIssue,
    ResumeDraftIssueTarget as IssueTarget, ResumeDraftKind, ResumeDraftPlace as Place,
    ResumeDraftSection, ResumeOverrideField, ResumePoolBullet,
};
use vani_kit::resume_studio::{ResumeFailure, ResumeStudioClientTimeouts, ResumeVersion};
use vani_kit::resume_studio_words::{self as words, ResumeCheckLevel};
use vani_kit::resume_versions::ORPHAN_WORDS;

use crate::AppModels;
use crate::accessibility_controls::{
    AccessibleIconButton, AccessibleLabeledField, AccessibleSpinner, AccessibleStatusBadge,
    AccessibleStatusTone, FieldAxis, ReorderControlPair, heading,
};
use crate::external;
use crate::model_work::{Completion, SavePanel, blocking, run};
use crate::responsive_layout::{close_sheet, is_sheet_open, open_sheet, wrap_layout};
use crate::resume_phase_view::{
    ResumePhaseView, chip, chip_with_help, group, help_tooltip, line, note, plain_button,
    progress_line, toned_line, toned_note, warning_line,
};
use crate::resume_studio_editor::{
    ResumeStudioEditor, ResumeStudioEditorLoading as Loading, ResumeStudioEditorPending as Pending,
    ResumeStudioEditorStep as Step,
};
use crate::resume_studio_model::{ResumeStudioModel, ResumeStudioModelPhase as Phase};
use crate::resume_studio_panels::{RedraftSheet, ResumeRightPane};
use crate::studio_windows::StudioWindows;
use crate::vani_chrome::{Chrome as _, SemanticTone, TextStyles as _, divider};
use crate::window_key_monitor::WindowKeyDownMonitor;

fn on_editor(
    editor: &Entity<ResumeStudioEditor>,
    f: impl Fn(&mut ResumeStudioEditor, &mut Context<ResumeStudioEditor>) + 'static,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    let editor = editor.clone();
    move |_, _, cx| editor.update(cx, |e, cx| f(e, cx))
}

fn level_tone(level: ResumeCheckLevel) -> SemanticTone {
    match level {
        ResumeCheckLevel::Ok => SemanticTone::Healthy,
        ResumeCheckLevel::Caution => SemanticTone::Warning,
        ResumeCheckLevel::Bad => SemanticTone::Problem,
        ResumeCheckLevel::NotRun => SemanticTone::Neutral,
    }
}

// MARK: - The window

/// One job's Resume Studio. Its bands: the top bar, what is happening, the outline beside the preview, the file buttons.
pub struct ResumeStudioWindow {
    pub key: SharedString,
    editor: Entity<ResumeStudioEditor>,
    outline: Entity<ResumeOutline>,
    right_pane: Entity<ResumeRightPane>,
    file_bar: Entity<ResumeStudioFileBar>,
    redraft: Option<Entity<RedraftSheet>>,
    asking: Option<(Pending, DialogId)>,
    /// The step the editor was last told of.
    phase: Phase,
    title: String,
    _keys: Option<WindowKeyDownMonitor>,
    _kept: Vec<Subscription>,
}

impl ResumeStudioWindow {
    pub fn new(key: SharedString, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let jobs = cx.global::<AppModels>().jobs.clone();
        let resume = jobs.read(cx).resume.clone();
        let editor = cx.new(|_| ResumeStudioEditor::new(key.to_string(), resume, None));
        let mut this = Self::over(editor, window, cx);
        // The posting may not be known yet: the Jobs list names it once it has loaded.
        this._kept
            .push(cx.observe_in(&jobs, window, |this, _, window, cx| {
                this.retitle(window, cx);
                cx.notify();
            }));
        drop(this.editor.update(cx, |e, cx| e.open(cx)));
        this
    }

    /// The window on an editor that something else opens.
    pub(crate) fn over(
        editor: Entity<ResumeStudioEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let key = SharedString::from(editor.read(cx).key().to_owned());
        let resume = editor.read(cx).resume().clone();
        let unsaved = editor.downgrade();
        let is_unsaved = move |cx: &App| unsaved.upgrade().and_then(|e| e.read(cx).unsaved_job(cx));
        StudioWindows::register(&key, is_unsaved, cx);
        let keeps = editor.downgrade();
        let gone = |_: anyhow::Error| Completion::ready(());
        StudioWindows::keep(
            &key,
            move |cx| {
                keeps
                    .update(cx, ResumeStudioEditor::keep_draft)
                    .unwrap_or_else(gone)
            },
            cx,
        );
        let asked = editor.downgrade();
        // An editor that is gone has nothing to lose.
        let may_close = move |cx: &mut App| {
            asked
                .update(cx, |e, cx| e.request_close(cx))
                .unwrap_or(true)
        };
        StudioWindows::guard(&key, window, may_close.clone(), cx);
        let keyed = may_close.clone();
        window.on_window_should_close(cx, move |_, cx| may_close(cx));
        // Elsewhere than on a Mac no menu has a Close, so the window takes the key itself.
        let keys = (!cfg!(target_os = "macos")).then(|| {
            WindowKeyDownMonitor::new(
                window,
                cx,
                |key: &Keystroke, _| {
                    let m = &key.modifiers;
                    (key.key == "w" && m.control && !m.alt && !m.shift && !m.platform).then_some(())
                },
                move |(), window, cx| {
                    if keyed(cx) {
                        window.remove_window();
                    }
                },
            )
        });
        let kept = vec![
            cx.observe_in(&editor, window, |this, _, window, cx| {
                this.follow(window, cx)
            }),
            cx.observe_in(&resume, window, |this, resume, _, cx| {
                this.follow_step(&resume, cx)
            }),
            cx.on_release(|this, cx| this.editor.update(cx, ResumeStudioEditor::shutdown)),
        ];
        let outline = cx.new(|cx| ResumeOutline::new(editor.clone(), cx));
        let right_pane = cx.new(|cx| ResumeRightPane::new(editor.clone(), window, cx));
        let file_bar = cx.new(|cx| ResumeStudioFileBar::new(editor.clone(), cx));
        let phase = resume.read(cx).phase().clone();
        let mut this = Self {
            key,
            editor,
            outline,
            right_pane,
            file_bar,
            redraft: None,
            asking: None,
            phase,
            title: String::new(),
            _keys: keys,
            _kept: kept,
        };
        this.retitle(window, cx);
        this
    }

    fn retitle(&mut self, window: &mut Window, cx: &App) {
        let title = self.editor.read(cx).title(cx);
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    /// The editor's questions and sheets are this window's to show.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.retitle(window, cx);
        let editor = self.editor.read(cx);
        let (unsaved, pending) = (editor.is_unsaved(), editor.pending());
        let (wants_redraft, approved) = (editor.is_redraft_open(), editor.close_approved());
        window.set_window_edited(unsaved);
        if self.asking.map(|(asked, _)| asked) != pending {
            if let Some((_, dialog)) = self.asking.take() {
                window.close_dialog_by_id(dialog, cx);
            }
            self.asking = pending.map(|pending| (pending, ask(pending, &self.editor, window, cx)));
        }
        if approved {
            window.remove_window();
            return;
        }
        match (&self.redraft, wants_redraft) {
            (None, true) => {
                let sheet = cx.new(|cx| RedraftSheet::new(self.editor.clone(), window, cx));
                open_sheet(&sheet, window, cx);
                sheet.update(cx, |sheet, cx| sheet.take_focus(window, cx));
                self.redraft = Some(sheet);
            }
            (Some(sheet), false) => {
                if is_sheet_open(sheet.entity_id(), cx) {
                    close_sheet(sheet.entity_id(), window, cx);
                }
                self.redraft = None;
            }
            _ => {}
        }
        cx.notify();
    }

    fn follow_step(&mut self, resume: &Entity<ResumeStudioModel>, cx: &mut Context<Self>) {
        let phase = resume.read(cx).phase().clone();
        if phase != self.phase {
            self.phase = phase.clone();
            drop(self.editor.update(cx, |e, cx| e.phase_changed(&phase, cx)));
        }
        cx.notify();
    }
}

/// "Discard edits" or "Keep editing", for what would replace the draft. Escape keeps it.
fn ask(
    pending: Pending,
    editor: &Entity<ResumeStudioEditor>,
    window: &mut Window,
    cx: &mut App,
) -> DialogId {
    let title = match pending {
        Pending::Close => "Close this window and discard your edits?".to_owned(),
        Pending::Reset => "Start over from your base selection and discard your edits?".to_owned(),
        Pending::SwitchTo(v) => format!("Show v{v} and discard your edits?"),
    };
    let editor = editor.clone();
    let can_keep = pending == Pending::Close && editor.read(cx).can_keep(cx);
    let title = if can_keep {
        "Close this window with edits that were not fitted?".to_owned()
    } else {
        title
    };
    let message = if can_keep {
        "Your edits to this page have not been fitted, so they are not saved as a version. Kept, they are here when you \
         open this job's Resume Studio again. Discarding them cannot be undone."
    } else {
        "Your edits to this page have not been fitted, so they are not saved as a version. Discarding them cannot be \
         undone."
    };
    window.open_dialog(cx, move |dialog, _, _| {
        let (discarded, escaped) = (editor.clone(), editor.clone());
        let footer = h_flex()
            .w_full()
            .justify_end()
            .gap_2()
            // First, so it has the focus: Enter does not run what cannot be taken back.
            .child(
                Button::new("studio.discard.keep")
                    .outline()
                    .label("Keep editing")
                    .on_click(on_editor(&editor, |e, cx| e.keep_editing(cx))),
            )
            .child(
                Button::new("studio.discard.confirm")
                    .danger()
                    .label("Discard edits")
                    .on_click(on_editor(&discarded, |e, cx| drop(e.confirm_pending(cx)))),
            )
            .when(can_keep, |this| {
                this.child(
                    Button::new("studio.discard.close")
                        .primary()
                        .label("Close and keep edits")
                        .on_click(on_editor(&editor, |e, cx| drop(e.close_and_keep(cx)))),
                )
            });
        dialog
            .w(px(440.))
            .centered()
            .close_button(false)
            .overlay_closable(false)
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("studio.discard.title", title.clone(), 1).font_headline())
                    .child(Label::new(message).id("studio.discard.message")),
            )
            .footer(footer)
            .on_cancel(move |_, _, cx| {
                escaped.update(cx, |e, cx| e.keep_editing(cx));
                false
            })
            .on_ok(|_, _, _| false)
    })
}

impl Render for ResumeStudioWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status(cx);
        v_flex()
            .id(SharedString::from(format!("studio.editor:{}", self.key)))
            .size_full()
            .font_body()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.top_bar(cx))
            .child(divider(cx))
            .children(status)
            .child(
                div().flex_1().min_h_0().w_full().child(
                    h_resizable("studio.split")
                        .child(
                            resizable_panel()
                                .size(px(620.))
                                .size_range(px(380.)..px(2000.))
                                .child(self.outline.clone()),
                        )
                        .child(
                            resizable_panel()
                                .size(px(700.))
                                .size_range(px(380.)..px(3000.))
                                .child(self.right_pane.clone()),
                        ),
                ),
            )
            .child(divider(cx))
            .child(self.file_bar.clone())
    }
}

// MARK: - Top bar

impl ResumeStudioWindow {
    fn top_bar(&self, cx: &App) -> impl IntoElement + use<> {
        let e = self.editor.read(cx);
        let command = |id: &'static str,
                       icon: IconName,
                       label: &'static str,
                       blocked: Option<String>,
                       help: &str| {
            Button::new(id)
                .outline()
                .small()
                .icon(icon)
                .label(label)
                .disabled(blocked.is_some())
                .tooltip(blocked.unwrap_or_else(|| help.to_owned()))
        };
        let is_stoppable = matches!(e.step(), Some(Step::Previewing | Step::Fitting { .. }));
        let use_label = if matches!(e.use_action(), ResumeUseAction::InUse { .. }) {
            "In use"
        } else {
            "Use for this job"
        };
        let redraft_help = format!(
            "Ask {} to pick again from this version: the whole page or one part of it, with sections kept and a one-line \
             instruction. The cost is shown first; nothing is spent until you confirm.",
            words::MODEL_NAME
        );
        let base_known = e.pool().is_some_and(|p| p.base.is_some());
        v_flex()
            .id("studio.toolbar")
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .px(px(14.))
            .py(px(10.))
            .child(h_flex().w_full().items_start().gap_2().child(self.version_picker(cx)).child(self.chips(cx)))
            .child(
                wrap_layout(8.)
                    .child(
                        command(
                            "studio.preview",
                            IconName::Eye,
                            "Preview",
                            e.preview_blocked_reason(cx),
                            "Draw your draft as a page to look at. Nothing is saved and the layout is not measured.",
                        )
                        .on_click(on_editor(&self.editor, |e, cx| drop(e.preview(cx)))),
                    )
                    .child(
                        command(
                            "studio.fit",
                            IconName::FoldVertical,
                            "Fit",
                            e.fit_blocked_reason(cx),
                            "Fit the page in Chrome and save it as a new version. No model, nothing is spent.",
                        )
                        .on_click(on_editor(&self.editor, |e, cx| drop(e.fit(cx)))),
                    )
                    .child(
                        command(
                            "studio.use",
                            IconName::CircleCheck,
                            use_label,
                            e.use_blocked_reason(cx),
                            "Check this version afresh, then save it for the browsers under this job's addresses.",
                        )
                        .on_click(on_editor(&self.editor, |e, cx| e.r#use(cx))),
                    )
                    .child(
                        command(
                            "studio.redraft",
                            IconName::RefreshCw,
                            "Redraft…",
                            e.redraft_blocked_reason(cx),
                            &redraft_help,
                        )
                        .on_click(on_editor(&self.editor, |e, cx| e.open_redraft(cx))),
                    )
                    .when(e.can_revalidate(cx), |this| {
                        this.child(
                            plain_button(
                                "studio.revalidate",
                                "Revalidate",
                                "Drop what your knowledge base no longer vouches for and rebuild the page. No model, \
                                 nothing is spent.",
                            )
                            .on_click(on_editor(&self.editor, |e, cx| e.revalidate(cx))),
                        )
                    })
                    .when(is_stoppable, |this| {
                        this.child(
                            plain_button("studio.stop", "Stop", "Stop. Your draft is kept.")
                                .disabled(e.step() == Some(Step::Fitting { cancelling: true }))
                                .on_click(on_editor(&self.editor, |e, cx| e.stop(cx))),
                        )
                    })
                    .child(
                        plain_button(
                            "studio.reset",
                            "Reset to base",
                            if base_known {
                                "Start over from your base selection."
                            } else {
                                "Your base selection is not known: the knowledge base could not be checked."
                            },
                        )
                        .disabled(e.reset_blocked_reason().is_some())
                        .on_click(on_editor(&self.editor, |e, cx| e.request_reset(cx))),
                    )
                    .child(
                        AccessibleIconButton::new("studio.refresh", "Refresh", IconName::RotateCw)
                            .help(
                                "Ask Vani again: the versions, the knowledge base check and the posting's keywords. Your \
                                 draft is kept.",
                            )
                            .disabled(e.refresh_blocked_reason().is_some())
                            .on_click(on_editor(&self.editor, |e, cx| {
                                drop(e.reload(e.shown_version(), true, e.is_dirty(), cx));
                            })),
                    ),
            )
    }

    fn version_picker(&self, cx: &App) -> AnyElement {
        let e = self.editor.read(cx);
        let versions: Vec<(i64, String)> = e
            .versions()
            .iter()
            .map(|v| (v.version, version_label(v)))
            .collect();
        if versions.is_empty() {
            let said = if *e.loading() == Loading::Loading {
                "Loading…"
            } else {
                "No version yet"
            };
            return Label::new(said)
                .id("studio.versions.none.title")
                .flex_shrink_0()
                .font_headline()
                .text_secondary(cx)
                .into_any_element();
        }
        let shown = e.shown_version();
        let current = versions
            .iter()
            .find(|(v, _)| Some(*v) == shown)
            .map_or_else(String::new, |(_, l)| l.clone());
        let editor = self.editor.clone();
        div()
            .max_w(px(360.))
            .flex_shrink_0()
            .child(
                Button::new("studio.versions")
                    .outline()
                    .small()
                    .dropdown_caret(true)
                    .accessibility_label(format!("Resume version: {current}"))
                    .label(current)
                    .disabled(e.step().is_some())
                    .tooltip("Switch to another saved version. Unsaved edits ask first.")
                    .dropdown_menu(move |menu, _, _| {
                        versions.iter().fold(
                            menu.scrollable(true).max_h(px(420.)),
                            |menu, (version, label)| {
                                let (editor, version) = (editor.clone(), *version);
                                let item = PopupMenuItem::new(label.clone())
                                    .checked(Some(version) == shown);
                                menu.item(item.on_click(move |_, _, cx| {
                                    drop(editor.update(cx, |e, cx| e.request_switch(version, cx)));
                                }))
                            },
                        )
                    }),
            )
            .into_any_element()
    }

    fn chips(&self, cx: &App) -> impl IntoElement + use<> {
        let e = self.editor.read(cx);
        let eligibility = e.eligibility_word().map(|word| {
            let help = [Some(word.long), e.eligibility_detail()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            chip_with_help(
                "studio.chip.eligibility",
                word.short,
                level_tone(word.level),
                help,
                cx,
            )
        });
        let notes = e.version().map_or_else(String::new, |v| v.notes.join("\n"));
        wrap_layout(6.)
            .flex_1()
            .min_h(px(24.))
            .when(e.is_unsaved(), |this| {
                let help = if e.is_kept() {
                    "Fit saves your edits as a new version. Until then they are kept on this computer."
                } else {
                    "Fit saves your edits as a new version."
                };
                this.child(chip_with_help("studio.chip.unsaved", "Unsaved edits", SemanticTone::Warning, help, cx))
            })
            .children(e.source_word().map(|s| chip(s, SemanticTone::Neutral, cx)))
            .children(e.pages_word().map(|s| chip(s, SemanticTone::Neutral, cx)))
            .children(e.fit_word().map(|w| chip_with_help("studio.chip.fit", w.short, level_tone(w.level), w.long, cx)))
            .children(eligibility)
            .children(e.cost_word().map(|cost| {
                let help = "What the model turns that made this version charged. Unknown is never shown as $0.";
                chip_with_help("studio.chip.cost", cost, SemanticTone::Neutral, help, cx)
            }))
            .children(e.note_line().map(|line| {
                div()
                    .id("studio.chip.note")
                    .min_w_0()
                    .tooltip(move |window, cx| help_tooltip(notes.clone(), window, cx))
                    .child(note(line, cx))
            }))
    }
}

fn version_label(v: &ResumeVersion) -> String {
    let mut parts = vec![
        format!("v{}", v.version),
        words::source(Some(&v.source)),
        words::pages_phrase(v.pages),
    ];
    if v.current {
        parts.push("current".into());
    }
    if v.used {
        parts.push("in use".into());
    }
    parts.join(" · ")
}

// MARK: - What is happening

impl ResumeStudioWindow {
    /// Nothing when there is nothing to say.
    fn status(&self, cx: &App) -> Option<AnyElement> {
        let e = self.editor.read(cx);
        let mut said: Vec<AnyElement> = Vec::new();
        if let Loading::Failed(f) = e.loading() {
            said.extend(self.failure(f, true, cx));
        }
        if let Some(step) = e.step() {
            said.push(step_line(step, cx).into_any_element());
        }
        if ResumePhaseView::is_shown(&self.key, e.resume(), cx)
            && let Some(job) = e.job(cx)
        {
            said.push(ResumePhaseView::new(job, e.resume().clone()).into_any_element());
        }
        if let Some(failure) = e.failure()
            && (*e.loading() == Loading::Loaded || e.shown().is_some())
        {
            said.extend(self.failure(failure, false, cx));
        }
        if let Some(notice) = e.notice() {
            let line = line(
                IconName::FileCheck,
                SemanticTone::Healthy,
                notice.to_owned(),
                cx,
            );
            said.push(
                group("studio.notice")
                    .font_callout()
                    .child(line)
                    .into_any_element(),
            );
        }
        said.extend(e.warnings().into_iter().map(|w| {
            toned_line(IconName::TriangleAlert, SemanticTone::Warning, w, cx)
                .font_callout()
                .into_any_element()
        }));
        if let Some(edit_note) = e.edit_note() {
            let line =
                toned_note(edit_note.to_owned(), SemanticTone::Warning, cx).id("studio.editNote");
            said.push(line.into_any_element());
        }
        (!said.is_empty()).then(|| {
            // In a small window the page keeps most of the height, and what is said scrolls.
            div()
                .id("studio.status")
                .test_support()
                .w_full()
                .flex_shrink_0()
                .max_h(relative(0.32))
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .px(px(14.))
                        .py_2()
                        .children(said),
                )
                .into_any_element()
        })
    }

    fn failure(&self, failure: &ResumeFailure, retry: bool, cx: &App) -> Option<AnyElement> {
        let text = words::failure(failure, None)?;
        let button = if retry {
            plain_button("studio.error.retry", "Try again", "")
                .on_click(on_editor(&self.editor, |e, cx| drop(e.open(cx))))
        } else {
            plain_button("studio.error.dismiss", "Dismiss", "")
                .on_click(on_editor(&self.editor, |e, cx| e.dismiss_failure(cx)))
        };
        Some(
            group("studio.error")
                .gap_1()
                .child(warning_line(text.message, cx))
                .children(
                    text.cost_note
                        .map(|cost| Label::new(cost).min_w_0().font_caption()),
                )
                .child(h_flex().child(button))
                .into_any_element(),
        )
    }
}

fn step_line(step: Step, cx: &App) -> impl IntoElement + use<> {
    let minutes = ResumeStudioClientTimeouts::STANDARD.render_fit.as_secs() / 60;
    let fit_detail =
        format!("This can take up to {minutes} minutes. Your draft is kept if you stop.");
    let (title, detail) = match step {
        Step::Loading => (
            "Asking Vani about this job's resumes…",
            "This checks every version against your knowledge base and can take up to a minute.",
        ),
        Step::Previewing => (
            "Drawing your draft…",
            "Nothing is saved and nothing is spent.",
        ),
        Step::Fitting { cancelling: true } => ("Stopping…", &*fit_detail),
        Step::Fitting { cancelling: false } => ("Fitting the page in Chrome…", &*fit_detail),
    };
    group("studio.progress").child(progress_line(title, detail, cx))
}

// MARK: - Outline

/// What a dragged bullet group carries: where it came from and its position, so a drop on another place is ignored.
#[derive(Clone)]
struct DraggedGroup {
    place: Place,
    index: usize,
    text: SharedString,
}

/// What is under the pointer while a group is dragged.
struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(320.))
            .px_2()
            .py_1()
            .rounded(px(6.))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().drag_border)
            .shadow_md()
            .font_callout()
            .child(
                Label::new(self.0.clone())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
    }
}

type OverrideKey = (String, ResumeOverrideField);

struct OverrideInput {
    input: Entity<InputState>,
    /// What the draft held when the field was last brought in step with it.
    known: String,
    _typed: Subscription,
}

pub struct ResumeOutline {
    editor: Entity<ResumeStudioEditor>,
    /// The entries whose override fields were opened. One with an override shows them anyway.
    overrides_open: HashSet<String>,
    swap_open: Option<Place>,
    /// The offered bullet whose "Replace…" choices are open.
    replacing: Option<String>,
    me: WeakEntity<Self>,
    inputs: HashMap<OverrideKey, OverrideInput>,
    scroll: ScrollHandle,
    tick: u64,
    /// A coverage hit was clicked: its row is brought into view once it is laid out.
    scroll_to_selected: Rc<Cell<bool>>,
    _editor: Subscription,
}

impl ResumeOutline {
    pub fn new(editor: Entity<ResumeStudioEditor>, cx: &mut Context<Self>) -> Self {
        let observed = cx.observe(&editor, |this: &mut Self, editor, cx| {
            let tick = editor.read(cx).selection_tick();
            if std::mem::replace(&mut this.tick, tick) != tick {
                this.scroll_to_selected.set(true);
            }
            cx.notify();
        });
        Self {
            tick: editor.read(cx).selection_tick(),
            editor,
            overrides_open: HashSet::new(),
            swap_open: None,
            replacing: None,
            me: cx.weak_entity(),
            inputs: HashMap::new(),
            scroll: ScrollHandle::new(),
            scroll_to_selected: Rc::new(Cell::new(false)),
            _editor: observed,
        }
    }

    fn issues(&self, target: &IssueTarget, cx: &App) -> Vec<AnyElement> {
        issue_lines(&self.editor.read(cx).issues_for(target), cx)
    }

    fn section(
        &mut self,
        section: &ResumeDraftSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let e = self.editor.read(cx);
        let title = &section.title;
        let id = |what: &str| SharedString::from(format!("studio.section.{what}.{title}"));
        let place = Place::Summary(title.clone());
        let reorder = e.is_reorderable(title).then(|| {
            let (up, down) = (e.can_move_section(title, -1), e.can_move_section(title, 1));
            let (raised, lowered) = (title.clone(), title.clone());
            reorder_pair(
                id("move"),
                &format!("{title} section"),
                (up, down),
                e.can_edit(),
                (
                    if up {
                        "Move this section up among the project sections."
                    } else {
                        "This section is already first among the reorderable sections."
                    },
                    if down {
                        "Move this section down among the project sections."
                    } else {
                        "This section is already last among the reorderable sections."
                    },
                ),
                on_editor(&self.editor, move |e, cx| e.move_section(&raised, -1, cx)),
                on_editor(&self.editor, move |e, cx| e.move_section(&lowered, 1, cx)),
            )
        });
        let add = match section.kind {
            ResumeDraftKind::Entries => self.add_entry_menu(title, cx).into_any_element(),
            ResumeDraftKind::Bullets => self
                .swap_button(&place, "Add bullet", cx)
                .into_any_element(),
        };
        let issues = self.issues(&IssueTarget::Section(title.clone()), cx);
        let content: Vec<AnyElement> = match section.kind {
            ResumeDraftKind::Bullets => {
                vec![self.groups(&place, &section.bullets, cx).into_any_element()]
            }
            ResumeDraftKind::Entries => section
                .entries
                .iter()
                .map(|entry| self.entry(entry, window, cx).into_any_element())
                .collect(),
        };
        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.))
                            .child(
                                heading(id("title"), title.clone(), 2)
                                    .min_w_0()
                                    .font_headline()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .when(section.is_empty(), |this| {
                                this.child(
                                    note("not on the page", cx)
                                        .flex_shrink_0()
                                        .whitespace_nowrap(),
                                )
                            }),
                    )
                    .children(reorder)
                    .child(add),
            )
            .children(issues)
            .children(content)
            .into_any_element()
    }

    fn add_entry_menu(&self, section: &str, cx: &App) -> impl IntoElement + use<> {
        let e = self.editor.read(cx);
        let addable: Vec<(String, String)> = e
            .addable_entries(section)
            .into_iter()
            .map(|entry| {
                let parts: Vec<&str> = [&*entry.title, &*entry.org]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect();
                (parts.join(" · "), entry.id.clone())
            })
            .collect();
        let help = if addable.is_empty() {
            "Every entry your knowledge base offers for this section is on the page already."
        } else {
            "Put another entry from your knowledge base in this section."
        };
        let (editor, section) = (self.editor.clone(), section.to_owned());
        Button::new(SharedString::from(format!("studio.addEntry.{section}")))
            .ghost()
            .small()
            .dropdown_caret(true)
            .label("Add entry")
            .disabled(addable.is_empty() || !e.can_edit())
            .tooltip(help)
            .dropdown_menu(move |menu, _, _| {
                addable.iter().fold(
                    menu.scrollable(true).max_h(px(320.)),
                    |menu, (label, id)| {
                        let (editor, id, section) = (editor.clone(), id.clone(), section.clone());
                        menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| {
                            editor.update(cx, |e, cx| e.add_entry(&id, &section, cx));
                        }))
                    },
                )
            })
    }

    fn entry(
        &mut self,
        entry: &ResumeDraftEntryRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let e = self.editor.read(cx);
        let id = &entry.id;
        let named = |what: &str| SharedString::from(format!("studio.{what}.{id}"));
        let pool = e.pool().and_then(|p| p.entry(id));
        let said = |own: &str, known: Option<&str>| {
            if own.is_empty() {
                known.unwrap_or_default().to_owned()
            } else {
                own.to_owned()
            }
        };
        let title = said(&entry.overrides.title, Some(pool.map_or(id, |p| &p.title)));
        let sub: Vec<String> = [
            said(&entry.overrides.org, pool.map(|p| &*p.org)),
            said(&entry.overrides.dates, pool.map(|p| &*p.dates)),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        let issues = e.issues_for(&IssueTarget::Entry(id.clone()));
        let is_blocked = issues.iter().any(|i| i.blocking);
        let shows_overrides = self.overrides_open.contains(id) || !entry.overrides.is_empty();
        let (up, down) = (e.can_move_entry(id, -1), e.can_move_entry(id, 1));
        let can_edit = e.can_edit();
        let place = Place::Entry(id.clone());
        let (raised, lowered, removed, toggled) = (id.clone(), id.clone(), id.clone(), id.clone());
        let override_label = format!("Override {title} fields");
        let controls = h_flex()
            .flex_shrink_0()
            .gap(px(2.))
            .child(self.swap_button(&place, "Swap", cx))
            .child(
                AccessibleIconButton::new(named("overrides"), override_label, IconName::SlidersHorizontal)
                    .help("Override this entry's title, organization, stack, lead line or dates for this resume.")
                    .expanded(shows_overrides)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.overrides_open.remove(&toggled) {
                            this.overrides_open.insert(toggled.clone());
                        }
                        cx.notify();
                    })),
            )
            .child(reorder_pair(
                named("entry.move"),
                &title,
                (up, down),
                can_edit,
                (
                    if up { "Move this entry up." } else { "This entry is already first in this section." },
                    if down { "Move this entry down." } else { "This entry is already last in this section." },
                ),
                on_editor(&self.editor, move |e, cx| e.move_entry(&raised, -1, cx)),
                on_editor(&self.editor, move |e, cx| e.move_entry(&lowered, 1, cx)),
            ))
            .child(
                AccessibleIconButton::new(named("entry.remove"), format!("Remove {title}"), IconName::CircleX)
                    .help("Take this entry off the page.")
                    .disabled(!can_edit)
                    .on_click(on_editor(&self.editor, move |e, cx| e.remove_entry(&removed, cx))),
            );
        let header = h_flex()
            .w_full()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        heading(named("entry.title"), title, 3)
                            .font_subheadline()
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .when(!sub.is_empty(), |this| {
                        this.child(
                            note(sub.join(" · "), cx)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                    }),
            )
            .when(is_blocked, |this| {
                this.child(
                    AccessibleStatusBadge::new(
                        named("entry.blocking"),
                        "Blocking",
                        AccessibleStatusTone::Error,
                    )
                    .icon(IconName::CircleAlert),
                )
            })
            .child(controls);
        let overrides = shows_overrides.then(|| {
            self.overrides(entry, can_edit, window, cx)
                .into_any_element()
        });
        let groups = self.groups(&place, &entry.bullets, cx);
        group(named("entry"))
            .gap(px(6.))
            .card_style_with(10., 8., cx)
            .when(is_blocked, |this| {
                this.border_2()
                    .border_color(AccessibleStatusTone::Error.border_color(cx))
            })
            .child(header)
            .children(issue_lines(&issues, cx))
            .children(overrides)
            .child(groups)
    }

    // MARK: Overrides

    fn overrides(
        &mut self,
        entry: &ResumeDraftEntryRow,
        can_edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let fields: Vec<AnyElement> = ResumeOverrideField::ALL_CASES
            .into_iter()
            .map(|field| {
                let input = self.input(entry, field, window, cx);
                let target = IssueTarget::Override {
                    entry: entry.id.clone(),
                    field,
                };
                let id = SharedString::from(format!(
                    "studio.override.{}.{}",
                    entry.id,
                    field.raw_value()
                ));
                v_flex()
                    .w_full()
                    .gap(px(1.))
                    .child(
                        AccessibleLabeledField::new(field.label(), &input)
                            .axis(FieldAxis::Horizontal(Some(90.)))
                            .field_identifier(id)
                            .disabled(!can_edit),
                    )
                    .children(self.issues(&target, cx))
                    .into_any_element()
            })
            .collect();
        v_flex().w_full().gap_1().children(fields).child(
            Label::new("An empty field keeps what your knowledge base says. A lead of - leaves the lead line out.")
                .min_w_0()
                .font_caption2()
                .text_secondary(cx),
        )
    }

    /// The field's text. It follows the draft, which a switch, a reset or a reload replaces.
    fn input(
        &mut self,
        entry: &ResumeDraftEntryRow,
        field: ResumeOverrideField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let key = (entry.id.clone(), field);
        let value = entry.overrides.get(field);
        if let Some(kept) = self.inputs.get_mut(&key) {
            let input = kept.input.clone();
            // Only when the draft changed: what is being typed may not be in it yet.
            if kept.known != value {
                kept.known = value.to_owned();
                if input.read(cx).value() != value {
                    input.update(cx, |input, cx| {
                        input.set_value(value.to_owned(), window, cx)
                    });
                }
            }
            return input;
        }
        let pool = self.editor.read(cx).pool().and_then(|p| p.entry(&entry.id));
        let prompt = match field {
            ResumeOverrideField::Title => pool.map(|p| p.title.clone()),
            ResumeOverrideField::Org => pool.map(|p| p.org.clone()),
            ResumeOverrideField::Dates => pool.map(|p| p.dates.clone()),
            ResumeOverrideField::Stack | ResumeOverrideField::Lead => None,
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(prompt.unwrap_or_default())
                .default_value(value.to_owned())
        });
        let typed = cx.subscribe(&input, {
            let id = entry.id.clone();
            move |this: &mut Self, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.editor.update(cx, |e, cx| {
                        // The draft's own text put in the field is no edit of the owner's.
                        let known = e
                            .draft()
                            .and_then(|d| d.entry(&id))
                            .map(|row| row.overrides.get(field));
                        if known.is_some_and(|known| known != text) {
                            e.set_override(field, &text, &id, cx);
                        }
                    });
                }
            }
        });
        let known = value.to_owned();
        self.inputs.insert(
            key,
            OverrideInput {
                input: input.clone(),
                known,
                _typed: typed,
            },
        );
        input
    }

    // MARK: Bullets

    fn groups(
        &mut self,
        place: &Place,
        rows: &[ResumeDraftBulletRow],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let none = HashMap::new();
        let groups = ResumeDraft::groups(
            rows,
            self.editor.read(cx).pool().map_or(&none, |p| &p.follows),
        );
        let count = groups.len();
        v_flex().w_full().gap_1().children(
            groups
                .into_iter()
                .enumerate()
                .map(|(index, range)| self.group(place, rows, index, count, range, cx)),
        )
    }

    /// A bullet with the ones that continue it: they move and switch together.
    fn group(
        &self,
        place: &Place,
        rows: &[ResumeDraftBulletRow],
        index: usize,
        count: usize,
        range: Range<usize>,
        cx: &App,
    ) -> AnyElement {
        let e = self.editor.read(cx);
        let can_edit = e.can_edit();
        let (up, down) = (index > 0, index + 1 < count);
        let id = SharedString::from(format!("studio.group.{}.{index}", place_name(place)));
        let help = if range.len() > 1 {
            "Drag or use the move buttons to reorder. The bullets that continue this one move with it."
        } else {
            "Drag or use the move buttons to reorder within this entry."
        };
        let moves = |to: usize| {
            let place = place.clone();
            on_editor(&self.editor, move |e, cx| {
                e.move_group(&place, index, to, cx)
            })
        };
        let first = rows
            .get(range.start)
            .map(|row| row.id.as_str())
            .unwrap_or_default();
        let text = e
            .pool()
            .and_then(|p| p.bullet(first, place))
            .map_or(first, |b| &b.text);
        let dragged = DraggedGroup {
            place: place.clone(),
            index,
            text: text.to_owned().into(),
        };
        let (can_place, dropped_place) = (place.clone(), place.clone());
        let dropped = self.editor.clone();
        let hover = SemanticTone::Accent.surface_fill(cx);
        let (menu_editor, menu_place) = (self.editor.clone(), place.clone());
        h_flex()
            .id(id.clone())
            .test_support()
            .role(gpui_kit::Role::Group)
            .w_full()
            .items_start()
            .gap_2()
            .py(px(2.))
            .rounded(px(5.))
            .tooltip(move |window, cx| help_tooltip(help, window, cx))
            .when(can_edit, |this| {
                this.on_drag(dragged, |dragged, _, _, cx| {
                    let text = dragged.text.clone();
                    cx.new(|_| DragPreview(text))
                })
            })
            .can_drop(move |value, _, _| {
                value
                    .downcast_ref::<DraggedGroup>()
                    .is_some_and(|d| d.place == can_place && d.index != index)
            })
            .drag_over::<DraggedGroup>(move |style, _, _, _| style.bg(hover))
            .on_drop(move |dragged: &DraggedGroup, _, cx| {
                let to = if dragged.index < index {
                    index + 1
                } else {
                    index
                };
                dropped.update(cx, |e, cx| {
                    e.move_group(&dropped_place, dragged.index, to, cx)
                });
            })
            .child(
                v_flex().flex_1().min_w_0().gap(px(2.)).children(
                    rows[range]
                        .iter()
                        .enumerate()
                        .map(|(offset, row)| self.bullet(place, row, offset > 0, cx)),
                ),
            )
            .child(reorder_pair(
                format!("{id}.move").into(),
                &format!("bullet group {}", index + 1),
                (up, down),
                can_edit,
                (
                    if up {
                        "Move this bullet group up."
                    } else {
                        "This bullet group is already first."
                    },
                    if down {
                        "Move this bullet group down."
                    } else {
                        "This bullet group is already last."
                    },
                ),
                moves(index.saturating_sub(1)),
                moves(index + 2),
            ))
            .context_menu(move |menu, _, _| {
                let item = |label: &'static str, to: usize, enabled: bool| {
                    let (editor, place) = (menu_editor.clone(), menu_place.clone());
                    PopupMenuItem::new(label)
                        .disabled(!enabled)
                        .on_click(move |_, _, cx| {
                            editor.update(cx, |e, cx| e.move_group(&place, index, to, cx));
                        })
                };
                menu.item(item("Move up", index.saturating_sub(1), can_edit && up))
                    .item(item("Move down", index + 2, can_edit && down))
            })
            .into_any_element()
    }

    fn bullet(
        &self,
        place: &Place,
        row: &ResumeDraftBulletRow,
        attached: bool,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let e = self.editor.read(cx);
        let text = e
            .pool()
            .and_then(|p| p.bullet(&row.id, place))
            .map_or(&*row.id, |b| &b.text)
            .to_owned();
        let is_selected = e.selected_bullet() == Some(&*row.id);
        let named = |what: &str| SharedString::from(format!("studio.{what}.{}", row.id));
        let include = {
            let (editor, id, place) = (self.editor.clone(), row.id.clone(), place.clone());
            Checkbox::new(named("bullet.include"))
                .accessibility_label(format!("Include bullet: {text}"))
                .checked(row.included)
                .disabled(!e.can_edit())
                .tooltip(if row.included {
                    "On the page. Uncheck to leave it off (it keeps its place)."
                } else {
                    "Off the page. Check to put it back."
                })
                .on_click(move |on, _, cx| {
                    let on = *on;
                    editor.update(cx, |e, cx| e.set_included(&id, on, &place, cx));
                })
        };
        let lines = e.lines(&row.id).filter(|_| row.included).map(|n| {
            let said = format!("{n} line{}", if n == 1 { "" } else { "s" });
            let help = "How many lines this bullet takes on the fitted page.";
            div()
                .id(named("bullet.lines"))
                .flex_shrink_0()
                .tooltip(move |window, cx| help_tooltip(help, window, cx))
                .child(
                    Label::new(said)
                        .whitespace_nowrap()
                        .font_caption2()
                        .text_secondary(cx),
                )
        });
        let orphan = (row.included && e.orphan_bullets().contains(&row.id)).then(|| {
            let help = "rkb's fit report names this bullet: its last line is a single word. The wording is reviewed \
                        text, so it cannot be reworded here; swap it, or move it, to change the break.";
            div()
                .id(named("orphan"))
                .test_support()
                .tooltip(move |window, cx| help_tooltip(help, window, cx))
                .child(toned_line(IconName::TextAlignStart, SemanticTone::Warning, ORPHAN_WORDS, cx).font_caption())
        });
        let row_view = v_flex()
            .id(named("bullet"))
            .test_support()
            .w_full()
            .gap(px(2.))
            .rounded(px(5.))
            .when(is_selected, |this| {
                this.px_1().bg(SemanticTone::Accent.surface_fill(cx))
            })
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(6.))
                    .when(attached, |this| {
                        let help = "Continues the bullet above: it moves and switches with it.";
                        this.child(
                            div()
                                .id(named("bullet.continues"))
                                .role(gpui_kit::Role::Image)
                                .aria_label("Continues previous bullet")
                                .flex_shrink_0()
                                .mt(px(3.))
                                .tooltip(move |window, cx| help_tooltip(help, window, cx))
                                .child(
                                    Icon::new(IconName::CornerDownRight)
                                        .with_size(px(13.))
                                        .text_color(cx.theme().muted_foreground),
                                ),
                        )
                    })
                    .child(div().flex_shrink_0().mt(px(2.)).child(include))
                    .child(
                        Label::new(text)
                            .flex_1()
                            .min_w_0()
                            .font_callout()
                            .when(!row.included, |this| this.text_secondary(cx).line_through()),
                    )
                    .children(lines),
            )
            .children(orphan)
            .children(self.issues(&IssueTarget::Bullet(row.id.clone()), cx));
        div().w_full().child(row_view).when(is_selected, |this| {
            let (wanted, scroll) = (Rc::clone(&self.scroll_to_selected), self.scroll.clone());
            this.on_prepaint(move |row, window, _| {
                if !wanted.replace(false) {
                    return;
                }
                // The row in the middle of the outline, as far as there is something to scroll.
                let away = scroll.bounds().center().y - row.center().y;
                let to = (scroll.offset().y + away).clamp(-scroll.max_offset().y, px(0.));
                scroll.set_offset(point(scroll.offset().x, to));
                window.on_next_frame(|window, _| window.refresh());
            })
        })
    }

    // MARK: Swap

    /// "Swap" on an entry (or "Add bullet" on the summary): the pool's bullets that are not on the page for this place,
    /// each with the posting's keywords it holds, and a way to put it on the page or in another's place.
    fn swap_button(
        &self,
        place: &Place,
        title: &'static str,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let id = SharedString::from(format!("studio.swap.{}", place_name(place)));
        let can_edit = self.editor.read(cx).can_edit();
        let button = Button::new(id.clone()).ghost().small().label(title).disabled(!can_edit).tooltip(
            "Bullets your knowledge base offers here that are not on the page, with the posting's keywords they hold.",
        );
        let (toggled, shown) = (self.me.clone(), self.me.clone());
        let (asked, place) = (place.clone(), place.clone());
        Popover::new(SharedString::from(format!("{id}.popover")))
            .anchor(Anchor::TopRight)
            .trigger(button)
            .open(can_edit && self.swap_open.as_ref() == Some(&place))
            .on_open_change(move |open, _, cx| {
                let place = open.then(|| asked.clone());
                let _ = toggled.update(cx, |this, cx| this.open_swap(place, cx));
            })
            .content(move |_, _, cx| {
                let choices = shown
                    .upgrade()
                    .map(|this| this.read(cx).swap_choices(&place, cx));
                div().w(px(440.)).max_w_full().children(choices)
            })
    }

    fn open_swap(&mut self, place: Option<Place>, cx: &mut Context<Self>) {
        self.swap_open = place;
        self.replacing = None;
        cx.notify();
    }

    fn swap_choices(&self, place: &Place, cx: &App) -> impl IntoElement + use<> {
        let e = self.editor.read(cx);
        let candidates = e.candidates(place);
        let pool = e.pool();
        // A bullet that continues another moves with it, so it cannot be the one replaced.
        let current: Vec<(String, String)> = e
            .draft()
            .and_then(|d| d.rows(place))
            .unwrap_or_default()
            .iter()
            .filter(|row| row.included && pool.is_some_and(|p| !p.follows.contains_key(&row.id)))
            .map(|row| {
                let text = pool
                    .and_then(|p| p.bullet(&row.id, place))
                    .map_or(&*row.id, |b| &b.text);
                (row.id.clone(), text.chars().take(60).collect())
            })
            .collect();
        let terms = e.keyword_terms();
        let body = if candidates.is_empty() {
            Label::new("Your knowledge base offers nothing else for this place.")
                .id("studio.swap.none")
                .min_w_0()
                .font_callout()
                .text_secondary(cx)
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = candidates
                .iter()
                .map(|(bullet, hits)| {
                    self.candidate(place, bullet, hits, &terms, &current, cx)
                        .into_any_element()
                })
                .collect();
            div()
                .id("studio.swap.scroll")
                .max_h(px(360.))
                .overflow_y_scroll()
                .child(v_flex().w_full().gap(px(10.)).children(rows))
                .into_any_element()
        };
        group("studio.swap")
            .gap_2()
            .child(heading("studio.swap.title", "Not on the page", 2).font_headline())
            .child(body)
    }

    fn candidate(
        &self,
        place: &Place,
        bullet: &ResumePoolBullet,
        hits: &[String],
        terms: &[String],
        current: &[(String, String)],
        cx: &App,
    ) -> impl IntoElement + use<> {
        let id = &bullet.id;
        let named = |what: &str| SharedString::from(format!("studio.swap.{what}.{id}"));
        let is_replacing = self.replacing.as_deref() == Some(id);
        let act = |f: Rc<dyn Fn(&mut ResumeStudioEditor, &mut Context<ResumeStudioEditor>)>| {
            let (editor, me) = (self.editor.clone(), self.me.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                editor.update(cx, |e, cx| f(e, cx));
                let _ = me.update(cx, |this, cx| this.open_swap(None, cx));
            }
        };
        let add = {
            let (id, place) = (id.clone(), place.clone());
            act(Rc::new(move |e, cx| e.add_bullet(&id, &place, cx)))
        };
        let can_replace = bullet.follows.is_none() && !current.is_empty();
        let replace = can_replace.then(|| {
            let (me, id) = (self.me.clone(), id.clone());
            // The choices open under the row: a menu over this popover would count as a click outside it.
            plain_button(
                named("replace"),
                "Replace…",
                "Put it in the place of a bullet that is on the page.",
            )
            .on_click(move |_, _, cx| {
                let id = id.clone();
                let _ = me.update(cx, |this, cx| {
                    this.replacing = (this.replacing.as_deref() != Some(&id)).then_some(id);
                    cx.notify();
                });
            })
        });
        let choices = (can_replace && is_replacing).then(|| {
            v_flex()
                .w_full()
                .gap_1()
                .child(note("In the place of:", cx))
                .children(current.iter().map(|(old, text)| {
                    let (from, to, place) = (old.clone(), id.clone(), place.clone());
                    let swap = act(Rc::new(move |e, cx| e.swap_bullet(&from, &to, &place, cx)));
                    Button::new(SharedString::from(format!(
                        "studio.swap.replace.{id}.{old}"
                    )))
                    .ghost()
                    .small()
                    .w_full()
                    .justify_start()
                    .label(text.clone())
                    .on_click(swap)
                }))
        });
        v_flex()
            .w_full()
            .gap_1()
            .child(highlighted_text(named("text"), &bullet.text, terms, cx))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().min_w_0().when(!hits.is_empty(), |this| {
                        this.child(toned_note(hits.join(", "), SemanticTone::Warning, cx))
                    }))
                    .when(bullet.follows.is_some(), |this| {
                        this.child(
                            Label::new("continues another bullet")
                                .font_caption2()
                                .text_secondary(cx),
                        )
                    })
                    .child(plain_button(named("add"), "Add", "").on_click(add))
                    .children(replace),
            )
            .children(choices)
            .child(divider(cx))
    }
}

impl Render for ResumeOutline {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let e = self.editor.read(cx);
        let content: Vec<AnyElement> = if let Some(draft) = e.draft() {
            let sections = draft.sections.clone();
            self.inputs
                .retain(|(entry, _), _| draft.entry(entry).is_some());
            let mut content = issue_lines(&e.issues_for(&IssueTarget::Page), cx);
            content.extend(
                sections
                    .iter()
                    .map(|section| self.section(section, window, cx)),
            );
            content
        } else if *e.loading() == Loading::Loading {
            vec![
                AccessibleSpinner::new("studio.outline.loading", "Loading resume outline")
                    .into_any_element(),
            ]
        } else {
            let said = e
                .edit_blocked_reason()
                .unwrap_or_else(|| "There is nothing to edit yet.".into());
            vec![
                Label::new(said)
                    .id("studio.outline.none")
                    .min_w_0()
                    .font_callout()
                    .text_secondary(cx)
                    .into_any_element(),
            ]
        };
        div()
            .id("studio.outline.scroll")
            .size_full()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .vertical_scrollbar(&self.scroll)
            .bg(cx.theme().background)
            .child(
                group("studio.outline")
                    .gap(px(14.))
                    .p(px(14.))
                    .children(content),
            )
    }
}

fn issue_lines(issues: &[ResumeDraftIssue], cx: &App) -> Vec<AnyElement> {
    let draw = |(ix, issue): (usize, &ResumeDraftIssue)| {
        let (icon, tone) = if issue.blocking {
            (IconName::CircleAlert, SemanticTone::Problem)
        } else {
            (IconName::Info, SemanticTone::Warning)
        };
        group(("studio.issue", ix))
            .font_caption()
            .child(toned_line(icon, tone, issue.message.clone(), cx))
            .into_any_element()
    };
    issues.iter().enumerate().map(draw).collect()
}

/// A bullet's text with the posting's keywords it contains set apart.
fn highlighted_text(
    id: SharedString,
    text: &str,
    terms: &[String],
    cx: &App,
) -> impl IntoElement + use<> {
    let style = HighlightStyle {
        color: Some(SemanticTone::Warning.foreground(cx)),
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    let (mut at, mut runs) = (0, Vec::new());
    for (run, hit) in resume_edit::segments(text, terms) {
        let end = at + run.len();
        if hit {
            runs.push((at..end, style));
        }
        at = end;
    }
    div()
        .id(id)
        .test_support()
        .role(gpui_kit::Role::Paragraph)
        .aria_label(SharedString::from(text.to_owned()))
        .w_full()
        .min_w_0()
        .font_callout()
        .child(StyledText::new(text.to_owned()).with_highlights(runs))
}

/// The move buttons of a row, each saying why it is greyed out.
fn reorder_pair(
    id: SharedString,
    item: &str,
    (up, down): (bool, bool),
    can_edit: bool,
    (up_help, down_help): (&'static str, &'static str),
    on_up: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    on_down: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> ReorderControlPair {
    ReorderControlPair::new(id, item.to_owned(), up, down, on_up, on_down)
        .enabled(can_edit)
        .helps(up_help, down_help)
}

/// A name for a place in element ids.
fn place_name(place: &Place) -> String {
    match place {
        Place::Summary(title) => format!("summary:{title}"),
        Place::Entry(id) => id.clone(),
    }
}

// MARK: - Preview

/// What the page on screen is: an unfitted drawing with its checks, or a version as fitted.
pub(crate) fn preview_banner(editor: &Entity<ResumeStudioEditor>, cx: &App) -> Option<AnyElement> {
    let e = editor.read(cx);
    if let Some(html) = e.html() {
        let (lint, figures) = (
            words::lint(Some(&html.checks.lint)),
            words::figures(Some(&html.checks.figures)),
        );
        let saved = e.pdf().map(|_| {
            let label = format!("Show v{} as saved", e.shown_version().unwrap_or(0));
            plain_button("studio.showSaved", label, "")
                .on_click(on_editor(editor, |e, cx| e.show_saved(cx)))
        });
        return Some(
            group("studio.unfitted")
                .flex_shrink_0()
                .gap_1()
                .p(px(10.))
                .semantic_surface(SemanticTone::Warning, false, cx)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            toned_line(
                                IconName::TriangleAlert,
                                SemanticTone::Warning,
                                "Layout not fitted — Fit to check pages",
                                cx,
                            )
                            .flex_1()
                            .font_callout()
                            .font_weight(FontWeight::SEMIBOLD),
                        )
                        .children(saved),
                )
                .child(
                    wrap_layout(6.)
                        .child(chip_with_help("studio.lint", lint.short, level_tone(lint.level), lint.long, cx))
                        .child(chip_with_help("studio.figures", figures.short, level_tone(figures.level), figures.long, cx))
                        .children(html.notes.iter().map(|n| note(n.clone(), cx))),
                )
                .child(note(
                    "This is how rkb draws the page on screen. The page count and the line breaks are not measured until \
                     you Fit.",
                    cx,
                ))
                .into_any_element(),
        );
    }
    let pdf = e.pdf()?;
    Some(
        wrap_layout(8.)
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .py(px(6.))
            .child(note(format!("v{} as fitted", pdf.version), cx).id("studio.fitted"))
            .when(e.is_unsaved(), |this| {
                let said = "Your edits are not drawn here. Preview shows them; Fit saves them.";
                this.child(toned_note(said, SemanticTone::Warning, cx))
            })
            .into_any_element(),
    )
}

// MARK: - Files

pub struct ResumeStudioFileBar {
    editor: Entity<ResumeStudioEditor>,
    message: Option<String>,
    working: bool,
    save_panel: SavePanel,
    _editor: Subscription,
}

impl ResumeStudioFileBar {
    pub fn new(editor: Entity<ResumeStudioEditor>, cx: &mut Context<Self>) -> Self {
        let observed = cx.observe(&editor, |_, _, cx| cx.notify());
        Self {
            editor,
            message: None,
            working: false,
            save_panel: external::save_panel(),
            _editor: observed,
        }
    }

    fn finish(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        self.working = false;
        self.message = message;
        cx.notify();
    }

    fn begin(&mut self, cx: &mut Context<Self>) {
        self.working = true;
        self.message = None;
        cx.notify();
    }

    fn save_as(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.working {
            return Completion::ready(());
        }
        self.begin(cx);
        let name = self.editor.read(cx).suggested_file_name(cx);
        let bytes = self.editor.update(cx, |e, cx| e.pdf_bytes(cx));
        let panel = Rc::clone(&self.save_panel);
        run(cx, async move |this, cx| {
            let message = match bytes.await {
                Err(f) => Some(f.text().to_owned()),
                Ok(data) => match cx.update(|cx| panel(&name, cx)).await {
                    None => None,
                    Some(path) => {
                        let written = cx.update(|cx| {
                            blocking(cx, move || atomic_write(&data, &path, "the PDF"))
                        });
                        written
                            .await
                            .err()
                            .map(|e| format!("The PDF could not be saved: {e}"))
                    }
                },
            };
            let _ = this.update(cx, |this, cx| this.finish(message, cx));
        })
    }

    fn reveal(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        cx.notify();
        let Some(path) = self.editor.read(cx).pdf_path() else {
            return;
        };
        external::reveal(&[path], cx);
    }

    fn open_outside(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.working {
            return Completion::ready(());
        }
        self.begin(cx);
        let copy = self.editor.update(cx, |e, cx| e.preview_copy(cx));
        run(cx, async move |this, cx| {
            let message = match copy.await {
                Err(f) => Some(f.text().to_owned()),
                Ok(path) => {
                    cx.update(|cx| external::open_file(&path, cx));
                    None
                }
            };
            let _ = this.update(cx, |this, cx| this.finish(message, cx));
        })
    }
}

impl Render for ResumeStudioFileBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let e = self.editor.read(cx);
        let (has_pdf, has_path) = (e.has_pdf(), e.pdf_path().is_some());
        let none = "This version has no PDF: Fit it first.";
        let (reveal, reveal_help, open, open_help) = if cfg!(target_os = "macos") {
            (
                "Reveal in Finder",
                "Show this version's PDF in Finder.",
                "Open in Preview",
                "Open a copy of this version's PDF in Preview.",
            )
        } else {
            (
                "Show in folder",
                "Show this version's PDF in its folder.",
                "Open PDF",
                "Open a copy of this version's PDF in your PDF viewer.",
            )
        };
        wrap_layout(10.)
            .w_full()
            .flex_shrink_0()
            .px(px(14.))
            .py_2()
            .child(
                plain_button(
                    "studio.saveAs",
                    "Save PDF As…",
                    if has_pdf {
                        "Save a copy of this version's PDF where you choose."
                    } else {
                        none
                    },
                )
                .icon(IconName::Download)
                .disabled(!has_pdf || self.working)
                .on_click(cx.listener(|this, _, _, cx| drop(this.save_as(cx)))),
            )
            .child(
                plain_button(
                    "studio.reveal",
                    reveal,
                    if has_path {
                        reveal_help
                    } else {
                        "This version has no PDF on disk."
                    },
                )
                .icon(IconName::Folder)
                .disabled(!has_path)
                .on_click(cx.listener(|this, _, _, cx| this.reveal(cx))),
            )
            .child(
                plain_button(
                    "studio.openPreview",
                    open,
                    if has_pdf { open_help } else { none },
                )
                .icon(IconName::FileText)
                .disabled(!has_pdf || self.working)
                .on_click(cx.listener(|this, _, _, cx| drop(this.open_outside(cx)))),
            )
            .children(self.message.clone().map(|m| {
                toned_note(m, SemanticTone::Warning, cx)
                    .id("studio.files.message")
                    .line_clamp(2)
            }))
    }
}

#[cfg(test)]
mod tests;
