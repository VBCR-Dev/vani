//! The answer bank as a table: search it, edit, add, draft, merge duplicates, delete.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectionKey;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, ElementExt as _, Icon, Sizable as _, Size, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, SharedString, Styled as _, WeakEntity, Window, div, px,
    relative,
};
use vani_kit::bank::{Answer, Sensitivity};
use vani_kit::classifier;

use crate::AppModels;
use crate::accessibility_controls::heading;
use crate::app_model::AppModel;
use crate::draft_sheet::DraftSheet;
use crate::duplicates_sheet::DuplicatesSheet;
use crate::model_work::{Action, run_app};
use crate::responsive_layout::{open_sheet, wrap_layout};
use crate::settings_view::form::{counted, empty_state, text_input};
use crate::vani_chrome::{SemanticTone, TextStyles as _};

mod sheets;
pub use sheets::{AddAnswerSheet, AnswerEditor};

/// Said in place of a self-identification answer.
pub(crate) const HIDDEN_ANSWER: &str = "•••••• self-identification";

pub struct AnswersView {
    app: Entity<AppModel>,
    query: String,
    search: Entity<InputState>,
    table: Entity<TableState<AnswersTable>>,
}

impl AnswersView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = cx.global::<AppModels>().app.clone();
        let search = text_input(
            "",
            "Search questions and answers",
            window,
            cx,
            |this, text, cx| {
                this.query = text;
                this.refresh(cx);
            },
        );
        let delegate = AnswersTable {
            rows: Vec::new(),
            keys: Vec::new(),
            width: px(900.),
            view: cx.weak_entity(),
        };
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .multiple(true)
                .sortable(false)
                .col_movable(false)
                .col_selectable(false)
        });
        cx.observe(&app, |this, _, cx| this.refresh(cx)).detach();
        // The buttons follow the selection.
        cx.observe(&table, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &table,
            window,
            |this, table, event: &TableEvent, window, cx| {
                if let TableEvent::DoubleClickedRow(row) = event {
                    let answer = table.read(cx).delegate().rows.get(*row).cloned();
                    this.edit(answer, window, cx);
                }
            },
        )
        .detach();
        let mut this = Self {
            app,
            query: String::new(),
            search,
            table,
        };
        this.refresh(cx);
        this
    }

    /// Shows the bank as it is now, through the search.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let rows = matching(self.app.read(cx).answers(), &self.query);
        self.table.update(cx, |table, cx| {
            if table.delegate().rows != rows {
                let delegate = table.delegate_mut();
                delegate.keys = rows
                    .iter()
                    .map(|a| SharedString::from(a.key.clone()))
                    .collect();
                delegate.rows = rows;
                table.refresh(cx);
            }
        });
        cx.notify();
    }

    fn selection(&self, cx: &App) -> HashSet<String> {
        let table = self.table.read(cx);
        table
            .selected_rows(cx)
            .into_iter()
            .filter_map(|ix| Some(table.delegate().rows.get(ix)?.key.clone()))
            .collect()
    }

    fn edit(&mut self, answer: Option<Answer>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(answer) = answer else { return };
        let sheet = cx.new(|cx| AnswerEditor::new(answer, window, cx));
        open_sheet(&sheet, window, cx);
    }

    fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let table = self.table.read(cx);
        let answer = table
            .selected_row()
            .and_then(|ix| table.delegate().rows.get(ix))
            .cloned();
        self.edit(answer, window, cx);
    }

    /// Asks, then deletes these answers.
    fn confirm_delete(&mut self, keys: HashSet<String>, cx: &mut Context<Self>) {
        if keys.is_empty() || self.app.read(cx).store_error().is_some() {
            return;
        }
        let (app, table) = (self.app.clone(), self.table.downgrade());
        let title = format!("Delete {}?", counted(keys.len(), "answer"));
        let action: Action = Rc::new(move |cx| {
            let (deleting, table) = (
                app.update(cx, |app, cx| app.delete(keys.clone(), cx)),
                table.clone(),
            );
            run_app(cx, async move |cx| {
                deleting.await;
                // The pane may be gone by now.
                let _ = table.update(cx, |table, cx| table.clear_selection(cx));
            })
        });
        cx.global::<AppModels>()
            .feedback
            .clone()
            .update(cx, |f, cx| {
                f.confirm(
                    title,
                    "The next form will leave these questions blank until you answer them again.",
                    "Delete",
                    action,
                    cx,
                )
            });
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let app = self.app.read(cx);
        let blocked = app.store_error().is_some();
        let count = app.answers().count();
        let summary = format!("{count} answers · {} KB", app.bank_bytes() / 1000);
        let selected = self.table.read(cx).selected_row_count(cx);
        wrap_layout(8.)
            .child(
                heading("answers.title", "Answers", 1)
                    .font_title2()
                    .flex_shrink_0(),
            )
            .child(
                Label::new(summary)
                    .id("answers.summary")
                    .font_callout()
                    .text_secondary(cx)
                    .flex_1()
                    .min_w(px(130.)),
            )
            .child(
                Button::new("answers.draft")
                    .outline()
                    .icon(IconName::Sparkles)
                    .label("Draft an answer")
                    .disabled(blocked)
                    .on_click(|_, window, cx| {
                        let sheet = cx.new(|cx| DraftSheet::new(window, cx));
                        open_sheet(&sheet, window, cx);
                    }),
            )
            .child(
                Button::new("answers.add")
                    .outline()
                    .icon(IconName::Plus)
                    .label("Add Answer")
                    .disabled(blocked)
                    .on_click(|_, window, cx| {
                        let sheet = cx.new(|cx| AddAnswerSheet::new(window, cx));
                        open_sheet(&sheet, window, cx);
                    }),
            )
            .child(
                Button::new("answers.duplicates")
                    .outline()
                    .icon(IconName::CopyCheck)
                    .label("Find duplicates")
                    .disabled(blocked || count < 2)
                    .on_click(|_, window, cx| {
                        let sheet = cx.new(|cx| DuplicatesSheet::new(window, cx));
                        open_sheet(&sheet, window, cx);
                    }),
            )
            .child(
                Button::new("answers.delete")
                    .outline()
                    .icon(IconName::Trash)
                    .label("Delete")
                    .disabled(blocked || selected == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let keys = this.selection(cx);
                        this.confirm_delete(keys, cx);
                    })),
            )
    }

    /// What stands in place of an empty table, or nothing.
    fn empty(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let app = self.app.read(cx);
        if app.answers().next().is_none() {
            // The store's own banner says why there is nothing.
            return Some(match app.store_error() {
                Some(_) => div().into_any_element(),
                None => empty_state(
                    "answers.empty",
                    IconName::MessageSquareText,
                    "No answers yet",
                    "Submit an application with the browser extension, or add an answer here.",
                    cx,
                )
                .into_any_element(),
            });
        }
        if !self.table.read(cx).delegate().rows.is_empty() {
            return None;
        }
        let words = format!("No questions or answers match “{}”.", self.query);
        Some(
            empty_state(
                "answers.noMatch",
                IconName::Search,
                "No matching answers",
                words,
                cx,
            )
            .child(
                Button::new("answers.clearSearch")
                    .outline()
                    .label("Clear Search")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.query.clear();
                        this.search
                            .update(cx, |search, cx| search.set_value("", window, cx));
                        this.refresh(cx);
                    })),
            )
            .into_any_element(),
        )
    }
}

