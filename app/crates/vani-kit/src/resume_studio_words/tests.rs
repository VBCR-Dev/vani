//! Ports `ResumeWordsTests` (ResumeStudioTests.swift), and the words' tests of ResumeVersionsTests.swift and
//! ResumeEditTests.swift.

use std::collections::BTreeSet;
use std::path::PathBuf;

use regex::Regex;

use super::*;
use crate::resume_studio::ResumeEstimate;
use crate::resume_studio::tests::{SAVED, decode, strings};

fn fail(code: &str, message: &str) -> ResumeFailure {
    ResumeFailure::new(code, message, None, false, None)
}

fn say(code: &str, message: &str) -> ResumeFailureText {
    failure(&fail(code, message), None).unwrap()
}

#[test]
fn every_code_has_words_and_an_owners_stop_has_none() {
    for code in KNOWN_CODES.iter().filter(|c| **c != "cancelled") {
        let t = say(code, "the detail");
        assert!(!t.message.is_empty(), "{code}");
        // "too_large" and the like say only vani's own words; the default arm is the one that names the code.
        assert!(
            !say(code, "").message.starts_with("The resume step failed"),
            "{code} falls through to the default words"
        );
    }
    assert_eq!(failure(&fail("cancelled", "stopped"), None), None);
    assert!(say("future_code", "").message.contains("future_code"));
    assert_eq!(
        say("future_code", "jobs resume: vani's own words").message,
        "vani's own words"
    );
}

#[test]
fn the_codes_words_say_what_the_owner_can_do() {
    let busy = say("busy", "d");
    assert!(busy.message.contains("Nothing was spent") && busy.can_retry);
    let changed = say("kb_changed", "d");
    assert!(changed.message.contains("knowledge base changed") && changed.can_retry);
    assert_eq!(changed.offer, Some(ResumeOffer::BuildAgain));
    let nm = say("no_model", "the provider has no price for claude-opus-5-5");
    assert_eq!(
        nm.offer,
        Some(ResumeOffer::BuildBase),
        "Build base anyway is offered, never done"
    );
    assert!(nm.message.contains("nothing was spent"));
    let mut f = fail("stale", "d");
    f.eligibility = Some(ResumeEligibility {
        state: "stale".into(),
        reworded: strings(&["b1"]),
        gone: strings(&["b2", "b3"]),
        ..Default::default()
    });
    let stale = failure(&f, None).unwrap();
    assert_eq!(stale.offer, Some(ResumeOffer::Revalidate));
    assert!(
        stale.message.contains("1 reworded, 2 gone"),
        "{}",
        stale.message
    );
    f.eligibility = Some(ResumeEligibility {
        state: "stale".into(),
        unverified: strings(&["b7"]),
        ..Default::default()
    });
    assert!(
        failure(&f, None)
            .unwrap()
            .message
            .contains("1 with a figure no longer verified")
    );
    assert!(
        say("ineligible", "bullet exp-7f3 is not offered")
            .message
            .contains("exp-7f3"),
        "ineligible names the id"
    );
    assert!(
        say("unchecked", "d").message.contains("will not use it"),
        "an unchecked version is never used"
    );
    assert_eq!(say("not_stale", "d").offer, Some(ResumeOffer::BuildAgain));
    assert!(
        say("damaged", "d")
            .message
            .contains("not the same as having no resume")
    );
    assert!(
        say("timeout", "d")
            .message
            .contains("Nothing is saved unless")
    );
    assert!(
        say("budget_exhausted", "d")
            .message
            .contains("daily language-model cap is spent")
    );
    assert!(
        say("account", "anthropic-account is not installed")
            .message
            .contains("anthropic-account")
    );
}

#[test]
fn the_redraft_codes_say_what_was_spent_and_what_to_do() {
    let bi = say(
        "bad_instruction",
        "the instruction looks like it holds a phone number; leave contact details out",
    );
    assert!(
        bi.message
            .contains("leave contact details out. Nothing was spent"),
        "a full stop between Go's words and ours: {}",
        bi.message
    );
    assert!(
        say("bad_scope", "already ends well.")
            .message
            .contains("already ends well. Nothing was spent"),
        "no doubled stop"
    );
    let scope = say("scope", "the reply changed Summary").message;
    assert!(
        scope.contains("changed a part you asked to keep") && scope.contains("nothing was saved")
    );
    assert!(
        say("redraft", "no valid page")
            .message
            .contains("base selection is not built in its place")
    );
}

