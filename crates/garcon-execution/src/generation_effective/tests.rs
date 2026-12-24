use garcon_contract::agents::{AgentGeneration, AgentModelOption};
use garcon_js::Number;
use serde_json::json;

use super::*;

fn model(raw: Value) -> AgentModelOption {
    serde_json::from_value(raw).unwrap()
}

fn context() -> GenerationContext {
    GenerationContext {
        models_by_agent: [
            (
                "alpha".into(),
                vec![model(json!({"value":"alpha-default","label":"Alpha"}))],
            ),
            (
                "beta".into(),
                vec![model(json!({"value":"beta-default","label":"Beta"}))],
            ),
        ]
        .into(),
        generation_by_agent: [
            (
                "alpha".into(),
                AgentGeneration {
                    priority: Number(20.0),
                    model: "alpha-default".into(),
                },
            ),
            (
                "beta".into(),
                AgentGeneration {
                    priority: Number(10.0),
                    model: "beta-default".into(),
                },
            ),
        ]
        .into(),
        ..Default::default()
    }
}

#[test]
fn uses_catalog_generation_priority_without_provider_ids_in_core() {
    let mut context = context();
    context.readiness_by_agent = [("alpha".into(), true), ("beta".into(), true)].into();
    let resolved = resolve_effective_generation_config(&Value::Null, &context).unwrap();
    assert!(resolved.enabled);
    assert_eq!(resolved.agent_id, "beta");
    assert_eq!(resolved.model, "beta-default");
    assert_eq!(resolved.source, GenerationConfigSource::Auto);
}

#[test]
fn does_not_auto_enable_when_no_generation_integration_is_ready() {
    let resolved = resolve_effective_generation_config(&Value::Null, &context()).unwrap();
    assert!(!resolved.enabled);
    assert_eq!(resolved.agent_id, "alpha");
    assert_eq!(resolved.model, "alpha-default");
}

#[test]
fn preserves_a_valid_explicit_selection_and_endpoint_routing() {
    let selection = json!({
        "enabled":true,"agentId":"alpha","model":"alpha-default","apiProviderId":"provider",
        "modelEndpointId":"endpoint","modelProtocol":"openai-compatible","thinkingMode":"max",
    });
    let resolved = resolve_effective_generation_config(&selection, &context()).unwrap();
    let mut expected = selection;
    expected["executorId"] = json!("local");
    expected["source"] = json!("manual");
    assert_eq!(serde_json::to_value(resolved).unwrap(), expected);
}

#[test]
fn replaces_a_model_that_is_not_in_the_selected_integration_catalog() {
    let selection = json!({"agentId":"beta","model":"alpha-default"});
    let resolved = resolve_effective_generation_config(&selection, &context()).unwrap();
    assert_eq!(resolved.agent_id, "beta");
    assert_eq!(resolved.model, "beta-default");
}

#[test]
fn accepts_a_catalog_raw_model_alias() {
    let mut context = context();
    context.models_by_agent = [(
        "alpha".into(),
        vec![model(json!({
            "value":"endpoint::model","rawModel":"model","label":"Model",
        }))],
    )]
    .into();
    let selection = json!({"agentId":"alpha","model":"model"});
    let resolved = resolve_effective_generation_config(&selection, &context).unwrap();
    assert_eq!(resolved.agent_id, "alpha");
    assert_eq!(resolved.model, "model");
}
