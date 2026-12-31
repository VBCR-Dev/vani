use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::draft_settings::DraftSettings;
use crate::drafting::tests::{Fake, fake, recording};

const EMPTY: &str = r#"{"titles":[],"title_unless":[],"companies":[],"locations":[],"only_locations":[],"descriptions":[]}"#;
const STALE_TEXT: &str = "config: the exclusions changed since they were read; read them again";

fn words(entries: &[&str]) -> Vec<String> {
    entries.iter().map(|e| (*e).to_owned()).collect()
}

/// A reply of `vani config exclude`; `tail` is what follows the caps.
fn reply(lists: &str, tail: &str) -> String {
    format!(
        r#"{{"exclude":{lists},"max_entries":128,"max_descriptions":32,"max_entry_bytes":100{tail}}}"#
    )
}

fn client(vani: &Fake) -> ExclusionsClient {
    ExclusionsClient::new(&vani.vani, None, None, ExclusionsClient::TIMEOUT)
}

fn editor(vani: &Fake) -> Arc<ExclusionsEditor> {
    let client = client(vani);
    ExclusionsEditor::new(Arc::new(move || client.clone()), Arc::new(|| {}), None)
}

fn edit(editor: &Arc<ExclusionsEditor>, change: impl FnOnce(&mut ExclusionLists)) {
    let mut lists = editor.lists();
    change(&mut lists);
    editor.set_lists(lists);
}

fn saved_lists(vani: &Fake) -> ExclusionLists {
    serde_json::from_str(&vani.recorded("saved")).unwrap()
}

/// A stand-in for `vani config exclude` that keeps a config: the lists are the `saved` file and
/// their revision the `rev` file ("r0", "r1", ...). `--set` stores stdin, unless a `refuse` file
/// sits beside it, or `--revision R` names another revision than the current one (or `alwaysstale`
/// sits beside it), which is the stale refusal. A read waits when `slowread` is there. Every call's
/// arguments go to `calls`.
fn config_vani(saved: &str) -> Fake {
    let vani = fake(&format!(
        r#"#!/bin/sh
d=$(dirname "$0")
printf '%s\n' "$*" >> "$d/calls"
tail='"max_entries":128,"max_descriptions":32,"max_entry_bytes":100'
if [ "$3" = "--set" ]; then
  cat > "$d/stdin"
  if [ -f "$d/refuse" ]; then
    printf '{{"exclude":%s,%s,"error":"refused by the fake"}}\n' '{EMPTY}' "$tail"
    exit 1
  fi
  if [ -f "$d/alwaysstale" ] || {{ [ "$4" = "--revision" ] && [ "$5" != "$(cat "$d/rev")" ]; }}; then
    printf '{{"exclude":%s,"revision":"",%s,"error":"{STALE_TEXT}","code":"stale"}}\n' '{EMPTY}' "$tail"
    exit 1
  fi
  cp "$d/stdin" "$d/saved"
  n=$(cat "$d/rev"); printf 'r%s' "$(( ${{n#r}} + 1 ))" > "$d/rev"
fi
reply=$(printf '{{"exclude":%s,"revision":"%s",%s}}' "$(cat "$d/saved")" "$(cat "$d/rev")" "$tail")
if [ "$3" != "--set" ] && [ -f "$d/slowread" ]; then sleep 0.5; fi
printf '%s\n' "$reply"
"#
    ));
    vani.write("saved", saved);
    vani.write("rev", "r0");
    vani
}

/// Another writer saved: the config now holds `saved`, at `revision`.
fn elsewhere(vani: &Fake, saved: &str, revision: &str) {
    vani.write("saved", saved);
    vani.write("rev", revision);
}

// MARK: the lists