#[test]
fn a_paid_failure_says_what_was_charged() {
    let note = |usd, complete, recorded, model: Option<&str>| {
        let cost = ResumeCost::new(Some(usd), complete, 2);
        failure(
            &ResumeFailure::new("fit", "m", Some(cost), recorded, None),
            model,
        )
        .unwrap()
        .cost_note
        .unwrap()
    };
    assert_eq!(
        note(0.31, false, true, None),
        "The tailoring model was asked and charged at least $0.310, but nothing was saved; Vani recorded the attempt."
    );
    assert_eq!(
        note(0.2, true, false, Some("gemini-4-hydrogen")),
        "gemini-4-hydrogen was asked and charged $0.200, but nothing was saved; Vani could not record the attempt."
    );
    let stopped = ResumeFailure::new(
        "cancelled",
        "stopped",
        Some(ResumeCost::new(Some(0.12), true, 1)),
        true,
        None,
    );
    let t = failure(&stopped, None).unwrap();
    assert_eq!(t.message, "Stopped. Nothing was saved.");
    assert!(t.cost_note.is_some());
}

#[test]
fn a_state_that_did_not_run_is_never_worded_like_a_pass() {
    use ResumeCheckLevel::*;
    for state in [
        Some("unknown"),
        Some("not_run"),
        Some("could_not_run"),
        Some(""),
        None,
        Some("something_new"),
    ] {
        for w in [
            eligibility(state, false),
            eligibility(state, true),
            fit(state),
            lint(state),
            figures(state),
        ] {
            assert_eq!(w.level, NotRun, "{state:?}");
            let said = format!("{} {}", w.short, w.long).to_lowercase();
            assert!(
                !said.contains("vouches for every") && !said.contains("and fits"),
                "{said}"
            );
        }
    }
    assert_eq!(eligibility(Some("current"), false).level, Ok);
    assert_eq!(eligibility(Some("stale"), false).level, Bad);
    assert_eq!(fit(Some("passed")).level, Ok);
    assert_eq!(fit(Some("soft")).level, Caution);
    assert_eq!(fit(Some("failed")).level, Bad);
    assert_eq!(
        (lint(Some("passed")).level, lint(Some("failed")).level),
        (Ok, Bad)
    );
    assert_eq!(
        (
            figures(Some("verified")).level,
            figures(Some("dropped")).level
        ),
        (Ok, Caution)
    );
    assert!(
        eligibility(Some("current"), false)
            .short
            .contains("when built"),
        "a stored verdict is worded as of when it was built"
    );
    assert_eq!(eligibility(Some("current"), true).short, "Vouched for");
}

fn usable() -> ResumeDryRun {
    ResumeDryRun {
        key: Some("k".into()),
        model: Some("claude-opus-5-5".into()),
        opus_usable: true,
        current: 2,
        budget: ResumeBudget::new(Some(20.0), Some(1.25), Some(18.75)),
        estimate: Some(ResumeEstimate::new(
            2,
            18400,
            24000,
            0.42,
            Some("rates".into()),
            false,
        )),
        ..Default::default()
    }
}

#[test]
fn the_confirmation_says_the_cost_and_the_cap() {
    let c = confirmation(&usable(), None);
    assert_eq!(
        c.cost_text.unwrap(),
        "At most $0.420 · up to 2 turns · 18,400 input tokens at most · daily cap $20, $18.75 left"
    );
    assert!(c.can_confirm && !c.offers_base);
    assert_eq!(c.price_source.as_deref(), Some("rates"));
    assert!(
        c.sent_text.starts_with("Sent to claude-opus-5-5")
            && c.sent_text.contains("Never your name")
    );
    assert!(c.made_from_text.unwrap().contains("v2"));
    assert_eq!(
        c.redraft_text, None,
        "a plain build says nothing of a redraft"
    );
    let unnamed = ResumeDryRun {
        model: None,
        ..usable()
    };
    assert!(
        confirmation(&unnamed, None)
            .sent_text
            .starts_with("Sent to the tailoring model")
    );

    let unread = ResumeDryRun {
        budget: ResumeBudget::new(Some(20.0), None, None),
        ..usable()
    };
    assert!(
        confirmation(&unread, None)
            .cost_text
            .unwrap()
            .contains("today's spend could not be read"),
        "unknown is not zero"
    );

    let mut capped = usable();
    capped.estimate.as_mut().unwrap().cap_reached = true;
    let k = confirmation(&capped, None);
    assert!(!k.can_confirm && k.blocked_reason.is_some());
    assert!(
        k.cost_text
            .unwrap()
            .ends_with("the daily cap of $20 is nearly spent")
    );
}

