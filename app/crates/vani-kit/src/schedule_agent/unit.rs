//! "Run on schedule" where systemd keeps the user's services: one unit in the user's systemd folder that runs
//! vani-schedule-agent from sign-in on. The switch writes it, and turning the switch off removes it.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{HELPER_NAME, LABEL, ScheduleAgentBundleCopy};
use crate::agent::{is_control, sentence};
use crate::app_group::home_directory;
use crate::chrome_connector::{is_executable, replace_file};
use crate::schedule_toggle::{ScheduleToggleFault, ScheduleToggleRegistration};
use crate::vani_process;

const ASK_TIMEOUT: Duration = Duration::from_secs(20);
/// Longer than the unit's `TimeoutStopSec`: a daemon may be ending a run.
const STOP_TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleUnit {
    pub systemctl: PathBuf,
    /// Where the user's own units are: `~/.config/systemd/user`.
    pub units: PathBuf,
    pub helper: PathBuf,
    /// The app's store folder. The service manager does not have this app's environment, so the unit names it.
    pub store: PathBuf,
}

impl ScheduleUnit {
    /// The unit for the schedule agent beside `vani`, or nothing on a system without systemd.
    pub fn for_current_user(vani: &Path, store: &Path) -> Option<Self> {
        if cfg!(any(target_os = "macos", windows)) {
            return None;
        }
        let systemctl = ["/usr/bin/systemctl", "/bin/systemctl"]
            .map(PathBuf::from)
            .into_iter()
            .find(|p| p.exists())?;
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home_directory().join(".config"));
        Some(Self {
            systemctl,
            units: config.join("systemd/user"),
            helper: vani.with_file_name(HELPER_NAME),
            store: store.to_owned(),
        })
    }

    pub fn name() -> String {
        format!("{LABEL}.service")
    }

    pub fn file(&self) -> PathBuf {
        self.units.join(Self::name())
    }

    /// Whether the switch can turn it on, and whether it is on.
    pub fn read(&self) -> (ScheduleAgentBundleCopy, ScheduleToggleRegistration) {
        let copy = if !is_executable(&self.helper) {
            ScheduleAgentBundleCopy::Unusable(
                "The schedule agent helper is not in this copy of the app.".to_owned(),
            )
        } else if let Err(why) = self.ask(&["show", "--property=Version"], ASK_TIMEOUT) {
            let why = sentence(why.text());
            ScheduleAgentBundleCopy::Unusable(format!(
                "systemd does not answer for your services here: {why}"
            ))
        } else {
            ScheduleAgentBundleCopy::Ready
        };
        // It fails for a unit that is off, and for one that is not there.
        let is_on = self
            .ask(&["is-enabled", &Self::name()], ASK_TIMEOUT)
            .is_ok_and(|said| said.trim() == "enabled");
        let registration = if is_on {
            ScheduleToggleRegistration::Enabled
        } else {
            ScheduleToggleRegistration::NotRegistered
        };
        (copy, registration)
    }

    /// Starts the agent now and at each sign-in.
    pub fn register(&self) -> Result<(), ScheduleToggleFault> {
        let unit = self.unit()?;
        std::fs::create_dir_all(&self.units)
            .and_then(|()| replace_file(&self.file(), unit.as_bytes()))
            .map_err(io_fault)?;
        self.ask(&["daemon-reload"], ASK_TIMEOUT)?;
        self.ask(&["enable", &Self::name()], ASK_TIMEOUT)?;
        // Not only a start: one that runs from a copy of the app that was replaced must not go on.
        self.ask(&["restart", &Self::name()], STOP_TIMEOUT)?;
        Ok(())
    }

    /// Stops the agent, which ends the daemon first, and takes the unit away.
    pub fn unregister(&self) -> Result<(), ScheduleToggleFault> {
        self.ask(&["disable", "--now", &Self::name()], STOP_TIMEOUT)?;
        match std::fs::remove_file(self.file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io_fault(e)),
            _ => {}
        }
        self.ask(&["daemon-reload"], ASK_TIMEOUT)?;
        Ok(())
    }

    /// No key and no config is in it: the agent reads both for each start. KillMode leaves the daemon to the agent,
    /// whose 45 s for it to end a run are inside TimeoutStopSec.
    fn unit(&self) -> Result<String, ScheduleToggleFault> {
        // systemd refuses these in the name of a program, however they are written.
        if self.helper.to_string_lossy().contains(['"', '\'', '\\']) {
            return Err(unwritable());
        }
        let helper = quoted(&self.helper)?;
        let store = quoted(&self.store)?;
        Ok(format!(
            "# Written by Vani Apply for \"Run on schedule\". Turning that off removes this file.\n\
             [Unit]\n\
             Description=Vani schedule agent\n\
             \n\
             [Service]\n\
             ExecStart=\"{helper}\"\n\
             Environment=\"VANI_APPLY_STORE_DIR={store}\"\n\
             Restart=on-failure\n\
             RestartSec=30\n\
             KillMode=mixed\n\
             TimeoutStopSec=60\n\
             \n\
             [Install]\n\
             WantedBy=default.target\n"
        ))
    }

    /// `systemctl --user <arguments>`: what it wrote, or why it failed.
    fn ask(&self, arguments: &[&str], timeout: Duration) -> Result<String, ScheduleToggleFault> {
        let arguments: Vec<&str> = ["--user"].iter().chain(arguments).copied().collect();
        let environment = vani_process::environment(None, None, None, None);
        let done = vani_process::run(
            &self.systemctl,
            &arguments,
            &environment,
            None,
            timeout,
            64 * 1024,
            None,
            None,
        );
        if done.status == Some(0) {
            return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
        }
        let why = match (done.launch_error, done.timed_out) {
            (Some(error), _) => error,
            (None, true) => format!("systemctl did not finish within {} s", timeout.as_secs()),
            (None, false) => match String::from_utf8_lossy(&done.stderr).trim() {
                "" => format!("systemctl {} failed", arguments[1]),
                said => said.to_owned(),
            },
        };
        Err(ScheduleToggleFault::Message(sentence(&why)))
    }
}

fn io_fault(error: io::Error) -> ScheduleToggleFault {
    ScheduleToggleFault::Message(sentence(&error.to_string()))
}

/// A path as it stands between double quotes in a unit file.
fn quoted(path: &Path) -> Result<String, ScheduleToggleFault> {
    path.to_str()
        .filter(|text| !text.chars().any(is_control))
        .map(|text| {
            text.replace('\\', r"\\")
                .replace('"', "\\\"")
                .replace('%', "%%")
        })
        .ok_or_else(unwritable)
}

fn unwritable() -> ScheduleToggleFault {
    ScheduleToggleFault::Message(
        "systemd cannot take the path of this app or its store: it has a quote, a backslash or a line break in it.".to_owned(),
    )
}

#[cfg(all(test, unix))]
mod tests;
