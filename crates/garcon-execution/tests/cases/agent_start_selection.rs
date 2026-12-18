use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_chats::{
    registry_contracts::ChatRegistryEntry, registry_entry_codec::normalize_chat_registry_entry,
};
use garcon_contract::{
    model_catalog::ModelCatalogResponse, script::ScriptStartChat,
    settings::RemoteExecutionDefaults, start_selection::StartSelectionErrorCode,
};
use garcon_execution::agent_start_selection_service::resolve_script_start_selection;
use serde_json::{Value, json};

fn fixture() -> Value {
    garcon_js::json::from_str(include_str!("../fixtures/agent-start-selection.json")).unwrap()
}

fn parent(value: &Value) -> ChatRegistryEntry {
    normalize_chat_registry_entry(value.as_object().unwrap(), "1783725900000000").unwrap()
}

fn catalog(fixture: &Value) -> ModelCatalogResponse {
    serde_json::from_value(fixture["catalog"].clone()).unwrap()
}

fn execution_defaults(fixture: &Value) -> RemoteExecutionDefaults {
    serde_json::from_value(fixture["defaults"].clone()).unwrap()
}

fn command(mut options: Value) -> ScriptStartChat {
    options["prompt"] = json!("Synthetic.");
    serde_json::from_value(options).unwrap()
}

#[test]
fn replays_delegated_start_selection_on_the_captured_executor() {
    let fixture = fixture();
    let defaults = execution_defaults(&fixture);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/agent-start-selection");
    replay(dir, |name, args| {
        if name != "delegatedStartSelectionTrace" {
            return Err(CaseError::unhandled(name));
        }
        let options = round_tripped(name, args.first())?
            .ok_or_else(|| CaseError::undeliverable("missing command options"))?;
        let overrides = round_tripped(name, args.get(1))?
            .ok_or_else(|| CaseError::undeliverable("missing parent overrides"))?;
        let mut parent = fixture["parent"].as_object().unwrap().clone();
        parent.extend(
            overrides
                .as_object()
                .expect("parent override fixture")
                .clone(),
        );
        let parent = normalize_chat_registry_entry(&parent, "1783725900000000")
            .expect("valid parent fixture");
        let command = command(options.into_owned());
        Ok(
            match resolve_script_start_selection(&catalog(&fixture), &command, &defaults, &parent) {
                Ok(result) => {
                    json!({"result":result, "wire":serde_json::to_string(&result).unwrap()})
                }
                Err(error) => json!({"error":{"code":error.code, "message":error.message}}),
            },
        )
    });
}

#[test]
fn resolves_option_presence_and_leaves_omitted_command_values_untouched() {
    let f = fixture();
    let parent = parent(&f["parent"]);
    let defaults = execution_defaults(&f);
    let explicit = command(
        json!({"agent_id": "test", "provider_id": "Example Proxy", "model": "east:second"}),
    );
    let resolved =
        resolve_script_start_selection(&catalog(&f), &explicit, &defaults, &parent).unwrap();
    assert_eq!(resolved.selection.model_selection.model, "second");
    assert_eq!(
        resolved
            .selection
            .model_selection
            .model_endpoint_id
            .as_deref(),
        Some("east")
    );
    assert_eq!(json!(resolved.selection)["thinkingMode"], "high");
    assert_eq!(
        json!(resolved.selection.agent_settings)["values"]["source"],
        "target"
    );

    let omitted = command(json!({}));
    let resolved =
        resolve_script_start_selection(&catalog(&f), &omitted, &defaults, &parent).unwrap();
    assert_eq!(resolved.selection.model_selection.model, "first");
    assert!(omitted.agent_id.is_none() && omitted.provider_id.is_none() && omitted.model.is_none());
}

#[test]
fn normalizes_absent_native_routing_fields_without_choosing_a_configured_route() {
    let mut f = fixture();
    let native = f["parent"].as_object_mut().unwrap();
    for key in ["apiProviderId", "modelEndpointId", "modelProtocol"] {
        native.remove(key);
    }
    let defaults = execution_defaults(&f);
    for (options, model) in [(json!({}), "first"), (json!({"model": "second"}), "second")] {
        let result = resolve_script_start_selection(
            &catalog(&f),
            &command(options),
            &defaults,
            &parent(&f["parent"]),
        )
        .unwrap();
        let selection = result.selection.model_selection;
        assert_eq!(selection.model, model);
        assert!(
            selection.api_provider_id.is_none()
                && selection.model_endpoint_id.is_none()
                && selection.model_protocol.is_none()
        );
    }
    f["parent"]["model"] = json!("unlisted");
    assert_eq!(
        resolve_script_start_selection(
            &catalog(&f),
            &command(json!({})),
            &defaults,
            &parent(&f["parent"])
        )
        .err()
        .unwrap()
        .code,
        StartSelectionErrorCode::UnknownModel
    );
}

