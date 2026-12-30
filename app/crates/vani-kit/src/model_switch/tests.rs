//! The key cases of `ModelSwitchTests` are in `drafting`; `testBackendKindLabels` is `pipeline`'s.

use super::*;
use crate::drafting::tests::{fake, fake_with_models, temp_dir};
use crate::drafting::{MODEL_KEY_SERVICES, is_allowed_model_key_service};

/// `vani config models --set --decision gemini --llm gemini --model gemini-4-hydrogen`, as the
/// Go command printed it on 2026-11-17 (cmd/vani configmodels.go).
const REPLY: &str = r#"{"decision":{"provider":"gemini","model":"gemini-decision-1","choices":[{"id":"openrouter","label":"Liquid (OpenRouter)","model":"liquid/d1.2-ultra","host":"openrouter.ai","keychain_service":"openrouter-api-key","key_envs":["OPENROUTER_API_KEY"]},{"id":"subq","label":"SubQ Snap","model":"subq-snap-1.2","host":"api.subq.ai","keychain_service":"subq-api-key","key_envs":["SUBQ_API_KEY"]},{"id":"gemini","label":"Gemini Decision (AI Studio)","model":"gemini-decision-1","host":"generativelanguage.googleapis.com","keychain_service":"gemini-api-key","key_envs":["GEMINI_API_KEY","GOOGLE_API_KEY"]}]},"llm":{"provider":"gemini","model":"gemini-4-hydrogen","triage_model":"gemini-4-hydrogen","choices":[{"id":"anthropic","label":"Claude (Manvi)","models":[{"id":"claude-opus-5-5","label":"Claude Opus 5.5","input_nano_usd_per_token":4000,"output_nano_usd_per_token":20000},{"id":"claude-sonnet-5-5","label":"Claude Sonnet 5.5","input_nano_usd_per_token":2000,"output_nano_usd_per_token":10000},{"id":"claude-haiku-5-5","label":"Claude Haiku 5.5","input_nano_usd_per_token":500,"output_nano_usd_per_token":2500}]},{"id":"gemini","label":"Google AI Studio","keychain_service":"gemini-api-key","key_envs":["GEMINI_API_KEY","GOOGLE_API_KEY"],"models":[{"id":"gemini-4-hydrogen","label":"Gemini 4 Hydrogen","input_nano_usd_per_token":1500,"output_nano_usd_per_token":7500}]}]}}"#;

fn choices(json: &str) -> ModelChoices {
    serde_json::from_str(json).unwrap()
}

fn ai_studio() -> ModelKeyRoute {
    ModelKeyRoute {
        service: GEMINI_SERVICE.into(),
        env_var: "GEMINI_API_KEY".into(),
    }
}

#[test]
fn decodes_the_go_reply_and_lists_each_key_once() {
    let c = choices(REPLY);
    assert_eq!(c.decision.provider, "gemini");
    assert_eq!(
        c.decision
            .choices
            .iter()
            .map(|d| d.id.as_str())
            .collect::<Vec<_>>(),
        ["openrouter", "subq", "gemini"]
    );
    assert_eq!(
        c.llm
            .choices
            .iter()
            .map(|l| l.id.as_str())
            .collect::<Vec<_>>(),
        ["anthropic", "gemini"]
    );
    assert_eq!(
        c.llm.choices[0].keychain_service, "",
        "Claude's key stays with anthropic-account"
    );
    assert!(c.llm.choices[0].key_envs.is_empty());
    assert_eq!(
        c.llm.choices[1].key_envs,
        ["GEMINI_API_KEY", "GOOGLE_API_KEY"]
    );
    assert_eq!(c.decision_key_route(), ai_studio());
    assert_eq!(c.llm_key_route(), Some(ai_studio()));
    assert_eq!(c.llm.triage_model, "gemini-4-hydrogen");
    let items = c.key_items();
    // The Go table's items are exactly the ones Settings may write.
    assert_eq!(
        items.iter().map(|i| i.service.as_str()).collect::<Vec<_>>(),
        MODEL_KEY_SERVICES
    );
    assert_eq!(
        items[2].used_by,
        ["Gemini Decision (AI Studio)", "Google AI Studio"],
        "one AI Studio key serves both"
    );
    assert_eq!(
        items.iter().map(ModelKeyItem::title).collect::<Vec<_>>(),
        [
            "OpenRouter API key",
            "SubQ API key",
            "Google AI Studio API key"
        ]
    );
    // A reply from before readiness and autofill has neither.
    assert!(c.decision.readiness.is_none() && c.llm.readiness.is_none() && c.autofill.is_none());
}

