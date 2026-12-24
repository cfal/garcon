use std::{error::Error, rc::Rc};

use garcon_chats::store::ChatRegistry;
use garcon_contract::request_json::RequestJson;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::ProjectPathPatchRequest,
    chat_modes::{
        DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, PermissionMode, ThinkingMode,
        normalize_permission_mode, normalize_thinking_mode,
    },
    error_codes::ErrorCode,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::{
    agent_registry::AgentRegistry, session_commands::SessionCommands,
    session_settings_service::AgentSessionSettingsService,
    session_types::AgentSessionSettingsPatch,
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{
        AgentIntegrationErrorCode,
        executor_disconnect::{AgentFailure, agent_failure},
    },
};
use garcon_js::{OptionalNullable, json::Opaque, trim};
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{Method, StatusCode};
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteResult},
    json_route::{deserialize_request, json_response, read_json_body, read_json_request},
    route_error::RouteError,
};

use super::command_error;

#[derive(Clone, Copy)]
enum Patch {
    Execution,
    Model,
}

pub fn create_chat_settings_routes(
    registry: Rc<ChatRegistry>,
    settings: Rc<AgentSessionSettingsService>,
    commands: Rc<SessionCommands>,
    agents: Rc<AgentRegistry>,
    executors: Rc<ExecutorManager>,
) -> RouteMap<Route> {
    let read = |patch: Patch| {
        let registry = registry.clone();
        let settings = settings.clone();
        Route::new(Default::default(), move |request, _, context| {
            let registry = registry.clone();
            let settings = settings.clone();
            async move {
                let signal = request.body().cancellation().clone();
                let body = read_json_body(request).await?;
                let context = Rc::new(context);
                let authority = context.clone();
                let result = context
                    .workspace_write(async move {
                        update(&registry, &settings, &authority, patch, &body, signal).await
                    })
                    .await;
                match result {
                    Ok(reply) => Ok(reply),
                    Err(error) => settings_error(error),
                }
            }
        })
        .workspace_mutation()
    };
    let project = Route::new(Default::default(), move |request, _, context| {
        let commands = commands.clone();
        let agents = agents.clone();
        let executors = executors.clone();
        async move {
            let input: ProjectPathPatchRequest =
                read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            let result = async {
                context.assert_current()?;
                context
                    .workspace_write(async move {
                        commands.update_project_path(input, agents, executors).await
                    })
                    .await
            }
            .await;
            match result {
                Ok(reply) => Ok(json_response(StatusCode::OK, &reply)?),
                Err(error) => command_error(error),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([
        (
            "/api/v1/chats/execution-settings".into(),
            [(Method::PATCH, read(Patch::Execution))].into(),
        ),
        (
            "/api/v1/chats/model".into(),
            [(Method::PATCH, read(Patch::Model))].into(),
        ),
        (
            "/api/v1/chats/project-path".into(),
            [(Method::PATCH, project)].into(),
        ),
    ])
}

async fn update(
    registry: &ChatRegistry,
    settings: &Rc<AgentSessionSettingsService>,
    context: &HttpRouteContext,
    kind: Patch,
    body: &Value,
    signal: CancellationToken,
) -> RouteResult {
    let input = SettingsInput::read(body)?;
    input.validate_recovery_condition(kind)?;
    let chat_id = input.chat_id.as_str();
    if let Err(pending) = settings.assert_no_pending_handoff(chat_id) {
        context.assert_current()?;
        return Err(pending);
    }
    let epoch = input.expected_agent_ownership_epoch.as_deref();
    let model = match kind {
        Patch::Execution => None,
        Patch::Model => Some(required_string(input.model.as_deref(), "model")?),
    };
    let Some(original) = registry.get_chat(chat_id) else {
        return RouteError::envelope(
            StatusCode::NOT_FOUND,
            ErrorCode::SESSION_NOT_FOUND.as_str(),
            "Session not found",
            false,
        )
        .into_response();
    };
    let explicit_mode = input.permission_mode.is_some();
    if let Some(model) = model {
        let provider = input.api_provider_id;
        let endpoint = input.model_endpoint_id;
        let protocol = input.model_protocol;
        context.assert_current()?;
        let updated = settings
            .update_session_settings(
                chat_id,
                AgentSessionSettingsPatch {
                    permission_mode: input.permission_mode,
                    if_settings_recovery_pending: input.if_settings_recovery_pending,
                    model: Some(model.into()),
                    api_provider_id: provider.clone(),
                    model_endpoint_id: endpoint.clone(),
                    model_protocol: if protocol.is_absent() {
                        OptionalNullable::ABSENT
                    } else {
                        protocol
                            .as_option()
                            .and_then(|value| {
                                serde_json::from_value(Value::String(value.clone())).ok()
                            })
                            .into()
                    },
                    ..Default::default()
                },
                epoch,
                Some(signal),
            )
            .await?;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ModelReply<'a> {
            success: bool,
            chat_id: &'a str,
            model: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            permission_mode: Option<PermissionMode>,
            #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
            api_provider_id: OptionalNullable<String>,
            #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
            model_endpoint_id: OptionalNullable<String>,
            #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
            model_protocol: OptionalNullable<String>,
        }
        return Ok(json_response(
            StatusCode::OK,
            &ModelReply {
                success: true,
                chat_id,
                model,
                permission_mode: explicit_mode.then_some(updated.permission_mode),
                api_provider_id: provider,
                model_endpoint_id: endpoint,
                model_protocol: protocol,
            },
        )?);
    }

    let agent_settings_patch = match input.agent_settings_patch {
        Some(Ok(patch)) => Some(patch),
        None => None,
        Some(Err(())) => {
            return RouteError::envelope(
                StatusCode::BAD_REQUEST,
                ErrorCode::VALIDATION_FAILED.as_str(),
                "agentSettingsPatch must be an object",
                false,
            )
            .into_response();
        }
    };
    let patch = AgentSessionSettingsPatch {
        permission_mode: input.permission_mode,
        if_settings_recovery_pending: input.if_settings_recovery_pending,
        thinking_mode: input.thinking_mode,
        agent_settings_patch,
        ..Default::default()
    };
    let updated = if patch.permission_mode.is_some()
        || patch.thinking_mode.is_some()
        || patch.agent_settings_patch.is_some()
    {
        context.assert_current()?;
        Some(
            settings
                .update_session_settings(chat_id, patch, epoch, Some(signal))
                .await?,
        )
    } else {
        None
    };
    let updated = updated.as_ref().unwrap_or(&original);
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ExecutionReply<'a> {
        success: bool,
        chat_id: &'a str,
        permission_mode: PermissionMode,
        thinking_mode: ThinkingMode,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_settings: Option<&'a AgentSettingsEnvelope>,
    }
    Ok(json_response(
        StatusCode::OK,
        &ExecutionReply {
            success: true,
            chat_id,
            permission_mode: updated.permission_mode,
            thinking_mode: updated.thinking_mode,
            agent_settings: updated
                .agent_settings_by_id
                .get(&updated.agent_id)
                .or_else(|| original.agent_settings_by_id.get(&original.agent_id)),
        },
    )?)
}

type AgentPatchInput = Option<Result<IndexMap<String, Opaque>, ()>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsInput {
    chat_id: NonEmptyTrimmedString,
    #[serde(default, deserialize_with = "override_value")]
    expected_agent_ownership_epoch: OptionalNullable<String>,
    #[serde(default, deserialize_with = "override_value")]
    model: OptionalNullable<String>,
    #[serde(default, deserialize_with = "override_value")]
    api_provider_id: OptionalNullable<String>,
    #[serde(default, deserialize_with = "override_value")]
    model_endpoint_id: OptionalNullable<String>,
    #[serde(default, deserialize_with = "override_value")]
    model_protocol: OptionalNullable<String>,
    #[serde(default, deserialize_with = "permission")]
    permission_mode: Option<PermissionMode>,
    #[serde(default, deserialize_with = "thinking")]
    thinking_mode: Option<ThinkingMode>,
    #[serde(default, deserialize_with = "agent_patch")]
    agent_settings_patch: AgentPatchInput,
    #[serde(default)]
    if_settings_recovery_pending: bool,
}

impl SettingsInput {
    fn read(body: &Value) -> Result<Self, DomainError> {
        let mut input = deserialize_request::<Self>(body, ErrorCode::VALIDATION_FAILED.as_str())
            .map_err(|_| DomainError::new_validation("chatId is required"))?;
        if !input.expected_agent_ownership_epoch.is_absent() {
            input.expected_agent_ownership_epoch = OptionalNullable::some(
                required_string(
                    input.expected_agent_ownership_epoch.as_deref(),
                    "expectedAgentOwnershipEpoch",
                )?
                .to_owned(),
            );
        }
        Ok(input)
    }

    fn validate_recovery_condition(&self, kind: Patch) -> Result<(), DomainError> {
        if self.if_settings_recovery_pending
            && (matches!(kind, Patch::Execution)
                || self.model.as_deref().map(trim).is_none_or(str::is_empty)
                || self.permission_mode.is_none())
        {
            return Err(DomainError::new_validation(
                "ifSettingsRecoveryPending requires model and permissionMode on model settings",
            ));
        }
        Ok(())
    }
}

fn override_value<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<OptionalNullable<String>, D::Error> {
    Ok(String::deserialize(input).ok().into())
}

fn permission<'de, D: Deserializer<'de>>(input: D) -> Result<Option<PermissionMode>, D::Error> {
    Ok(Some(normalize_permission_mode(
        RequestJson::deserialize(input)?.as_value(),
        DEFAULT_PERMISSION_MODE,
    )))
}

fn thinking<'de, D: Deserializer<'de>>(input: D) -> Result<Option<ThinkingMode>, D::Error> {
    Ok(Some(normalize_thinking_mode(
        RequestJson::deserialize(input)?.as_value(),
        DEFAULT_THINKING_MODE,
    )))
}

fn agent_patch<'de, D: Deserializer<'de>>(input: D) -> Result<AgentPatchInput, D::Error> {
    Ok(Some(
        IndexMap::<String, RequestJson>::deserialize(input)
            .map(|values| {
                values
                    .into_iter()
                    .map(|(key, value)| (key, Opaque::from_value(value.into_value())))
                    .collect()
            })
            .map_err(|_| ()),
    ))
}

fn required_string<'a>(value: Option<&'a str>, field: &str) -> Result<&'a str, DomainError> {
    value
        .map(trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DomainError::new_validation(format!("{field} is required")))
}

