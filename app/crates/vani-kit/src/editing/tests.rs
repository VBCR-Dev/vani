// Ports EditingTests and the tests of ConceptKeyTests that are about owners and drafts; the ones about the
// concept key itself are concept's.

use super::*;
use crate::bank::Settings;
use crate::bank_store::tests::{answer, bank_of};
use crate::bank_validator;

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn add(question: &str, kind: FieldKind, text: &str, bank: &Bank) -> Result<Answer, EditError> {
    new_answer(question, kind, text, bank, now())
}

fn labelled(key: &str, labels: &[&str]) -> Answer {
    Answer {
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        ..answer(key, "v")
    }
}

fn owner_key<'a>(question: &str, bank: &'a Bank) -> Option<&'a str> {
    owner(question, FieldKind::Text, bank).map(|a| a.key.as_str())
}

#[test]
fn new_answer_uses_the_normalized_question_as_key() {
    let a = add(
        "Preferred First Name *",
        FieldKind::Text,
        "  Ada  ",
        &Bank::empty(),
    )
    .unwrap();
    assert_eq!(a.key, "preferred first name");
    assert_eq!(a.value, ["Ada"]);
    assert_eq!(a.sensitivity, Sensitivity::Standard);
    assert!(!a.review);
    bank_validator::validate_bank(&bank_of([a])).unwrap();
}

#[test]
fn refuses_secrets_empties_duplicates_and_overflow() {
    let none = Bank::empty();
    let refused = |question: &str, kind, text: &str, bank: &Bank| {
        add(question, kind, text, bank).unwrap_err()
    };
    assert_eq!(
        refused("Passport number", FieldKind::Text, "X1", &none),
        EditError::Secret
    );
    assert_eq!(
        refused("?", FieldKind::Text, "x", &none),
        EditError::EmptyQuestion
    );
    assert_eq!(
        refused("City", FieldKind::Text, "  \n ", &none),
        EditError::EmptyAnswer
    );
    let held = bank_of([answer("city", "v")]);
    assert_eq!(
        refused("City", FieldKind::Text, "Paris", &held),
        EditError::Duplicate("city".to_owned())
    );
    assert_eq!(
        refused(
            "Essay",
            FieldKind::Textarea,
            &"x".repeat(MAX_VALUE_CHARS + 1),
            &none
        ),
        EditError::TooLong
    );
    let options = (0..=MAX_OPTIONS)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        refused("Which ones?", FieldKind::Checkbox, &options, &none),
        EditError::TooLong
    );
    let full = bank_of((0..MAX_ANSWERS).map(|i| answer(&format!("question {i}"), "v")));
    assert_eq!(
        refused("One more", FieldKind::Text, "x", &full),
        EditError::Full
    );
}

#[test]
fn choice_answers_are_one_option_per_line() {
    let a = add(
        "Which languages?",
        FieldKind::Checkbox,
        "Go\n\n Rust \nSwift",
        &Bank::empty(),
    )
    .unwrap();
    assert_eq!(a.value, ["Go", "Rust", "Swift"]);
    assert_eq!(text(&a), "Go\nRust\nSwift");
}

#[test]
fn long_text_is_a_draft_and_self_id_is_marked() {
    let essay = add(
        "Why us?",
        FieldKind::Textarea,
        &"word ".repeat(80),
        &Bank::empty(),
    )
    .unwrap();
    assert!(essay.review);
    let short = edited(&essay, "Short now.", now()).unwrap();
    assert!(!short.review);
    assert_eq!(short.key, essay.key);
    assert_eq!(edited(&essay, "  ", now()), Err(EditError::EmptyAnswer));
    let veteran = add(
        "Veteran status",
        FieldKind::Select,
        "I am not a veteran",
        &Bank::empty(),
    )
    .unwrap();
    assert_eq!(veteran.sensitivity, Sensitivity::SelfID);
}

#[test]
fn saved_drafts_are_always_for_review() {
    let fresh = saving_draft("Why Modal?", "Short.", &Bank::empty(), now()).unwrap();
    assert!(fresh.review);
    assert_eq!(fresh.kind, FieldKind::Textarea);
    let held = Answer {
        kind: FieldKind::Textarea,
        ..answer("why modal", "old")
    };
    let replaced = saving_draft("Why Modal?", "New draft.", &bank_of([held]), now()).unwrap();
    assert_eq!(replaced.value, ["New draft."]);
    assert!(replaced.review);
    bank_validator::validate_bank(&bank_of([replaced])).unwrap();
    assert_eq!(
        saving_draft("Passport number", "x", &Bank::empty(), now()),
        Err(EditError::Secret)
    );
}

#[test]
fn hostnames() {
    assert_eq!(
        hostname(" Jobs.Lever.co ").as_deref(),
        Some("jobs.lever.co")
    );
    assert_eq!(
        hostname("https://boards.greenhouse.io/acme/jobs/1").as_deref(),
        Some("boards.greenhouse.io")
    );
    for bad in [
        "",
        "localhost",
        "a b.com",
        ".x.com",
        "x.com.",
        "javascript:alert(1)",
        "evil.com/../x",
    ] {
        assert_eq!(hostname(bad), None, "{bad}");
    }
}

#[test]
fn export_round_trips_through_import() {
    let mut bank = bank_of([answer("first name", "Ada")]);
    bank.settings = Settings::new(true, vec!["x.example".to_owned()]);
    let back = bank_validator::validate_json(&export_data(&bank).unwrap()).unwrap();
    assert_eq!(back.bank, bank);
}

// ConceptKeyTests

