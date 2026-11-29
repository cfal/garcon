//! Git-specific generation routes. Repository and model executors are selected independently.

use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    errors::ErrorInput,
    executor_disconnect::as_agent_call_error,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
    log::{Logger, create_logger},
};
use garcon_contract::{
    error_codes::ErrorCode,
    execution_defaults::{is_thinking_mode_supported, normalize_supported_thinking_mode},
    git::{CommitMessageContextOptions, CommitMessageGenerationResult, GitMethod},
    git_error::{GitServiceError, GitServiceErrorCode},
    git_name::{GenerateGitNameResponse, is_generate_git_name_request},
    git_request_validation::validate_git_request,
};
use garcon_execution::{
    executor_manager::ExecutorManager,
    generation_config_source::{
        GenerationDiscoveryAgents, resolve_generation_context_for_selection,
    },
    generation_effective::resolve_effective_generation_config,
    generation_limits::{GENERATION_PROVIDER_TIMEOUT_MS, create_generation_request_signal},
    runtime_router::{SingleQueryOptions, SingleQueryService},
    title_model::{TitleModelUse, resolve_title_model_query},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    resources::ExecutorCallOptions,
};
use garcon_js::trim;
use garcon_stores::settings::SettingsStore;
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    listener::HttpRequest,
};

use super::{
    generation_selection::{self, OVERRIDE_FIELDS},
    generation_text::{
        commit_prompt, common_dir_prefix, git_name_prompt, normalize_commit_message, suggested_name,
    },
    git_route_failure,
    request_fields::{GitInputError, validate_fields},
};

pub struct GitGenerationRoutes {
    pub executors: Rc<ExecutorManager>,
    pub settings: Rc<SettingsStore>,
    pub discovery: Rc<dyn GenerationDiscoveryAgents>,
    pub query: Rc<SingleQueryService>,
}

pub fn create_git_generation_routes(deps: Rc<GitGenerationRoutes>) -> RouteMap<Route> {
    let commit = deps.clone();
    let commit = Route::new(Default::default(), move |request, url, _| {
        let deps = commit.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body = match body(request, &url).await {
                Ok(body) => body,
                Err(error) => return error.response(),
            };
            generate_commit(&deps, &body, &signal)
                .await
                .or_else(|error| git_route_failure(error.as_ref()))
        }
    });
    let name = Route::new(Default::default(), move |request, url, _| {
        let deps = deps.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body = match body(request, &url).await {
                Ok(body) => body,
                Err(error) => return error.response(),
            };
            generate_name(&deps, &body, &signal)
                .await
                .or_else(|error| git_route_failure(error.as_ref()))
        }
    });
    RouteMap::from([
        (
            "/api/v1/git/generate-commit-message".into(),
            [(Method::POST, commit)].into(),
        ),
        (
            "/api/v1/git/generate-name".into(),
            [(Method::POST, name)].into(),
        ),
    ])
}

async fn body(request: HttpRequest, url: &Url) -> Result<Value, GitInputError> {
    let body = parse_json_body(request)
        .await
        .map_err(|error| match error {
            JsonBodyError::Malformed(_) => GitInputError::Malformed,
            JsonBodyError::Read(error) => GitInputError::Failure(error as Box<dyn Error>),
        })?;
    if url.query().is_some_and(|query| !query.is_empty()) {
        return Err(GitServiceError::new(
            GitServiceErrorCode::GIT_INVALID_INPUT,
            "Git body-routed requests do not accept query parameters",
        )
        .into());
    }
    Ok(body)
}

