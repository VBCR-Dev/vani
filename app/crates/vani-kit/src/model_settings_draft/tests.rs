//! `testMovingAWorkflowRestartsTheDaemon` is `schedule_agent`'s; the key and catalog cases of
//! `ModelSettingsTests` are in `drafting` and `model_catalog`.

use serde_json::Value;

use super::*;
use crate::drafting::ModelKeyRoute;
use crate::drafting::tests::{real_vani, temp_dir};
use crate::model_switch::{ModelChoicesLLMModel, ModelSwitchClient};
use crate::provider_draft::ProviderDraft;
use crate::vani_process;

/// The shape `vani config models` replies with, cut to two LLM providers, a custom gateway
/// and two workflows.
pub(crate) fn reply() -> String {
    r#"{"decision":{"provider":"openrouter","model":"liquid/d1.3-ultra","choices":[{"id":"openrouter","label":"OpenRouter","model":"liquid/d1.3-ultra","host":"openrouter.ai","keychain_service":"openrouter-api-key","key_envs":["OPENROUTER_API_KEY"]},{"id":"subq","label":"SubQ Snap","model":"subq-snap-1.2","host":"api.subq.ai","keychain_service":"subq-api-key","key_envs":["SUBQ_API_KEY"]}]},"llm":{"provider":"anthropic","model":"claude-opus-5-5","triage_model":"claude-sonnet-5-5","choices":[{"id":"anthropic","label":"Claude (Manvi)","type":"anthropic","default_model":"claude-opus-5-5","default_triage_model":"claude-sonnet-5-5","models":[{"id":"claude-opus-5-5","label":"Claude Opus 5.5","input_nano_usd_per_token":4000,"output_nano_usd_per_token":20000},{"id":"claude-sonnet-5-5","label":"Claude Sonnet 5.5","input_nano_usd_per_token":2000,"output_nano_usd_per_token":10000}]},{"id":"my-gw","label":"My GW","type":"openai_compat","base_url":"https://gw.example.com/v1","keychain_service":"my-gw-api-key","key_envs":["MY_GW_API_KEY"],"input_nano_usd_per_token":1000,"output_nano_usd_per_token":1000,"custom":true,"models":[{"id":"m-new"}]}]},"workflows":[{"workflow":"resume","label":"Resume","class":"llm","primary":true,"provider":"my-gw","model":"m-new","overridden":true,"choices":[{"provider":"anthropic","label":"Claude","default_model":"claude-opus-5-5","models":["claude-opus-5-5"]},{"provider":"my-gw","label":"My GW","default_model":"m-new"}]},{"workflow":"cover","label":"Cover letters","class":"llm","provider":"anthropic","model":"claude-opus-5-5","choices":[{"provider":"my-gw","label":"My GW","default_model":"m-new"}]}],"keys":[{"service":"my-gw-api-key","env":"MY_GW_API_KEY"},{"service":"openrouter-api-key","env":"OPENROUTER_API_KEY"}]}"#.into()
}

/// `reply` with `from` put as `to`, which must be there to replace.
pub(crate) fn reply_with(from: &str, to: &str) -> String {
    let all = reply();
    assert!(all.contains(from), "{from}");
    all.replace(from, to)
}

fn choices(json: &str) -> ModelChoices {
    serde_json::from_str(json).unwrap()
}

fn draft() -> ModelSettingsDraft {
    ModelSettingsDraft::new(&choices(&reply()))
}

fn args(d: &ModelSettingsDraft) -> Vec<String> {
    d.selection().expect("a selection").arguments()
}

fn priced(id: &str, input: i64, output: i64, context_window: i64) -> ModelChoicesLLMModel {
    let json = serde_json::json!({
        "id": id, "input_nano_usd_per_token": input, "output_nano_usd_per_token": output, "context_window": context_window,
    });
    serde_json::from_value(json).unwrap()
}

#[test]
fn an_untouched_draft_saves_nothing() {
    let d = draft();
    assert_eq!(d.selection(), None);
    assert_eq!(d.problem(), None);
    let items = choices(&reply()).key_items();
    assert_eq!(
        items
            .iter()
            .find(|i| i.service == "my-gw-api-key")
            .unwrap()
            .title(),
        "My GW API key"
    );
    assert_eq!(
        d.workflow("resume"),
        ModelSettingsDraftWorkflow {
            provider: "my-gw".into(),
            model: "m-new".into()
        }
    );
    assert_eq!(
        d.workflow("cover").provider,
        "",
        "a workflow on the default route shows Default"
    );
}