#[test]
fn a_model_that_cannot_run_blocks_the_build_and_offers_the_base_only_to_a_plain_one() {
    let dry = |from| ResumeDryRun {
        no_model: Some("no key".into()),
        current: 3,
        from,
        ..Default::default()
    };
    let plain = confirmation(&dry(None), None);
    assert!(
        !plain.can_confirm,
        "Build never spends when Opus cannot run"
    );
    assert!(plain.offers_base);
    assert_eq!(plain.cost_text, None);
    assert_eq!(
        plain.blocked_reason.unwrap(),
        "The tailoring model cannot run right now (no key), so a tailored resume cannot be built and nothing can be spent."
    );
    let note = plain.base_note.unwrap();
    assert!(
        note.contains("no model and no cost")
            && note.contains("does not replace a current version")
    );

    let redraft = confirmation(
        &dry(Some(3)),
        Some(&ResumeRedraft::new(3, None, vec![], None)),
    );
    assert!(!redraft.can_confirm);
    assert!(
        !redraft.offers_base,
        "the base selection is not a redraft and would not keep what was kept"
    );
    assert_eq!(redraft.base_note, None);
    assert!(
        redraft
            .blocked_reason
            .unwrap()
            .contains("no redraft can be made")
    );
    // A model called usable without a cost is still nothing to confirm.
    assert!(
        !confirmation(
            &ResumeDryRun {
                opus_usable: true,
                ..Default::default()
            },
            None
        )
        .can_confirm
    );
}

#[test]
fn a_redraft_confirmation_says_what_is_repicked_kept_and_sent_and_never_the_instruction_text() {
    // Worded from a dry run that cannot spend, so no price is needed.
    let dry = |from| ResumeDryRun {
        current: 3,
        from: Some(from),
        ..Default::default()
    };
    let asked = ResumeRedraft::new(
        3,
        Some("GPU Systems".into()),
        strings(&["Summary", "Experience"]),
        Some("never shown here, only counted".into()),
    );
    let echoed = ResumeDryRun {
        scope: Some("GPU Systems".into()),
        lock: strings(&["Summary", "Experience"]),
        instruction_runes: Some(24),
        ..dry(3)
    };
    let c = confirmation(&echoed, Some(&asked));
    let want = "Redraft of v3: re-picks only GPU Systems, keeps Summary, Experience, and sends your 24-character instruction with the posting (it is never printed on the page).";
    assert_eq!(
        c.redraft_text.unwrap(),
        want,
        "vani's echo, not what the app meant to send"
    );
    assert_eq!(
        c.made_from_text.unwrap(),
        "A new version is made from v3, the current one, and replaces it as the current version."
    );
    let unechoed = confirmation(
        &ResumeDryRun {
            current: 3,
            ..Default::default()
        },
        Some(&asked),
    );
    assert_eq!(
        unechoed.redraft_text.unwrap(),
        want.replace("24", "30"),
        "without an echo, what was asked for"
    );

    let whole = |from| {
        confirmation(
            &dry(from),
            Some(&ResumeRedraft::new(from, None, vec![], None)),
        )
    };
    assert_eq!(
        whole(3).redraft_text.unwrap(),
        "Redraft of v3: re-picks the whole page."
    );
    // From an older version than the current one: it does not displace it, and says so.
    assert_eq!(
        whole(2).made_from_text.unwrap(),
        "A new version is made from v2. It does not replace the current version, v3; make it current afterwards if you want it."
    );
}

#[test]
fn a_saved_line_says_whether_it_became_current() {
    let saved: ResumeSaved = decode(SAVED).unwrap();
    assert_eq!(
        saved_line(&saved),
        "v3 saved: tailored, 2 pages, fits. It is now the current version."
    );
    assert_eq!(
        (pages_phrase(0), pages_phrase(1)),
        ("pages not known".into(), "1 page".into())
    );
}

#[test]
fn a_cost_is_a_lower_bound_when_incomplete_and_nothing_when_unknown() {
    let cost = |usd, complete| ResumeCost::new(usd, complete, 2);
    assert_eq!(
        cost_line(Some(&cost(Some(0.31), true))).unwrap(),
        "Charged $0.310 over 2 turns"
    );
    assert_eq!(cost_chip(Some(&cost(Some(0.031), true))).unwrap(), "$0.031");
    assert_eq!(
        cost_chip(Some(&cost(Some(0.031), false))).unwrap(),
        "at least $0.031"
    );
}

#[test]
fn a_cost_that_is_unknown_or_none_has_no_words() {
    assert_eq!(
        cost_chip(Some(&ResumeCost::new(None, false, 2))),
        None,
        "unknown is never $0"
    );
    assert_eq!(
        cost_line(Some(&ResumeCost::new(Some(0.0), true, 0))),
        None,
        "no model, no cost line"
    );
    assert_eq!(cost_chip(None), None);
}

