//! Ports `Audit.swift`.
//!
//! The weekly Audit is a client of `vani audit` (cmd/vani/auditcmd.go): Go draws
//! the sample and writes the labels; this side shows one card at a time and
//! sends the owner's verdict back. The draw (`audit --json --blind`) holds keys,
//! strata and inclusion probabilities and no posting text. A card's title,
//! company and place come from the jobs row contract (`JobRow`, via `vani jobs
//! show`), and nothing of the model's reading is shown: the stratum names say
//! whether a posting was dropped, so the card never displays them either.

use std::collections::HashSet;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use unicode_segmentation::UnicodeSegmentation;

use crate::bank_validator::BankError;
use crate::jobs::{Job, JobsClient};
use crate::vani_process;
use crate::wire::read_object;

/// The owner's answer to "would you apply to this": the same four values
/// `vani audit answer --verdict` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuditVerdict {
    Yes,
    Maybe,
    No,
    Skip,
}

impl AuditVerdict {
    pub const ALL_CASES: [AuditVerdict; 4] = [
        AuditVerdict::Yes,
        AuditVerdict::Maybe,
        AuditVerdict::No,
        AuditVerdict::Skip,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            AuditVerdict::Yes => "yes",
            AuditVerdict::Maybe => "maybe",
            AuditVerdict::No => "no",
            AuditVerdict::Skip => "skip",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<AuditVerdict> {
        Self::ALL_CASES.into_iter().find(|v| v.raw_value() == raw)
    }

    /// One key each, pressed with no modifier.
    pub fn shortcut(self) -> char {
        match self {
            AuditVerdict::Yes => 'y',
            AuditVerdict::Maybe => 'm',
            AuditVerdict::No => 'n',
            AuditVerdict::Skip => 's',
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            AuditVerdict::Yes => "Yes",
            AuditVerdict::Maybe => "Maybe",
            AuditVerdict::No => "No",
            AuditVerdict::Skip => "Can't tell",
        }
    }

    pub fn from_shortcut(shortcut: char) -> Option<AuditVerdict> {
        Self::ALL_CASES
            .into_iter()
            .find(|v| shortcut.to_lowercase().eq([v.shortcut()]))
    }
}

/// What kept a "maybe" or a "no" from a yes: the values `vani audit answer
/// --reason` takes (eval.WouldApplyReasons). Only those two verdicts carry one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuditReason {
    Level,
    Domain,
    Location,
    EmployerType,
    Other,
}

impl AuditReason {
    pub const ALL_CASES: [AuditReason; 5] = [
        AuditReason::Level,
        AuditReason::Domain,
        AuditReason::Location,
        AuditReason::EmployerType,
        AuditReason::Other,
    ];

    pub fn raw_value(self) -> &'static str {
        match self {
            AuditReason::Level => "level",
            AuditReason::Domain => "domain",
            AuditReason::Location => "location",
            AuditReason::EmployerType => "employer_type",
            AuditReason::Other => "other",
        }
    }

    pub fn from_raw_value(raw: &str) -> Option<AuditReason> {
        Self::ALL_CASES.into_iter().find(|r| r.raw_value() == raw)
    }

    pub fn title(self) -> &'static str {
        match self {
            AuditReason::Level => "Level",
            AuditReason::Domain => "Domain",
            AuditReason::Location => "Location",
            AuditReason::EmployerType => "Employer type",
            AuditReason::Other => "Other",
        }
    }

    /// One digit each, 1 to 5, pressed with no modifier.
    pub fn shortcut(self) -> char {
        match self {
            AuditReason::Level => '1',
            AuditReason::Domain => '2',
            AuditReason::Location => '3',
            AuditReason::EmployerType => '4',
            AuditReason::Other => '5',
        }
    }

    /// Whether `verdict` may carry a reason.
    pub fn allowed(verdict: AuditVerdict) -> bool {
        matches!(verdict, AuditVerdict::Maybe | AuditVerdict::No)
    }
}

/// One drawn posting: its key and the stratum and inclusion probability the
/// answer's label must carry.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditPick {
    pub key: String,
    pub stratum: String,
    pub p_select: f64,
}

impl AuditPick {
    pub fn id(&self) -> &str {
        &self.key
    }
}

impl<'de> Deserialize<'de> for AuditPick {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(AuditPick {
                key: f.required("key")?,
                stratum: f.required("stratum")?,
                p_select: f.required("p_select")?,
            })
        })
    }
}

/// `vani audit --json`. The strata summary is not read.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditDraw {
    pub seed: String,
    pub blind: bool,
    pub picks: Vec<AuditPick>,
    /// Each overlay vani could not draw in full this week, and why (no teacher
    /// readings yet, a taste column that does not pass, a cell the kill rule
    /// turned off, a cell whose pool is running out). Empty when every overlay
    /// ran; a vani too old to send it decodes as empty.
    pub skipped: Vec<String>,
}

