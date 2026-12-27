use serde::Deserialize;

use super::*;

#[derive(Deserialize)]
struct Vectors {
    normalize: Vec<Norm>,
    classify: Vec<Case>,
}

#[derive(Deserialize)]
struct Norm {
    r#in: String,
    want: String,
}

#[derive(Deserialize)]
struct Case {
    kind: FieldKind,
    label: String,
    name: String,
    autocomplete: String,
    want: Sensitivity,
}

/// Generated from the TypeScript classifier.
fn vectors() -> Vectors {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../extension/test/vectors/classify.json"
    );
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

#[test]
fn normalize_matches_typescript() {
    let v = vectors().normalize;
    assert!(v.len() > 50, "vector file looks truncated");
    for n in v {
        assert_eq!(normalize_label(&n.r#in), n.want, "{:?}", n.r#in);
    }
}

#[test]
fn classify_matches_typescript() {
    let v = vectors().classify;
    assert!(v.len() > 100, "vector file looks truncated");
    for want in [Sensitivity::Secret, Sensitivity::SelfID] {
        assert!(v.iter().any(|c| c.want == want));
    }
    for c in v {
        let got = classify(c.kind, &c.label, &c.name, &c.autocomplete);
        assert_eq!(
            got, c.want,
            "{:?} {:?} {} {}",
            c.kind, c.label, c.name, c.autocomplete
        );
    }
}

/// iCIMS names its veteran checkboxes icims_f_Active_Vet and labels them "Active Vet": the word is vet, not veteran.
#[test]
fn vet_is_self_identification_on_a_whole_word_only() {
    for (label, name) in [
        ("Active Vet", "icims_f_Active_Vet"),
        ("Not A Vet", "icims_f_Not_a_Vet"),
        ("Vets", ""),
        ("Answer", "icims_f_Medal_Vet"),
    ] {
        assert_eq!(
            classify(FieldKind::Checkbox, label, name, ""),
            Sensitivity::SelfID,
            "{label}"
        );
    }
    for label in [
        "Vetting process",
        "Velvet",
        "Vetted by",
        "Veterinary clinic",
    ] {
        assert_eq!(
            classify(FieldKind::Text, label, "", ""),
            Sensitivity::Standard,
            "{label}"
        );
    }
}

#[test]
fn a_prefix_counts_utf16_units() {
    // Half a pair is no character, as JavaScript's slice leaves it once it is written as UTF-8.
    assert_eq!(prefix_utf16("a\u{1F600}b", 2), "a\u{FFFD}");
    assert_eq!(prefix_utf16("a\u{1F600}b", 3), "a\u{1F600}");
    assert_eq!(prefix_utf16("ab", 9), "ab");
}
