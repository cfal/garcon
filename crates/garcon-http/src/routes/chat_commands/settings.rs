use std::{error::Error, rc::Rc};

use garcon_base::{domain_error::DomainError, http_error::json_error};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::parse_project_path_patch_request,
    chat_modes::{
        DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, PermissionMode, ThinkingMode,
        normalize_permission_mode, normalize_thinking_mode,
    },
    error_codes::ErrorCode,
};
use garcon_execution::{
    agent_registry::AgentRegistry, session_commands::SessionCommands,
    session_settings_service::AgentSessionSettingsService,
    session_types::AgentSessionSettingsPatch,
};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_js::{OptionalNullable, json::Opaque, trim};
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionError;
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteResult},
    json_route::{json_response, read_json_body},
};

use super::{command_error, validation};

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
                    Err(error) => settings_error(error.as_ref()),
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
            let body = read_json_body(request).await?;
            let result = async {
                let input = parse_project_path_patch_request(&body).map_err(validation)?;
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
                Err(error) => command_error(error.as_ref()),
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
    let chat_id = required_string(body, "chatId")?;
    let epoch = body
        .get("expectedAgentOwnershipEpoch")
        .map(|_| required_string(body, "expectedAgentOwnershipEpoch"))
        .transpose()?;
    let model = match kind {
        Patch::Execution => None,
        Patch::Model => Some(required_string(body, "model")?),
    };
    let Some(original) = registry.get_chat(chat_id) else {
        return Ok(json_error(
            "Session not found",
            StatusCode::NOT_FOUND,
            Some(ErrorCode::SESSION_NOT_FOUND.as_str()),
            None,
            None,
        )
        .map(Some));
    };
    if let Some(model) = model {
        let provider = optional_string(body, "apiProviderId");
        let endpoint = optional_string(body, "modelEndpointId");
        let protocol = optional_string(body, "modelProtocol");
        context.assert_current()?;
        settings
            .update_session_settings(
                chat_id,
                AgentSessionSettingsPatch {
                    model: Some(model.into()),
                    api_provider_id: provider.clone(),
                    model_endpoint_id: endpoint.clone(),
                    model_protocol: if protocol.is_absent() {
                        OptionalNullable::ABSENT
                    } else {
                        body.get("modelProtocol")
                            .and_then(|value| serde_json::from_value(value.clone()).ok())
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
                api_provider_id: provider,
                model_endpoint_id: endpoint,
                model_protocol: protocol,
            },
        )?);
    }

    let agent_settings_patch = match body.get("agentSettingsPatch") {
        None => None,
        Some(Value::Object(object)) => Some(
            object
                .iter()
                .map(|(key, value)| (key.clone(), Opaque::from_value(value.clone())))
                .collect(),
        ),
        Some(_) => {
            return Ok(json_error(
                "agentSettingsPatch must be an object",
                StatusCode::BAD_REQUEST,
                Some(ErrorCode::VALIDATION_FAILED.as_str()),
                None,
                None,
            )
            .map(Some));
        }
    };
    let patch = AgentSessionSettingsPatch {
        permission_mode: body
            .get("permissionMode")
            .map(|mode| normalize_permission_mode(mode, DEFAULT_PERMISSION_MODE)),
        thinking_mode: body
            .get("thinkingMode")
            .map(|mode| normalize_thinking_mode(mode, DEFAULT_THINKING_MODE)),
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

fn required_string<'a>(body: &'a Value, field: &str) -> Result<&'a str, DomainError> {
    body[field]
        .as_str()
        .map(trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DomainError::new_validation(format!("{field} is required")))
}

fn optional_string(body: &Value, field: &str) -> OptionalNullable<String> {
    body.get(field)
        .map(|value| OptionalNullable::from(value.as_str().map(str::to_owned)))
        .unwrap_or(OptionalNullable::ABSENT)
}

fn settings_error(error: &(dyn Error + 'static)) -> RouteResult {
    if error.is::<ModelSelectionError>() {
        return Ok(json_error(
            error.to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("MODEL_SELECTION_ERROR"),
            None,
            None,
        )
        .map(Some));
    }
    if let Some(error) = error.downcast_ref::<AgentIntegrationError>()
        && error.code == AgentIntegrationErrorCode::INVALID_SETTINGS
    {
        return Ok(json_error(
            &error.message,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(error.code.as_str()),
            Some(error.retryable),
            None,
        )
        .map(Some));
    }
    command_error(error)
}