#[test]
fn decodes_readiness_and_autofill() {
    let c = choices(
        r#"{"decision":{"provider":"openrouter","model":"liquid/d1.3-ultra","choices":[],"readiness":{"configured":true,"ready":false,"status":"key_missing","provider":"openrouter","model":"liquid/d1.3-ultra","key_envs":["OPENROUTER_API_KEY"],"keychain_service":"openrouter-api-key","detail":"OPENROUTER_API_KEY is unset"}},"llm":{"provider":"","model":"","triage_model":"","choices":[],"readiness":{"configured":false,"ready":false,"status":"not_configured","detail":"no llm.provider"}},"autofill":{"configured":true,"ready":true,"status":"ready","provider":"claude-code","model":"claude-sonnet-5-5","source":"cli","detail":"uses your local CLI login"}}"#,
    );
    let decision = c.decision.readiness.unwrap();
    assert!(decision.configured && !decision.ready);
    assert_eq!(decision.status, "key_missing");
    assert_eq!(decision.key_envs, ["OPENROUTER_API_KEY"]);
    assert_eq!(decision.keychain_service, OPEN_ROUTER_SERVICE);
    let llm = c.llm.readiness.unwrap();
    assert!(!llm.configured);
    assert_eq!(llm.status, "not_configured");
    let autofill = c.autofill.unwrap();
    assert!(autofill.ready);
    assert_eq!(
        (autofill.provider.as_str(), autofill.source.as_str()),
        ("claude-code", "cli")
    );
}

#[test]
fn whole_numbers_are_read_and_fractions_refused() {
    let model = |price: &str| {
        serde_json::from_str::<ModelChoicesLLMModel>(&format!(
            r#"{{"id":"m","input_nano_usd_per_token":{price}}}"#
        ))
    };
    assert_eq!(model("2.0").unwrap().input_nano_usd, 2);
    assert_eq!(model("null").unwrap().input_nano_usd, 0);
    for bad in ["1.9", "\"2\"", "true", "1e300"] {
        assert!(model(bad).is_err(), "{bad}");
    }
}

#[test]
fn selection_arguments() {
    let args = |s: ModelSelection| s.arguments().join(" ");
    let subq = ModelSelection {
        decision_provider: "subq".into(),
        ..Default::default()
    };
    assert_eq!(args(subq), "config models --set --decision subq");
    let same = ModelSelection {
        llm_provider: "gemini".into(),
        model: "gemini-4-hydrogen".into(),
        triage_model: "gemini-4-hydrogen".into(),
        ..Default::default()
    };
    assert_eq!(
        args(same),
        "config models --set --llm gemini --model gemini-4-hydrogen"
    );
    let priced = ModelSelection {
        decision_provider: "gemini".into(),
        llm_provider: "openrouter".into(),
        model: "anthropic/claude-sonnet-4".into(),
        triage_model: "google/gemini-2.5-flash".into(),
        input_nano_usd: Some(3000),
        output_nano_usd: Some(15000),
        ..Default::default()
    };
    assert_eq!(
        args(priced),
        "config models --set --decision gemini --llm openrouter --model anthropic/claude-sonnet-4 --triage-model google/gemini-2.5-flash --input-price 3000 --output-price 15000"
    );
    let workflows = vec![
        WorkflowSelection::new("autofill_decision", "subq", "", false),
        WorkflowSelection::new("resume", "anthropic", "claude-opus-5-5", false),
        WorkflowSelection::new("draft", "", "", true),
    ];
    assert_eq!(
        args(ModelSelection {
            workflows,
            ..Default::default()
        }),
        "config models --set --workflow autofill_decision=subq --workflow resume=anthropic:claude-opus-5-5 --workflow draft=default"
    );
}