#[test]
fn add_trims_and_splits_pasted_lines() {
    let mut list = Vec::new();
    assert_eq!(
        ExclusionLists::add("  intern \n\n co-op\r\n\t\nCo Op  ", &mut list, None, None),
        None
    );
    assert_eq!(list, ["intern", "co-op", "Co Op"]);
    assert_eq!(ExclusionLists::add("", &mut list, None, None), None);
    assert_eq!(ExclusionLists::add(" \n ", &mut list, None, None), None);
    assert_eq!(list.len(), 3);
    // Commas belong to entries: "New York, NY" is one place.
    assert_eq!(
        ExclusionLists::add("New York, NY\u{2028}Paris", &mut list, None, None),
        None
    );
    assert_eq!(list[3..], ["New York, NY", "Paris"]);
}

#[test]
fn add_refuses_what_vani_would() {
    let mut list = words(&["Intern"]);
    let why = ExclusionLists::add("  INTERN ", &mut list, None, None);
    assert_eq!(why.unwrap(), "\u{201C}INTERN\u{201D} is already listed");
    let mut list = words(&["security clearance"]);
    assert!(
        ExclusionLists::add("Security   Clearance", &mut list, None, None).is_some(),
        "whitespace runs fold"
    );
    for hidden in ["in\0tern", "in\u{200B}tern", "in\u{202E}tern"] {
        assert!(
            ExclusionLists::add(hidden, &mut list, None, None)
                .unwrap()
                .contains("control character")
        );
    }
    let over = ExclusionLists::add(&"a".repeat(101), &mut list, None, Some(100)).unwrap();
    assert_eq!(
        over,
        format!("\u{201C}{}…\u{201D} is over 100 bytes", "a".repeat(24))
    );
    assert_eq!(
        ExclusionLists::add(&"a".repeat(100), &mut list, None, Some(100)),
        None,
        "the cap is inclusive"
    );
    assert_eq!(list.len(), 2);
}

#[test]
fn add_keeps_the_good_lines_and_names_the_first_refusal() {
    let mut list = words(&["a"]);
    let why = ExclusionLists::add("b\na\nc\nd", &mut list, Some(3), None);
    assert_eq!(list, ["a", "b", "c"]);
    assert_eq!(why.unwrap(), "\u{201C}a\u{201D} is already listed");
    assert_eq!(
        ExclusionLists::add("e", &mut list, Some(3), None).unwrap(),
        "this list holds at most 3 entries"
    );
    assert_eq!(list, ["a", "b", "c"]);
}

#[test]
fn rebase_applies_the_owners_changes_to_the_current_lists() {
    let base = ExclusionLists {
        titles: words(&["intern", "trainee"]),
        locations: words(&["India"]),
        ..Default::default()
    };
    let edited = ExclusionLists {
        titles: words(&["intern", "co-op"]),
        locations: words(&["India"]),
        descriptions: words(&["Security  Clearance"]),
        ..Default::default()
    };
    let current = ExclusionLists {
        titles: words(&["INTERN", "trainee"]),
        companies: words(&["Acme"]),
        descriptions: words(&["security clearance"]),
        ..Default::default()
    };
    let merged = ExclusionLists::rebase(&edited, &base, &current);
    assert_eq!(
        merged.titles,
        ["INTERN", "co-op"],
        "trainee removed, co-op added, the rest kept"
    );
    assert_eq!(merged.companies, ["Acme"], "an entry added elsewhere stays");
    assert!(
        merged.locations.is_empty(),
        "the owner did not touch India, so removing it elsewhere stands"
    );
    assert_eq!(
        merged.descriptions,
        ["security clearance"],
        "an add already present is not doubled"
    );
    assert_eq!(
        ExclusionLists::rebase(&base, &base, &current),
        current,
        "no change is no change"
    );
}

