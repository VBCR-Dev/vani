use super::*;
use crate::drafting::is_allowed_model_key_service;
use crate::model_switch::ModelChoices;

#[test]
fn a_name_and_an_address_are_enough() {
    let mut d = ProviderDraft::default();
    assert!(d.problem(&[]).is_some());
    d.name = "Café Gateway #2".into();
    d.base_url = " https://gw.example.com/v1 ".into();
    assert_eq!(d.problem(&["my-gw".into()]), None);
    let want = [
        "config",
        "models",
        "--add-provider",
        "cafe-gateway-2",
        "--provider-type",
        "openai_compat",
        "--provider-label",
        "Café Gateway #2",
        "--base-url",
        "https://gw.example.com/v1",
        "--key-env",
        "CAFE_GATEWAY_2_API_KEY",
        "--keychain-service",
        "cafe-gateway-2-api-key",
    ];
    assert_eq!(d.spec().arguments(), want);
    assert!(
        d.problem(&["cafe-gateway-2".into()]).is_some(),
        "a taken id is refused, never overwritten"
    );
    for bad in [
        "",
        "gw.example.com",
        "ftp://gw.example.com",
        "https://",
        "https:gw.example.com",
        "file:///etc/passwd",
    ] {
        d.base_url = bad.into();
        assert!(d.problem(&[]).is_some(), "{bad}");
    }
    d.base_url = "HTTPS://gw.example.com".into();
    assert_eq!(d.problem(&[]), None);
    d.name = "日本".into();
    assert!(d.problem(&[]).is_some(), "no id can be made from the name");
}

#[test]
fn derived_key_names_are_always_valid() {
    let long = "long name ".repeat(30);
    for name in [
        "x",
        "9 lives",
        "--a--b--",
        long.as_str(),
        "UPPER_case.dot",
        "Straße",
    ] {
        let d = ProviderDraft {
            name: name.into(),
            ..Default::default()
        };
        let service = d.keychain_service();
        assert!(is_valid_model_service(&service), "{name}: {service}");
        assert!(is_allowed_model_key_service(&service), "{name}");
        let env = d.key_env();
        assert!(
            !env.starts_with(|c: char| c.is_ascii_digit()),
            "{name}: {env}"
        );
        assert!(
            env.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
            "{name}: {env}"
        );
    }
}

#[test]
fn a_local_server_needs_no_key() {
    let mut d = ProviderDraft::default();
    d.apply(ProviderDraftTemplate::Ollama);
    assert_eq!(d.problem(&[]), None);
    assert!(!d.spec().arguments().contains(&"--key-env".to_owned()));
    assert_eq!(d.spec().base_url, "http://localhost:11434/v1");
}

#[test]
fn editing_sends_what_was_emptied_and_keeps_the_id() {
    let choices: ModelChoices =
        serde_json::from_str(&crate::model_settings_draft::tests::reply()).unwrap();
    let mut d = ProviderDraft::from_provider(choices.llm.choices.last().unwrap());
    assert_eq!(d.problem(&["my-gw".into()]), None);
    d.name = "Renamed".into();
    d.needs_key = false;
    let args = d.spec().arguments();
    let after = |flag: &str| &args[args.iter().position(|a| a == flag).unwrap() + 1];
    assert_eq!(args[3], "my-gw");
    assert_eq!(after("--keychain-service"), "");
    assert_eq!(after("--key-env"), "");
    assert!(
        !args.contains(&"--default-model".to_owned()),
        "a field the form does not hold is left alone"
    );
}
