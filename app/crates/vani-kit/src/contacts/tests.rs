//! Ports the contacts cases of `AgentTests` and `DataLifecycleTests`, and the Jarvis location's from
//! `DraftingTests` and `DemoModeTests`. Every contact here is synthetic.

use std::path::PathBuf;

use super::*;
use crate::agent::REPLY_WAIT_HOOK;
use crate::drafting::DraftRunnerKeySource;
use crate::drafting::tests::{fake, options, script, temp_dir};

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => panic!("not an object"),
    }
}

fn choose() -> Map<String, Value> {
    object(json!({"op": "choose", "label": "Hobby", "kind": "text"}))
}

fn get() -> Map<String, Value> {
    object(json!({"op": "get", "key": "email"}))
}

#[test]
fn the_hop_outlasts_what_the_agent_may_take() {
    assert!(SHORT_XPC_SECONDS > SHORT_TIMEOUT && CHOOSE_XPC_SECONDS > CHOOSE_TIMEOUT);
    for op in ["get", "put", "list", "import"] {
        assert_eq!(
            xpc_timeout(&object(json!({ "op": op }))),
            SHORT_XPC_SECONDS,
            "{op}"
        );
    }
    assert_eq!(xpc_timeout(&choose()), CHOOSE_XPC_SECONDS);
}

#[test]
fn an_agent_that_does_not_answer_is_a_check_that_did_not_run() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let budgets = seen.clone();
    REPLY_WAIT_HOOK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |timeout| {
            budgets.borrow_mut().push(timeout);
            false
        }));
    });
    let client = XPCAgentClient::new(format!("dev.vani.contacts-budget-{}", std::process::id()));
    for request in [get(), choose()] {
        let reply = client.run(&request);
        assert_eq!(
            (&reply["status"], &reply["code"]),
            (&json!("not_run"), &json!("agent"))
        );
        assert_eq!(reply["failure_scope"], "host");
    }
    REPLY_WAIT_HOOK.with(|hook| *hook.borrow_mut() = None);
    // Where nothing listens the call may be refused before it waits; a wait is never shorter than the budget.
    let seen = seen.borrow();
    assert!(
        seen.is_empty() || *seen == [SHORT_XPC_SECONDS, CHOOSE_XPC_SECONDS],
        "{seen:?}"
    );
}

