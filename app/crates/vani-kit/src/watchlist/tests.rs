//! The "Saved searches" tests of JobIngestTests. TargetSummaryTests' add and remove replies are read by
//! the real vani's below.

use super::*;
use crate::jobs::JobsClientOptions;
use crate::jobs::tests::{
    FakeVani, decode, missing_vani, real_vani, run_vani, state_with, try_decode,
};

const WATCHLIST: &str = r#"[{"ats":"gh","token":"acme","company":"Acme","future_field":{"a":1}},
 {"ats":"wd","token":"nvidia","company":"NVIDIA","host":"nvidia.wd5.myworkdayjobs.com","search":"inference","searches":["inference","kernels"," "]},
 {"ats":"pg","token":"careers-acme-1a2b","company":"Acme","url":"https://careers.acme.com/search?q=engineer","link_pattern":"^https://careers\\.acme\\.com/jobs/"},
 {"ats":"pg","token":"plain","company":"","url":"http://insecure.example/jobs"},
 {"ats":"zz","token":"new","company":"Newboard","region":"eu"}]"#;

#[test]
fn the_watchlist_decodes_leniently() {
    let list = decode::<WatchlistReply>(WATCHLIST).entries;
    let kinds: Vec<_> = list.iter().map(WatchlistEntry::kind).collect();
    assert_eq!(
        kinds,
        [
            "Greenhouse",
            "Workday",
            "Careers page",
            "Careers page",
            "zz"
        ],
        "an ats code this app does not know shows as it came"
    );
    assert!(list[0].terms().is_empty());
    assert_eq!(
        list[1].terms(),
        ["inference", "kernels"],
        "searches win over search's duplicate, blanks drop"
    );
    assert_eq!(
        list[1].host.as_deref(),
        Some("nvidia.wd5.myworkdayjobs.com")
    );
    assert_eq!(
        list[2].link_pattern.as_deref(),
        Some(r"^https://careers\.acme\.com/jobs/")
    );
    assert_eq!(list[2].open_url(), list[2].url);
    assert_eq!(
        list[3].open_url(),
        None,
        "a page that is not https is never opened"
    );
    assert_eq!(list[3].title(), "plain", "no company reads as the token");
    assert_eq!(list[4].region.as_deref(), Some("eu"));
    assert_eq!(list[0].open_url(), None, "only a page board opens");
    let ids: HashSet<_> = list.iter().map(WatchlistEntry::id).collect();
    assert_eq!(ids.len(), 5);

    assert!(decode::<WatchlistReply>("[]").entries.is_empty());
    assert!(
        decode::<WatchlistReply>("null").entries.is_empty(),
        "Go prints a nil slice as null"
    );
    for bad in [
        "{}",
        r#"[{"token":"x"}]"#,
        r#"[{"ats":1,"token":"x","company":"C"}]"#,
    ] {
        assert!(try_decode::<WatchlistReply>(bad).is_err(), "{bad}");
    }
}

#[test]
fn boards_have_names() {
    for (code, name) in [
        ("rc", "Recruitee"),
        ("pp", "Pinpoint"),
        ("bh", "BambooHR"),
        ("ps", "Personio"),
        ("tb", "TalentBrew"),
        ("az", "Amazon"),
        ("gg", "Google"),
        ("ap", "Apple"),
        ("ef", "Eightfold"),
        ("jb", "Jibe"),
    ] {
        assert_eq!(WatchlistEntry::new(code, "acme", "Acme").kind(), name);
    }
}

#[test]
fn only_https_page_urls_open() {
    let open = |ats: &str, url: Option<&str>| {
        let mut entry = WatchlistEntry::new(ats, "t", "C");
        entry.url = url.map(str::to_owned);
        entry.open_url()
    };
    assert!(open("pg", Some("https://careers.acme.com/s")).is_some());
    assert!(open("pg", Some("HTTPS://careers.acme.com/s")).is_some());
    let long = format!("https://x.example/{}", "a".repeat(MAX_URL_BYTES));
    for bad in [
        "http://careers.acme.com/s",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://",
        "//careers.acme.com",
        "",
        &long,
    ] {
        assert_eq!(open("pg", Some(bad)), None, "{bad}");
    }
    assert_eq!(open("pg", None), None);
    assert_eq!(open("gh", Some("https://x.example/")), None);
}

