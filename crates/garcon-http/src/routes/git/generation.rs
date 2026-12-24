#[cfg(test)]
mod tests;

use std::{error::Error, rc::Rc};

use garcon_base::log::{Logger, create_logger};
use garcon_chats::generation_limits::{
    GENERATION_PROVIDER_TIMEOUT_MS, create_generation_request_signal,
};
use garcon_contract::{
    chat_modes::ThinkingMode,
    error_codes::ErrorCode,
    execution_defaults::{is_thinking_mode_supported, normalize_supported_thinking_mode},
    git::{
        CommitMessageContextOptions, CommitMessageGenerationResult, GitCommitMessageContextResult,
        GitMethod,
    },
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::ExecutionGitResult,
    git_name::{GenerateGitNameRequest, GenerateGitNameResponse},
    git_request_validation::validate_git_request,
};
use garcon_execution::{
    generation_config_source::{
        GenerationDiscoveryAgents, resolve_generation_context_for_selection,
    },
    generation_effective::resolve_effective_generation_config,
    runtime_router::{SingleQueryOptions, SingleQueryService},
    title_model::resolve_on_demand_title_model_query,
    types::ExecutionOperationResult,
};
use garcon_interface::{
    domain_error::DomainError, errors::executor_disconnect::as_agent_integration_error,
};
use garcon_interface::{errors::AgentIntegrationErrorCode, resources::ExecutorCallOptions};
use garcon_js::trim;
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::settings::SettingsStore;
use http::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{deserialize_request, json_response, read_json_body},
    listener::HttpRequest,
    route_error::{RouteError, is_model_selection_refusal},
};

use super::{
    generation_selection::{self, OVERRIDE_FIELDS},
    generation_text::{
        apply_dir_prefix, commit_prompt, common_dir_prefix, git_name_prompt,
        normalize_commit_message, suggested_name,
    },
    request_fields::{GitInputError, validate_fields},
};

pub struct GitGenerationRoutes {
    pub executors: Rc<ExecutorManager>,
    pub settings: Rc<SettingsStore>,
    pub discovery: Rc<dyn GenerationDiscoveryAgents>,
    pub query: Rc<SingleQueryService>,
}

#[async_trait::async_trait(?Send)]
trait CommitGeneration {
    fn supported_effort(
        &self,
        executor: &str,
        agent: &str,
    ) -> ExecutionOperationResult<Vec<ThinkingMode>>;
    async fn collect_context(
        &self,
        executor: &str,
        request: CommitMessageContextOptions,
        signal: &CancellationToken,
    ) -> ExecutionOperationResult<ExecutionGitResult<GitCommitMessageContextResult>>;
    async fn query(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String>;
}

#[async_trait::async_trait(?Send)]
impl CommitGeneration for GitGenerationRoutes {
    fn supported_effort(
        &self,
        executor: &str,
        agent: &str,
    ) -> ExecutionOperationResult<Vec<ThinkingMode>> {
        let integration = self
            .query
            .directory
            .list(Some(executor))?
            .into_iter()
            .find(|integration| integration.descriptor.id == agent)
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::UNSUPPORTED_AGENT,
                    format!("Unsupported agent: {agent}"),
                    422,
                    false,
                )
            })?;
        Ok(integration.descriptor.supported_thinking_modes.clone())
    }

    async fn collect_context(
        &self,
        executor: &str,
        request: CommitMessageContextOptions,
        signal: &CancellationToken,
    ) -> ExecutionOperationResult<ExecutionGitResult<GitCommitMessageContextResult>> {
        self.executors
            .require_executor(executor)?
            .get_git_service(None)
            .await?
            .collect_commit_message_context(
                request,
                Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                }),
            )
            .await
    }

    async fn query(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        self.query.run(prompt, options).await
    }
}

