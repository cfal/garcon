use std::rc::Rc;

use garcon_base::{
    domain_error::as_domain_error,
    errors::ErrorInput,
    executor_disconnect::as_agent_call_error,
    http_error::{json_error, json_error_from_unknown},
};
use garcon_chats::store::{ChatRegistry, NativeSessionLookupResult};
use garcon_contract::{
    error_codes::ErrorCode,
    native_session_lookup::{NativeSessionLookupResponse, parse_native_session_lookup_request},
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
};
use garcon_execution::{
    agent_registry::AgentRegistry, directory::AgentDirectory, executor_manager::ExecutorManager,
    runtime_router::RunningSession,
};
use garcon_interface::{
    execution_runtime::ExecutionProjectInspectRequest, resources::ExecutorCallOptions,
};
use garcon_js::trim;
use http::{Method, Response, StatusCode};
use indexmap::IndexMap;
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    routes::{
        executor_target::{capture_executor, query_value},
        project_path_resolver::check_binding,
    },
};

use super::read_body;

pub fn create_chat_command_read_routes(
    registry: Rc<ChatRegistry>,
    agents: Rc<AgentRegistry>,
    directory: Rc<AgentDirectory>,
    executors: Rc<ExecutorManager>,
) -> RouteMap<Route> {
    let running = Route::new(Default::default(), move |_, _, _| {
        let agents = agents.clone();
        async move {
            #[derive(Serialize)]
            struct RunningChats {
                sessions: IndexMap<String, Vec<RunningSession>>,
            }
            Ok(json_response(
                StatusCode::OK,
                &RunningChats {
                    sessions: agents.get_running_sessions()?,
                },
            )?)
        }
    });
    let validate_start = {
        let registry = registry.clone();
        Route::new(Default::default(), move |request, url, _| {
            let registry = registry.clone();
            let executors = executors.clone();
            async move {
                let Some(path) = query_value(&url, "path").filter(|path| !trim(path).is_empty())
                else {
                    return invalid_path(
                        StatusCode::BAD_REQUEST,
                        "path is required",
                        "path_required",
                    );
                };
                let signal = request.body().cancellation();
                let result: RouteResult = async {
                    let target = capture_executor(&url, &registry)?;
                    let projects = executors.project_service(&target.executor_id).await?;
                    check_binding(&registry, &target)?;
                    let inspection = projects
                        .inspect(
                            ExecutionProjectInspectRequest {
                                project_path: path.into_owned(),
                                include_git_repository: Some(true),
                            },
                            Some(ExecutorCallOptions {
                                signal: Some(signal.clone()),
                                ..Default::default()
                            }),
                        )
                        .await?;
                    check_binding(&registry, &target)?;
                    if let ProjectResolution::Unavailable { reason, .. } = inspection.resolution {
                        let (message, code) = match reason {
                            ProjectUnavailableReason::NotFound => {
                                ("Path does not exist", "path_not_found")
                            }
                            ProjectUnavailableReason::NotADirectory => {
                                ("Not a directory", "not_directory")
                            }
                            ProjectUnavailableReason::OutsideBase => (
                                "Path is outside the allowed base directory",
                                "outside_base_dir",
                            ),
                            ProjectUnavailableReason::PermissionDenied => {
                                ("Permission denied", "permission_denied")
                            }
                        };
                        return invalid_path(StatusCode::OK, message, code);
                    }
                    #[derive(Serialize)]
                    #[serde(rename_all = "camelCase")]
                    struct ValidPath {
                        valid: bool,
                        is_git_repo: bool,
                    }
                    Ok(json_response(
                        StatusCode::OK,
                        &ValidPath {
                            valid: true,
                            is_git_repo: inspection.is_git_repository.unwrap_or(false),
                        },
                    )?)
                }
                .await;
                match result {
                    Ok(response) => Ok(response),
                    Err(_) if signal.is_cancelled() => {
                        Ok(Response::builder().status(499).body(None)?)
                    }
                    Err(error)
                        if as_domain_error(error.as_ref()).is_some()
                            || as_agent_call_error(error.as_ref()).is_some() =>
                    {
                        Ok(json_error_from_unknown(
                            ErrorInput::Error(error.as_ref()),
                            None,
                            None,
                            None,
                        )?
                        .map(Some))
                    }
                    Err(error) => invalid_path(StatusCode::OK, &error.to_string(), "unknown"),
                }
            }
        })
    };
    let lookup = Route::new(Default::default(), move |request, _, _| {
        let registry = registry.clone();
        let directory = directory.clone();
        async move {
            let body = read_body(request).await?;
            let input = match parse_native_session_lookup_request(&body) {
                Ok(input) => input,
                Err(error) => {
                    return lookup_error(400.0, ErrorCode::VALIDATION_FAILED, &error.to_string());
                }
            };
            if let Some(agent) = &input.agent
                && directory.get(agent, input.executor_id.as_deref()).is_none()
            {
                return lookup_error(
                    422.0,
                    ErrorCode::UNSUPPORTED_AGENT,
                    &format!("Unsupported agent: {agent}"),
                );
            }
            match registry.lookup_native_session(
                &input.native_session_id,
                input.agent.as_deref(),
                input.executor_id.as_deref(),
            ) {
                NativeSessionLookupResult::Found { chat_id } => Ok(json_response(
                    StatusCode::OK,
                    &NativeSessionLookupResponse { chat_id },
                )?),
                NativeSessionLookupResult::NotFound => lookup_error(
                    404.0,
                    ErrorCode::NATIVE_SESSION_NOT_FOUND,
                    "No chat matches the native session ID",
                ),
                NativeSessionLookupResult::Ambiguous => lookup_error(
                    409.0,
                    ErrorCode::NATIVE_SESSION_AMBIGUOUS,
                    "Multiple chats match the native session ID",
                ),
            }
        }
    });
    RouteMap::from([
        (
            "/api/v1/chats/running".into(),
            [(Method::GET, running)].into(),
        ),
        (
            "/api/v1/chats/validate-start".into(),
            [(Method::GET, validate_start)].into(),
        ),
        (
            "/api/v1/chats/lookup-native-session".into(),
            [(Method::POST, lookup)].into(),
        ),
    ])
}

fn invalid_path(status: StatusCode, error: &str, error_code: &str) -> RouteResult {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct InvalidPath<'a> {
        success: bool,
        valid: bool,
        error: &'a str,
        error_code: &'a str,
        retryable: bool,
    }
    Ok(json_response(
        status,
        &InvalidPath {
            success: false,
            valid: false,
            error,
            error_code,
            retryable: false,
        },
    )?)
}

fn lookup_error(status: f64, code: ErrorCode, message: &str) -> RouteResult {
    Ok(json_error(message, status, Some(code.as_str()), Some(false), None)?.map(Some))
}
