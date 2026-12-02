use std::{future::Future, rc::Rc};

use garcon_base::{
    domain_error::as_domain_error, executor_disconnect::as_agent_call_error, http_error::json_error,
};
use garcon_chats::store::{ChatRegistry, NativeSessionLookupResult};
use garcon_contract::{
    error_codes::ErrorCode,
    executors::ExecutorId,
    native_session_lookup::{NativeSessionLookupResponse, parse_native_session_lookup_request},
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
};
use garcon_execution::{
    agent_registry::AgentRegistry, directory::AgentDirectory, executor_manager::ExecutorManager,
    runtime_router::RunningSession,
};
use garcon_interface::{
    execution_runtime::{ExecutionProjectInspectRequest, ExecutionProjectInspectResponse},
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::trim;
use http::{Method, Response, StatusCode};
use indexmap::IndexMap;
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
    routes::executor_target::{capture_executor, query_value},
};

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
                validate_start_path(
                    &registry,
                    &url,
                    request.body().cancellation(),
                    |executor, request, options| async move {
                        executors
                            .project_service(&executor)
                            .await?
                            .inspect(request, Some(options))
                            .await
                    },
                )
                .await
            }
        })
    };
    let lookup = native_session_lookup_route(
        move |agent, executor| directory.get(agent, executor).is_some(),
        move |session, agent, executor| registry.lookup_native_session(session, agent, executor),
    );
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
            NATIVE_SESSION_LOOKUP_PATH.into(),
            [(Method::POST, lookup)].into(),
        ),
    ])
}

const NATIVE_SESSION_LOOKUP_PATH: &str = "/api/v1/chats/lookup-native-session";

fn native_session_lookup_route(
    supports_agent: impl Fn(&str, Option<&str>) -> bool + 'static,
    lookup: impl Fn(&str, Option<&str>, Option<&str>) -> NativeSessionLookupResult + 'static,
) -> Route {
    let supports_agent = Rc::new(supports_agent);
    let lookup = Rc::new(lookup);
    Route::new(Default::default(), move |request, _, _| {
        let supports_agent = supports_agent.clone();
        let lookup = lookup.clone();
        async move {
            let body = read_json_body(request).await?;
            let input = match parse_native_session_lookup_request(&body) {
                Ok(input) => input,
                Err(error) => {
                    return lookup_error(400.0, ErrorCode::VALIDATION_FAILED, &error.to_string());
                }
            };
            if let Some(agent) = &input.agent
                && !supports_agent(agent, input.executor_id.as_deref())
            {
                return lookup_error(
                    422.0,
                    ErrorCode::UNSUPPORTED_AGENT,
                    &format!("Unsupported agent: {agent}"),
                );
            }
            match lookup(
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
    })
}

async fn validate_start_path<F>(
    registry: &ChatRegistry,
    url: &Url,
    signal: &CancellationToken,
    inspect: impl FnOnce(ExecutorId, ExecutionProjectInspectRequest, ExecutorCallOptions) -> F,
) -> RouteResult
where
    F: Future<Output = ExecutorResult<ExecutionProjectInspectResponse>>,
{
    let Some(path) = query_value(url, "path").filter(|path| !trim(path).is_empty()) else {
        return invalid_path(StatusCode::BAD_REQUEST, "path is required", "path_required");
    };
    let result = async {
        let target = capture_executor(url, registry)?;
        let inspection = inspect(
            target.executor_id,
            ExecutionProjectInspectRequest {
                project_path: path.into_owned(),
                include_git_repository: Some(true),
            },
            ExecutorCallOptions {
                signal: Some(signal.clone()),
                ..Default::default()
            },
        )
        .await?;
        if let ProjectResolution::Unavailable { reason } = inspection.resolution {
            let (message, code) = match reason {
                ProjectUnavailableReason::NotFound => ("Path does not exist", "path_not_found"),
                ProjectUnavailableReason::NotADirectory => ("Not a directory", "not_directory"),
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
        Err(_) if signal.is_cancelled() => Ok(Response::builder().status(499).body(None)?),
        Err(error)
            if as_domain_error(error.as_ref()).is_some()
                || as_agent_call_error(error.as_ref()).is_some() =>
        {
            unknown_error_response(error.as_ref())
        }
        Err(error) => invalid_path(StatusCode::OK, &error.to_string(), "unknown"),
    }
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

#[cfg(test)]
mod tests {
    mod native_session_lookup;
    mod validate_start;
    use super::*;
    use garcon_chats::store::ChatRemovalReason;
    use serde_json::{Value, json};
    use tokio::{sync::oneshot, task::LocalSet};

    #[tokio::test]
    async fn deletion_during_validation_does_not_invalidate_the_requested_path() {
        LocalSet::new()
            .run_until(async {
                const CHAT: &str = "1000000000000001";
                let workspace = tempfile::tempdir().unwrap();
                let entry = json!({
                    "agentId": "shell",
                    "agentOwnershipEpoch": "fixture-epoch",
                    "agentSettingsById": {},
                    "projectPath": "/synthetic/chat-project",
                    "carryOverSegments": [],
                    "nativeSeedReceipt": null,
                    "carryOverMigrationQuarantine": null,
                    "parentChatId": null,
                    "lineage": null
                });
                std::fs::write(
                    workspace.path().join("chats.json"),
                    json!({"version": 6, "sessions": {(CHAT): entry}}).to_string(),
                )
                .unwrap();
                let registry = ChatRegistry::open(workspace.path()).await.unwrap();
                let url = Url::parse(&format!(
                    "http://localhost/api/v1/chats/validate-start?chatId={CHAT}&path=/synthetic/file"
                ))
                .unwrap();
                let (started, waiting) = oneshot::channel();
                let (settled, resume) = oneshot::channel();
                let signal = CancellationToken::new();
                let inspect = validate_start_path(
                    &registry,
                    &url,
                    &signal,
                    |executor, request, _| async move {
                        assert_eq!(executor, "local");
                        assert_eq!(request.project_path, "/synthetic/file");
                        assert_eq!(request.include_git_repository, Some(true));
                        started.send(()).unwrap();
                        resume.await.unwrap();
                        Ok(ExecutionProjectInspectResponse {
                            resolution: ProjectResolution::Unavailable {
                                reason: ProjectUnavailableReason::NotADirectory,
                            },
                            is_git_repository: None,
                        })
                    },
                );
                let delete = async {
                    waiting.await.unwrap();
                    assert!(registry.remove_chat(CHAT, ChatRemovalReason::UserDeletion).unwrap());
                    settled.send(()).unwrap();
                };
                let (reply, ()) = tokio::join!(inspect, delete);
                let reply = reply.unwrap();
                let recording: Value = garcon_js::json::from_str(include_str!(
                    "../../../../../parity/golden/chat-controls-seeded.json"
                ))
                .unwrap();
                let expected = &recording["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| case["name"] == "validate-chat-explicit-path")
                    .unwrap()["expected"];
                assert_eq!(u64::from(reply.status().as_u16()), expected["status"].as_u64().unwrap());
                let body: Value = garcon_js::json::from_slice(reply.body().as_ref().unwrap()).unwrap();
                assert_eq!(body, expected["body"]["value"]);
                registry.flush().await.unwrap();
            })
            .await;
    }
}