impl<'de> Deserialize<'de> for AuditDraw {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(AuditDraw {
                seed: f.required("seed")?,
                blind: f.required("blind")?,
                picks: f.required_list("picks")?,
                skipped: f.optional_list("skipped")?.unwrap_or_default(),
            })
        })
    }
}

/// `vani audit answer --json`: the label that was written.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditAnswered {
    pub key: String,
    pub verdict: String,
    pub reason: Option<String>,
    pub stratum: String,
    pub p_select: f64,
}

impl<'de> Deserialize<'de> for AuditAnswered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer, |f| {
            Ok(AuditAnswered {
                key: f.required("key")?,
                verdict: f.required("verdict")?,
                reason: f.optional("reason")?,
                stratum: f.required("stratum")?,
                p_select: f.required("p_select")?,
            })
        })
    }
}

/// The overlay picks added to a draw. Every overlay is on in vani by default;
/// `None` leaves one at vani's own default, and a number (0 included, which
/// turns it off) is sent. The random draw is the same whatever they are; their
/// answers are counted apart (cmd/vani/auditcmd.go). The app sends
/// `--soft-overlays`, so an overlay vani cannot run yet is skipped and named in
/// the draw's `skipped`, never an error that hides the cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AuditOverlays {
    /// "Teacher wants" disagreement picks (`--disagree`).
    pub disagree: Option<i64>,
    /// Postings nearest the owner's yes answers (`--yes-neighbours`); vani
    /// draws them only once its taste column passes.
    pub neighbours: Option<i64>,
    /// Random engineering-titled postings (`--engineering`).
    pub engineering: Option<i64>,
}

/// What a card shows: the posting as the jobs row contract names it, and its
/// description as plain text. Nothing here is the model's reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditCard {
    pub key: String,
    pub title: String,
    pub company: String,
    pub location: Option<String>,
    pub description: Option<String>,
}

impl AuditCard {
    /// At most this many characters of the description are shown.
    pub const MAX_DESCRIPTION: usize = 2500;

    /// From a job `vani jobs show` returned: title, company and location from
    /// its `row` (the versioned contract), else from the job's own fields (a
    /// vani that predates the row).
    pub fn new(job: &Job) -> AuditCard {
        let row = job.row.as_ref();
        let location = row
            .and_then(|r| r.location.clone())
            .or_else(|| job.location.clone());
        let description = job
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty());
        AuditCard {
            key: job.key.clone(),
            title: row.map_or(&job.title, |r| &r.title).clone(),
            company: row.map_or(&job.company, |r| &r.company).clone(),
            location: location.filter(|l| !l.trim().is_empty()),
            description: description
                .map(|d| d.graphemes(true).take(Self::MAX_DESCRIPTION).collect()),
        }
    }
}

/// Where the owner is in the week's draw: pure state, no I/O.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditSession {
    picks: Vec<AuditPick>,
    index: usize,
    answers: Vec<(String, AuditVerdict)>,
}

impl AuditSession {
    /// A duplicate key in the draw is shown once: an answer is one label per posting.
    pub fn new(picks: Vec<AuditPick>) -> AuditSession {
        let mut seen = HashSet::new();
        let picks = picks
            .into_iter()
            .filter(|p| seen.insert(p.key.clone()))
            .collect();
        AuditSession {
            picks,
            index: 0,
            answers: Vec::new(),
        }
    }

    pub fn picks(&self) -> &[AuditPick] {
        &self.picks
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// Each answered key and its verdict, in order.
    pub fn answers(&self) -> &[(String, AuditVerdict)] {
        &self.answers
    }

    pub fn current(&self) -> Option<&AuditPick> {
        self.picks.get(self.index)
    }

    pub fn is_done(&self) -> bool {
        self.index >= self.picks.len()
    }

    pub fn answered(&self) -> usize {
        self.answers.len()
    }

    /// "3 of 15", counting the card on screen.
    pub fn position(&self) -> String {
        format!(
            "{} of {}",
            if self.is_done() {
                self.picks.len()
            } else {
                self.index + 1
            },
            self.picks.len()
        )
    }

    /// Records the verdict for the card on screen and moves to the next. Call it
    /// only once `vani audit answer` succeeded, so a failed write never advances.
    /// Does nothing when the draw is finished.
    pub fn record(&mut self, verdict: AuditVerdict) {
        let Some(key) = self.current().map(|p| p.key.clone()) else {
            return;
        };
        self.answers.push((key, verdict));
        self.index += 1;
    }

    pub fn count(&self, v: AuditVerdict) -> usize {
        self.answers
            .iter()
            .filter(|(_, verdict)| *verdict == v)
            .count()
    }
}

#[derive(Clone)]
pub struct AuditClient {
    pub jobs: JobsClient,
}

impl AuditClient {
    /// The least time a draw is given. `vani audit` reads the whole ledger and
    /// scores the open pool before it draws: 14-18 s on a 31k-posting ledger
    /// (2026-11-14), too near the jobs client's 30 s. A client given a longer
    /// timeout keeps it; an answer keeps the jobs client's own.
    pub const DRAW_TIMEOUT: Duration = Duration::from_secs(60);
    pub(crate) const MAX_OUTPUT_BYTES: usize = 1 << 20;
    /// Bounds a draw: `vani audit` allows 100 + 100; more is not a draw.
    pub const MAX_PICKS: usize = 200;
    /// vani's own limit on --key.
    pub(crate) const MAX_KEY_BYTES: usize = 512;