pub fn create_git_generation_routes(deps: Rc<GitGenerationRoutes>) -> RouteMap<Route> {
    let commit = commit_route(deps.settings.clone(), deps.discovery.clone(), deps.clone());
    let name = name_route(
        deps.settings.clone(),
        deps.discovery.clone(),
        {
            let query = deps.query.clone();
            move |agent, executor| query.runs_tools_without_permission(agent, executor)
        },
        async move |prompt, options| deps.query.run(prompt, options).await,
    );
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

fn name_route(
    settings: Rc<SettingsStore>,
    discovery: Rc<dyn GenerationDiscoveryAgents>,
    unrestricted: impl Fn(&str, &str) -> bool + 'static,
    query: impl AsyncFn(&str, &SingleQueryOptions<'_>) -> ExecutionOperationResult<String> + 'static,
) -> Route {
    let unrestricted = Rc::new(unrestricted);
    let query = Rc::new(query);
    Route::new(Default::default(), move |request, url, _| {
        let (settings, discovery, unrestricted, query) = (
            settings.clone(),
            discovery.clone(),
            unrestricted.clone(),
            query.clone(),
        );
        async move {
            let signal = request.body().cancellation().clone();
            let body = match body(request, &url).await {
                Ok(body) => body,
                Err(error) => return error.response(),
            };
            generate_name(
                &settings,
                discovery,
                &*unrestricted,
                &*query,
                &body,
                &signal,
            )
            .await
            .or_else(|error| super::route_failure(error).into_response())
        }
    })
}

#[cfg(test)]
pub(super) async fn failed_body_read_for_test() -> Box<dyn Error> {
    tests::failed_body_read_for_test().await
}

fn commit_route(
    settings: Rc<SettingsStore>,
    discovery: Rc<dyn GenerationDiscoveryAgents>,
    execution: Rc<dyn CommitGeneration>,
) -> Route {
    Route::new(Default::default(), move |request, url, _| {
        let (settings, discovery, execution) =
            (settings.clone(), discovery.clone(), execution.clone());
        async move {
            let signal = request.body().cancellation().clone();
            let body = match body(request, &url).await {
                Ok(body) => body,
                Err(error) => return error.response(),
            };
            generate_commit(&settings, discovery, execution.as_ref(), &body, &signal)
                .await
                .or_else(|error| super::route_failure(error).into_response())
        }
    })
}

async fn body(request: HttpRequest, url: &Url) -> Result<Value, GitInputError> {
    let body = read_json_body(request)
        .await
        .map_err(GitInputError::BodyRead)?;
    if url.query().is_some_and(|query| !query.is_empty()) {
        return Err(GitServiceError::new(
            GitServiceErrorCode::GIT_INVALID_INPUT,
            "Git body-routed requests do not accept query parameters",
        )
        .into());
    }
    Ok(body)
}

#[derive(Deserialize)]
struct CommitInput {
    project: String,
    files: Vec<String>,
}

fn commit_input(body: &Value) -> Result<CommitInput, GitInputError> {
    let missing = GitInputError::Validation("Missing required parameters: project and files.");
    match deserialize_request::<CommitInput>(body, ErrorCode::VALIDATION_FAILED.as_str()) {
        Ok(input)
            if !input.project.is_empty()
                && !input.files.is_empty()
                && !input.files.iter().any(String::is_empty) =>
        {
            Ok(input)
        }
        _ => Err(missing),
    }
}

async fn generate_commit(
    settings: &SettingsStore,
    discovery: Rc<dyn GenerationDiscoveryAgents>,
    execution: &dyn CommitGeneration,
    body: &Value,
    external: &CancellationToken,
) -> RouteResult {
    let CommitInput { project, files } = match commit_input(body) {
        Ok(input) => input,
        Err(error) => return error.response(),
    };
    let method = GitMethod::CollectCommitMessageContext;
    let repository = match validate_fields(method, body, OVERRIDE_FIELDS) {
        Ok(executor) => executor,
        Err(error) => return error.response(),
    };
    validate_git_request(method, &json!({"projectPath": project, "files": files}))?;
    let overrides: generation_selection::Overrides =
        deserialize_request(body, ErrorCode::VALIDATION_FAILED.as_str())?;
    let fields = &overrides;
    let ui = settings.ui_settings();
    let persisted = &ui.as_value()["commitMessage"];
    let explicit = match generation_selection::routing_executor(fields).and_then(|executor| {
        generation_selection::explicit_override(persisted, executor.as_deref(), fields)
    }) {
        Ok(explicit) => explicit,
        Err(error) => return error.response(),
    };
    if let Err(error) = generation_selection::validate(fields) {
        return error.response();
    }
    let signal = create_generation_request_signal(Some(external), GENERATION_PROVIDER_TIMEOUT_MS);
    let mut model = if let Some(explicit) = explicit {
        explicit
    } else {
        let context =
            resolve_generation_context_for_selection(discovery, persisted, Some(&signal)).await?;
        let selection = resolve_effective_generation_config(persisted, &context)?;
        match generation_selection::resolve(persisted, selection, fields) {
            Ok(model) => model,
            Err(error) => return error.response(),
        }
    };
    if !model.agent_id.is_empty() {
        let descriptor = (|| {
            let modes = execution.supported_effort(&model.executor_id, &model.agent_id)?;
            if model.explicit_thinking_mode
                && !is_thinking_mode_supported(model.thinking_mode, &modes)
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
                &modes,
            ))
        })();
        match descriptor {
            Ok(mode) => model.thinking_mode = mode,
            Err(error) => return RouteError::reported(error).into_response(),
        }
    }

    let result = execution
        .collect_context(
            &repository,
            CommitMessageContextOptions {
                project_path: project,
                files: files.clone(),
            },
            signal.token(),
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
            StatusCode::BAD_REQUEST,
            "commit_message_no_staged_files",
        );
    }
    let prompt = commit_prompt(&files, &diff, &model.custom_prompt);
    let message = match execution
        .query(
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
        Err(error) if is_model_selection_refusal(error.as_ref()) => {
            return RouteError::reported(error).into_response();
        }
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
            StatusCode::BAD_GATEWAY,
            "commit_message_empty_response",
        );
    }
    let message = normalize_commit_message(&message);
    if message.is_empty() {
        return commit_error(
            "Provider returned an invalid commit message format.",
            StatusCode::BAD_GATEWAY,
            "commit_message_invalid_response",
        );
    }
    let directory_prefix = if model.use_common_dir_prefix {
        common_dir_prefix(&files, false)
    } else {
        String::new()
    };
    let message = apply_dir_prefix(&message, &directory_prefix);
    Ok(json_response(
        StatusCode::OK,
        &CommitMessageGenerationResult {
            message,
            directory_prefix,
        },
    )?)
}

