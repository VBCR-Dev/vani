//! Ports `macos/Sources/vani-schedule-agent/main.swift`.
//!
//! The Vani schedule agent: a login item (the app registers it with SMAppService when the owner turns on "Run on
//! schedule") that keeps `vani daemon` running, the one thing that fires the daily run. See `vani_kit::schedule_agent`
//! for the design.
//!
//! It runs the `vani` bundled beside it with the config and state folder the app saved (both pinned in the child's
//! environment), reads the decision model's key from the login Keychain for each start (bounded; a missing key means
//! the model is off, and the daemon says so in daemon.json), and starts the daemon again, with a doubling wait up to
//! five minutes, when it ends. It listens on nothing: no Mach service, no socket. SIGTERM (turning the switch off,
//! logout) ends the daemon cleanly first.

use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use vani_kit::drafting::{DraftRunnerKeySource, candidates, item_metadata, locate};
use vani_kit::schedule_agent::{self, ScheduleLog, ScheduleSupervisor, ScheduleSupervisorOptions};
use vani_kit::{app_group, vani_process};

fn fail(message: &str) -> ExitCode {
    eprintln!("vani-schedule-agent: {message}");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("vani-schedule-agent {}", schedule_agent::LABEL);
        return ExitCode::SUCCESS;
    }
    let argv0 = std::env::args().next().unwrap_or_default();
    let vani = vani_process::helpers_directory(&argv0, std::env::current_exe().ok().as_deref())
        .join("vani");
    let log = schedule_agent::log_url(&vani_process::default_state_dir());
    let Ok(store) = app_group::store_directory() else {
        // stderr is discarded (the plist sets no StandardErrorPath). The fixed line goes to the default state log, then
        // the failure makes launchd try again. The error is not shown: it can carry a path.
        schedule_agent::report_store_failure(&log, &ScheduleLog::new());
        return fail("the apply store is unavailable");
    };

    // Registered before anything starts, so a stop during the first Keychain wait is not missed.
    let (terminate, terminated) = mpsc::channel();
    if let Err(error) = schedule_agent::on_termination(terminate) {
        return fail(&format!("cannot wait for a stop: {error}"));
    }

    let (attempt_store, attempt_vani) = (store.clone(), vani.clone());
    let attempt = move || {
        let keys = DraftRunnerKeySource::AnthropicAccount(locate(&candidates()));
        schedule_agent::attempt(
            &attempt_store,
            &attempt_vani,
            keys,
            schedule_agent::KEYCHAIN_TIMEOUT,
            None,
        )
    };
    let (print_store, print_vani) = (store.clone(), vani.clone());
    let options = ScheduleSupervisorOptions {
        current_fingerprint: Arc::new(move || {
            schedule_agent::current_fingerprint(&print_store, Some(&print_vani))
        }),
        key_metadata: Some(Arc::new(move || {
            item_metadata(&schedule_agent::decision_key_service(&store, Some(&vani)))
        })),
        ..Default::default()
    };
    let supervisor = Arc::new(ScheduleSupervisor::new(Arc::new(attempt), log, options));
    let (finish, finished) = mpsc::channel::<()>();

    // launchd's ExitTimeOut (60 s in the plist) is longer than the daemon's stop grace, so this finishes first.
    let stopping = Arc::clone(&supervisor);
    std::thread::spawn(move || {
        if terminated.recv().is_err() {
            return;
        }
        stopping.stop();
        if finished.recv_timeout(schedule_agent::STOP_GRACE + Duration::from_secs(10))
            == Err(mpsc::RecvTimeoutError::Timeout)
        {
            // The watch loop did not reach its end. SIGKILL the child, then give it a moment to be reaped.
            stopping.force_stop_child();
            let _ = finished.recv_timeout(Duration::from_secs(2));
        }
        std::process::exit(0);
    });
    supervisor.run();
    drop(finish);
    ExitCode::SUCCESS
}
