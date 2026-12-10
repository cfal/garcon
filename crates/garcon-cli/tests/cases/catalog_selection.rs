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
