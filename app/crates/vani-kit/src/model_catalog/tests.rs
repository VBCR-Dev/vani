use std::path::Path;
use std::sync::Mutex;

use super::*;
use crate::drafting::tests::{Fake, fake};
use crate::model_switch::ModelChoices;

const SENTINEL: &str = "WORKFLOW-KEY-SENTINEL-not-a-real-key";
const LISTING: &str = r#"{"provider":"my-gw","models":[{"id":"alpha-1","label":"Alpha One"},{"id":"beta-2"}],"truncated":true}"#;

fn providers() -> Vec<ModelChoicesLLMProvider> {
    serde_json::from_str::<ModelChoices>(&crate::model_settings_draft::tests::reply())
        .unwrap()
        .llm
        .choices
}

/// An executable that prints `json` and records its arguments and the named variables.
fn listing(json: &str, status: i32, variables: &[&str]) -> Fake {
    let vars: Vec<String> = variables
        .iter()
        .map(|v| format!("echo \"{v}=${{{v}-unset}}\" >> \"$d/log\""))
        .collect();
    let made = fake(&format!(
        "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/log\"\n{}\ncat \"$d/reply\"\nexit {status}\n",
        vars.join("\n")
    ));
    made.write("reply", json);
    made
}

fn client(
    vani: &Path,
    launcher: Option<&Path>,
    account: Option<&str>,
    key: ServiceKeyLookup,
) -> ModelCatalogClient {
    let options = ModelCatalogClientOptions {
        launcher: launcher.map(Path::to_path_buf),
        account: account.map(str::to_owned),
        key,
        ..Default::default()
    };
    ModelCatalogClient::new(vani, options)
}

#[test]
fn every_word_is_looked_for_in_the_id_and_the_label() {
    let c: ModelCatalog = serde_json::from_str(LISTING).unwrap();
    let ids = |query: &str| {
        c.matching(query)
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>()
    };
    assert!(c.truncated);
    assert_eq!(ids("one ALPHA"), ["alpha-1"]);
    assert_eq!(ids("álpha"), ["alpha-1"], "an accent is not a difference");
    assert_eq!(ids("  ").len(), 2);
    assert!(ids("gamma").is_empty());
}

#[test]
fn the_catalog_passes_the_key_in_the_environment_only() {
    let gateway = providers().pop().unwrap();
    let bin = listing(LISTING, 0, &["MY_GW_API_KEY", "VANI_NO_KEYCHAIN"]);
    let key = |service: &str| Ok((service == "my-gw-api-key").then(|| SENTINEL.to_owned()));
    let c = client(&bin.vani, None, None, Arc::new(key))
        .load(&gateway)
        .unwrap();
    assert_eq!(c.models.len(), 2);
    assert_eq!(
        bin.recorded("log"),
        format!("config models --catalog my-gw\nMY_GW_API_KEY={SENTINEL}\nVANI_NO_KEYCHAIN=1\n")
    );
}

#[test]
fn claudes_list_is_read_through_its_account() {
    let claude = providers().remove(0);
    let account = listing(LISTING, 0, &[]);
    let vani = Path::new("/opt/vani/vani");
    let read = Arc::new(Mutex::new(false));
    let seen = read.clone();
    let key: ServiceKeyLookup = Arc::new(move |_| {
        *seen.lock().unwrap() = true;
        Ok(None)
    });
    client(vani, Some(&account.vani), Some("work"), key.clone())
        .load(&claude)
        .unwrap();
    let arguments = ["config", "models", "--catalog", "anthropic"].map(str::to_owned);
    assert_eq!(
        account.recorded("log").trim_end(),
        exec_arguments(Some("work"), vani, &arguments).join(" ")
    );
    assert!(
        client(vani, Some(&account.vani), Some("a b; c"), key)
            .load(&claude)
            .is_err()
    );
    assert_eq!(
        account.recorded("log").lines().count(),
        1,
        "a bad account name never reaches the launcher"
    );
    assert!(!*read.lock().unwrap(), "Claude's key is never read here");
}

#[test]
fn catalog_failures_are_said() {
    let (claude, gateway) = (providers().remove(0), providers().pop().unwrap());
    let message =
        |json: &str, status: i32, provider: &ModelChoicesLLMProvider, key: Option<&'static str>| {
            let bin = listing(json, status, &[]);
            let lookup: ServiceKeyLookup = Arc::new(move |_| Ok(key.map(str::to_owned)));
            client(&bin.vani, None, None, lookup)
                .load(provider)
                .expect_err("a refusal")
                .to_string()
        };
    let refused = r#"{"provider":"my-gw","models":null,"error":"HTTP 401","code":"runtime"}"#;
    assert!(message(refused, 1, &gateway, Some("k")).contains("HTTP 401"));
    assert!(message("not json", 0, &gateway, Some("k")).contains("My GW"));
    assert!(
        message(LISTING, 1, &gateway, Some("k")).contains("My GW"),
        "a failed exit is never read as a list"
    );
    assert!(message(LISTING, 0, &gateway, None).contains("Save an API key for My GW"));
    assert!(message(LISTING, 0, &gateway, Some(" ")).contains("Save an API key for My GW"));
    assert!(message(LISTING, 0, &claude, Some("k")).contains("anthropic-account"));
}
