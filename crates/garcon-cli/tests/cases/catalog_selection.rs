use garcon_cases::{CaseError, replay, text, unknown};
use garcon_cli::{
    commands::catalog_selection::{
        RequestedModelSelection, RequestedStartSelection, require_catalog_agent,
        require_catalog_models, require_catalog_provider, resolve_catalog_model_selection,
        resolve_handoff_selection, resolve_model_selection, resolve_start_selection,
        validate_explicit_modes,
    },
    errors::CliError,
};
use garcon_contract::{
    chat_modes::ThinkingMode,
    models::{GPT_6_2_SOL_MODEL, GPT_6_3_ASTRA_MODEL},
    settings::{RemoteSettingsSnapshot, normalize_remote_settings_snapshot},
    start_selection::{ExplicitModes, StartSelectionError},
};
use garcon_js::{OptionalNullable, json};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json as value};

#[test]
fn model_selection_matches_the_original_cli() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/catalog-selection"),
        |function, args| {
            let raw = |index| unknown(function, args.get(index)).map(|value| value.into_owned());
            let string = |index| text(function, args.get(index)).map(|value| value.unwrap());
            let outcome: Result<Value, CliError> = match function {
                "requireCatalogAgent" => require_catalog_agent(&raw(0)?, string(1)?)
                    .map(|value| value.as_value().clone()),
                "requireCatalogModels" => require_catalog_models(&raw(0)?).map(encode),
                "requireCatalogProvider" => {
                    require_catalog_provider(raw(0)?.as_array().unwrap(), string(1)?).cloned()
                }
                "resolveCatalogModelSelection" => {
                    resolve_catalog_model_selection(&raw(0)?, &raw(1)?, &raw(2)?).map(encode)
                }
                "resolveModelSelection" => resolve_model_selection(
                    &raw(0)?,
                    string(1)?,
                    &decode::<RequestedModelSelection>(raw(2)?),
                )
                .map(encode),
                "validateExplicitModes" => {
                    validate_explicit_modes(&raw(0)?, string(1)?, &decode::<ExplicitModes>(raw(2)?))
                        .map(|()| garcon_cases::markers::undefined())
                }
                "resolveStartSelection" => resolve_start_selection(
                    &raw(0)?,
                    &settings(raw(1)?),
                    &decode::<RequestedStartSelection>(raw(2)?),
                )
                .map(encode),
                "resolveHandoffSelection" => {
                    let request = raw(2)?;
                    resolve_handoff_selection(
                        &raw(0)?,
                        &settings(raw(1)?),
                        request["agentId"].as_str().unwrap(),
                        request["model"].as_str(),
                        request["providerId"]
                            .as_str()
                            .map_or(OptionalNullable::ABSENT, |id| {
                                OptionalNullable::some(id.to_owned())
                            }),
                        request["endpointId"].as_str().map(str::to_owned),
                        &decode::<ExplicitModes>(request.clone()),
                    )
                    .map(encode)
                }
                _ => return Err(CaseError::unhandled(function)),
            };
            outcome.map_err(case_error)
        },
    );
}