#[test]
#[ignore = "needs vani_process"]
fn a_failure_is_never_an_empty_list() {
    let run = |reply: &str, status| FakeVani::replying(reply, status).client().watchlist();
    let fake = FakeVani::replying(WATCHLIST, 0);
    assert_eq!(fake.client().watchlist().unwrap().len(), 5);
    assert_eq!(fake.argv().unwrap(), ["watchlist", "list", "--json"]);
    assert!(run("null", 0).unwrap().is_empty());
    let e = run(r#"{"error":"watchlist: config: no such file"}"#, 1).unwrap_err();
    assert!(e.to_string().contains("no such file"), "{e}");
    for bad in ["not json", "{}", r#"[{"token":"x"}]"#, ""] {
        assert!(run(bad, 0).is_err(), "{bad}");
    }
    assert!(run("[]", 2).is_err(), "an old vani without the command");
    let many = vec![r#"{"ats":"gh","token":"x"}"#; JobsClient::MAX_WATCHLIST_ENTRIES + 1];
    let e = run(&format!("[{}]", many.join(",")), 0).unwrap_err();
    assert_eq!(e.to_string(), "vani listed more than 5000 boards");
    assert!(missing_vani().watchlist().is_err());
    let slow = FakeVani::script("sleep 5\necho '[]'");
    let options = JobsClientOptions {
        timeout: std::time::Duration::from_secs(1),
        ..JobsClientOptions::default()
    };
    assert!(
        JobsClient::new(&slow.binary, options).watchlist().is_err(),
        "a hung vani is cut off"
    );
}

#[test]
#[ignore = "needs vani_process"]
fn add_and_remove_name_the_board() {
    let board = r#"{"ats":"gh","token":"acme","company":"Acme"}"#;
    let fake = FakeVani::replying(&format!(r#"{{"board":{board}}}"#), 0);
    let added = fake.client().add_board("gh", "acme", "Acme", true).unwrap();
    assert_eq!(added.title(), "Acme");
    assert_eq!(
        fake.argv().unwrap().join(" "),
        "watchlist add --json --ats gh --token acme --company Acme --allow-host"
    );
    let fake = FakeVani::replying(&format!(r#"{{"removed":{board}}}"#), 0);
    assert_eq!(fake.client().remove_board("gh", "acme").unwrap(), added);
    assert_eq!(
        fake.argv().unwrap().join(" "),
        "watchlist remove --json --ats gh --token acme"
    );
}

#[test]
fn the_real_vanis_watchlist_decodes() {
    let Some(vani) = real_vani() else { return };
    let state = state_with(&[]);
    std::fs::write(
        state.path().join("no-config.json"),
        r#"{"version":1,"watchlist":[{"ats":"gh","token":"acme","company":"Acme"},{"ats":"lv","token":"beta","company":"Beta"}],"allowed_hosts":["boards-api.greenhouse.io","api.lever.co"],"schedule":{"daily_at":"08:00","timezone":"UTC"}}"#,
    )
    .unwrap();
    let run =
        |args: &[&str]| run_vani(&vani, state.path(), &crate::jobs::strings(args), None).unwrap();
    let list = decode::<WatchlistReply>(&run(&["watchlist", "list", "--json"])).entries;
    assert_eq!(
        list.iter().map(WatchlistEntry::title).collect::<Vec<_>>(),
        ["Acme", "Beta"]
    );
    let gone: WatchlistRemoveReply = decode(&run(&[
        "watchlist",
        "remove",
        "--json",
        "--ats",
        "gh",
        "--token",
        "acme",
    ]));
    assert_eq!(gone.removed.id(), list[0].id());
}
