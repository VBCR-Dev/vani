//! The tests of `ConceptKeyTests.swift` about owners and duplicates are about `editing`, and are with it.

use serde::Deserialize;

use super::*;

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    label: String,
    autocomplete: String,
    want: String,
}

#[test]
fn concept_key_matches_typescript() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../extension/test/vectors/concept.json"
    );
    let v: Vectors = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert!(v.cases.len() >= 60, "vector file looks truncated");
    assert!(v.cases.iter().any(|c| c.want.is_empty()));
    assert!(v.cases.iter().any(|c| c.label.encode_utf16().count() > 300));
    for c in v.cases {
        assert_eq!(
            concept_key(&c.label, &c.autocomplete),
            c.want,
            "{:?} {}",
            c.label,
            c.autocomplete
        );
    }
}

/// "url", "link" and "profile" fold into the question they decorate; a handle is the account name, a different value.
#[test]
fn a_handle_is_not_a_url() {
    let key = |label| concept_key(label, "");
    assert_ne!(key("Twitter handle"), key("Twitter URL"));
    assert_ne!(key("GitHub handle"), key("GitHub"));
    assert_eq!(key("Twitter handle"), key("Your Twitter handle (optional)"));
    for w in [
        "LinkedIn URL",
        "LinkedIn profile",
        "LinkedIn link",
        "LinkedIn page",
    ] {
        assert_eq!(key(w), key("LinkedIn"), "{w}");
    }
}

#[test]
fn a_stem_counts_utf16_units() {
    // One astral letter is two units, so "s" may go: three are left with the one before it.
    assert_eq!(stem("\u{10400}as"), "\u{10400}a");
    assert_eq!(stem("as"), "as");
}