    /// The most "teacher wants" picks the app asks for: vani's own cap is twice the
    /// random scored and dropped places, 2 x (5 + 10) with the default quotas.
    pub const MAX_DISAGREE: i64 = 30;
    /// The most yes-neighbour picks; vani counts them with the disagreement
    /// picks under the same cap, so the two together stay within `MAX_DISAGREE`.
    pub const MAX_NEIGHBOURS: i64 = 30;
    /// The most engineering picks: vani's own bound on a quota. They count on
    /// neither side of the cap.
    pub const MAX_ENGINEERING: i64 = 100;

    /// vani's own default overlay quotas (cmd/vani/auditcmd.go: defaultDisagree,
    /// defaultYesNeighbours, defaultEngineering), shown on a stepper the owner
    /// has not set. The app sends no flag for those, so vani's default applies.
    pub const DEFAULT_DISAGREE: i64 = 5;
    pub const DEFAULT_NEIGHBOURS: i64 = 3;
    pub const DEFAULT_ENGINEERING: i64 = 3;

    pub fn new(jobs: JobsClient) -> AuditClient {
        AuditClient { jobs }
    }

    /// This week's draw, with the model's readings left out of it (`--blind`)
    /// and the given overlay picks; with none given, vani's defaults.
    pub fn draw(&self, overlays: &AuditOverlays) -> anyhow::Result<AuditDraw> {
        let draw: AuditDraw = self.call(
            &Self::draw_arguments(overlays)?,
            Self::draw_timeout(self.jobs.timeout),
        )?;
        if draw.picks.len() > Self::MAX_PICKS {
            let message = format!(
                "vani audit drew {} postings; this app shows at most {}",
                draw.picks.len(),
                Self::MAX_PICKS
            );
            return Err(BankError::new(message, None).into());
        }
        for pick in &draw.picks {
            Self::answer_arguments(pick, AuditVerdict::Skip, None)?; // a malformed pick fails here, not mid-session
        }
        Ok(draw)
    }

    /// The card for a pick, through `vani jobs show`.
    pub fn card(&self, pick: &AuditPick) -> anyhow::Result<AuditCard> {
        Ok(AuditCard::new(&self.jobs.show(&pick.key)?))
    }

    /// Writes the verdict as a would_apply label carrying the pick's stratum and
    /// p_select, with what kept a maybe or a no from a yes when given.
    pub fn answer(
        &self,
        pick: &AuditPick,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
    ) -> anyhow::Result<AuditAnswered> {
        self.call(
            &Self::answer_arguments(pick, verdict, reason)?,
            self.jobs.timeout,
        )
    }

    /// One-tap "Would you apply?" on a posting the owner is looking at: vani takes the stratum
    /// and p_select from the posting's newest sampled impression, else records the label as manual.
    /// A maybe or a no may carry what kept it from a yes, as in the Audit tab.
    pub fn answer_shown(
        &self,
        key: &str,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
    ) -> anyhow::Result<AuditAnswered> {
        self.call(
            &Self::shown_answer_arguments(key, verdict, reason)?,
            self.jobs.timeout,
        )
    }

    /// vani refuses a second answer for a key with this phrase in its error.
    pub fn is_already_answered(error: &anyhow::Error) -> bool {
        error.to_string().contains("already answered")
    }

    /// `--shown` takes the stratum and p_select itself, so --source, --p-select and --seed are never sent.
    pub(crate) fn shown_answer_arguments(
        key: &str,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
    ) -> Result<Vec<String>, BankError> {
        if !Self::usable(key, Self::MAX_KEY_BYTES) {
            return Err(BankError::new("this posting has no usable key", None));
        }
        let mut args = ["audit", "answer", "--json", "--shown"]
            .map(String::from)
            .to_vec();
        args.push(format!("--key={key}"));
        args.push(format!("--verdict={}", verdict.raw_value()));
        args.extend(Self::reason_argument(verdict, reason)?);
        Ok(args)
    }

