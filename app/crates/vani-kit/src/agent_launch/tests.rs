//! Ports `AgentLaunchTests.swift`. -VaniApplyNoAgent: a rig leaves the shared login agent alone only when it
//! says YES plainly; anything else registers, and a near miss is reported.

use super::*;

const EXE: &str = "/Applications/Vani Apply.app/Contents/MacOS/VaniApply";
const SWITCH: &str = AgentLaunch::ARGUMENT;

fn from(arguments: &[&str]) -> (AgentLaunch, Option<String>) {
    AgentLaunch::from(
        &arguments
            .iter()
            .map(|a| (*a).to_owned())
            .collect::<Vec<_>>(),
    )
}

fn read(rest: &[&str]) -> (AgentLaunch, Option<String>) {
    from(&[&[EXE], rest].concat())
}

#[test]
fn absent_registers_silently() {
    assert_eq!(read(&[]), (AgentLaunch::Register, None));
    // macOS adds its own launch arguments; they are not the switch.
    let finder = [
        "-NSDocumentRevisionsDebugMode",
        "YES",
        "-ApplePersistenceIgnoreState",
        "YES",
    ];
    assert_eq!(read(&finder), (AgentLaunch::Register, None));
    assert_eq!(from(&[]), (AgentLaunch::Register, None));
}

#[test]
fn truthy_leaves_the_agent_alone() {
    for v in ["YES", "yes", "Yes", "TRUE", "true", "1", " YES ", "\tyes"] {
        assert_eq!(read(&[SWITCH, v]), (AgentLaunch::LeaveAlone, None), "{v:?}");
    }
}

#[test]
fn falsy_registers_silently() {
    for v in ["NO", "no", "FALSE", "false", "0"] {
        assert_eq!(read(&[SWITCH, v]), (AgentLaunch::Register, None), "{v:?}");
    }
}

#[test]
fn empty_or_garbage_registers_and_says_why() {
    for v in [
        "", " ", "maybe", "YESS", "2", "on", "y", "\0", "YES\nNO", "YES\n",
    ] {
        let (mode, problem) = read(&[SWITCH, v]);
        assert_eq!(mode, AgentLaunch::Register, "{v:?}");
        assert!(problem.is_some(), "{v:?}");
    }
}

#[test]
fn a_missing_value_registers_and_says_why() {
    let problem =
        "-VaniApplyNoAgent has no value; give YES to leave the login agent alone. Registering it.";
    assert_eq!(
        read(&[SWITCH]),
        (AgentLaunch::Register, Some(problem.to_owned()))
    );
    // The next token is another flag, not a value.
    let flag = [SWITCH, "-NSDocumentRevisionsDebugMode", "YES"];
    assert_eq!(
        read(&flag),
        (AgentLaunch::Register, Some(problem.to_owned()))
    );
}

#[test]
fn the_last_occurrence_wins() {
    assert_eq!(
        read(&[SWITCH, "NO", SWITCH, "YES"]).0,
        AgentLaunch::LeaveAlone
    );
    assert_eq!(
        read(&[SWITCH, "YES", SWITCH, "NO"]).0,
        AgentLaunch::Register
    );
    assert_eq!(read(&[SWITCH, "YES", SWITCH]).0, AgentLaunch::Register);
}

#[test]
fn near_misses_register_and_say_why() {
    for a in [
        "-VaniApplyNoAgent=YES",
        "-vaniapplynoagent",
        "-VANIAPPLYNOAGENT",
    ] {
        let (mode, problem) = read(&[a, "YES"]);
        assert_eq!(mode, AgentLaunch::Register, "{a}");
        assert_eq!(
            problem,
            Some(format!(
                "\"{a}\" is not -VaniApplyNoAgent YES. Registering the login agent."
            ))
        );
    }
    // Argument 0 is the executable, never the switch.
    assert_eq!(from(&[SWITCH, "YES"]), (AgentLaunch::Register, None));
    assert_eq!(from(&[SWITCH]), (AgentLaunch::Register, None));
}

#[test]
fn an_oversized_value_is_capped_in_the_problem() {
    let (mode, problem) = read(&[SWITCH, &"é".repeat(100_000)]);
    assert_eq!(mode, AgentLaunch::Register);
    assert!(problem.expect("a problem").chars().count() < 200);
}