fn generation_failure(error: &(dyn Error + 'static)) -> (StatusCode, &'static str) {
    let code = as_agent_integration_error(error).map(|error| error.code);
    match code {
        Some(AgentIntegrationErrorCode::AUTH_REQUIRED) => (
            StatusCode::UNAUTHORIZED,
            "commit_message_agent_auth_required",
        ),
        Some(AgentIntegrationErrorCode::RATE_LIMITED) => {
            (StatusCode::TOO_MANY_REQUESTS, "commit_message_rate_limited")
        }
        Some(AgentIntegrationErrorCode::TIMEOUT) => {
            (StatusCode::GATEWAY_TIMEOUT, "commit_message_timeout")
        }
        Some(
            AgentIntegrationErrorCode::UNAVAILABLE
            | AgentIntegrationErrorCode::BINARY_NOT_FOUND
            | AgentIntegrationErrorCode::EXECUTOR_BUSY,
        ) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "commit_message_agent_unavailable",
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "commit_message_generation_failed",
        ),
    }
}

fn commit_error(message: &'static str, status: StatusCode, code: &'static str) -> RouteResult {
    RouteError::envelope_defaulting_retryable(status, code, message).into_response()
}

fn name_refusal(status: StatusCode, message: &'static str) -> RouteResult {
    RouteError::envelope(
        status,
        ErrorCode::VALIDATION_FAILED.as_str(),
        message,
        false,
    )
    .into_response()
}

async fn generate_name(
    settings: &SettingsStore,
    discovery: Rc<dyn GenerationDiscoveryAgents>,
    unrestricted: impl Fn(&str, &str) -> bool,
    run_query: impl AsyncFn(&str, &SingleQueryOptions<'_>) -> ExecutionOperationResult<String>,
    body: &Value,
    signal: &CancellationToken,
) -> RouteResult {
    let Ok(input) =
        deserialize_request::<GenerateGitNameRequest>(body, ErrorCode::VALIDATION_FAILED.as_str())
    else {
        return name_refusal(
            StatusCode::BAD_REQUEST,
            "Invalid Git name suggestion request.",
        );
    };
    let ui = settings.ui_settings();
    let Some(query) =
        resolve_on_demand_title_model_query(discovery, &ui.as_value()["chatTitle"], Some(signal))
            .await?
    else {
        return name_refusal(
            StatusCode::CONFLICT,
            "No title generation model is configured or ready.",
        );
    };
    let selection = query.selection;
    if unrestricted(&selection.agent_id, &selection.executor_id) {
        return commit_error(
            "This agent can run tools without permission and cannot suggest Git names.",
            StatusCode::UNPROCESSABLE_ENTITY,
            "UNSUPPORTED_AGENT",
        );
    }
    let prompt = git_name_prompt(body);
    let answer = run_query(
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
    let Some(name) = suggested_name(&answer, &input.previous_name) else {
        return name_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The model did not return a usable new name.",
        );
    };
    Ok(json_response(
        StatusCode::OK,
        &GenerateGitNameResponse { name },
    )?)
}