    /// `--soft-overlays` always, then each overlay the owner set, 0 included;
    /// one left `None` is not sent, so vani's default applies.
    pub(crate) fn draw_arguments(o: &AuditOverlays) -> Result<Vec<String>, BankError> {
        let disagree = o.disagree.unwrap_or(Self::DEFAULT_DISAGREE);
        let neighbours = o.neighbours.unwrap_or(Self::DEFAULT_NEIGHBOURS);
        let engineering = o.engineering.unwrap_or(Self::DEFAULT_ENGINEERING);
        let within = |what: &str, n: i64, max: i64| match (0..=max).contains(&n) {
            true => Ok(()),
            false => Err(BankError::new(
                format!("the {what} picks must be within 0 to {max}, got {n}"),
                None,
            )),
        };
        within("disagreement", disagree, Self::MAX_DISAGREE)?;
        within("yes-neighbour", neighbours, Self::MAX_NEIGHBOURS)?;
        if disagree + neighbours > Self::MAX_DISAGREE {
            let message = format!(
                "the disagreement and yes-neighbour picks together must be at most {}, got {}",
                Self::MAX_DISAGREE,
                disagree + neighbours
            );
            return Err(BankError::new(message, None));
        }
        within("engineering", engineering, Self::MAX_ENGINEERING)?;
        let mut args = ["audit", "--json", "--blind", "--soft-overlays"]
            .map(String::from)
            .to_vec();
        args.extend(o.disagree.map(|n| format!("--disagree={n}")));
        args.extend(o.neighbours.map(|n| format!("--yes-neighbours={n}")));
        args.extend(o.engineering.map(|n| format!("--engineering={n}")));
        Ok(args)
    }

    /// `=` forms, so a key that begins with a dash can never be read as a flag.
    /// A reason goes only with maybe or no, as vani requires.
    pub(crate) fn answer_arguments(
        pick: &AuditPick,
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
    ) -> Result<Vec<String>, BankError> {
        if !Self::usable(&pick.key, Self::MAX_KEY_BYTES) {
            return Err(BankError::new("an audit pick has no usable key", None));
        }
        let shown = || pick.key.graphemes(true).take(60).collect::<String>();
        if !Self::usable(&pick.stratum, 128) {
            return Err(BankError::new(
                format!("the audit pick {} has no usable stratum", shown()),
                None,
            ));
        }
        if !(pick.p_select > 0.0 && pick.p_select <= 1.0) {
            let message = format!(
                "the audit pick {} has an inclusion probability outside (0, 1]",
                shown()
            );
            return Err(BankError::new(message, None));
        }
        let mut args = ["audit", "answer", "--json"].map(String::from).to_vec();
        args.push(format!("--key={}", pick.key));
        args.push(format!("--verdict={}", verdict.raw_value()));
        args.push(format!("--source={}", pick.stratum));
        args.push(format!("--p-select={:?}", pick.p_select));
        args.extend(Self::reason_argument(verdict, reason)?);
        Ok(args)
    }

    /// The draw's timeout for a jobs client given `jobs`: never below `DRAW_TIMEOUT`.
    pub(crate) fn draw_timeout(jobs: Duration) -> Duration {
        jobs.max(Self::DRAW_TIMEOUT)
    }

    /// Text vani can take as one argument: not empty, bounded, and with no NUL in it.
    fn usable(text: &str, max_bytes: usize) -> bool {
        !text.is_empty() && text.len() <= max_bytes && !text.contains('\0')
    }

    fn reason_argument(
        verdict: AuditVerdict,
        reason: Option<AuditReason>,
    ) -> Result<Option<String>, BankError> {
        if reason.is_some() && !AuditReason::allowed(verdict) {
            let message = format!(
                "a reason goes with a maybe or a no, not with {}",
                verdict.title()
            );
            return Err(BankError::new(message, None));
        }
        Ok(reason.map(|r| format!("--reason={}", r.raw_value())))
    }

    fn call<T: DeserializeOwned + 'static>(
        &self,
        args: &[String],
        timeout: Duration,
    ) -> anyhow::Result<T> {
        vani_process::call(
            &self.jobs.vani_binary,
            args,
            self.jobs.config_path.as_deref(),
            self.jobs.state_dir.as_deref(),
            None,
            timeout,
            Self::MAX_OUTPUT_BYTES,
            "this vani is too old for the Audit; rebuild the app",
            None,
        )
    }
}

#[cfg(test)]
mod tests;
