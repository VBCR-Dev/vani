use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::{App, Context, Entity};
use vani_kit::audit::{
    AuditCard, AuditClient, AuditOverlays, AuditPick, AuditReason, AuditSession, AuditVerdict,
};
use vani_kit::impressions::{ImpressionSurface, ImpressionsOptions};
use vani_kit::preferences::Preferences;
use vani_kit::user_facing_error::UserFacingError;

use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{Action, Completion, SettingsWriter, blocking, mapped, present_error, run};

/// State for the Audit tab: the week's blind draw, one card at a time. Every
/// read and write is a `vani` call off the main thread. The session advances
/// only after `vani audit answer` succeeded, so a failed write leaves the
/// card where it was and nothing is counted twice.
pub struct AuditModel {
    session: Option<AuditSession>,
    seed: Option<String>,
    card: Option<AuditCard>,
    load_error: Option<String>,
    card_error: Option<String>,
    loading: bool,
    saving: bool,
    answer_error: Option<String>,
    answer_user_error: Option<UserFacingError>,
    answer_retry: Option<Action>,
    pub feedback: Option<Entity<FeedbackCoordinator>>,
    disagree: i64,
    neighbours: i64,
    engineering: i64,
    chosen: BTreeSet<&'static str>,
    skipped: Vec<String>,
    pending_verdict: Option<AuditVerdict>,
    client: Rc<dyn Fn(&App) -> AuditClient>,
    defaults: SettingsWriter,
    card_generation: u64,
    impressions_error: Option<String>,
    impressions_user_error: Option<UserFacingError>,
    last_impression_pick: Option<(AuditPick, u64)>,
    retrying_impressions: bool,
}

impl AuditModel {
    pub const DISAGREE_KEY: &'static str = "audit.disagree";
    pub const NEIGHBOURS_KEY: &'static str = "audit.neighbours";
    pub const ENGINEERING_KEY: &'static str = "audit.engineering";

    pub fn new(client: Rc<dyn Fn(&App) -> AuditClient>, defaults: Preferences) -> Self {
        // A key never written is vani's default, not 0.
        let stored = [
            Self::DISAGREE_KEY,
            Self::NEIGHBOURS_KEY,
            Self::ENGINEERING_KEY,
        ]
        .map(|key| (key, defaults.integer(key)));
        let [(_, sd), (_, sn), (_, se)] = stored;
        let disagree = sd
            .unwrap_or(AuditClient::DEFAULT_DISAGREE)
            .clamp(0, AuditClient::MAX_DISAGREE);
        let neighbours = sn.unwrap_or(AuditClient::DEFAULT_NEIGHBOURS);
        Self {
            session: None,
            seed: None,
            card: None,
            load_error: None,
            card_error: None,
            loading: false,
            saving: false,
            answer_error: None,
            answer_user_error: None,
            answer_retry: None,
            feedback: None,
            disagree,
            neighbours: neighbours.clamp(0, AuditClient::MAX_DISAGREE - disagree),
            engineering: se
                .unwrap_or(AuditClient::DEFAULT_ENGINEERING)
                .clamp(0, AuditClient::MAX_ENGINEERING),
            chosen: stored
                .iter()
                .filter(|(_, v)| v.is_some())
                .map(|(k, _)| *k)
                .collect(),
            skipped: Vec::new(),
            pending_verdict: None,
            client,
            defaults: SettingsWriter::new(defaults),
            card_generation: 0,
            impressions_error: None,
            impressions_user_error: None,
            last_impression_pick: None,
            retrying_impressions: false,
        }
    }

    pub fn session(&self) -> Option<&AuditSession> {
        self.session.as_ref()
    }

    pub fn seed(&self) -> Option<&str> {
        self.seed.as_deref()
    }

    pub fn card(&self) -> Option<&AuditCard> {
        self.card.as_ref()
    }