#[test]
fn what_cannot_be_sent_is_refused_before_vani_is_started() {
    let client = ModelSwitchClient::new("/opt/vani/vani", None, None, ModelSwitchClient::TIMEOUT);
    let empty = client
        .save(&ModelSelection::default())
        .unwrap_err()
        .to_string();
    assert!(empty.starts_with("Choose a decision model"), "{empty}");
    let nameless = CustomProviderSpec {
        id: " ".into(),
        ..Default::default()
    };
    assert_eq!(
        client.save_provider(&nameless).unwrap_err().to_string(),
        "Provider ID is required"
    );
    assert_eq!(
        client.remove_provider(" ").unwrap_err().to_string(),
        "Provider ID is required"
    );
}

#[test]
fn custom_provider_arguments_and_reply() {
    let spec = CustomProviderSpec {
        id: "my-gateway".into(),
        label: "My Gateway".into(),
        base_url: "https://gateway.example.com/v1".into(),
        key_env: "MY_GATEWAY_API_KEY".into(),
        keychain_service: "my-gateway-api-key".into(),
        default_model: "custom/model-v1".into(),
        input_nano_usd: 1200,
        output_nano_usd: 6000,
        ..Default::default()
    };
    let want = [
        "config",
        "models",
        "--add-provider",
        "my-gateway",
        "--provider-type",
        "openai_compat",
        "--provider-label",
        "My Gateway",
        "--base-url",
        "https://gateway.example.com/v1",
        "--key-env",
        "MY_GATEWAY_API_KEY",
        "--keychain-service",
        "my-gateway-api-key",
        "--default-model",
        "custom/model-v1",
        "--input-price",
        "1200",
        "--output-price",
        "6000",
    ];
    assert_eq!(spec.arguments(), want);

    let c = choices(
        r#"{"decision":{"provider":"openrouter","model":"liquid/d1.3-ultra","choices":[]},"llm":{"provider":"gemini","model":"gemini-4-hydrogen","triage_model":"gemini-3.8-flash","input_nano_usd_per_token":1500,"output_nano_usd_per_token":7500,"choices":[{"id":"gemini","label":"Google AI Studio","type":"gemini","keychain_service":"gemini-api-key","key_envs":["GEMINI_API_KEY","GOOGLE_API_KEY"],"default_model":"gemini-4-hydrogen","default_triage_model":"gemini-3.8-flash","models":[{"id":"gemini-4-hydrogen"},{"id":"gemini-3.8-flash"}]},{"id":"my-gateway","label":"My Gateway","type":"openai_compat","base_url":"https://gateway.example.com/v1","keychain_service":"my-gateway-api-key","key_envs":["MY_GATEWAY_API_KEY"],"custom":true,"models":[]}]}}"#,
    );
    assert_eq!(
        c.llm.choices[0].suggested_triage_model("gemini-4-hydrogen"),
        "gemini-3.8-flash"
    );
    assert_eq!(
        c.llm.choices[0].suggested_triage_model("gemini-3.8-flash"),
        "gemini-4-hydrogen"
    );
    assert_eq!(c.llm.choices[1].suggested_triage_model("only"), "only");
    assert_eq!(c.llm.choices[1].base_url, "https://gateway.example.com/v1");
    assert!(c.llm.choices[1].custom);
    assert!(is_allowed_model_key_service("my-gateway-api-key"));
}

#[test]
fn only_a_loopback_address_is_on_this_mac() {
    let on = |url: &str| {
        let json = serde_json::json!({ "id": "p", "label": "P", "base_url": url, "models": [] });
        serde_json::from_value::<ModelChoicesLLMProvider>(json)
            .unwrap()
            .is_on_this_mac()
    };
    for yes in [
        "http://localhost:11434/v1",
        "http://127.0.0.1:1",
        "http://[::1]:8080/v1",
    ] {
        assert!(on(yes), "{yes}");
    }
    for no in [
        "",
        "localhost",
        "https://localhost.example.com",
        "http://10.0.0.1",
        "https://gw.example.com",
    ] {
        assert!(!on(no), "{no}");
    }
}

