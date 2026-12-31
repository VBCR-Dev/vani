// Ports ResumePageKeyTests: page_key and posting_key against the vectors the extension pins, plus Workday's routes.

use std::path::Path;

use serde_json::Value;

use super::*;

pub(crate) fn vectors(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../extension/test/vectors")
        .join(name);
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// The `in` and `out` of each case, which must be more than `more_than` of them.
pub(crate) fn job_url_cases(which: &str, more_than: usize) -> Vec<(String, Option<String>)> {
    let all = vectors("joburl.json");
    let cases = all[which].as_array().unwrap();
    assert!(
        cases.len() > more_than,
        "{which}: the vector list looks truncated"
    );
    cases
        .iter()
        .map(|c| {
            (
                c["in"].as_str().unwrap().to_owned(),
                c["out"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

fn is_page_key(raw: &str) {
    assert_eq!(posting_key(raw), page_key(raw), "{raw}");
}

#[test]
fn the_shared_vectors() {
    for (raw, out) in job_url_cases("cases", 40) {
        assert_eq!(page_key(&raw), out, "{raw}");
        if !raw.contains("linkedin.com") {
            assert_eq!(posting_key(&raw), out, "posting_key {raw}");
        }
    }
    for which in ["workday_cases", "linkedin_cases"] {
        for (raw, out) in job_url_cases(which, 10) {
            assert!(out.is_some(), "{raw}");
            assert_eq!(posting_key(&raw), out, "{which} posting_key {raw}");
        }
    }
    // The key main bound resumes under before Workday ID segments were kept: the same list applied.ts replays.
    for (raw, out) in job_url_cases("legacy_posting_cases", 5) {
        assert_eq!(legacy_posting_key(&raw), out, "legacy_posting_key {raw}");
    }
}

/// The key the Mac app wrote before 44a2e9fb (every path escape decoded). Outputs are main's own
/// ResumePageKey.postingKey for each input. Read-only fallback; the extension has no twin.
#[test]
fn the_old_swift_posting_key_reproduces_the_decoding_normalizer() {
    let w = "https://acme.wd5.myworkdayjobs.com";
    let workday = [
        (
            "careers/job/JR-1001/Engineer%2DII",
            "careers/job/Engineer-II",
        ),
        (
            "en-US/careers/job/Austin-TX/JR%2D1001/Senior%2dSoftware%2DEngineer/apply",
            "careers/job/Senior-Software-Engineer",
        ),
        (
            "careers/job/AUSTIN%2c-TX/Role%2fA_JR123",
            "careers/job/A_JR123",
        ),
        ("careers/job/Engineer?req_id=1001", "careers/job/Engineer"),
    ];
    for (raw, want) in workday {
        assert_eq!(
            old_swift_posting_key(&format!("{w}/{raw}")),
            Some(format!("{w}/{want}")),
            "{raw}"
        );
    }
    let boards = [
        (
            "https://jobs.example.com/a%2Db",
            Some("https://jobs.example.com/a-b"),
        ),
        (
            "https://jobs.example.com/a%2Fb/c",
            Some("https://jobs.example.com/a/b/c"),
        ),
        (
            "https://jobs.example.com/a%20b",
            Some("https://jobs.example.com/a%20b"),
        ),
        ("chrome://extensions", None),
    ];
    for (raw, want) in boards {
        assert_eq!(old_swift_posting_key(raw).as_deref(), want, "{raw}");
    }
    // The current keys are unchanged by it.
    let current = "https://jobs.example.com/a%2Db";
    assert_eq!(page_key(current).as_deref(), Some(current));
}

const HOST: &str = "https://utaustin.wd1.myworkdayjobs.com";
const SLUG: &str = "Forward-Deployed-Engineer_R_00049483";

#[test]
fn workday_routes_share_one_posting_key() {
    let one = format!("{HOST}/UTstaff/job/{SLUG}");
    let key = |raw: &str| posting_key(raw).unwrap();
    for path in [
        format!("UTstaff/job/AUSTIN-TX/{SLUG}"),
        format!("en-US/UTstaff/job/AUSTIN-TX/{SLUG}"),
        format!("en-US/UTstaff/details/{SLUG}?q=Forward+Deployed+Engineer"),
        format!("en-US/UTstaff/details/{SLUG}"),
        format!("fr-FR/UTstaff/job/AUSTIN-TX/{SLUG}/"),
        format!("UTstaff/job/{SLUG}"),
        format!("en-US/UTstaff/job/AUSTIN%2C-TX/{SLUG}/apply/applyManually"),
        format!("en-US/UTstaff/job/AUSTIN-TX/{SLUG}/apply"),
        format!("en-US/UTstaff/job/AUSTIN-TX/{SLUG}/apply/autofillWithResume"),
        format!("UTstaff/job/AUSTIN-TX/{SLUG}/Apply/applyManually?source=x"),
        format!("en-US/UTstaff/job/{SLUG}"),
    ] {
        assert_eq!(key(&format!("{HOST}/{path}")), one, "{path}");
    }
    let upper = HOST.to_uppercase().replace("HTTPS", "https");
    assert_eq!(key(&format!("{upper}/UTstaff/job/AUSTIN-TX/{SLUG}#x")), one);
    assert_ne!(
        key(&format!(
            "{HOST}/UTstaff/job/AUSTIN-TX/Forward-Deployed-Engineer_R_00049484"
        )),
        one
    );
    assert_ne!(key(&format!("{HOST}/Other/job/AUSTIN-TX/{SLUG}")), one);
    assert_ne!(
        key(&format!(
            "https://other.wd1.myworkdayjobs.com/UTstaff/job/AUSTIN-TX/{SLUG}"
        )),
        one
    );
}

#[test]
fn a_workday_page_that_is_not_a_posting_keeps_its_page_key() {
    for path in [
        "/UTstaff?q=engineer",
        "/en-US/UTstaff",
        "/en-US/UTstaff/login",
        "/en-US/Jobs",
        "/UTstaff/job",
        "/UTstaff/job/apply",
        "/en-US/UTstaff/details",
        "",
    ] {
        is_page_key(&format!("{HOST}{path}"));
    }
    for site in ["ext", "details"] {
        let want = format!("{HOST}/{site}/job/{SLUG}");
        assert_eq!(
            posting_key(&format!("{HOST}/{site}/job/NY/{SLUG}")),
            Some(want)
        );
    }
}

#[test]
fn the_shared_workday_host_uses_recruiting_tenant_site() {
    let s = "https://wd1.myworkdaysite.com";
    let one = Some(format!("{s}/recruiting/snapchat/snap/job/ML_R1-1"));
    for path in [
        "recruiting/snapchat/snap/job/Paris-France/ML_R1-1",
        "en-US/recruiting/snapchat/snap/job/Paris-France/ML_R1-1",
        "fr-FR/recruiting/snapchat/snap/details/ML_R1-1",
        "recruiting/snapchat/snap/job/Paris-France/ML_R1-1/apply/applyManually?x=1",
    ] {
        assert_eq!(posting_key(&format!("{s}/{path}")), one, "{path}");
    }
    assert_ne!(
        posting_key(&format!(
            "{s}/recruiting/othertenant/snap/job/Paris-France/ML_R1-1"
        )),
        one
    );
    assert_ne!(
        posting_key(&format!(
            "{s}/recruiting/snapchat/other/job/Paris-France/ML_R1-1"
        )),
        one
    );
    for path in [
        "recruiting/snapchat/snap",
        "recruiting/snapchat/snap/login",
        "snap/job/NY/ML_R1-1",
        "careers/snapchat/snap/job/NY/ML_R1-1",
        "recruiting/snapchat/snap/job/apply",
    ] {
        is_page_key(&format!("{s}/{path}"));
    }
    is_page_key("https://snapchat.wd1.myworkdaysite.com/recruiting/a/b/job/NY/R1");
}

#[test]
fn a_host_that_only_contains_the_suffix_is_not_workday() {
    for host in [
        "myworkdayjobs.com.evil.example",
        "evilmyworkdayjobs.com",
        "x.myworkdayjobs.com.evil.example",
    ] {
        is_page_key(&format!(
            "https://{host}/en-US/UTstaff/job/AUSTIN-TX/{SLUG}"
        ));
    }
}

#[test]
fn refuses_what_the_extension_refuses() {
    assert_eq!(page_key(""), None);
    assert_eq!(page_key("https://example.com/jobs/1 2"), None);
    assert_eq!(page_key("https://exa\nmple.com/jobs/1"), None);
    assert_eq!(
        page_key("https://example.com/jobs/1\n").as_deref(),
        Some("https://example.com/jobs/1")
    );
    let long = format!("{HOST}/UTstaff/job/AUSTIN-TX/{}", "a".repeat(MAX_BYTES));
    for bad in ["file:///x", "https://", &"x".repeat(MAX_BYTES + 1), &long] {
        assert_eq!(posting_key(bad), None, "{bad}");
    }
}
