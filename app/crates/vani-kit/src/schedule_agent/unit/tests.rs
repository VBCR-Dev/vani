//! The unit over a stand-in `systemctl` that keeps what is enabled in a file. No service manager is touched.

use super::*;
use crate::agent::tests::script;
use ScheduleAgentBundleCopy::{Ready, Unusable};
use ScheduleToggleRegistration::{Enabled, NotRegistered};

fn unit(dir: &Path) -> ScheduleUnit {
    let systemctl = dir.join("systemctl");
    script(
        &systemctl,
        "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/calls\"\n\
         if [ -f \"$d/down\" ]; then echo 'Failed to connect to bus: No medium found' >&2; exit 1; fi\n\
         case \"$2\" in\n\
         is-enabled) [ -f \"$d/on\" ] && echo enabled && exit 0; echo disabled; exit 1 ;;\n\
         enable) touch \"$d/on\" ;;\n\
         disable) rm -f \"$d/on\" ;;\n\
         esac\n",
    );
    script(&dir.join(HELPER_NAME), "#!/bin/sh\n");
    let units = dir.join("config/systemd/user");
    ScheduleUnit {
        systemctl,
        units,
        helper: dir.join(HELPER_NAME),
        store: dir.join("store"),
    }
}

fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_switch_writes_the_unit_starts_it_and_takes_it_away() {
    let dir = tempfile::tempdir().unwrap();
    let unit = unit(dir.path());
    assert_eq!(unit.read(), (Ready, NotRegistered));
    unit.register().unwrap();
    assert_eq!(unit.read(), (Ready, Enabled));
    let text = std::fs::read_to_string(unit.file()).unwrap();
    for line in [
        format!("ExecStart=\"{}\"", unit.helper.display()),
        format!(
            "Environment=\"VANI_APPLY_STORE_DIR={}\"",
            unit.store.display()
        ),
        "WantedBy=default.target".to_owned(),
    ] {
        assert!(text.lines().any(|l| l == line), "{line} is not in\n{text}");
    }
    let name = ScheduleUnit::name();
    assert!(calls(dir.path()).ends_with(&[
        "--user daemon-reload".to_owned(),
        format!("--user enable {name}"),
        format!("--user restart {name}"),
        "--user show --property=Version".to_owned(),
        format!("--user is-enabled {name}"),
    ]));
    unit.unregister().unwrap();
    assert_eq!(unit.read(), (Ready, NotRegistered));
    assert!(!unit.file().exists());
}

#[test]
fn a_missing_helper_or_service_manager_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let unit = unit(dir.path());
    std::fs::write(dir.path().join("down"), "").unwrap();
    let (Unusable(why), NotRegistered) = unit.read() else {
        panic!("read as ready")
    };
    assert!(why.contains("Failed to connect to bus"), "{why}");
    assert!(
        unit.register()
            .unwrap_err()
            .text()
            .contains("Failed to connect to bus")
    );
    std::fs::remove_file(&unit.helper).unwrap();
    assert!(matches!(unit.read().0, Unusable(why) if why.contains("helper")));
    let gone = ScheduleUnit {
        systemctl: dir.path().join("none"),
        ..unit
    };
    assert!(gone.register().is_err());
}

#[test]
fn a_path_cannot_add_to_the_unit() {
    let odd = ScheduleUnit {
        systemctl: PathBuf::new(),
        units: PathBuf::new(),
        helper: "/a b/100%/$HOME/x".into(),
        store: r#"/s/"q"/\x%h"#.into(),
    };
    // `systemd-analyze verify` finds the program under this name; a doubled dollar it takes as it stands.
    let text = odd.unit().unwrap();
    assert!(text.contains(r#"ExecStart="/a b/100%%/$HOME/x""#), "{text}");
    assert!(
        text.contains(r#"Environment="VANI_APPLY_STORE_DIR=/s/\"q\"/\\x%%h""#),
        "{text}"
    );
    for bad in ["/a\nExecStartPre=/bin/x", "/a\"/x", "/a'/x", r"/a\x"] {
        assert!(
            ScheduleUnit {
                helper: bad.into(),
                ..odd.clone()
            }
            .unit()
            .is_err(),
            "{bad}"
        );
    }
}
