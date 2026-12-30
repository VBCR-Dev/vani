//! Answers that ask the same question, or give the same answer, with a preview of what one merged row would hold.
//! Nothing is written until "Merge selected" is confirmed.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use gpui_kit::{
    App, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div, px,
};
use time::OffsetDateTime;
use vani_kit::bank::{MAX_LABELS, Sensitivity};
use vani_kit::dedup::{self, DedupCluster, DedupMergePlan, DedupMerged, DedupValueChoice};
use vani_kit::similar_labels::SimilarResult;

use crate::AppModels;
use crate::answers_view::HIDDEN_ANSWER;
use crate::app_model::AppModel;
use crate::model_work::{Action, run_app};
use crate::responsive_layout::{AdaptiveModalSheet, Sheet, SheetSize};
use crate::settings_view::form::{
    Picker, caption, confirming, counted, empty_state, icon_line, in_words, labeled_row,
};
use crate::vani_chrome::SemanticTone;

/// What the owner chose for one group.
#[derive(Clone)]
struct Choice {
    is_selected: bool,
    survivor: String,
    value_from: String,
    allows_cross_kind: bool,
}

pub struct DuplicatesSheet {
    app: Entity<AppModel>,
    clusters: Vec<DedupCluster>,
    choices: HashMap<String, Choice>,
    /// What the embedding pass found, or nothing while it runs.
    semantic: Option<SimilarResult>,
    focus: FocusHandle,
    error: Option<String>,
}