pub(super) fn settings_error(error: Box<dyn Error>) -> RouteResult {
    if let Some(AgentFailure::Integration(error)) = agent_failure(error.as_ref())
        && error.code == AgentIntegrationErrorCode::INVALID_SETTINGS
    {
        return RouteError::envelope(
            StatusCode::UNPROCESSABLE_ENTITY,
            error.code.as_str(),
            error.message.clone(),
            error.retryable,
        )
        .into_response();
    }
    command_error(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_parse_requested_modes_without_permission_confirmation() {
        for body in [
            json!({"chatId":"chat","permissionMode":"manualBypass"}),
            json!({"chatId":"chat","model":"model"}),
            json!({"chatId":"chat","model":"model","permissionMode":"bypassPermissions"}),
        ] {
            let input = SettingsInput::read(&body).unwrap();
            let mut with_legacy_field = body.clone();
            with_legacy_field["permissionConfirmation"] = json!({
                "target":{"permissionMode":"invalid"}
            });
            let legacy = SettingsInput::read(&with_legacy_field).unwrap();
            assert_eq!(input.chat_id.as_str(), legacy.chat_id.as_str());
            assert_eq!(input.permission_mode, legacy.permission_mode);
            assert_eq!(input.model.as_deref(), legacy.model.as_deref());
        }
        assert_eq!(
            SettingsInput::read(&json!({"chatId":"chat","permissionMode":"manualBypass"}))
                .unwrap()
                .permission_mode,
            Some(PermissionMode::ManualBypass)
        );
        assert_eq!(
            SettingsInput::read(&json!({"chatId":"chat","model":"model"}))
                .unwrap()
                .permission_mode,
            None
        );
        assert_eq!(
            SettingsInput::read(
                &json!({"chatId":"chat","model":"model","permissionMode":"bypassPermissions"}),
            )
            .unwrap()
            .permission_mode,
            Some(PermissionMode::BypassPermissions)
        );
    }

    #[test]
    fn settings_validate_if_settings_recovery_pending_shape() {
        let omitted = SettingsInput::read(&json!({"chatId":"chat","model":"model"})).unwrap();
        assert!(!omitted.if_settings_recovery_pending);
        assert!(omitted.validate_recovery_condition(Patch::Model).is_ok());

        let explicit_false =
            SettingsInput::read(&json!({"chatId":"chat","ifSettingsRecoveryPending":false}))
                .unwrap();
        assert!(!explicit_false.if_settings_recovery_pending);
        assert!(
            explicit_false
                .validate_recovery_condition(Patch::Execution)
                .is_ok()
        );

        let valid = SettingsInput::read(&json!({
            "chatId":"chat","model":"model","permissionMode":"manualBypass",
            "ifSettingsRecoveryPending":true,
        }))
        .unwrap();
        assert!(valid.if_settings_recovery_pending);
        assert!(valid.validate_recovery_condition(Patch::Model).is_ok());

        for body in [
            json!({"chatId":"chat","permissionMode":"manualBypass","ifSettingsRecoveryPending":true}),
            json!({"chatId":"chat","model":"model","permissionMode":"default","ifSettingsRecoveryPending":true}),
        ] {
            let input = SettingsInput::read(&body).unwrap();
            let error = input
                .validate_recovery_condition(Patch::Execution)
                .unwrap_err();
            assert_eq!(error.status, 400);
            assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
        }
        for body in [
            json!({"chatId":"chat","model":"model","ifSettingsRecoveryPending":true}),
            json!({"chatId":"chat","ifSettingsRecoveryPending":true}),
            json!({"chatId":"chat","model":"  ","permissionMode":"default","ifSettingsRecoveryPending":true}),
        ] {
            let input = SettingsInput::read(&body).unwrap();
            let error = input.validate_recovery_condition(Patch::Model).unwrap_err();
            assert_eq!(error.status, 400);
            assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
        }
        for value in [json!("true"), json!(1), json!(Value::Null)] {
            let body = json!({
                "chatId":"chat","model":"model","permissionMode":"default",
                "ifSettingsRecoveryPending":value,
            });
            assert!(SettingsInput::read(&body).is_err());
        }
    }

    #[test]
    fn settings_validate_identity_before_epoch_and_defer_patch_errors() {
        for (body, message) in [
            (json!(["chat"]), "chatId is required"),
            (
                json!({"expectedAgentOwnershipEpoch":false,"chatId":" "}),
                "chatId is required",
            ),
            (
                json!({"chatId":"c","expectedAgentOwnershipEpoch":null}),
                "expectedAgentOwnershipEpoch is required",
            ),
            (
                json!({"agentSettingsPatch":[], "expectedAgentOwnershipEpoch":" ", "chatId":"c"}),
                "expectedAgentOwnershipEpoch is required",
            ),
        ] {
            let error = SettingsInput::read(&body).err().unwrap();
            assert_eq!(error.status, 400);
            assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
            assert_eq!(error.message, message);
        }
        let input =
            SettingsInput::read(&json!({"chatId":" c ", "agentSettingsPatch":null})).unwrap();
        assert_eq!(input.chat_id.as_str(), "c");
        assert!(input.expected_agent_ownership_epoch.is_absent());
        assert!(matches!(input.agent_settings_patch, Some(Err(()))));
        assert!(input.permission_mode.is_none());
    }

    #[test]
    fn settings_preserve_override_presence_and_mode_defaults() {
        let input = SettingsInput::read(&json!({
            "chatId":"c", "expectedAgentOwnershipEpoch":" e ", "model":" m ",
            "apiProviderId":false, "modelProtocol":"unknown", "permissionMode":null,
            "thinkingMode":"think-hard", "agentSettingsPatch":{"field":null}
        }))
        .unwrap();
        assert_eq!(input.expected_agent_ownership_epoch.as_deref(), Some("e"));
        assert_eq!(
            required_string(input.model.as_deref(), "model").unwrap(),
            "m"
        );
        assert!(input.api_provider_id.is_null());
        assert!(input.model_endpoint_id.is_absent());
        assert_eq!(input.model_protocol.as_deref(), Some("unknown"));
        assert_eq!(input.permission_mode, Some(DEFAULT_PERMISSION_MODE));
        assert_eq!(input.thinking_mode, Some(ThinkingMode::Medium));
        assert!(
            input
                .agent_settings_patch
                .unwrap()
                .unwrap()
                .contains_key("field")
        );
    }
}