#[test]
fn a_workflows_label_is_among_what_uses_its_key() {
    let c = choices(
        r#"{"decision":{"provider":"openrouter","model":"m","choices":[{"id":"subq","label":"SubQ Snap","model":"subq-snap-1.2","host":"api.subq.ai","keychain_service":"subq-api-key","key_envs":["SUBQ_API_KEY"]}]},"llm":{"provider":"gemini","model":"g","triage_model":"g","choices":[]},"workflows":[{"workflow":"autofill_decision","label":"Autofill decision","class":"decision","primary":true,"provider":"subq","model":"subq-snap-1.2","backend_kind":"decision","source":"workflows.autofill_decision","overridden":true,"key_env":"SUBQ_API_KEY","keychain_service":"subq-api-key","choices":[{"provider":"subq","label":"SubQ Snap","default_model":"subq-snap-1.2","keychain_service":"subq-api-key"}]},{"workflow":"resume","label":"Resume tailoring","class":"llm","provider":"anthropic","model":"claude-opus-5-5","source":"workflows.resume","overridden":true,"choices":[{"provider":"anthropic","label":"Claude (Manvi)","models":["claude-opus-5-5"]}]}]}"#,
    );
    assert_eq!(c.workflows.len(), 2);
    assert_eq!(c.workflows[0].workflow, "autofill_decision");
    assert!(c.workflows[0].primary && c.workflows[0].overridden && !c.workflows[1].primary);
    assert_eq!(c.workflows[0].choices[0].default_model, "subq-snap-1.2");
    let subq = c
        .key_items()
        .into_iter()
        .find(|i| i.service == SUBQ_SERVICE)
        .unwrap();
    assert!(subq.used_by.contains(&"Autofill decision".to_owned()));
}

#[test]
fn the_decision_key_route_follows_the_configured_provider() {
    let vani = fake_with_models("exit 1");
    let dir = temp_dir();
    let load = |config: &str| {
        let path = dir.path().join("config.json");
        std::fs::write(&path, config).unwrap();
        let path = path.display().to_string();
        ModelSwitchClient::new(&vani.vani, Some(path), None, ModelSwitchClient::TIMEOUT).load()
    };
    let route = |config: &str| load(config).unwrap().decision_key_route();
    let fallback = ModelSwitchClient::fallback_decision_key_route();
    assert_eq!(
        fallback,
        ModelKeyRoute {
            service: OPEN_ROUTER_SERVICE.into(),
            env_var: "OPENROUTER_API_KEY".into()
        }
    );
    assert_eq!(
        route(r#"{"decide":{"openrouter_model":"liquid/d1.2-ultra"}}"#),
        fallback
    );
    let subq = ModelKeyRoute {
        service: SUBQ_SERVICE.into(),
        env_var: "SUBQ_API_KEY".into(),
    };
    assert_eq!(route(r#"{"decide":{"provider":"subq"}}"#), subq);
    assert_eq!(route(r#"{"decide":{"provider":"gemini"}}"#), ai_studio());
    assert!(load("not json").is_err());
}

#[test]
fn a_vani_that_does_not_answer_is_an_error() {
    let load = |body: &str, timeout: Duration| {
        ModelSwitchClient::new(&fake(body).vani, None, None, timeout)
            .load()
            .unwrap_err()
            .to_string()
    };
    load(
        "#!/bin/sh\necho 'not-json'\nexit 0\n",
        ModelSwitchClient::TIMEOUT,
    );
    let old = load(
        "#!/bin/sh\necho 'boom' >&2\nexit 2\n",
        ModelSwitchClient::TIMEOUT,
    );
    assert!(old.contains("too old for the model switch"), "{old}");
    load("#!/bin/sh\nexec sleep 5\n", Duration::from_millis(300));
    assert!(
        ModelSwitchClient::new("/nonexistent/vani", None, None, ModelSwitchClient::TIMEOUT)
            .load()
            .is_err()
    );
}