#[test]
fn a_sibling_wording_is_a_duplicate_naming_the_existing_key() {
    let held = bank_of([answer("linkedin", "v")]);
    let e = add(
        "LinkedIn profile URL",
        FieldKind::Text,
        "https://l/in/a",
        &held,
    )
    .unwrap_err();
    assert_eq!(e, EditError::Duplicate("linkedin".to_owned()));
    let held = bank_of([Answer {
        kind: FieldKind::Radio,
        ..answer("authorized to work", "Yes")
    }]);
    let e = add(
        "Are you legally authorized to work in the US?",
        FieldKind::Select,
        "No",
        &held,
    )
    .unwrap_err();
    assert_eq!(e, EditError::Duplicate("authorized to work".to_owned()));
}

#[test]
fn another_kind_or_sensitivity_is_not_a_duplicate() {
    let held = bank_of([answer("country of residence", "v")]);
    assert_eq!(
        add("Residence country", FieldKind::Select, "Peru", &held)
            .unwrap()
            .key,
        "residence country"
    );
    // "Info status" classifies standard, the held row is self-ID: two rows.
    let held = bank_of([Answer {
        sensitivity: Sensitivity::SelfID,
        ..answer("info status", "v")
    }]);
    assert_eq!(
        add("Status of info", FieldKind::Text, "x", &held)
            .unwrap()
            .key,
        "status of info"
    );
}

#[test]
fn an_empty_concept_never_matches() {
    let held = bank_of([labelled("ab", &["ab", "url"])]);
    assert_eq!(owner_key("Profile URL", &held), None);
    assert_eq!(
        add("Profile URL", FieldKind::Text, "x", &held).unwrap().key,
        "profile url"
    );
}

#[test]
fn the_owner_is_the_most_used_then_the_newest_then_the_smaller_key() {
    let row = |key: &str, uses, updated_at: &str| Answer {
        uses,
        updated_at: updated_at.to_owned(),
        ..labelled(key, &[key, "linkedin"])
    };
    let (jan, feb, mar) = (
        "2026-01-01T00:00:00.000Z",
        "2026-02-01T00:00:00.000Z",
        "2026-03-01T00:00:00.000Z",
    );
    let c = row("a2", 1, mar);
    let newest = bank_of([row("a1", 5, jan), row("a0", 5, feb), c.clone()]);
    assert_eq!(owner_key("LinkedIn", &newest), Some("a0"));
    let tied = bank_of([row("a1", 5, jan), row("a0", 5, jan), c.clone()]);
    assert_eq!(owner_key("LinkedIn profile", &tied), Some("a0"));
    let used = bank_of([row("a1", 6, jan), row("a0", 5, jan), c]);
    assert_eq!(owner_key("LinkedIn profile", &used), Some("a1"));
}

/// A handle row is no owner of the URL question (and the reverse): typing one makes its own row.
#[test]
fn a_handle_is_not_a_url() {
    let concept = |label: &str| classifier::concept_key(label, "");
    assert_ne!(concept("Twitter handle"), concept("Twitter URL"));
    let held = bank_of([answer("twitter url", "v")]);
    assert_eq!(owner_key("Twitter handle", &held), None);
    assert_eq!(
        add("Twitter handle", FieldKind::Text, "@ada", &held)
            .unwrap()
            .key,
        "twitter handle"
    );
    // A row saved under the old concept still answers its own wording.
    assert_eq!(
        owner_key(
            "LinkedIn handle",
            &bank_of([answer("linkedin handle", "v")])
        ),
        Some("linkedin handle")
    );
}

#[test]
fn saving_a_draft_updates_the_sibling_owner() {
    let held = bank_of([answer("linkedin", "old")]);
    let saved = saving_draft("LinkedIn Profile URL", "new", &held, now()).unwrap();
    assert_eq!(saved.key, "linkedin");
    assert_eq!(saved.value, ["new"]);
    assert!(saved.review);
}

/// A repeated section's entry n: "Degree (vani section 2)" is held by the answer saved as entry 2 under another
/// wording of the question entry 1's owner holds, as bank.ts ownerIndex finds it (extension/test/workdaysections.test.ts).
#[test]
fn entry_n_is_held_under_another_wording_of_entry_ones_owner() {
    const SECOND: &str = "Degree (vani section 2)";
    let first = labelled("degree type", &["degree type", "degree"]);
    let second = answer("degree type vani section 2", "v");
    let held = bank_of([first.clone(), second.clone()]);
    assert_eq!(owner_key("Degree", &held), Some("degree type"));
    assert_eq!(owner_key(SECOND, &held), Some("degree type vani section 2"));
    // Never entry 1's own answer, and never another entry's.
    assert_eq!(owner_key(SECOND, &bank_of([first.clone()])), None);
    assert_eq!(owner_key("Degree (vani section 3)", &held), None);
    // A choice answer is no owner of a text question.
    let choice = Answer {
        kind: FieldKind::Select,
        ..second.clone()
    };
    assert_eq!(owner_key(SECOND, &bank_of([first, choice])), None);
    // The most used wins among several wordings held at n.
    let first = labelled("degree type", &["degree type", "degree", "highest degree"]);
    let third = Answer {
        uses: 5,
        ..answer("highest degree vani section 2", "v")
    };
    assert_eq!(
        owner_key(SECOND, &bank_of([first, second, third])),
        Some("highest degree vani section 2")
    );
}

#[test]
fn a_section_label_keeps_the_marker_when_the_question_is_cut() {
    assert_eq!(section_label("Job title", 1), "Job title");
    assert_eq!(section_label("Job title", 2), "Job title (vani section 2)");
    let long = section_label(&"describe the project ".repeat(20), 3);
    assert_eq!(
        entry_mark(&classifier::normalize_label(&long)).unwrap().1,
        3
    );
}
