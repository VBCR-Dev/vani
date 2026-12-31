//! Ports `ScheduleToggleTests.swift`: the Pipeline tab's "Run on schedule" switch as a function of the registration, the
//! last error and the daemon `vani status` reports. No SMAppService is touched. Left out: a stock NSError's own text
//! (`classify` takes the text). `testPrepareReportsWhatBecameOfTheDecisionKey` is `DraftRunner`'s and is the last test here.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::agent::CAP;
use crate::bank_validator::BankError;
use crate::drafting::{
    DraftRunner, DraftRunnerKeyOutcome, DraftRunnerOptions, DraftRunnerPrepared, KeyLookup,
};
use crate::pipeline::PipelineStatusDaemonModel;
use ScheduleAgentBundleCopy::{Absent, Ready};
use ScheduleToggleRegistration::{Enabled, NotFound, NotRegistered, RequiresApproval};

const REGISTRATIONS: [ScheduleToggleRegistration; 4] =
    [NotRegistered, Enabled, RequiresApproval, NotFound];

fn make(r: ScheduleToggleRegistration, daemon: Option<&PipelineStatusDaemon>) -> ScheduleToggle {
    ScheduleToggle::make(r, None, daemon, false, &Absent)
}

fn copied(
    r: ScheduleToggleRegistration,
    daemon: Option<&PipelineStatusDaemon>,
    copy: &ScheduleAgentBundleCopy,
) -> ScheduleToggle {
    ScheduleToggle::make(r, None, daemon, false, copy)
}

fn running(model: Option<PipelineStatusDaemonModel>) -> PipelineStatusDaemon {
    PipelineStatusDaemon {
        pid: Some(4242),
        model,
        ..PipelineStatusDaemon::new(true)
    }
}

fn stopped(reason: &str) -> PipelineStatusDaemon {
    PipelineStatusDaemon {
        reason: Some(reason.to_owned()),
        ..PipelineStatusDaemon::new(false)
    }
}

fn model(enabled: bool, reason: Option<&str>) -> Option<PipelineStatusDaemonModel> {
    let key_env = Some("OPENROUTER_API_KEY".to_owned());
    Some(PipelineStatusDaemonModel::new(
        enabled,
        key_env,
        reason.map(str::to_owned),
        None,
    ))
}

fn detail(toggle: &ScheduleToggle) -> &str {
    toggle.detail.as_deref().unwrap_or_default()
}

#[test]
fn off_by_default_and_says_nothing_fires_the_run() {
    let t = make(
        NotRegistered,
        Some(&stopped("no daemon has announced itself")),
    );
    assert!(!t.is_on && t.is_enabled && !t.offers_repair);
    assert_eq!(
        (t.headline.as_str(), t.tone),
        ("Off", ScheduleToggleTone::Normal)
    );
}

#[test]
fn enabled_and_the_daemon_running_is_kept() {
    let t = make(Enabled, Some(&running(None)));
    assert!(t.is_on);
    assert_eq!(
        (t.headline.as_str(), t.tone),
        (
            "Keeping the schedule (pid 4242)",
            ScheduleToggleTone::Normal
        )
    );
    assert_eq!(t.detail, None);
    assert_eq!(
        make(Enabled, Some(&running(model(true, None)))).tone,
        ScheduleToggleTone::Normal
    );
}

#[test]
fn enabled_with_the_model_disabled_is_a_warning_that_says_how_to_fix_it() {
    let t = make(
        Enabled,
        Some(&running(model(
            false,
            Some("OPENROUTER_API_KEY is not set"),
        ))),
    );
    assert!(t.is_on);
    assert_eq!(t.tone, ScheduleToggleTone::Warning);
    assert!(t.headline.contains("decision model off"));
    for want in [
        "OPENROUTER_API_KEY is not set",
        "openrouter-api-key",
        "turn this off and on",
    ] {
        assert!(detail(&t).contains(want), "{want} in {}", detail(&t));
    }
}

/// The warning in `vani status` goes away only once a daemon announces itself; until then
/// the switch says it is on but has nothing running, and offers the repair.
#[test]
fn enabled_but_no_daemon_yet_offers_register_again() {
    let t = make(Enabled, Some(&stopped("no daemon has announced itself")));
    assert!(t.is_on && t.offers_repair && t.offers_login_items);
    assert_eq!(t.tone, ScheduleToggleTone::Warning);
    assert!(t.headline.contains("no daemon has started"));
    assert!(
        detail(&t).contains("logs/vani.err.log")
            && detail(&t).contains("no daemon has announced itself")
    );
}

#[test]
fn a_stale_daemon_record_is_not_a_keeper() {
    let gone = stopped("the daemon recorded as pid 99 is gone (it did not exit cleanly)");
    let t = make(
        Enabled,
        Some(&PipelineStatusDaemon {
            pid: Some(99),
            ..gone
        }),
    );
    assert!(t.headline.contains("no daemon has started"));
    assert!(detail(&t).contains("is gone"));
}