#[test]
fn a_model_the_app_has_never_seen_is_saved() {
    let mut d = draft();
    d.draft_model = "  claude-opus-99-1 ".into();
    d.set_decision_model("google/gemini-decision-9");
    assert!(
        d.price_notice().is_some(),
        "an unknown price is said, not hidden"
    );
    let want = [
        "config",
        "models",
        "--set",
        "--decision-model",
        "google/gemini-decision-9",
        "--llm",
        "anthropic",
        "--model",
        "claude-opus-99-1",
        "--triage-model",
        "claude-sonnet-5-5",
    ];
    assert_eq!(args(&d), want);
    d.input_price = "$5".into();
    d.output_price = "0.25".into();
    assert_eq!(d.price_notice(), None);
    assert!(
        args(&d).ends_with(&["--input-price", "5000", "--output-price", "250"].map(String::from))
    );
}

#[test]
fn a_picked_model_is_saved_with_its_price_only_when_used() {
    let mut d = draft();
    d.remember(priced("picked", 10, 20, 1000), "anthropic");
    assert_eq!(d.selection(), None, "looking at a model changes nothing");
    d.draft_model = "picked".into();
    assert_eq!(d.price_notice(), None);
    assert_eq!(
        d.selection().unwrap().save_models,
        [SavedModel::new("anthropic", priced("picked", 10, 20, 1000))]
    );
    let args = args(&d);
    let json = &args[args.iter().position(|a| a == "--save-model").unwrap() + 1];
    let entry: Value = serde_json::from_str(json).unwrap();
    assert_eq!(entry["provider"], "anthropic");
    assert_eq!(entry["id"], "picked");
    assert_eq!(entry["context_window"], 1000);
}

#[test]
fn problems_stop_a_save() {
    let edits: [fn(&mut ModelSettingsDraft); 7] = [
        |d| d.draft_model = " ".into(),
        |d| d.set_decision_model(""),
        |d| d.triage_model = "a b".into(),
        |d| d.input_price = "four".into(),
        |d| d.set_workflow_model("x\ty", "resume"),
        |d| d.output_price = "-1".into(),
        |d| d.output_price = "0".into(),
    ];
    for (i, edit) in edits.iter().enumerate() {
        let mut d = draft();
        edit(&mut d);
        assert!(d.problem().is_some(), "edit {i}");
        assert_eq!(d.selection(), None, "edit {i}");
    }
}

#[test]
fn an_unpriced_custom_model_asks_for_a_price() {
    let unpriced = choices(&reply_with(
        r#""input_nano_usd_per_token":1000,"output_nano_usd_per_token":1000"#,
        r#""input_nano_usd_per_token":0,"output_nano_usd_per_token":0"#,
    ));
    assert_eq!(
        ModelSettingsDraft::new(&unpriced).problem(),
        None,
        "what is saved is never a problem"
    );
    let mut d = ModelSettingsDraft::new(&unpriced);
    d.choose_llm_provider("my-gw");
    assert!(d.problem().unwrap().contains("price"));
    d.input_price = "1".into();
    assert!(d.problem().is_some(), "one of the two is not enough");
    d.output_price = "2".into();
    assert_eq!(d.problem(), None);
    let mut w = ModelSettingsDraft::new(&unpriced);
    w.set_workflow_model("other", "resume");
    assert!(w.problem().unwrap().contains("Resume"));
    w.remember(priced("other", 1, 1, 0), "my-gw");
    assert_eq!(w.problem(), None);
}

#[test]
fn switching_provider_brings_its_models_and_back() {
    let mut d = draft();
    d.choose_llm_provider("my-gw");
    assert_eq!(d.draft_model, "m-new");
    d.choose_llm_provider("anthropic");
    assert_eq!(d.draft_model, "claude-opus-5-5");
    assert_eq!(d.selection(), None);
    d.set_decision_model("edited");
    d.choose_decision_provider("subq");
    let want = [
        "config",
        "models",
        "--set",
        "--decision",
        "subq",
        "--decision-model",
        "subq-snap-1.2",
    ];
    assert_eq!(args(&d), want);
    d.choose_decision_provider("openrouter");
    assert_eq!(d.decision_model(), "edited");
}