#[test]
fn inherits_a_remote_parent_executor_unless_the_command_explicitly_selects_another_executor() {
    let mut f = fixture();
    let inherited = "22222222-2222-4222-8222-222222222222";
    let selected = "33333333-3333-4333-8333-333333333333";
    f["parent"]["executorId"] = json!(inherited);
    let parent = parent(&f["parent"]);
    let defaults = execution_defaults(&f);
    for (options, expected) in [
        (json!({}), inherited),
        (json!({"executor_id": "local"}), "local"),
        (json!({"executor_id":selected}), selected),
    ] {
        let result =
            resolve_script_start_selection(&catalog(&f), &command(options), &defaults, &parent)
                .unwrap();
        assert_eq!(result.executor_id, expected);
    }
}

#[test]
fn uses_the_explicit_agent_rather_than_the_parent_for_native_selection_and_defaults() {
    let mut f = fixture();
    f["parent"]["agentId"] = json!("other");
    let parent = parent(&f["parent"]);
    let defaults = execution_defaults(&f);
    let resolved = resolve_script_start_selection(
        &catalog(&f),
        &command(json!({"agent_id": "test", "model": "second"})),
        &defaults,
        &parent,
    )
    .unwrap();
    assert_eq!(resolved.agent_id, "test");
    assert!(resolved.selection.model_selection.api_provider_id.is_none());
    assert_eq!(json!(resolved.selection)["thinkingMode"], "high");
    assert_eq!(
        resolve_script_start_selection(&catalog(&f), &command(json!({})), &defaults, &parent)
            .err()
            .unwrap()
            .code,
        StartSelectionErrorCode::UnknownAgent
    );
}

#[test]
fn rejects_unknown_native_models_and_endpoint_only_agents_before_admission() {
    let mut f = fixture();
    let parent = parent(&f["parent"]);
    let defaults = execution_defaults(&f);
    for model in ["unlisted", "east:second", "first"] {
        if model == "first" {
            f["catalog"]["catalog"]["agents"][0]["models"]
                .as_array_mut()
                .unwrap()
                .retain(|option| option.get("apiProviderId").is_some());
        }
        let error = resolve_script_start_selection(
            &catalog(&f),
            &command(json!({"agent_id":"test","model":model})),
            &defaults,
            &parent,
        )
        .err()
        .unwrap();
        assert_eq!(error.code, StartSelectionErrorCode::UnknownModel);
    }
}

#[test]
fn never_borrows_the_parent_endpoint_for_an_explicit_provider() {
    let f = fixture();
    let parent = parent(&f["parent"]);
    let defaults = execution_defaults(&f);
    for (options, code) in [
        (
            json!({"provider_id": "provider", "model": "second"}),
            StartSelectionErrorCode::AmbiguousModel,
        ),
        (
            json!({"model": "east:second"}),
            StartSelectionErrorCode::UnknownModel,
        ),
    ] {
        assert_eq!(
            resolve_script_start_selection(&catalog(&f), &command(options), &defaults, &parent)
                .err()
                .unwrap()
                .code,
            code
        );
    }
}

#[test]
fn rejects_incomplete_or_changed_inherited_routes() {
    let f = fixture();
    let defaults = execution_defaults(&f);
    for (field, value, code) in [
        (
            "apiProviderId",
            Value::Null,
            StartSelectionErrorCode::IncompatibleEndpoint,
        ),
        (
            "modelEndpointId",
            Value::Null,
            StartSelectionErrorCode::IncompatibleEndpoint,
        ),
        (
            "modelProtocol",
            Value::Null,
            StartSelectionErrorCode::IncompatibleEndpoint,
        ),
        (
            "modelProtocol",
            json!("anthropic-messages"),
            StartSelectionErrorCode::IncompatibleEndpoint,
        ),
        (
            "modelEndpointId",
            json!("removed"),
            StartSelectionErrorCode::UnknownEndpoint,
        ),
    ] {
        let mut raw = f["parent"].clone();
        raw[field] = value;
        assert_eq!(
            resolve_script_start_selection(
                &catalog(&f),
                &command(json!({})),
                &defaults,
                &parent(&raw)
            )
            .err()
            .unwrap()
            .code,
            code
        );
    }
}