#[test]
fn failure_words_do_not_double_a_prefix_or_cut_multi_rule_diagnostics() {
    let raw = "resume: the edited resume could not be built (lint: only 7/10 bullets carry a figure (70%); target 85%; lint: only 4/7 quantified bullets carry a percentage, multiple, time or rate (57%); target 75%; left off as unverified: exp-b1, exp-b2, exp-b3, exp-b4)";
    let text = say("lint", raw).message;
    assert!(!text.contains(": resume: "), "{text}");
    assert!(
        text.contains("left off as unverified: exp-b1, exp-b2, exp-b3, exp-b4"),
        "{text}"
    );
}

#[test]
fn a_text_is_cut_between_characters_and_only_when_it_is_longer() {
    assert_eq!(clipped("  abc  ", 3), "abc");
    assert_eq!(clipped("abcd", 3), "abc…");
    assert_eq!(
        clipped("👩‍💻👩‍💻👩‍💻", 2),
        "👩‍💻👩‍💻…",
        "an emoji sequence is one character, as Swift counts"
    );
    assert_eq!(
        detail_text("jobs resume: resume: x", 600),
        "resume: x",
        "one prefix, not every one"
    );
    assert_eq!(
        (stop("a"), stop("a."), stop("a)"), stop("")),
        ("a.".into(), "a.".into(), "a)".into(), "".into())
    );
}

#[test]
fn the_save_as_name_is_vanis_own_rule() {
    let a = |n: usize| "a".repeat(n);
    for (company, want) in [
        ("Acme Robotics", "Resume_Acme_Robotics.pdf".to_owned()),
        ("  ", "Resume.pdf".into()),
        ("", "Resume.pdf".into()),
        ("Ünïcode & Co., Inc.", "Resume_Ünïcode_Co_Inc.pdf".into()),
        ("Acme\0\n<script>", "Resume_Acme_script.pdf".into()),
        ("../../etc/passwd", "Resume_etc_passwd.pdf".into()),
        (&a(500), format!("Resume_{}.pdf", a(60))),
        (&(a(59) + " b"), format!("Resume_{}.pdf", a(59))),
    ] {
        assert_eq!(resume_file_name(company), want, "{company:?}");
    }
}

// MARK: The codes Go can write, read from its sources in place: a code added there without words here fails this.

/// Every code of `internal/rkbresume` (`CodeXxx = "code"`) and of `cmd/vani/jobsresume*.go` (`jrXxx = "code"`).
fn go_codes() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (dir, prefix, pattern) in [
        (
            "internal/rkbresume",
            "",
            r#"\bCode[A-Za-z]*\s*=\s*"([a-z_]+)""#,
        ),
        (
            "cmd/vani",
            "jobsresume",
            r#"\bjr[A-Z][A-Za-z]*\s*=\s*"([a-z_]+)""#,
        ),
    ] {
        let pattern = Regex::new(pattern).unwrap();
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join(dir);
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            if name.starts_with(prefix) && name.ends_with(".go") && !name.ends_with("_test.go") {
                let text = std::fs::read_to_string(entry.path()).unwrap();
                out.extend(pattern.captures_iter(&text).map(|c| c[1].to_owned()));
            }
        }
    }
    out
}

#[test]
fn every_code_go_can_write_is_known_and_every_known_code_is_one_someone_writes() {
    // What this app adds for what it could not ask, or what vani's draft path says: not in the resume sources.
    let own = [
        "account",
        "keychain",
        "settings",
        "provider",
        "budget",
        "budget_exhausted",
        "cap_reached",
        "no_reply",
        "unreadable_reply",
        "bind",
    ];
    let go = go_codes();
    assert!(
        go.len() > 30,
        "the scan found too few codes: the sources moved? {go:?}"
    );
    for expected in [
        "bad_instruction",
        "bad_scope",
        "scope",
        "redraft",
        "busy",
        "kb_changed",
        "no_model",
        "stale",
        "unchecked",
        "not_found",
    ] {
        assert!(go.contains(expected), "the scan did not see {expected}");
    }
    for code in &go {
        assert!(
            KNOWN_CODES.contains(&code.as_str()),
            "Go writes the code \"{code}\" and KNOWN_CODES does not list it, so it has no words"
        );
    }
    for code in KNOWN_CODES {
        assert!(
            go.contains(*code) || own.contains(code),
            "\"{code}\" is worded but neither Go nor the app writes it"
        );
    }
}