#[test]
fn an_unknown_daemon_state_is_not_called_kept() {
    let unasked = make(Enabled, None);
    assert_eq!(
        (unasked.headline.as_str(), detail(&unasked)),
        ("On", "Checking whether the daemon is running…")
    );
    let unreadable = PipelineStatusDaemon {
        ok: false,
        ..stopped("daemon record is corrupt")
    };
    let t = make(Enabled, Some(&unreadable));
    assert_eq!(t.tone, ScheduleToggleTone::Warning);
    assert!(!t.headline.contains("Keeping"));
    assert_eq!(detail(&t), "daemon record is corrupt");
}

#[test]
fn waiting_for_approval_points_at_login_items() {
    let t = make(RequiresApproval, None);
    assert!(t.is_on, "the owner asked for it");
    assert_eq!(t.tone, ScheduleToggleTone::Warning);
    assert!(t.offers_login_items && detail(&t).contains("Login Items"));
    // Even a daemon that happens to run does not make an unapproved login item kept.
    assert_eq!(
        make(RequiresApproval, Some(&running(None))).headline,
        "Waiting for your approval"
    );
}

#[test]
fn another_daemon_running_while_off_is_named_not_claimed() {
    let t = make(NotRegistered, Some(&running(None)));
    assert!(!t.is_on);
    assert!(t.headline.contains("a daemon is running") && detail(&t).contains("ledger lock"));
}

#[test]
fn not_found_means_this_copy_cannot_register_it() {
    let t = make(NotFound, None);
    assert!(!t.is_on && !t.is_enabled);
    assert_eq!(t.tone, ScheduleToggleTone::Problem);
    assert!(detail(&t).contains("bundle.sh"));
}

/// ServiceManagement reports `.notFound` for an agent it has never registered, which is
/// this app's schedule agent until the switch is turned on. A bundle inspect of `Ready`
/// is what makes that registrable; the old reading disabled the switch and said to rebuild.
#[test]
fn not_found_with_a_ready_bundle_is_the_same_as_never_registered() {
    for daemon in [
        None,
        Some(stopped("no daemon has announced itself")),
        Some(running(None)),
    ] {
        let daemon = daemon.as_ref();
        assert_eq!(
            copied(NotFound, daemon, &Ready),
            make(NotRegistered, daemon)
        );
    }
    let t = copied(NotFound, None, &Ready);
    assert!(t.is_enabled);
    assert_eq!(t.headline, "Off");
    let alone = ScheduleToggle::make(NotFound, None, Some(&running(None)), true, &Ready);
    assert!(!alone.is_enabled && alone.headline.contains("Left alone"));
}

#[test]
fn an_unusable_plist_says_why_and_stays_off() {
    let why = "The schedule agent plist is empty.";
    let copy = ScheduleAgentBundleCopy::Unusable(why.to_owned());
    for r in [NotFound, NotRegistered] {
        let t = copied(r, None, &copy);
        assert!(!t.is_on && !t.is_enabled);
        assert_eq!(
            t.headline,
            "This copy of the app cannot register the schedule agent"
        );
        assert_eq!(detail(&t), why);
    }
    // A refused register is shown as the error, and an agent that is already on can be turned off.
    assert_eq!(
        detail(&ScheduleToggle::make(
            NotFound,
            Some("boom"),
            None,
            false,
            &copy
        )),
        "boom"
    );
    let on = copied(Enabled, Some(&running(None)), &copy);
    assert!(on.is_on && on.is_enabled);
}

#[test]
fn an_error_is_capped_and_has_no_control_characters() {
    let error = format!("no\0pe {}", "x".repeat(400));
    let t = ScheduleToggle::make(NotRegistered, Some(&error), None, false, &Absent);
    assert!(detail(&t).starts_with("nope x") && detail(&t).ends_with('…'));
    assert_eq!(detail(&t).chars().count(), CAP + 1);
}

#[test]
fn turning_on_a_service_the_system_has_no_record_of_registers() {
    use ScheduleToggleOrder::{Leave, Register, Replace, Unregister};
    for (on, repair, status, want) in [
        (true, false, NotFound, Register),
        (true, false, NotRegistered, Register),
        (false, false, NotFound, Leave),
        (false, true, NotFound, Leave),
        (true, true, NotFound, Replace),
        (true, false, Enabled, Leave),
        (true, true, Enabled, Replace),
        (false, true, Enabled, Unregister),
        (false, false, RequiresApproval, Unregister),
    ] {
        assert_eq!(
            ScheduleToggle::order(on, repair, status),
            want,
            "{on} {repair} {status:?}"
        );
    }
}