#[test]
fn does_not_resolve_a_removed_inherited_provider_id_through_another_provider_name() {
    let mut f = fixture();
    f["catalog"]["catalog"]["apiProviders"][0]["id"] = json!("replacement");
    f["catalog"]["catalog"]["apiProviders"][0]["label"] = json!("provider");
    let defaults = execution_defaults(&f);
    assert_eq!(
        resolve_script_start_selection(
            &catalog(&f),
            &command(json!({})),
            &defaults,
            &parent(&f["parent"])
        )
        .err()
        .unwrap()
        .code,
        StartSelectionErrorCode::UnknownProvider
    );
}

#[test]
fn delegated_start_inherits_persistent_only_on_a_compatible_resolved_model() {
    use garcon_contract::chat_modes::ThinkingMode;

    let mut f = fixture();
    let mut parent = parent(&f["parent"]);
    parent.model = "gpt-6.3-astra".into();
    parent.thinking_mode = ThinkingMode::Persistent;
    let agent = &mut f["catalog"]["catalog"]["agents"][0];
    agent["supportedThinkingModes"] = json!(["none", "high", "persistent"]);
    agent["models"] = json!([
        {"value":"west:gpt-6.3-astra","label":"Astra","rawModel":"gpt-6.3-astra",
         "apiProviderId":"provider","endpointId":"west","protocol":"openai-compatible"},
        {"value":"west:gpt-6.2-sol","label":"Sol","rawModel":"gpt-6.2-sol",
         "apiProviderId":"provider","endpointId":"west","protocol":"openai-compatible"},
    ]);
    let defaults = execution_defaults(&f);
    for (options, model, effort) in [
        (json!({}), "gpt-6.3-astra", ThinkingMode::Persistent),
        (
            json!({"model": "gpt-6.2-sol"}),
            "gpt-6.2-sol",
            ThinkingMode::None,
        ),
        (
            json!({"model": "gpt-6.2-sol", "reasoning_effort": "persistent"}),
            "gpt-6.2-sol",
            ThinkingMode::Persistent,
        ),
    ] {
        let resolved = resolve_script_start_selection(
            &catalog(&f),
            &command(options.clone()),
            &defaults,
            &parent,
        )
        .unwrap();
        assert_eq!(resolved.selection.model_selection.model, model);
        assert_eq!(
            resolved
                .selection
                .model_selection
                .model_endpoint_id
                .as_deref(),
            Some("west")
        );
        assert_eq!(resolved.selection.thinking_mode, effort, "{options}");
    }
}

#[test]
fn inherits_active_settings_with_integration_fallback_and_honors_reasoning_overrides() {
    use garcon_contract::chat_modes::ThinkingMode;

    let f = fixture();
    let mut parent = parent(&f["parent"]);
    let defaults = execution_defaults(&f);
    for (options, mode) in [
        (json!({"reasoning_effort": "high"}), "high"),
        (
            json!({"agent_id": "test", "model": "first", "reasoning_effort": "none"}),
            "none",
        ),
    ] {
        let result =
            resolve_script_start_selection(&catalog(&f), &command(options), &defaults, &parent)
                .unwrap();
        assert_eq!(json!(result.selection)["thinkingMode"], mode);
    }
    parent.thinking_mode = ThinkingMode::Low;
    for command in [
        command(json!({"reasoning_effort": "invalid"})),
        command(json!({})),
    ] {
        assert_eq!(
            resolve_script_start_selection(&catalog(&f), &command, &defaults, &parent)
                .err()
                .unwrap()
                .code,
            StartSelectionErrorCode::UnsupportedReasoningEffort
        );
    }
    parent.thinking_mode = ThinkingMode::None;
    let settings = parent.agent_settings_by_id.shift_remove("test").unwrap();
    for input in [
        None,
        Some(garcon_contract::agent_integration::AgentSettingsEnvelope {
            owner_id: "other".into(),
            ..settings
        }),
    ] {
        if let Some(input) = input {
            parent.agent_settings_by_id.insert("test".into(), input);
        }
        let result =
            resolve_script_start_selection(&catalog(&f), &command(json!({})), &defaults, &parent)
                .unwrap();
        assert_eq!(
            json!(result.selection.agent_settings),
            f["catalog"]["catalog"]["agents"][0]["defaultSettings"]
        );
    }
}