    /// Why the draw could not be read; shown in place of the cards.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// Why the card on screen could not be read; it cannot be judged unseen.
    pub fn card_error(&self) -> Option<&str> {
        self.card_error.as_deref()
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn saving(&self) -> bool {
        self.saving
    }

    /// The last failed answer, shown through `FeedbackCoordinator` (or fallback alert).
    pub fn answer_error(&self) -> Option<&str> {
        self.answer_error.as_deref()
    }

    pub fn answer_user_error(&self) -> Option<&UserFacingError> {
        self.answer_user_error.as_ref()
    }

    pub fn answer_retry(&self) -> Option<Action> {
        self.answer_retry.clone()
    }

    pub fn clear_answer_error(&mut self, cx: &mut Context<Self>) {
        self.answer_error = None;
        self.answer_user_error = None;
        self.answer_retry = None;
        cx.notify();
    }

    /// Picks from the "teacher wants" disagreement cell, added to the next draw.
    /// Every overlay is on by default: until the owner sets a stepper it shows
    /// vani's default and sends no flag, so vani's own default applies. A value
    /// the owner sets, 0 included (which turns it off), is kept across launches
    /// and sent.
    pub fn disagree(&self) -> i64 {
        self.disagree
    }

    pub fn set_disagree(&mut self, value: i64, cx: &mut Context<Self>) {
        self.disagree = value;
        self.remember(value, Self::DISAGREE_KEY, cx);
    }

    /// Picks nearest the owner's yes answers, added to the next draw; vani
    /// skips them, and says why, until its taste column passes. With
    /// `disagree` at most `AuditClient::MAX_DISAGREE`.
    pub fn neighbours(&self) -> i64 {
        self.neighbours
    }

    pub fn set_neighbours(&mut self, value: i64, cx: &mut Context<Self>) {
        self.neighbours = value;
        self.remember(value, Self::NEIGHBOURS_KEY, cx);
    }

    /// Random engineering-titled picks added to the next draw.
    pub fn engineering(&self) -> i64 {
        self.engineering
    }

    pub fn set_engineering(&mut self, value: i64, cx: &mut Context<Self>) {
        self.engineering = value;
        self.remember(value, Self::ENGINEERING_KEY, cx);
    }

    /// The steppers the owner has set (their keys); the rest follow vani's
    /// defaults.
    pub fn chosen(&self) -> &BTreeSet<&'static str> {
        &self.chosen
    }