#[test]
fn a_request_is_checked_and_stripped() {
    let long_key = format!(r#"{{"op":"get","key":"{}"}}"#, "k".repeat(257));
    let long_text = format!(
        r#"{{"op":"put","key":"k","text":"{}"}}"#,
        "é".repeat(10_001)
    );
    let many =
        json!({"op": "import", "items": vec![json!({"key": "k", "text": "t"}); 65]}).to_string();
    let huge = " ".repeat(MAX_REQUEST_BYTES + 1);
    for bad in [
        "",
        "not json",
        "[]",
        r#"{"op":"delete","key":"email"}"#,
        r#"{"op":"get"}"#,
        r#"{"op":"get","key":""}"#,
        r#"{"op":"put","key":"email"}"#,
        r#"{"op":"put","key":"email","text":""}"#,
        r#"{"op":"choose","label":"","kind":"text"}"#,
        r#"{"op":"choose","label":"Hobby"}"#,
        r#"{"op":"import","items":"bad"}"#,
        r#"{"op":"import","items":[{"key":"","text":"x"}]}"#,
        r#"{"op":"import","items":[{"key":"a","text":"x"},7]}"#,
        &long_key,
        &long_text,
        &many,
        &huge,
    ] {
        assert_eq!(validated_request(bad.as_bytes()), None, "{bad:.80}");
    }
    let clean = |json: &str| Value::Object(validated_request(json.as_bytes()).unwrap());
    assert_eq!(
        clean(r#"{"op":"get","key":"email","extra":"ignored"}"#),
        json!({"op": "get", "key": "email"})
    );
    assert_eq!(clean(r#"{"op":"list","key":"x"}"#), json!({"op": "list"}));
    assert_eq!(
        clean(r#"{"op":"import","items":[{"key":"a","text":"b","c":1}]}"#),
        json!({"op": "import", "items": [{"key": "a", "text": "b"}]})
    );
    assert_eq!(
        clean(r#"{"op":"choose","label":"Hobby","kind":""}"#)["kind"],
        ""
    );
    // Characters are counted, not bytes: ten thousand of three bytes each.
    let longest = format!(
        r#"{{"op":"put","key":"k","text":"{}"}}"#,
        "語".repeat(10_000)
    );
    assert!(validated_request(longest.as_bytes()).is_some());
}

#[test]
fn the_agent_answers_for_an_absent_or_broken_jarvis_without_a_runner() {
    let dir = temp_dir();
    let ask = |request: &[u8]| {
        agent_reply(request, dir.path(), &BTreeMap::new(), || {
            panic!("vani was run")
        })
        .map(|reply| serde_json::from_slice::<Value>(&reply).unwrap())
    };
    let request = br#"{"op":"get","key":"email"}"#;
    assert_eq!(ask(b"{}").unwrap_err(), "not a contacts request");
    let absent = ask(request).unwrap();
    assert_eq!(
        (&absent["code"], &absent["status"]),
        (&json!("unsupported"), &json!("not_run"))
    );
    assert_eq!(absent["failure_scope"], "host");
    assert!(absent.get(JARVIS_OWNS_CONTACTS_KEY).is_none());
    let vani = || {
        DraftRunner::new(
            "/nonexistent/vani",
            options(None, DraftRunnerKeySource::NoKey),
        )
    };
    assert!(client(dir.path(), vani(), &BTreeMap::new()).is_none());

    std::fs::write(
        dir.path().join(JarvisLocation::FILE_NAME),
        r#"{"binary":"/nonexistent/jarvis","root":"/nonexistent"}"#,
    )
    .unwrap();
    let broken = ask(request).unwrap();
    assert_eq!(
        (&broken["code"], &broken["status"]),
        (&json!("unavailable"), &json!("not_run"))
    );
    assert_eq!(broken["failure_scope"], "host");
    assert_eq!(broken[JARVIS_OWNS_CONTACTS_KEY], true);
    let refusing =
        client(dir.path(), vani(), &BTreeMap::new()).expect("a broken Jarvis is not an absent one");
    assert_eq!(Value::Object(refusing.run(&get())), broken);
}

#[test]
fn a_contacts_reply_says_whose_failure_it_was() {
    let dir = temp_dir();
    let jarvis = JarvisLocation::new(
        dir.path().join("jarvis").display().to_string(),
        dir.path().display().to_string(),
        "",
    );
    script(Path::new(&jarvis.binary), "#!/bin/sh\nexit 0\n");
    let ask =
        |body: &str, request: Map<String, Value>, jarvis: &JarvisLocation, timeout: Duration| {
            let vani = fake(body);
            let runner = DraftRunner::new(&vani.vani, options(None, DraftRunnerKeySource::NoKey));
            runner.contacts(&request, jarvis, Some(timeout))
        };
    let (short, long) = (Duration::from_millis(200), Duration::from_secs(5));

    let missing = JarvisLocation::new("/nonexistent/jarvis", "/nonexistent/root", "");
    let reply = ask(
        "#!/bin/sh\necho '{\"text\":\"x\"}'\n",
        choose(),
        &missing,
        long,
    );
    assert_eq!(
        (&reply["status"], &reply["failure_scope"]),
        (&json!("not_run"), &json!("host"))
    );

    // The model is what a choice waits for; anything else waits for this machine.
    for (request, scope) in [(choose(), "model"), (get(), "host")] {
        let reply = ask("#!/bin/sh\nexec sleep 5\n", request, &jarvis, short);
        assert_eq!(
            (&reply["status"], &reply["code"]),
            (&json!("not_run"), &json!("timeout"))
        );
        assert_eq!(reply["failure_scope"], scope);
    }

    let from_go = r#"{"status":"not_run","detail":"decision","note":"the check did not run","failure_scope":"model"}"#;
    let reply = ask(
        &format!("#!/bin/sh\ncat >/dev/null\necho '{from_go}'\n"),
        choose(),
        &jarvis,
        long,
    );
    assert_eq!(
        Value::Object(reply),
        serde_json::from_str::<Value>(from_go).unwrap(),
        "vani's own reply is untouched"
    );

    let reply = ask("#!/bin/sh\nprintf 'not-json'\n", choose(), &jarvis, long);
    assert_eq!(
        (&reply["status"], &reply["failure_scope"]),
        (&json!("not_run"), &json!("host"))
    );

    // vani is told where Jarvis is, and not to ask the key store itself.
    let told = ask(
        "#!/bin/sh\nprintf '{\"b\":\"%s\",\"r\":\"%s\",\"bank\":\"%s\",\"k\":\"%s\"}' \"$VANI_JARVIS_BINARY\" \"$VANI_JARVIS_ROOT\" \"${VANI_JARVIS_BANK-unset}\" \"$VANI_NO_KEYCHAIN\"\n",
        get(),
        &jarvis,
        long,
    );
    assert_eq!(
        Value::Object(told),
        json!({"b": jarvis.binary, "r": jarvis.root, "bank": "unset", "k": "1"})
    );
}

#[test]
fn a_demo_has_no_jarvis() {
    let root = DemoRoot::new(PathBuf::from("/nonexistent/demo"));
    let environment = [("VANI_JARVIS_BINARY", "/x"), ("VANI_JARVIS_ROOT", "/y")];
    let environment = environment
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
    assert_eq!(
        JarvisLocation::load(&root.store(), &environment, Some(&root)),
        JarvisLocationState::Absent
    );
}

#[test]
fn a_jarvis_is_absent_configured_or_broken_and_never_silently_dropped() {
    let dir = temp_dir();
    let place = |name: &str| dir.path().join(name).display().to_string();
    let (binary, root, bank, plain) = (
        place("jarvis-bin"),
        place("jarvis-root"),
        place("jarvis-bank"),
        place("plain"),
    );
    script(Path::new(&binary), "#!/bin/sh\nexit 0\n");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(&bank, "").unwrap();
    std::fs::write(&plain, "#!/bin/sh\n").unwrap();
    let store = dir.path().join("store");
    std::fs::create_dir(&store).unwrap();
    let file = store.join(JarvisLocation::FILE_NAME);
    let load = |environment: &[(&str, &str)]| {
        let environment = environment
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        JarvisLocation::load(&store, &environment, None)
    };
    let holding = |body: &str| {
        std::fs::write(&file, body).unwrap();
        load(&[])
    };
    let broken = |state: JarvisLocationState| match state {
        JarvisLocationState::Broken(reason) => reason,
        state => panic!("{state:?}"),
    };

    assert_eq!(load(&[]), JarvisLocationState::Absent);
    let whole = json!({ "binary": binary, "root": root, "bank": bank }).to_string();
    let configured = JarvisLocationState::Configured(JarvisLocation::new(&*binary, &*root, &*bank));
    assert_eq!(holding(&whole), configured);

    for (body, why) in [
        ("{not-json".to_owned(), "not a valid JSON object"),
        ("[]".into(), "not a valid JSON object"),
        (
            json!({ "binary": binary }).to_string(),
            "missing binary or root",
        ),
        (
            json!({ "binary": binary, "root": root, "bank": 7 }).to_string(),
            "invalid bank field",
        ),
        (
            json!({ "binary": place("moved"), "root": root }).to_string(),
            "missing or not executable",
        ),
        (
            json!({ "binary": plain, "root": root }).to_string(),
            "missing or not executable",
        ),
        (
            json!({ "binary": binary, "root": place("gone") }).to_string(),
            "root directory is missing",
        ),
        (
            json!({ "binary": binary, "root": root, "bank": root }).to_string(),
            "must not be a directory",
        ),
        (
            json!({ "binary": "jarvis", "root": root }).to_string(),
            "must be absolute",
        ),
        (
            " ".repeat(JarvisLocation::MAX_FILE_BYTES + 1),
            "larger than 8192 bytes",
        ),
    ] {
        let reason = broken(holding(&body));
        assert!(reason.contains(why), "{reason}");
    }

    // Values copied to Jarvis with no way to reach it are not "no Jarvis".
    std::fs::remove_file(&file).unwrap();
    write(&store);
    assert!(broken(load(&[])).contains(NAME));

    // A variable that is set is what counts, also over a file that is right.
    assert_eq!(holding(&whole), configured);
    let reason = broken(load(&[
        ("VANI_JARVIS_BINARY", "relative/jarvis"),
        ("VANI_JARVIS_ROOT", &root),
    ]));
    assert_eq!(reason, "jarvis paths must be absolute");
    broken(load(&[("VANI_JARVIS_BANK", &bank)]));

    #[cfg(unix)]
    {
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink("nowhere", &file).unwrap();
        assert!(broken(load(&[])).contains("a link to a missing file"));
    }
}

#[test]
fn a_socket_is_a_jarvis_with_or_without_a_binary() {
    let dir = temp_dir();
    let (binary, root) = (dir.path().join("jarvis"), dir.path().join("root"));
    script(&binary, "#!/bin/sh\nexit 0\n");
    std::fs::create_dir(&root).unwrap();
    let (binary, root) = (binary.display().to_string(), root.display().to_string());
    let store = dir.path().join("store");
    std::fs::create_dir(&store).unwrap();
    let sock = "/nonexistent/jarvis.sock";
    let load = |environment: &[(&str, &str)]| {
        let environment = environment
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        JarvisLocation::load(&store, &environment, None)
    };
    let at = |binary: &str, root: &str| {
        let mut at = JarvisLocation::new(binary, root, "");
        at.socket = sock.to_owned();
        at
    };
    let broken = |state: JarvisLocationState| match state {
        JarvisLocationState::Broken(reason) => reason,
        state => panic!("{state:?}"),
    };

    // The variables. A socket nobody listens on yet is still a Jarvis: vani refuses per call.
    let alone = JarvisLocationState::Configured(at("", ""));
    assert_eq!(load(&[("VANI_JARVIS_SOCKET", sock)]), alone);
    let named = [
        ("VANI_JARVIS_BINARY", &*binary),
        ("VANI_JARVIS_ROOT", &root),
    ];
    let both = JarvisLocationState::Configured(at(&binary, &root));
    assert_eq!(
        load(&[("VANI_JARVIS_SOCKET", sock), named[0], named[1]]),
        both
    );
    assert_eq!(
        broken(load(&[("VANI_JARVIS_SOCKET", "run/jarvis.sock")])),
        "jarvis socket path must be absolute"
    );
    // Half a fallback is a mistake, not a socket alone.
    broken(load(&[("VANI_JARVIS_SOCKET", sock), named[0]]));
    broken(load(&[
        ("VANI_JARVIS_SOCKET", sock),
        ("VANI_JARVIS_BINARY", "/nonexistent/jarvis"),
        named[1],
    ]));

    // What vani is given: nothing for what is not set.
    assert_eq!(
        at("", "").environment(),
        [("VANI_JARVIS_SOCKET".to_owned(), sock.to_owned())].into()
    );
    assert_eq!(at(&binary, &root).environment().len(), 3);

    // jarvis.json.
    let holding = |body: Value| {
        std::fs::write(store.join(JarvisLocation::FILE_NAME), body.to_string()).unwrap();
        load(&[])
    };
    assert_eq!(holding(json!({ "socket": sock })), alone);
    assert_eq!(
        holding(json!({ "socket": sock, "binary": binary, "root": root })),
        both
    );
    for (body, why) in [
        (json!({ "socket": 7 }), "invalid socket field"),
        (json!({ "socket": null }), "invalid socket field"),
        (json!({ "socket": "" }), "missing binary or root"),
        (json!({ "socket": "jarvis.sock" }), "must be absolute"),
        (
            json!({ "socket": sock, "binary": 7, "root": root }),
            "missing binary or root",
        ),
        (
            json!({ "socket": sock, "binary": binary }),
            "binary and root must be set",
        ),
    ] {
        let reason = broken(holding(body));
        assert!(reason.contains(why), "{reason}");
    }
    // A variable that is set counts over the file, also when it is only the socket.
    holding(json!({ "binary": binary, "root": root }));
    assert_eq!(load(&[("VANI_JARVIS_SOCKET", sock)]), alone);
}

#[test]
fn the_marker_is_private_and_written_once() {
    let dir = temp_dir();
    assert!(!exists(dir.path()));
    write(dir.path());
    assert!(exists(dir.path()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let marker = dir.path().join(NAME);
        assert_eq!(
            std::fs::metadata(&marker).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // A link to nothing is not the marker, and does not keep it from being written.
        std::fs::remove_file(&marker).unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), &marker).unwrap();
        write(dir.path());
        assert!(std::fs::symlink_metadata(&marker).unwrap().is_file());
        assert!(!dir.path().join("elsewhere").exists());
    }
    write(dir.path());
    write(Path::new("/nonexistent/folder"));
}

// MARK: the answer bank's contacts

#[test]
fn only_an_answer_that_the_contact_is_absent_says_it_was_never_stored() {
    let never = |reply: Value| Bank::contact_never_stored(&object(reply));
    assert!(never(json!({"status": "missing"})));
    assert!(never(json!({"error": "key email is not stored"})));
    for bad in [
        json!({}),
        json!({"status": "not_run"}),
        json!({"code": "unavailable"}),
        json!({"code": "unsupported"}),
        json!({"error": "jarvis exploded"}),
        json!({"status": "something-new"}),
    ] {
        assert!(!never(bad.clone()), "{bad}");
    }
}

#[test]
fn merging_contacts_adds_values_and_keeps_the_rest() {
    let now = "2026-12-14T00:00:00.000Z";
    let contacts = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let bank = Bank::default()
        .merging_contacts(&contacts(&[("city", "Berlin")]), "2026-10-18T00:00:00.000Z");
    let merged = bank.merging_contacts(
        &contacts(&[("email", "jane@example.invalid"), ("phone", "")]),
        now,
    );
    assert_eq!(merged.answers["email"].value, ["jane@example.invalid"]);
    assert_eq!(merged.answers["email"].updated_at, now);
    assert!(!merged.answers.contains_key("phone"));
    assert_eq!(merged.answers["city"], bank.answers["city"]);
    assert!(merged.omitting_contact_answers().answers.is_empty());
}