impl DuplicatesSheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = cx.global::<AppModels>().app.clone();
        let focus = cx.focus_handle();
        let taking = focus.clone();
        window.defer(cx, move |window, cx| taking.focus(window, cx));
        // The certain groups are on the screen at once; the embedding pass is bounded and may add more.
        let finding = app.read(cx).find_similar_wordings(cx);
        cx.spawn(async move |this, cx| {
            let found = finding.await;
            // The sheet may be closed by now.
            let _ = this.update(cx, |this, cx| {
                this.semantic = Some(found);
                this.load(true, cx);
            });
        })
        .detach();
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            app,
            clusters: Vec::new(),
            choices: HashMap::new(),
            semantic: None,
            focus,
            error: None,
        };
        this.load(false, cx);
        this
    }

    fn load(&mut self, keeping: bool, cx: &mut Context<Self>) {
        self.clusters = self.app.read(cx).duplicate_clusters(self.semantic.as_ref());
        let mut before = std::mem::take(&mut self.choices);
        self.choices = self
            .clusters
            .iter()
            .map(|c| {
                let kept = if keeping {
                    before.remove(&c.id())
                } else {
                    None
                };
                (
                    c.id(),
                    kept.unwrap_or_else(|| Choice {
                        is_selected: c.default_selected && c.blocked.is_none(),
                        ..unchosen(c)
                    }),
                )
            })
            .collect();
        cx.notify();
    }

    fn choice(&self, c: &DedupCluster) -> Choice {
        self.choices
            .get(&c.id())
            .cloned()
            .unwrap_or_else(|| unchosen(c))
    }

    fn plan(&self, c: &DedupCluster) -> DedupMergePlan {
        let choice = self.choice(c);
        DedupMergePlan {
            merged: c
                .keys
                .iter()
                .filter(|key| **key != choice.survivor)
                .cloned()
                .collect(),
            survivor: choice.survivor,
            value_from: choice.value_from,
            allow_cross_kind: choice.allows_cross_kind,
        }
    }

    /// What the group would become, or why it cannot be merged as chosen.
    fn outcome(&self, c: &DedupCluster, cx: &App) -> Result<DedupMerged, String> {
        dedup::merged(
            &self.app.read(cx).snapshot().bank,
            &self.plan(c),
            OffsetDateTime::now_utc(),
        )
        .map_err(|e| in_words(&e).message)
    }

    fn chosen(&self, cx: &App) -> Vec<DedupCluster> {
        self.clusters
            .iter()
            .filter(|c| self.choice(c).is_selected && self.outcome(c, cx).is_ok())
            .cloned()
            .collect()
    }

    fn change(&mut self, id: &str, change: impl FnOnce(&mut Choice), cx: &mut Context<Self>) {
        if let Some(choice) = self.choices.get_mut(id) {
            change(choice);
            cx.notify();
        }
    }

    fn confirm_merge(&mut self, cx: &mut Context<Self>) {
        let chosen = self.chosen(cx);
        if chosen.is_empty() || self.app.read(cx).store_error().is_some() {
            return;
        }
        let plans: Vec<_> = chosen.iter().map(|c| self.plan(c)).collect();
        let rows: usize = chosen.iter().map(|c| c.keys.len() - 1).sum();
        let (app, view) = (self.app.clone(), cx.entity().downgrade());
        let action: Action = Rc::new(move |cx| {
            // The sheet may be closed; the merge was confirmed all the same.
            let _ = view.update(cx, |this, cx| {
                this.error = None;
                cx.notify();
            });
            let (merging, view) = (
                app.update(cx, |app, cx| app.merge(plans.clone(), cx)),
                view.clone(),
            );
            run_app(cx, async move |cx| {
                if merging.await {
                    let _ = view.update(cx, |this, cx| this.load(false, cx));
                }
            })
        });
        let title = format!("Merge {}?", counted(chosen.len(), "group"));
        let message = format!(
            "{} will be folded into the rows you picked and removed. Their questions stay as wordings.",
            counted(rows, "row")
        );
        let feedback = cx.global::<AppModels>().feedback.clone();
        feedback.update(cx, |f, cx| f.confirm(title, message, "Merge", action, cx));
    }

    fn footer(&self) -> String {
        match &self.semantic {
            None => "Similar-wording grouping: checking…".into(),
            Some(SimilarResult::Available(_, model)) => {
                format!(
                    "Similar-wording grouping: {}",
                    model.as_deref().unwrap_or("available")
                )
            }
            Some(SimilarResult::Unavailable(reason)) => {
                format!("Similar-wording grouping unavailable: {reason}")
            }
        }
    }

    fn value_label(&self, v: &DedupValueChoice, cx: &App) -> String {
        let bank = &self.app.read(cx).snapshot().bank;
        let is_hidden = bank
            .answers
            .get(&v.from_key)
            .is_some_and(|a| a.sensitivity == Sensitivity::SelfID);
        let text = if is_hidden {
            HIDDEN_ANSWER.to_owned()
        } else {
            v.value.join(", ")
        };
        let clipped = match text.char_indices().nth(60) {
            Some((end, _)) => format!("{}…", &text[..end]),
            None => text,
        };
        format!(
            "{}{clipped}  (from {})",
            if v.preselected { "Newest: " } else { "" },
            v.from_key
        )
    }

    /// One group. The ids of its parts end in its place in the list.
    fn row(&self, ix: usize, c: &DedupCluster, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let part = |name: &str| SharedString::from(format!("answers.duplicates.{name}.{ix}"));
        let (id, choice, outcome) = (c.id(), self.choice(c), self.outcome(c, cx));
        let view = cx.entity().downgrade();
        // Every control of the row changes the same choice; a sheet closed meanwhile has none.
        let set = move |change: fn(&mut Choice, String)| {
            let (view, id) = (view.clone(), id.clone());
            move |value: &str, cx: &mut App| {
                let _ = view.update(cx, |this, cx| {
                    this.change(&id, |choice| change(choice, value.to_owned()), cx)
                });
            }
        };
        let select = set(|choice, on| choice.is_selected = on == "true");
        let cross_kind = set(|choice, on| choice.allows_cross_kind = on == "true");
        let keep = set(|choice, key| choice.survivor = key);
        let answer = set(|choice, key| choice.value_from = key);
        let blocked = outcome.as_ref().err().cloned();
        let keys = c
            .keys
            .iter()
            .map(|key| (key.clone().into(), key.clone().into()))
            .collect();
        let values = c
            .value_choices
            .iter()
            .map(|v| (v.from_key.clone().into(), self.value_label(v, cx).into()))
            .collect();
        v_flex()
            .w_full()
            .gap_2()
            .p(px(10.))
            .rounded(px(8.))
            .bg(cx.theme().group_box)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div().pt(px(2.)).child(
                            Checkbox::new(part("select"))
                                .checked(choice.is_selected)
                                .disabled(blocked.is_some())
                                .accessibility_label(format!(
                                    "Select duplicate group: {}",
                                    c.keys.join(", ")
                                ))
                                .on_click(move |on, _, cx| select(&on.to_string(), cx)),
                        ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(c.keys.join("  ·  ")).id(part("keys")))
                            .child(caption(part("reasons"), c.reasons.join("; "), cx)),
                    ),
            )
            .children(blocked.map(|why| {
                icon_line(
                    part("blocked"),
                    IconName::Hand,
                    why,
                    Some(SemanticTone::Problem),
                    cx,
                )
            }))
            .children(c.cross_kind.then(|| {
                Checkbox::new(part("cross_kind"))
                    .checked(choice.allows_cross_kind)
                    .label("Allow merging choice answers with text answers")
                    .on_click(move |on, _, cx| cross_kind(&on.to_string(), cx))
            }))
            .child(labeled_row(
                "Keep row",
                Picker::new(
                    part("keep"),
                    "Keep row",
                    choice.survivor,
                    keys,
                    move |key, _, cx| keep(key, cx),
                ),
            ))
            .child(labeled_row(
                "Answer",
                Picker::new(
                    part("answer"),
                    "Answer",
                    choice.value_from,
                    values,
                    move |key, _, cx| answer(key, cx),
                ),
            ))
            .children(
                outcome
                    .ok()
                    .map(|merged| caption(part("preview"), preview(&merged), cx)),
            )
    }
}