async fn generate_commit(
    deps: &GitGenerationRoutes,
    body: &Value,
    external: &CancellationToken,
) -> RouteResult {
    let project = body["project"]
        .as_str()
        .filter(|project| !project.is_empty());
    let files = body["files"]
        .as_array()
        .filter(|files| !files.is_empty())
        .and_then(|files| {
            files
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .filter(|file| !file.is_empty())
                        .map(str::to_owned)
                })
                .collect::<Option<Vec<_>>>()
        });
    let (Some(project), Some(files), Some(fields)) = (project, files, body.as_object()) else {
        return GitInputError::Validation("Missing required parameters: project and files.")
            .response();
    };
    let method = GitMethod::CollectCommitMessageContext;
    let repository = match validate_fields(method, body, OVERRIDE_FIELDS) {
        Ok(executor) => executor,
        Err(error) => return error.response(),
    };
    validate_git_request(method, &json!({"projectPath": project, "files": files}))?;
    if let Err(error) = generation_selection::validate(fields) {
        return error.response();
    }

    let signal = create_generation_request_signal(Some(external), GENERATION_PROVIDER_TIMEOUT_MS);
    let ui = deps.settings.ui_settings();
    let persisted = &ui.as_value()["commitMessage"];
    let context =
        resolve_generation_context_for_selection(deps.discovery.clone(), persisted, Some(&signal))
            .await?;
    let selection = resolve_effective_generation_config(persisted, &context)?;
    let mut model = match generation_selection::resolve(persisted, selection, fields) {
        Ok(model) => model,
        Err(error) => return error.response(),
    };
    if !model.agent_id.is_empty() {
        let descriptor = (|| {
            let integration = deps
                .query
                .directory
                .list(Some(&model.executor_id))?
                .into_iter()
                .find(|integration| integration.descriptor.id == model.agent_id)
                .ok_or_else(|| {
                    DomainError::new(
                        ErrorCode::UNSUPPORTED_AGENT,
                        format!("Unsupported agent: {}", model.agent_id),
                        422,
                        false,
                    )
                })?;
            let modes = &integration.descriptor.supported_thinking_modes;
            if model.explicit_thinking_mode
                && !is_thinking_mode_supported(model.thinking_mode, modes)
            {
                return Err(DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    format!(
                        "Thinking mode {} is not supported by {}",
                        model.thinking_mode.as_str(),
                        model.agent_id
                    ),
                    422,
                    false,
                )
                .into());
            }
            Ok::<_, Box<dyn Error>>(normalize_supported_thinking_mode(
                &Value::String(model.thinking_mode.as_str().into()),
                modes,
            ))
        })();
        match descriptor {
            Ok(mode) => model.thinking_mode = mode,
            Err(error) => {
                return Ok(json_error_from_unknown(
                    ErrorInput::Error(error.as_ref()),
                    None,
                    None,
                    None,
                )?
                .map(Some));
            }
        }
    }

    let git = deps
        .executors
        .require_executor(&repository)?
        .get_git_service(None)
        .await?;
    let result = git
        .collect_commit_message_context(
            CommitMessageContextOptions {
                project_path: project.into(),
                files: files.clone(),
            },
            Some(ExecutorCallOptions {
                signal: Some(signal.token().clone()),
                ..Default::default()
            }),
        )
        .await?;
    if result.scope.executor_id != repository {
        return Err(GitServiceError::new(
            GitServiceErrorCode::GIT_INVALID_RESULT,
            "Git returned a different executor",
        )
        .into());
    }
    let diff = result.result.diff;
    if trim(&diff).is_empty() {
        return commit_error(
            "No staged changes found for selected files.",
            400.0,
            "commit_message_no_staged_files",
        );
    }
    let prompt = commit_prompt(&files, &diff, &model.custom_prompt);
    let message = match deps
        .query
        .run(
            &prompt,
            &SingleQueryOptions {
                executor_id: Some(&model.executor_id),
                agent_id: &model.agent_id,
                model: Some(&model.model),
                api_provider_id: model.api_provider_id.as_deref(),
                model_endpoint_id: model.model_endpoint_id.as_deref(),
                thinking_mode: Some(model.thinking_mode),
                timeout_ms: Some(GENERATION_PROVIDER_TIMEOUT_MS as f64),
                agent_settings: None,
                signal: Some(signal.token()),
            },
        )
        .await
    {
        Ok(message) => message,
        Err(error) => {
            let (status, code) = generation_failure(error.as_ref());
            create_logger("git:commit-message")
                .error(&format!("Failed to generate commit message: {code}"));
            return commit_error("Failed to generate commit message.", status, code);
        }
    };
    if trim(&message).is_empty() {
        return commit_error(
            "Provider returned an empty commit message response.",
            502.0,
            "commit_message_empty_response",
        );
    }
    let mut message = normalize_commit_message(&message);
    if message.is_empty() {
        return commit_error(
            "Provider returned an invalid commit message format.",
            502.0,
            "commit_message_invalid_response",
        );
    }
    let directory_prefix = if model.use_common_dir_prefix {
        common_dir_prefix(&files)
    } else {
        String::new()
    };
    if !directory_prefix.is_empty() {
        message = format!("{directory_prefix}: {message}");
    }
    Ok(json_response(
        StatusCode::OK,
        &CommitMessageGenerationResult {
            message,
            directory_prefix,
        },
    )?)
}