/// The answers whose question, a wording of it, or (unless hidden) value has the text.
fn matching<'a>(answers: impl Iterator<Item = &'a Answer>, search: &str) -> Vec<Answer> {
    let normalized = classifier::normalize_label(search);
    if normalized.is_empty() {
        return answers.cloned().collect();
    }
    let lowered = search.to_lowercase();
    answers
        .filter(|a| {
            a.key.contains(&normalized)
                || a.labels.iter().any(|label| label.contains(&normalized))
                || (a.sensitivity != Sensitivity::SelfID
                    && a.value.iter().any(|v| v.to_lowercase().contains(&lowered)))
        })
        .cloned()
        .collect()
}

impl Render for AnswersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.empty(cx).unwrap_or_else(|| {
            let table = self.table.clone();
            div()
                .id("answers.list")
                .size_full()
                .on_key_down(
                    cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                            this.edit_selected(window, cx);
                            cx.stop_propagation();
                        }
                    }),
                )
                .on_prepaint(move |bounds, _, cx| {
                    if table.read(cx).delegate().width != bounds.size.width {
                        // After this frame: its header is laid out already, and its rows are not.
                        let table = table.clone();
                        cx.defer(move |cx| {
                            table.update(cx, |table, cx| {
                                table.delegate_mut().width = bounds.size.width;
                                table.refresh(cx);
                                cx.notify();
                            });
                        });
                    }
                })
                // Two lines of text to a row.
                .child(
                    DataTable::new(&self.table)
                        .with_size(Size::Size(px(ROW_HEIGHT)))
                        .header_row_height(px(30.))
                        .accessibility_label("Answers"),
                )
                .into_any_element()
        });
        v_flex()
            .size_full()
            .p(px(20.))
            .gap_3()
            .child(self.toolbar(cx))
            .child(
                Input::new(&self.search)
                    .id("answers.search")
                    .aria_label("Search questions and answers")
                    .prefix(
                        Icon::new(IconName::Search)
                            .with_size(px(14.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .cleanable(true),
            )
            .child(div().flex_1().min_h_0().w_full().child(body))
    }
}

// MARK: - The table

const ROW_HEIGHT: f32 = 46.;
/// Kind, Saved, Filled and Updated; the two text columns share the rest.
const NARROW: [f32; 4] = [84., 60., 56., 100.];

struct AnswersTable {
    rows: Vec<Answer>,
    /// The key of each row, so the selection stays on its answer while the list is searched.
    keys: Vec<SharedString>,
    width: Pixels,
    view: WeakEntity<AnswersView>,
}

impl AnswersTable {
    fn answer_text(a: &Answer) -> String {
        if a.sensitivity == Sensitivity::SelfID {
            HIDDEN_ANSWER.into()
        } else {
            a.value.join(", ")
        }
    }
}

impl TableDelegate for AnswersTable {
    fn columns_count(&self, _: &App) -> usize {
        6
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, ix: usize, _: &App) -> Column {
        // The last points are the table's border and its empty last column.
        let text = ((f32::from(self.width) - NARROW.iter().sum::<f32>() - 16.) / 2.).max(120.);
        let (name, width) = match ix {
            0 => ("Question", text),
            1 => ("Answer", text),
            2 => ("Kind", NARROW[0]),
            3 => ("Saved", NARROW[1]),
            4 => ("Filled", NARROW[2]),
            _ => ("Updated", NARROW[3]),
        };
        Column::new(name, name).width(px(width)).min_width(px(44.))
    }

    fn row_key(&self, row: usize, _: &App) -> Option<SelectionKey> {
        self.keys.get(row).cloned().map(SelectionKey::from)
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        let a = self.rows.get(row)?;
        Some(match col {
            0 if a.labels.len() > 1 => format!("{}, {} wordings", a.key, a.labels.len()).into(),
            0 => a.key.clone().into(),
            1 => {
                let text = match a.sensitivity {
                    Sensitivity::SelfID => "Hidden self-identification answer".to_owned(),
                    _ => a.value.join(", "),
                };
                if a.review {
                    format!("{text}, draft").into()
                } else {
                    text.into()
                }
            }
            2 => a.kind.raw_value().into(),
            3 => a.uses.to_string().into(),
            4 => a.fills.to_string().into(),
            _ => day(&a.updated_at).into(),
        })
    }

    fn context_menu(
        &mut self,
        row: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        // The whole selection when the row is one of it, else the row alone.
        let Some(answer) = self.rows.get(row).cloned() else {
            return menu;
        };
        // The rows may move while the menu is open, so it keeps the answer and not the row.
        let (view, key) = (self.view.clone(), answer.key.clone());
        // The table is being changed while it makes this menu, so the choice waits until it is free.
        let table = cx.weak_entity();
        menu.item(PopupMenuItem::new("Edit…").on_click({
            let view = view.clone();
            move |_, window, cx| {
                let _ = view.update(cx, |view, cx| view.edit(Some(answer.clone()), window, cx));
            }
        }))
        .item(
            PopupMenuItem::new("Delete")
                .danger()
                .on_click(move |_, _, cx| {
                    let Some(table) = table.upgrade() else { return };
                    let _ = view.update(cx, |view, cx| {
                        let mut keys = view.selection(cx);
                        if !keys.contains(&key) {
                            let Some(row) = table
                                .read(cx)
                                .delegate()
                                .rows
                                .iter()
                                .position(|a| a.key == key)
                            else {
                                return;
                            };
                            table.update(cx, |table, cx| table.set_selected_rows([row], cx));
                            keys = HashSet::from([key.clone()]);
                        }
                        view.confirm_delete(keys, cx);
                    });
                }),
        )
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(a) = self.rows.get(row) else {
            return div().into_any_element();
        };
        let quiet = |text: String| {
            Label::new(text)
                .id("cell")
                .text_secondary(cx)
                .into_any_element()
        };
        let cell = match col {
            0 => v_flex()
                .min_w_0()
                .child(Label::new(a.key.clone()).id("question").truncate())
                .when(a.labels.len() > 1, |this| {
                    this.child(
                        Label::new(format!("{} wordings", a.labels.len()))
                            .id("wordings")
                            .font_caption()
                            .text_secondary(cx),
                    )
                })
                .into_any_element(),
            1 => h_flex()
                .min_w_0()
                .gap_1p5()
                .child(
                    Label::new(Self::answer_text(a))
                        .id("answer")
                        .min_w_0()
                        .whitespace_normal()
                        .line_height(relative(1.3))
                        .line_clamp(2)
                        .text_ellipsis()
                        .when(a.sensitivity == Sensitivity::SelfID, |label| {
                            label.text_secondary(cx)
                        }),
                )
                .when(a.review, |this| {
                    this.child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded_full()
                            .bg(SemanticTone::Warning.surface_fill(cx))
                            .text_color(SemanticTone::Warning.foreground(cx))
                            .child(Label::new("draft").id("draft").font_caption2()),
                    )
                })
                .into_any_element(),
            2 => quiet(a.kind.raw_value().to_owned()),
            3 => Label::new(a.uses.to_string()).id("cell").into_any_element(),
            4 => Label::new(a.fills.to_string())
                .id("cell")
                .into_any_element(),
            _ => quiet(day(&a.updated_at)),
        };
        h_flex()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .child(div().flex_1().min_w_0().child(cell))
            .into_any_element()
    }
}

/// The date of an ISO time.
fn day(iso: &str) -> String {
    iso.chars().take(10).collect()
}

#[cfg(all(test, unix))]
mod tests;