    /// The overlays the last draw could not make, and why, as vani said.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    fn remember(&mut self, value: i64, key: &'static str, cx: &mut Context<Self>) {
        self.defaults.set(key, Some(value.into()), cx);
        self.chosen.insert(key);
        cx.notify();
    }

    /// Back to vani's defaults: the stored values are forgotten and no overlay
    /// flag is sent until a stepper is set again.
    pub fn use_vani_defaults(&mut self, cx: &mut Context<Self>) {
        self.disagree = AuditClient::DEFAULT_DISAGREE;
        self.neighbours = AuditClient::DEFAULT_NEIGHBOURS;
        self.engineering = AuditClient::DEFAULT_ENGINEERING;
        for key in [
            Self::DISAGREE_KEY,
            Self::NEIGHBOURS_KEY,
            Self::ENGINEERING_KEY,
        ] {
            self.defaults.set(key, None, cx);
        }
        self.chosen.clear();
        cx.notify();
    }

    /// What the next draw asks for: a stepper the owner set, or one clamped
    /// away from vani's default, is sent; any other is left to vani.
    pub fn overlays(&self) -> AuditOverlays {
        let send = |value: i64, key: &str, vani: i64| {
            (self.chosen.contains(key) || value != vani).then_some(value)
        };
        AuditOverlays {
            disagree: send(
                self.disagree,
                Self::DISAGREE_KEY,
                AuditClient::DEFAULT_DISAGREE,
            ),
            neighbours: send(
                self.neighbours,
                Self::NEIGHBOURS_KEY,
                AuditClient::DEFAULT_NEIGHBOURS,
            ),
            engineering: send(
                self.engineering,
                Self::ENGINEERING_KEY,
                AuditClient::DEFAULT_ENGINEERING,
            ),
        }
    }

    /// A maybe or a no waiting for its reason: the card stays until the owner
    /// picks one, says none, or cancels.
    pub fn pending_verdict(&self) -> Option<AuditVerdict> {
        self.pending_verdict
    }

    /// The most yes-neighbour picks the stepper allows with the disagreement
    /// picks as set (vani caps the two together).
    pub fn max_neighbours(&self) -> i64 {
        AuditClient::MAX_NEIGHBOURS
            .min(AuditClient::MAX_DISAGREE - self.disagree)
            .max(0)
    }

    /// The most disagreement picks the stepper allows with the neighbours as set.
    pub fn max_disagree(&self) -> i64 {
        (AuditClient::MAX_DISAGREE - self.neighbours).max(0)
    }

    /// Fetches this week's draw (labelled postings are never drawn again) and
    /// shows its first card.
    pub fn start(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.loading || self.saving {
            return Completion::ready(());
        }
        self.loading = true;
        self.load_error = None;
        self.pending_verdict = None;
        cx.notify();
        let (c, overlays) = ((self.client)(cx), self.overlays());
        let work = blocking(cx, move || c.draw(&overlays));
        run(cx, async move |this, cx| {
            let result = work.await;
            let card = this.update(cx, |m, cx| {
                m.loading = false;
                cx.notify();
                match result {
                    Ok(draw) => {
                        m.seed = Some(draw.seed);
                        m.skipped = draw.skipped;
                        m.session = Some(AuditSession::new(draw.picks));
                        Some(m.load_card(cx))
                    }
                    Err(e) => {
                        m.session = None;
                        m.card = None;
                        m.skipped.clear();
                        m.load_error = Some(mapped(&e).message);
                        None
                    }
                }
            });
            if let Ok(Some(card)) = card {
                card.await;
            }
        })
    }

    /// Reads the card for the pick on screen.
    pub fn load_card(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        self.card_generation += 1;
        let generation = self.card_generation;
        self.card = None;
        self.card_error = None;
        self.impressions_error = None;
        self.impressions_user_error = None;
        self.last_impression_pick = None;
        cx.notify();
        let Some(pick) = self.session.as_ref().and_then(|s| s.current()).cloned() else {
            return Completion::ready(());
        };
        let c = (self.client)(cx);
        let asked = pick.clone();
        let work = blocking(cx, move || c.card(&asked));
        run(cx, async move |this, cx| {
            let result = work.await;
            let reported = this.update(cx, |m, cx| {
                if generation != m.card_generation {
                    return None; // a newer card superseded this one
                }
                cx.notify();
                match result {
                    Ok(card) => {
                        m.card = Some(card);
                        Some(m.report_impression(pick, generation, cx))
                    }
                    Err(e) => {
                        m.card_error = Some(mapped(&e).message);
                        None
                    }
                }
            });
            if let Ok(Some(reported)) = reported {
                reported.await;
            }
        })
    }

    /// Why the card on screen could not be reported to `vani impressions log`;
    /// `None` when it was. Measurement only: it never blocks the card.
    pub fn impressions_error(&self) -> Option<&str> {
        self.impressions_error.as_deref()
    }

    pub fn impressions_user_error(&self) -> Option<&UserFacingError> {
        self.impressions_user_error.as_ref()
    }

    /// Retries logging the impression for the current card if it is still the active generation.
    pub fn retry_impressions(&mut self, cx: &mut Context<Self>) -> Completion<()> {
        if self.retrying_impressions {
            return Completion::ready(());
        }
        let last = self
            .last_impression_pick
            .clone()
            .filter(|(_, g)| *g == self.card_generation);
        let Some((pick, generation)) = last else {
            self.dismiss_impressions_error(cx);
            return Completion::ready(());
        };
        self.retrying_impressions = true;
        let reported = self.report_impression(pick, generation, cx);
        run(cx, async move |this, cx| {
            reported.await;
            let _ = this.update(cx, |m, _| m.retrying_impressions = false);
        })
    }

    /// Clears the impressions error banner.
    pub fn dismiss_impressions_error(&mut self, cx: &mut Context<Self>) {
        self.impressions_error = None;
        self.impressions_user_error = None;
        cx.notify();
    }

    /// Tells vani this card is on screen (key, position, stratum and inclusion
    /// probability), one slate per draw, so the audit's cards count as seen.
    /// A card shown again is not logged twice.
    fn report_impression(
        &mut self,
        pick: AuditPick,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let (Some(seed), Some(session)) = (self.seed.clone(), &self.session) else {
            return Completion::ready(());
        };
        let options = ImpressionsOptions {
            section: pick.stratum.clone(),
            first_position: i64::try_from(session.index())
                .unwrap_or(i64::MAX)
                .saturating_add(1),
            source: Some(pick.stratum.clone()),
            p_select: Some(pick.p_select),
        };
        let keys = [pick.key.clone()];
        self.last_impression_pick = Some((pick, generation));
        let jobs = (self.client)(cx).jobs;
        let work = blocking(cx, move || {
            jobs.log_impressions(ImpressionSurface::Audit, &seed, &keys, &options)
        });
        run(cx, async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |m, cx| {
                if generation != m.card_generation {
                    return;
                }
                let failed = result.err().map(|e| mapped(&e));
                m.impressions_error = failed.as_ref().map(|e| e.message.clone());
                m.impressions_user_error = failed;
                cx.notify();
            });
        })
    }

    /// A verdict key or button: yes and can't-tell are written at once; a maybe
    /// or a no waits for its reason (`give_reason`), so the owner can say what
    /// kept it from a yes in one more key.
    pub fn choose(&mut self, verdict: AuditVerdict, cx: &mut Context<Self>) -> Completion<()> {
        if self.saving
            || self.card.is_none()
            || self.session.as_ref().is_none_or(|s| s.current().is_none())
        {
            return Completion::ready(());
        }
        cx.notify();
        if AuditReason::allowed(verdict) {
            self.pending_verdict = Some(verdict);
            return Completion::ready(());
        }
        self.pending_verdict = None;
        self.answer(verdict, None, cx)
    }

    /// Writes the pending maybe or no with reason (`None`: no reason given).
    pub fn give_reason(
        &mut self,
        reason: Option<AuditReason>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        match self.pending_verdict {
            Some(verdict) => self.answer(verdict, reason, cx),
            None => Completion::ready(()),
        }
    }

    /// Drops the pending verdict; the card stays unanswered.
    pub fn cancel_reason(&mut self, cx: &mut Context<Self>) {
        self.pending_verdict = None;
        cx.notify();
    }

    /// Answers the card on screen. Ignored while another answer is being
    /// written and while there is no card to judge.
    pub fn answer(
        &mut self,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        self.perform_answer(verdict, reason, false, cx)
    }

    fn perform_answer(
        &mut self,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
        is_retry: bool,
        cx: &mut Context<Self>,
    ) -> Completion<()> {
        let shown = self.card.as_ref().map(|c| c.key.as_str());
        let current = self.session.as_ref().and_then(|s| s.current());
        let Some(pick) = current
            .filter(|p| !self.saving && shown == Some(p.key.as_str()))
            .cloned()
        else {
            return Completion::ready(());
        };
        let generation = self.card_generation;
        self.saving = true;
        cx.notify();
        let c = (self.client)(cx);
        let asked = pick.clone();
        let work = blocking(cx, move || c.answer(&asked, verdict, reason));
        run(cx, async move |this, cx| {
            let result = work.await;
            let card = this.update(cx, |m, cx| {
                m.saving = false;
                cx.notify();
                match result {
                    Err(e) if !(is_retry && AuditClient::is_already_answered(&e)) => {
                        m.show_answer_error(mapped(&e), pick.key, verdict, reason, generation, cx);
                        None
                    }
                    _ => {
                        m.pending_verdict = None;
                        m.clear_answer_error(cx);
                        if let Some(session) = &mut m.session {
                            session.record(verdict);
                        }
                        Some(m.load_card(cx))
                    }
                }
            });
            if let Ok(Some(card)) = card {
                card.await;
            }
        })
    }

    fn show_answer_error(
        &mut self,
        error: UserFacingError,
        pick_key: String,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        let retry: Option<Action> = error.can_retry.then(|| {
            let weak = weak.clone();
            let retry: Action = Rc::new(move |cx| {
                let again = weak.update(cx, |m, cx| {
                    let current = m.session.as_ref().and_then(|s| s.current());
                    if generation != m.card_generation || current.is_none_or(|p| p.key != pick_key)
                    {
                        return Completion::ready(());
                    }
                    m.perform_answer(verdict, reason, true, cx)
                });
                again.unwrap_or_else(|_| Completion::ready(()))
            });
            retry
        });
        self.answer_error = Some(error.message.clone());
        self.answer_user_error = Some(error.clone());
        self.answer_retry = retry.clone();
        if let Some(feedback) = self.feedback.clone() {
            let message = error.message.clone();
            let dismiss = Rc::new(move |cx: &mut App| {
                let _ = weak.update(cx, |m, cx| {
                    if m.answer_error.as_deref() == Some(message.as_str()) {
                        m.clear_answer_error(cx);
                    }
                });
            });
            present_error(&feedback, &error, "Audit", retry, dismiss, cx);
        }
    }
}

#[cfg(test)]
mod tests;