fn generation_failure(error: &(dyn Error + 'static)) -> (f64, &'static str) {
    let code = as_agent_call_error(error)
        .map(|error| error.code)
        .or_else(|| {
            error
                .downcast_ref::<AgentIntegrationError>()
                .map(|error| error.code)
        });
    match code {
        Some(AgentIntegrationErrorCode::AUTH_REQUIRED) => {
            (401.0, "commit_message_agent_auth_required")
        }
        Some(AgentIntegrationErrorCode::RATE_LIMITED) => (429.0, "commit_message_rate_limited"),
        Some(AgentIntegrationErrorCode::TIMEOUT) => (504.0, "commit_message_timeout"),
        Some(
            AgentIntegrationErrorCode::UNAVAILABLE
            | AgentIntegrationErrorCode::BINARY_NOT_FOUND
            | AgentIntegrationErrorCode::EXECUTOR_BUSY,
        ) => (503.0, "commit_message_agent_unavailable"),
        _ => (500.0, "commit_message_generation_failed"),
    }
}

fn commit_error(message: &'static str, status: f64, code: &'static str) -> RouteResult {
    Ok(json_error(message, status, Some(code), None, None)?.map(Some))
}

async fn generate_name(
    deps: &GitGenerationRoutes,
    body: &Value,
    signal: &CancellationToken,
) -> RouteResult {
    if !is_generate_git_name_request(body) {
        return Ok(json_error(
            "Invalid Git name suggestion request.",
            400.0,
            None,
            None,
            None,
        )?
        .map(Some));
    }
    let ui = deps.settings.ui_settings();
    let Some(query) = resolve_title_model_query(
        deps.discovery.clone(),
        &ui.as_value()["chatTitle"],
        TitleModelUse::OnDemand,
        Some(signal),
    )
    .await?
    else {
        return Ok(json_error(
            "No title generation model is configured or ready.",
            409.0,
            None,
            None,
            None,
        )?
        .map(Some));
    };
    let selection = query.selection;
    if deps
        .query
        .runs_tools_without_permission(&selection.agent_id, &selection.executor_id)
    {
        return commit_error(
            "This agent can run tools without permission and cannot suggest Git names.",
            422.0,
            "UNSUPPORTED_AGENT",
        );
    }
    let prompt = git_name_prompt(body);
    let answer = deps
        .query
        .run(
            &prompt,
            &SingleQueryOptions {
                executor_id: Some(&selection.executor_id),
                agent_id: &selection.agent_id,
                model: Some(&selection.model),
                api_provider_id: selection.api_provider_id.as_deref(),
                model_endpoint_id: selection.model_endpoint_id.as_deref(),
                thinking_mode: Some(selection.thinking_mode),
                timeout_ms: Some(GENERATION_PROVIDER_TIMEOUT_MS as f64),
                agent_settings: None,
                signal: Some(query.signal.token()),
            },
        )
        .await?;
    let Some(name) = suggested_name(&answer, body["previousName"].as_str().unwrap_or_default())
    else {
        return Ok(json_error(
            "The model did not return a usable new name.",
            422.0,
            None,
            None,
            None,
        )?
        .map(Some));
    };
    Ok(json_response(
        StatusCode::OK,
        &GenerateGitNameResponse { name },
    )?)
}