#[test]
fn a_missing_job_and_an_already_registered_agent_are_not_generic_failures() {
    use ScheduleToggleFault as Fault;
    let ours = |code, text: &str| Fault::classify(Fault::SM_APP_SERVICE_ERROR_DOMAIN, code, text);
    assert_eq!(
        ours(Fault::SM_ERROR_JOB_NOT_FOUND, "gone"),
        Fault::JobMissing
    );
    assert_eq!(
        ours(Fault::SM_ERROR_ALREADY_REGISTERED, "there"),
        Fault::AlreadyRegistered
    );
    assert_eq!(
        ours(3, "bad\nplist"),
        Fault::Message("bad plist".to_owned())
    );
    let foreign = Fault::classify("other", Fault::SM_ERROR_JOB_NOT_FOUND, "not ours");
    assert_eq!(foreign, Fault::Message("not ours".to_owned()));
    assert_eq!(
        Fault::classify("other", 1, " \n\0").text(),
        "The system refused."
    );
}

#[test]
fn a_stale_status_read_is_dropped_when_a_change_starts() {
    let mut epoch = ScheduleToggleEpoch::new();
    let first = epoch.current();
    let change = epoch.begin();
    assert!(!epoch.is_current(first) && epoch.is_current(change));
    let published = epoch.begin();
    assert!(
        !epoch.is_current(change),
        "a read that started during the change does not publish over it"
    );
    assert!(epoch.is_current(published));
}

#[test]
fn a_failed_change_shows_the_error_and_keeps_the_switch_where_the_system_has_it() {
    let failed = |r, error, daemon| ScheduleToggle::make(r, Some(error), daemon, false, &Absent);
    let t = failed(NotRegistered, "Operation not permitted", None);
    assert!(!t.is_on);
    assert_eq!(
        (t.tone, detail(&t)),
        (ScheduleToggleTone::Problem, "Operation not permitted")
    );
    let still = failed(Enabled, "could not unregister", Some(&running(None)));
    assert!(
        still.is_on,
        "a failed unregister leaves it registered, and the switch says so"
    );
}

/// No combination is blank, and a rig that leaves the agents alone can never be switched.
#[test]
fn every_combination_says_something() {
    let unreadable = PipelineStatusDaemon {
        ok: false,
        ..PipelineStatusDaemon::new(false)
    };
    let off = running(Some(PipelineStatusDaemonModel::new(
        false, None, None, None,
    )));
    let daemons = [
        None,
        Some(running(None)),
        Some(off),
        Some(PipelineStatusDaemon::new(false)),
        Some(unreadable),
    ];
    for r in REGISTRATIONS {
        for daemon in &daemons {
            for error in [None, Some("boom")] {
                for copy in [
                    Absent,
                    Ready,
                    ScheduleAgentBundleCopy::Unusable("why".to_owned()),
                ] {
                    let t = ScheduleToggle::make(r, error, daemon.as_ref(), false, &copy);
                    assert!(!t.headline.is_empty());
                    let alone = ScheduleToggle::make(r, error, daemon.as_ref(), true, &copy);
                    assert!(
                        !alone.is_enabled && alone.headline.contains("Left alone"),
                        "{r:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn prepare_reports_what_became_of_the_decision_key() {
    let outcome = |lookup: KeyLookup, with_key| {
        let keychain_timeout = Duration::from_millis(300);
        let options = DraftRunnerOptions {
            keychain_timeout,
            decision_key: Some(lookup),
            ..Default::default()
        };
        let runner = DraftRunner::new(Path::new("/opt/vani/vani"), options);
        match runner.prepare(&["run-once".to_owned()], with_key, true) {
            DraftRunnerPrepared::Launch(launch) => launch.decision_key,
            DraftRunnerPrepared::Refused(reply) => panic!("refused: {:?}", reply.error),
        }
    };
    let found =
        |key: Option<&'static str>| -> KeyLookup { Arc::new(move || Ok(key.map(str::to_owned))) };
    assert_eq!(
        outcome(found(Some("k")), true),
        DraftRunnerKeyOutcome::Present
    );
    assert_eq!(outcome(found(None), true), DraftRunnerKeyOutcome::NotFound);
    assert_eq!(
        outcome(found(Some("")), true),
        DraftRunnerKeyOutcome::NotFound
    );
    assert_eq!(
        outcome(found(Some("k")), false),
        DraftRunnerKeyOutcome::NotRequested
    );
    let denied: KeyLookup = Arc::new(|| {
        Err(BankError::new(
            "Keychain refused access to openrouter-api-key (status -25293)",
            None,
        ))
    });
    assert!(
        matches!(outcome(denied, true), DraftRunnerKeyOutcome::Failed(why) if why.contains("-25293"))
    );
    let hung: KeyLookup = Arc::new(|| {
        std::thread::sleep(Duration::from_secs(30));
        Ok(Some("late".to_owned()))
    });
    assert!(
        matches!(outcome(hung, true), DraftRunnerKeyOutcome::Failed(why) if why.contains("not answered"))
    );
}