#[test]
fn workflow_edits() {
    let mut d = draft();
    d.choose_workflow_provider("", "resume");
    d.choose_workflow_provider("my-gw", "cover");
    d.set_workflow_model("brand-new", "cover");
    let want = [
        "config",
        "models",
        "--set",
        "--workflow",
        "resume=default",
        "--workflow",
        "cover=my-gw:brand-new",
    ];
    assert_eq!(args(&d), want);
}

#[test]
fn adding_a_provider_keeps_unsaved_edits() {
    let mut d = draft();
    d.draft_model = "typed".into();
    d.set_workflow_model("other", "resume");
    let renamed = reply_with(
        r#""id":"my-gw","label":"My GW""#,
        r#""id":"my-gw","label":"Renamed""#,
    );
    let now = d.rebased(&choices(&renamed));
    assert_eq!(now.draft_model, "typed");
    assert_eq!(now.workflow("resume").model, "other");
    // What was not edited follows the new config.
    let model = reply_with(
        r#""provider":"anthropic","model":"claude-opus-5-5","triage"#,
        r#""provider":"anthropic","model":"claude-sonnet-5-5","triage"#,
    );
    let moved = draft().rebased(&choices(&model));
    assert_eq!(moved.draft_model, "claude-sonnet-5-5");
    assert_eq!(moved.selection(), None);
}

/// Every argument the app sends is accepted by build/vani, and its reply decodes with the
/// new id, the custom provider and the workflow in place: no rebuild for any of them.
#[test]
fn the_real_vani_takes_new_models_and_providers() {
    let Some(vani) = real_vani() else { return };
    let dir = temp_dir();
    let place = |name: &str| dir.path().join(name).display().to_string();
    let (config, state) = (place("config.json"), place("state"));
    let mut environment = vani_process::environment(Some(&config), Some(&state), None, None);
    environment.insert("VANI_NO_KEYCHAIN".into(), "1".into());
    let timeout = std::time::Duration::from_secs(60);
    let made = vani_process::run(
        &vani,
        &["init"],
        &environment,
        None,
        timeout,
        1 << 16,
        None,
        None,
    );
    assert_eq!(made.status, Some(0));
    let client = ModelSwitchClient::new(&vani, Some(config), Some(state), timeout);

    let mut provider = ProviderDraft::new();
    provider.name = "My Gateway".into();
    provider.base_url = "https://gw.example.com/v1".into();
    let mut edits = ModelSettingsDraft::new(&client.save_provider(&provider.spec()).unwrap());
    edits.choose_llm_provider("anthropic");
    edits.draft_model = "claude-opus-99-1".into();
    edits.set_decision_model("google/gemini-decision-9");
    edits.choose_workflow_provider("my-gateway", "resume");
    edits.remember(priced("m-new", 1000, 2000, 128_000), "my-gateway");
    edits.set_workflow_model("m-new", "resume");

    let now = client
        .save(
            &edits
                .selection()
                .unwrap_or_else(|| panic!("{:?}", edits.problem())),
        )
        .unwrap();
    assert_eq!(now.llm.model, "claude-opus-99-1");
    assert_eq!(now.decision.model, "google/gemini-decision-9");
    assert_eq!(
        now.workflows
            .iter()
            .find(|w| w.workflow == "resume")
            .unwrap()
            .model,
        "m-new"
    );
    let route = ModelKeyRoute {
        service: "my-gateway-api-key".into(),
        env_var: "MY_GATEWAY_API_KEY".into(),
    };
    assert!(now.key_routes.contains(&route));
    let gateway = now
        .llm
        .choices
        .iter()
        .find(|p| p.id == "my-gateway")
        .unwrap();
    assert_eq!(gateway.models[0].context_window, 128_000);
    assert_eq!(
        ModelSettingsDraft::new(&now).selection(),
        None,
        "what was saved shows as saved"
    );

    assert!(
        client.remove_provider("my-gateway").is_err(),
        "a provider in use is kept"
    );
    let mut back = ModelSettingsDraft::new(&now);
    back.choose_workflow_provider("", "resume");
    client.save(&back.selection().unwrap()).unwrap();
    let removed = client.remove_provider("my-gateway").unwrap();
    assert!(removed.llm.choices.iter().all(|p| p.id != "my-gateway"));
}