/// A reply without only_locations (a vani from before it) is refused, not
/// read as an empty list the next save would write.
#[test]
fn a_reply_missing_a_list_or_a_cap_is_refused() {
    let read = |json: &str| serde_json::from_str::<Exclusions>(json);
    let whole = reply(EMPTY, "");
    assert_eq!(
        read(&whole).unwrap().revision,
        None,
        "a vani that predates revisions"
    );
    assert_eq!(
        read(&reply(EMPTY, r#","revision":"r1""#))
            .unwrap()
            .revision
            .unwrap(),
        "r1"
    );
    assert_eq!(
        read(&whole.replace("128", "128.0")).unwrap().max_entries,
        128
    );
    for (from, to) in [
        (r#""only_locations":[],"#, ""),
        (r#""titles":[]"#, r#""titles":null"#),
        (r#""titles":[]"#, r#""titles":[null]"#),
        (r#""max_entries":128,"#, ""),
        ("128", "1.5"),
    ] {
        assert!(read(&whole.replace(from, to)).is_err(), "{to}");
    }
}

// MARK: the client

#[test]
fn a_load_reads_the_config_drafting_uses() {
    let lists = r#"{"titles":["intern"],"title_unless":[],"companies":["Acme"],"locations":["India"],"only_locations":["United States","Canada"],"descriptions":[]}"#;
    let vani = recording(&reply(lists, ""), 0);
    let settings = DraftSettings {
        vani_config: "/tmp/vani-test/config.json".into(),
        ..Default::default()
    };
    let x = settings.exclusions_client(&vani.vani).load().unwrap();
    let want = ExclusionLists {
        titles: words(&["intern"]),
        companies: words(&["Acme"]),
        locations: words(&["India"]),
        only_locations: words(&["United States", "Canada"]),
        ..Default::default()
    };
    assert_eq!(x.lists, want);
    assert_eq!(
        (x.max_entries, x.max_descriptions, x.max_entry_bytes),
        (128, 32, 100)
    );
    assert_eq!(vani.recorded("args"), "config exclude\n");
    assert_eq!(vani.recorded("config"), "/tmp/vani-test/config.json");
    assert_eq!(vani.recorded("stdin"), "", "a read sends nothing");
}

#[test]
fn a_save_sends_the_lists_on_stdin_never_as_arguments() {
    let vani = recording(&reply(EMPTY, ""), 0);
    let lists = ExclusionLists {
        titles: words(&["intern", "--set; $(echo injected)"]),
        title_unless: words(&["internal tools"]),
        ..Default::default()
    };
    client(&vani).save(&lists, None).unwrap();
    assert_eq!(vani.recorded("args"), "config exclude --set\n");
    assert_eq!(
        vani.recorded("stdin"),
        r#"{"companies":[],"descriptions":[],"locations":[],"only_locations":[],"title_unless":["internal tools"],"titles":["intern","--set; $(echo injected)"]}"#
    );
    assert_eq!(
        vani.recorded("config"),
        "none",
        "an empty config path means Vani's default"
    );
    client(&vani).save(&lists, Some("abc123")).unwrap();
    assert_eq!(
        vani.recorded("args"),
        "config exclude --set --revision abc123\n"
    );
}

#[test]
fn vanis_refusal_and_an_old_vani_are_named() {
    let duplicate = r#","error":"config invalid: exclude.titles[1]: duplicate \"Intern\"""#;
    let error = client(&recording(&reply(EMPTY, duplicate), 1))
        .save(&Default::default(), None)
        .unwrap_err();
    assert!(error.to_string().contains("duplicate"), "{error}");
    let error = client(&recording("", 2)).load().unwrap_err().to_string();
    assert!(
        error.contains("too old for exclusions") && error.contains("vani config exclude"),
        "{error}"
    );
}

/// Staleness is the reply's code, not its text: a duplicate-entry refusal echoes the owner's
/// entry, which can spell the stale phrase, and must stay an ordinary refusal.
#[test]
fn only_the_stale_code_is_stale_whatever_the_text_says() {
    let refusal = |text: &str, code: &str| {
        let vani = recording(
            &reply(EMPTY, &format!(r#","error":"{text}","code":"{code}""#)),
            1,
        );
        client(&vani)
            .save(&Default::default(), Some("old"))
            .unwrap_err()
    };
    assert!(refusal(STALE_TEXT, "stale").is::<ExclusionsStale>());
    assert!(refusal("any words at all", "stale").is::<ExclusionsStale>());
    for text in [STALE_TEXT, "config invalid: duplicate entry"] {
        let other = refusal(text, "runtime");
        assert_eq!(
            other.downcast_ref::<BankError>().unwrap().code.as_deref(),
            Some("runtime")
        );
    }
}

// MARK: the editor

#[test]
fn the_editor_saves_each_change_and_tells_jobs() {
    let vani = config_vani(EMPTY);
    let reloads = Arc::new(AtomicUsize::new(0));
    let (client, count) = (client(&vani), reloads.clone());
    let saved = move || {
        count.fetch_add(1, Ordering::SeqCst);
    };
    let editor = ExclusionsEditor::new(Arc::new(move || client.clone()), Arc::new(saved), None);
    edit(&editor, |l| l.titles = words(&["intern"]));
    editor.settled();
    assert_eq!(
        vani.recorded("calls"),
        "",
        "nothing is saved before the config is read"
    );
    editor.load();
    // The edit made before the read is not one made while it ran, so the config is what is shown.
    assert_eq!(editor.lists(), ExclusionLists::default());

    edit(&editor, |l| l.titles = words(&["intern"]));
    editor.settled();
    assert_eq!(saved_lists(&vani).titles, ["intern"]);
    assert!(!editor.unsaved() && !editor.busy());
    assert_eq!(reloads.load(Ordering::SeqCst), 1);

    edit(&editor, |l| l.titles.clear());
    editor.settled();
    assert!(
        saved_lists(&vani).titles.is_empty(),
        "a removal is saved too"
    );
    assert_eq!(reloads.load(Ordering::SeqCst), 2);
}

#[test]
fn removing_matches_as_vani_compares_entries() {
    let vani = config_vani(EMPTY);
    let editor = editor(&vani);
    assert_eq!(
        editor.add("Acme Corp", ExclusionListsField::Companies),
        None
    );
    assert_eq!(saved_lists(&vani).companies, ["Acme Corp"]);
    assert_eq!(
        editor.remove("  acme   corp ", ExclusionListsField::Companies),
        None
    );
    assert!(editor.lists().companies.is_empty() && saved_lists(&vani).companies.is_empty());
    assert!(!editor.unsaved());
}

/// Changes made while a save runs go out together in one more save, so a
/// burst of edits never reaches the config out of order.
#[test]
fn changes_made_during_a_save_go_out_together() {
    let vani = config_vani(EMPTY);
    let editor = editor(&vani);
    editor.load();
    edit(&editor, |l| l.titles = words(&["intern"]));
    edit(&editor, |l| l.locations = words(&["China"]));
    edit(&editor, |l| l.descriptions = words(&["security clearance"]));
    editor.settled();
    let want = ExclusionLists {
        titles: words(&["intern"]),
        locations: words(&["China"]),
        descriptions: words(&["security clearance"]),
        ..Default::default()
    };
    assert_eq!(saved_lists(&vani), want);
    assert!(
        vani.recorded("calls").matches("--set").count() <= 2,
        "one save, and one for what came during it"
    );
    assert!(!editor.unsaved());
}

/// A refused save keeps what the owner entered (a pane switch or a refresh
/// does not throw it away) and is retried only when asked.
#[test]
fn refused_edits_are_kept_until_retried_or_undone() {
    let vani = config_vani(EMPTY);
    let editor = editor(&vani);
    editor.load();
    vani.write("refuse", "");
    edit(&editor, |l| l.companies = words(&["Acme"]));
    editor.settled();
    assert!(editor.unsaved() && !editor.busy());
    assert!(editor.problem().unwrap().contains("refused by the fake"));
    assert!(saved_lists(&vani).companies.is_empty());
    editor.refresh();
    assert_eq!(
        editor.lists().companies,
        ["Acme"],
        "refresh never drops edits the config has not taken"
    );
    assert_eq!(
        vani.recorded("calls").matches("--set").count(),
        1,
        "nothing is retried by itself"
    );

    vani.remove("refuse");
    editor.retry();
    editor.settled();
    assert!(!editor.unsaved());
    assert_eq!(editor.problem(), None);
    assert_eq!(saved_lists(&vani).companies, ["Acme"]);

    vani.write("refuse", "");
    edit(&editor, |l| l.companies.clear());
    editor.settled();
    vani.remove("refuse");
    editor.load();
    assert_eq!(
        editor.lists().companies,
        ["Acme"],
        "undo shows the config again"
    );
    assert!(!editor.unsaved());
}

/// Jobs' "Exclude Company": reads the config first when Settings never
/// did, keeps every other entry, and keeps a posting's company one entry.
#[test]
fn adding_from_jobs_reads_first_and_keeps_the_rest() {
    let vani = config_vani(
        r#"{"titles":["intern"],"title_unless":[],"companies":["Acme"],"locations":[],"only_locations":["US"],"descriptions":[]}"#,
    );
    let editor = editor(&vani);
    assert_eq!(
        editor.add("  Big\n  Corp\n--set ", ExclusionListsField::Companies),
        None
    );
    let want = ExclusionLists {
        titles: words(&["intern"]),
        companies: words(&["Acme", "Big Corp --set"]),
        only_locations: words(&["US"]),
        ..Default::default()
    };
    assert_eq!(
        saved_lists(&vani),
        want,
        "a posting's newlines never split it into several entries"
    );
    let calls = vani.recorded("calls");
    for (entry, why) in [("ACME", "already listed"), (" \n ", "empty")] {
        assert!(
            editor
                .add(entry, ExclusionListsField::Companies)
                .unwrap()
                .contains(why),
            "{entry}"
        );
    }
    assert_eq!(
        vani.recorded("calls"),
        calls,
        "a refused entry is never saved"
    );

    let old = recording("", 2);
    let editor = self::editor(&old);
    assert!(
        editor
            .add("Acme", ExclusionListsField::Companies)
            .unwrap()
            .contains("too old for exclusions")
    );
    assert_eq!(editor.saved(), None);
}

#[test]
fn a_save_names_the_revision_it_was_built_on() {
    let vani = config_vani(EMPTY);
    let editor = editor(&vani);
    editor.load();
    assert_eq!(editor.saved().unwrap().revision.unwrap(), "r0");
    edit(&editor, |l| l.titles = words(&["intern"]));
    editor.settled();
    assert_eq!(
        vani.recorded("calls"),
        "config exclude\nconfig exclude --set --revision r0\n"
    );
    assert_eq!(
        editor.saved().unwrap().revision.unwrap(),
        "r1",
        "the next save builds on the reply's revision"
    );
    edit(&editor, |l| l.titles.push("co-op".into()));
    editor.settled();
    assert!(
        vani.recorded("calls")
            .ends_with("config exclude --set --revision r1\n")
    );
    assert_eq!(editor.notice(), None);
}

/// An exclusion saved elsewhere after the pane read: the pane's save is refused, it reads again,
/// merges its change onto what is there and saves that. Both survive and the owner is told.
#[test]
fn a_stale_save_is_merged_with_what_is_there() {
    let vani = config_vani(
        r#"{"titles":["trainee"],"title_unless":[],"companies":[],"locations":[],"only_locations":[],"descriptions":[]}"#,
    );
    let editor = editor(&vani);
    editor.load();
    elsewhere(
        &vani,
        r#"{"titles":["trainee"],"title_unless":[],"companies":["Acme"],"locations":[],"only_locations":[],"descriptions":[]}"#,
        "r7",
    );
    edit(&editor, |l| l.titles = words(&["intern"]));
    editor.settled();
    let want = ExclusionLists {
        titles: words(&["intern"]),
        companies: words(&["Acme"]),
        ..Default::default()
    };
    assert_eq!(
        saved_lists(&vani),
        want,
        "what the owner deleted is not brought back"
    );
    assert_eq!(editor.lists(), want);
    assert!(!editor.unsaved());
    assert_eq!(editor.problem(), None);
    assert!(editor.notice().unwrap().contains("changed elsewhere"));
    assert_eq!(
        vani.recorded("calls"),
        "config exclude\nconfig exclude --set --revision r0\nconfig exclude\nconfig exclude --set --revision r7\n"
    );
    edit(&editor, |l| l.locations = words(&["India"]));
    assert_eq!(editor.notice(), None, "the next edit clears the notice");
    editor.settled();
}

/// A config that changes on every save is given up on, with the owner's
/// edit kept and the reason shown, not retried forever.
#[test]
fn a_config_that_keeps_changing_is_given_up_on() {
    let vani = config_vani(EMPTY);
    vani.write("alwaysstale", "");
    let editor = editor(&vani);
    editor.load();
    edit(&editor, |l| l.titles = words(&["intern"]));
    editor.settled();
    assert!(editor.problem().unwrap().contains("keep changing"));
    assert!(editor.unsaved());
    assert_eq!(editor.lists().titles, ["intern"]);
    let saves = vani.recorded("calls").matches("--set").count();
    assert_eq!(saves, ExclusionsEditor::MAX_STALE_RETRIES as usize + 1);
}

/// An edit made while a read runs is neither lost nor written over: the
/// save waits for the read, then goes out on the read's revision.
#[test]
fn an_edit_made_while_a_read_runs_is_kept() {
    let vani = config_vani(EMPTY);
    let editor = editor(&vani);
    editor.load();
    elsewhere(
        &vani,
        r#"{"titles":[],"title_unless":[],"companies":["Acme"],"locations":[],"only_locations":[],"descriptions":[]}"#,
        "r5",
    );
    vani.write("slowread", "");
    std::thread::scope(|scope| {
        scope.spawn(|| editor.load());
        while !editor.busy() {
            std::thread::yield_now();
        }
        edit(&editor, |l| l.titles = words(&["intern"]));
    });
    editor.settled();
    let want = ExclusionLists {
        titles: words(&["intern"]),
        companies: words(&["Acme"]),
        ..Default::default()
    };
    assert_eq!(saved_lists(&vani), want);
    assert_eq!(editor.lists(), want);
    assert!(!editor.unsaved() && !editor.busy());
    assert!(
        !vani.recorded("calls").contains("--revision r0"),
        "the save was built on the read, not the old copy"
    );
}

#[test]
fn a_save_and_a_failure_are_announced() {
    let said = Arc::new(Mutex::new(Vec::new()));
    let heard = said.clone();
    let announce: ExclusionsAnnouncement =
        Arc::new(move |m: &str| heard.lock().unwrap().push(m.to_owned()));
    let vani = config_vani(EMPTY);
    let editor = editor(&vani);
    editor.set_on_status_announcement(Some(announce.clone()));
    editor.load();
    assert!(
        said.lock().unwrap().is_empty(),
        "a read that worked is not announced"
    );
    edit(&editor, |l| l.titles = words(&["intern"]));
    editor.settled();
    assert_eq!(
        *said.lock().unwrap(),
        ["Saving exclusions…", "Exclusions saved."]
    );

    said.lock().unwrap().clear();
    let missing = ExclusionsClient::new(
        "/nonexistent/vani-binary",
        None,
        None,
        ExclusionsClient::TIMEOUT,
    );
    let failing = ExclusionsEditor::new(
        Arc::new(move || missing.clone()),
        Arc::new(|| {}),
        Some(announce),
    );
    failing.load();
    assert_eq!(*said.lock().unwrap(), [failing.problem().unwrap()]);
}

/// A callback may ask the editor anything: no lock is held while it runs.
#[test]
fn a_callback_may_read_the_editor() {
    let vani = config_vani(EMPTY);
    let editor = editor(&vani);
    let (weak, seen) = (Arc::downgrade(&editor), Arc::new(Mutex::new(Vec::new())));
    let titles = seen.clone();
    editor.set_on_change(Some(Arc::new(move || {
        if let Some(editor) = weak.upgrade() {
            titles
                .lock()
                .unwrap()
                .push((editor.lists().titles, editor.busy()));
        }
    })));
    editor.load();
    edit(&editor, |l| l.titles = words(&["intern"]));
    editor.settled();
    assert!(
        seen.lock().unwrap().contains(&(words(&["intern"]), true)),
        "an edit is told of while it is saved"
    );
}