#[test]
fn start_and_handoff_default_effort_follow_the_resolved_catalog_model() {
    let catalog = value!({"catalog":{
        "agents":[{
            "id":"codex","executionPolicy":"conversation","selectionLabel":"Model","inputFormatByModel":{},
            "models":[
                {"value":GPT_6_2_SOL_MODEL,"label":"Sol"},
                {"value":GPT_6_3_ASTRA_MODEL,"label":"Astra"},
                {"value":"west:gpt-6.3-astra","label":"Routed Astra","rawModel":GPT_6_3_ASTRA_MODEL,"apiProviderId":"acme","endpointId":"west","protocol":"openai-compatible"},
                {"value":"west:west:gpt-6.3-astra","label":"Literal raw ID","rawModel":"west:gpt-6.3-astra","apiProviderId":"acme","endpointId":"west","protocol":"openai-compatible"}],
            "defaultModel":GPT_6_2_SOL_MODEL,
            "supportedPermissionModes":["default"],"supportedThinkingModes":["none","high","persistent"],
            "supportedProtocols":["openai-compatible"],"acceptsApiProviderEndpoints":true,
            "requiresStrictModelDiscovery":true,"defaultSettings":{"ownerId":"codex","schemaVersion":1,"values":{}}
        }],
        "apiProviders":[{"id":"acme","label":"Acme","endpoints":[{"id":"west","protocol":"openai-compatible"}]}]
    }});
    let saved = |effort: ThinkingMode| {
        settings(value!({"executionDefaults":{
            "global":{"permissionMode":"default","thinkingMode":"none","agentSettingsById":{}},
            "byAgent":{"codex":{"thinkingMode":effort}}
        }}))
    };

    for (selector, raw_model, provider, inherited) in [
        (
            GPT_6_2_SOL_MODEL,
            GPT_6_2_SOL_MODEL,
            None,
            ThinkingMode::None,
        ),
        (
            GPT_6_3_ASTRA_MODEL,
            GPT_6_3_ASTRA_MODEL,
            None,
            ThinkingMode::Persistent,
        ),
        (
            "west:gpt-6.3-astra",
            GPT_6_3_ASTRA_MODEL,
            Some("acme"),
            ThinkingMode::Persistent,
        ),
        (
            "west:west:gpt-6.3-astra",
            "west:gpt-6.3-astra",
            Some("acme"),
            ThinkingMode::None,
        ),
    ] {
        for (default, explicit, expected) in [
            (ThinkingMode::Persistent, None, inherited),
            (ThinkingMode::High, None, ThinkingMode::High),
            (ThinkingMode::Persistent, Some("none"), ThinkingMode::None),
            (
                ThinkingMode::None,
                Some("persistent"),
                ThinkingMode::Persistent,
            ),
        ] {
            let config = saved(default);
            let modes = ExplicitModes {
                thinking_mode: explicit.map(str::to_owned),
                ..ExplicitModes::default()
            };
            let model_selection = RequestedModelSelection {
                model: selector.to_owned(),
                provider_id: provider.map(str::to_owned).into(),
                endpoint_id: provider.map(|_| "west".to_owned()),
            };
            let handoff = resolve_handoff_selection(
                &catalog,
                &config,
                "codex",
                (selector != GPT_6_2_SOL_MODEL).then_some(selector),
                model_selection.provider_id.clone(),
                model_selection.endpoint_id.clone(),
                &modes,
            )
            .unwrap();
            let start = resolve_start_selection(
                &catalog,
                &config,
                &RequestedStartSelection {
                    agent_id: "codex".to_owned(),
                    model_selection,
                    modes,
                },
            )
            .unwrap();
            assert_eq!(start.model_selection.model, raw_model);
            assert_eq!(start.model_selection.api_provider_id.as_deref(), provider);
            assert_eq!(start.thinking_mode, expected, "start on {selector}");
            assert_eq!(handoff.model, raw_model);
            assert_eq!(handoff.api_provider_id.as_deref(), provider);
            assert_eq!(
                handoff.thinking_mode,
                Some(expected),
                "handoff to {selector}"
            );
        }
    }
}

fn encode(value: impl Serialize) -> Value {
    json::from_slice(&serde_json::to_vec(&value).unwrap()).unwrap()
}

fn decode<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn settings(raw: Value) -> RemoteSettingsSnapshot {
    let settings = value!({
        "version": 0, "ui": {}, "uiEffective": {},
        "paths": {"pinnedProjectPaths": [], "browseStartPath": "", "recentProjectPaths": []},
        "pinnedChatIds": [], "recentAgentSettings": [], "projectBasePath": "/synthetic",
        "executionDefaults": raw["executionDefaults"],
        "telegram": { "botTokenAvailable":false, "botUsername":null, "botFirstName":null, "recipientUsername":null,
            "recipientDisplayName":null, "recipientLinked":false, "pendingLink":false, "linkUrl":null }
    });
    normalize_remote_settings_snapshot(&settings)
        .unwrap()
        .unwrap()
}

fn case_error(error: CliError) -> CaseError {
    let mut case = CaseError::new("CliError", &error.message);
    if let Some(cause) = error
        .cause
        .as_deref()
        .and_then(|cause| cause.downcast_ref::<StartSelectionError>())
    {
        case = case.with_property(
            "cause",
            value!({"$":"error","name":"StartSelectionError",
            "message":cause.message,"properties":{"code":cause.code}}),
        );
    }
    case.with_property("phase", error.phase.to_string())
        .with_property("exitCode", error.exit_code as u8)
}