fn unchosen(c: &DedupCluster) -> Choice {
    Choice {
        is_selected: false,
        survivor: c.survivor.clone(),
        value_from: c.preselected_value_key().to_owned(),
        allows_cross_kind: false,
    }
}

fn preview(merged: &DedupMerged) -> String {
    let a = &merged.answer;
    let mut parts = vec![
        format!(
            "Result: “{}”, {}",
            a.key,
            counted(a.labels.len(), "wording")
        ),
        format!("saved {}×", a.uses),
        format!("filled {}×", a.fills),
    ];
    if merged.dropped_labels > 0 {
        parts.push(format!(
            "{} over the {MAX_LABELS} limit dropped",
            counted(merged.dropped_labels, "older wording")
        ));
    }
    if a.review {
        parts.push("draft".into());
    }
    parts.join(" · ")
}

impl Sheet for DuplicatesSheet {
    fn size(&self) -> SheetSize {
        SheetSize::new(680., 500.)
    }

    fn error_slot(&mut self) -> Option<&mut Option<String>> {
        Some(&mut self.error)
    }
}

impl Render for DuplicatesSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chosen = self.chosen(cx).len();
        let clusters = std::mem::take(&mut self.clusters);
        let rows: Vec<_> = clusters
            .iter()
            .enumerate()
            .map(|(ix, c)| self.row(ix, c, cx).into_any_element())
            .collect();
        self.clusters = clusters;
        let empty = rows.is_empty().then(|| {
            empty_state(
                "answers.duplicates.empty",
                IconName::CircleCheck,
                "No duplicates found",
                "No two answers share an intent, a concept or an answer.",
                cx,
            )
            .min_h(px(200.))
        });
        let merge = Button::new("answers.duplicates.merge")
            .primary()
            .label(format!("Merge selected ({chosen})"))
            .disabled(chosen == 0 || self.app.read(cx).store_error().is_some())
            .on_click(cx.listener(|this, _, _, cx| this.confirm_merge(cx)));
        let footer = caption("answers.duplicates.similar", self.footer(), cx);
        confirming(cx, |this, _, cx| this.confirm_merge(cx)).track_focus(&self.focus).child(
            AdaptiveModalSheet::new("answers.duplicates.sheet", "Find duplicates", self, cx)
                .subtitle(
                    "Rows that ask the same question are merged into one. The merged row keeps every wording, so \
                         forms still match.",
                )
                .dismiss_label("Close")
                .children(empty)
                .children(rows)
                .footer_leading(footer)
                .primary_action(merge),
        )
    }
}

#[cfg(all(test, unix))]
mod tests;
