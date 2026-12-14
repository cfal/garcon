use std::cell::RefCell;

use garcon_base::errors::abort_error;
use garcon_chats::store::{ChatRegistryPatch, NewChatRegistryEntry};
use garcon_contract::{
    chat_id::ChatId, error_codes::ErrorCode, preambles::ChatPreambleSelection,
    project_resolution::ProjectUnavailableReason,
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentCallError, AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError},
};
use http::Request;
use tokio::task::LocalSet;
use url::Url;

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
};

const PATH: &str = "/api/v1/commands";
const PROJECT: &str = "/workspace/project";
const CHAT: &str = "1787471053739199";
const REMOTE: &str = "11111111-1111-4111-8111-111111111111";

async fn registry(workspace: &std::path::Path, executor: Option<&str>) -> Rc<ChatRegistry> {
    let registry = ChatRegistry::open(workspace).await.unwrap();
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(CHAT).unwrap(),
        "claude".into(),
        "sonnet".into(),
        PROJECT.into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    );
    entry.entry.executor_id = executor.map(str::to_owned).into();
    assert!(registry.add_chat(entry).unwrap());
    registry
}

async fn request(
    routes: &RouteMap<Route>,
    query: &str,
    signal: CancellationToken,
) -> Response<RouteBody> {
    exchange(routes, &format!("{query}&agent=codex"), signal).await
}

async fn exchange(
    routes: &RouteMap<Route>,
    query: &str,
    signal: CancellationToken,
) -> Response<RouteBody> {
    let url = Url::parse(&format!("http://localhost{PATH}?{query}")).unwrap();
    let request = Request::get(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(Default::default()),
            signal,
        ))
        .unwrap();
    invoke_raw_route(
        &routes[PATH][&Method::GET],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn cancels_command_project_inspection_for_s() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), None).await;
            let routes = commands_routes(
                registry.clone(),
                async |path, executor, signal| {
                    assert_eq!(path, PROJECT);
                    assert_eq!(executor, "local");
                    assert!(!signal.is_cancelled());
                    signal.cancel();
                    Err(abort_error())
                },
                async |_, _, _| panic!("command discovery must not run after cancelled inspection"),
            );
            for query in [
                "projectPath=%2Fworkspace%2Fproject",
                "chatId=1787471053739199",
            ] {
                let signal = CancellationToken::new();
                let response = request(&routes, query, signal.clone()).await;
                assert_eq!(response.status().as_u16(), 499);
                assert!(matches!(response.body(), RouteBody::Buffered(None)));
                assert!(signal.is_cancelled());
            }
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn rejects_inspection_crossing_a_same_path_executor_handoff() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), None).await;
            let inspecting = registry.clone();
            let routes = commands_routes(
                registry.clone(),
                async move |path, executor, _| {
                    assert_eq!(path, PROJECT);
                    assert_eq!(executor, "local");
                    inspecting
                        .install_agent_ownership(
                            CHAT,
                            Some(REMOTE.into()),
                            path,
                            ChatRegistryPatch::default(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    Ok(ProjectResolution::Available {
                        effective_project_key: "/canonical/project".into(),
                    })
                },
                async |_, _, _| Ok(Vec::new()),
            );
            let response =
                request(&routes, &format!("chatId={CHAT}"), CancellationToken::new()).await;
            assert_eq!(response.status(), StatusCode::CONFLICT);
            let RouteBody::Buffered(Some(body)) = response.body() else {
                panic!("expected JSON");
            };
            let body: serde_json::Value = garcon_js::json::from_slice(body).unwrap();
            assert_eq!(body["errorCode"], "PROJECT_PATH_CHANGED");
            assert_eq!(body["retryable"], true);
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn discovers_commands_for_the_selected_agent_on_the_fenced_chat_executor() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), Some(REMOTE)).await;
            let discoveries = Rc::new(std::cell::Cell::new(0));
            let invoked = discoveries.clone();
            let routes = commands_routes(
                registry.clone(),
                async |path, executor, _| {
                    assert_eq!(path, PROJECT);
                    assert_eq!(executor, REMOTE);
                    Ok(ProjectResolution::Available {
                        effective_project_key: PROJECT.into(),
                    })
                },
                async move |agent, path, executor| {
                    assert_eq!((agent, path, executor), ("codex", PROJECT, REMOTE));
                    invoked.set(invoked.get() + 1);
                    Ok(Vec::new())
                },
            );
            let response =
                request(&routes, &format!("chatId={CHAT}"), CancellationToken::new()).await;
            assert_eq!(discoveries.get(), 1);
            assert_eq!(response.status(), StatusCode::OK);
            let RouteBody::Buffered(Some(body)) = response.body() else {
                panic!("expected JSON");
            };
            assert_eq!(
                garcon_js::json::from_slice::<serde_json::Value>(body).unwrap(),
                serde_json::json!({"commands": []})
            );
            registry.drain().await;
        })
        .await;
}

const UNEXPECTED: &str = "synthetic command discovery failure";

type Failure = fn() -> Box<dyn std::error::Error>;

struct CommandFailure {
    inspect: Option<Failure>,
    discover: Option<Failure>,
    status: StatusCode,
    reply: &'static str,
    executors: &'static [&'static str],
}

fn command_failures() -> [CommandFailure; 4] {
    [
        CommandFailure {
            inspect: Some(|| {
                ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::Unknown,
                    "synthetic session lost during inspection",
                )
                .into()
            }),
            discover: None,
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"synthetic session lost during inspection","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
            executors: &[REMOTE],
        },
        CommandFailure {
            inspect: Some(|| {
                AgentCallError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    "synthetic executor offline",
                )
                .into()
            }),
            discover: None,
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"synthetic executor offline","errorCode":"UNAVAILABLE","retryable":false}"#,
            executors: &[REMOTE],
        },
        CommandFailure {
            inspect: None,
            discover: Some(|| {
                DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    "synthetic discovery refusal",
                    422,
                    false,
                )
                .into()
            }),
            status: StatusCode::UNPROCESSABLE_ENTITY,
            reply: r#"{"success":false,"error":"synthetic discovery refusal","errorCode":"VALIDATION_FAILED","retryable":false}"#,
            executors: &[REMOTE, REMOTE],
        },
        CommandFailure {
            inspect: None,
            discover: Some(|| std::io::Error::other(UNEXPECTED).into()),
            status: StatusCode::INTERNAL_SERVER_ERROR,
            reply: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
            executors: &[REMOTE, REMOTE],
        },
    ]
}

struct CommandReply {
    status: StatusCode,
    headers: http::HeaderMap,
    body: String,
    executors: Vec<String>,
}

async fn command_failure(registry: &Rc<ChatRegistry>, case: &CommandFailure) -> CommandReply {
    let executors = Rc::new(RefCell::new(Vec::new()));
    let (inspected, discovered) = (executors.clone(), executors.clone());
    let (inspect_failure, discover_failure) = (case.inspect, case.discover);
    let routes = commands_routes(
        registry.clone(),
        async move |_, executor, _| {
            inspected.borrow_mut().push(executor.to_owned());
            match inspect_failure {
                Some(failure) => Err(failure()),
                None => Ok(ProjectResolution::Available {
                    effective_project_key: PROJECT.into(),
                }),
            }
        },
        async move |_, _, executor| {
            discovered.borrow_mut().push(executor.to_owned());
            match discover_failure {
                Some(failure) => Err(failure()),
                None => Ok(Vec::new()),
            }
        },
    );
    command_reply(&routes, &executors).await
}

async fn command_reply(routes: &RouteMap<Route>, executors: &RefCell<Vec<String>>) -> CommandReply {
    let response = request(routes, &format!("chatId={CHAT}"), CancellationToken::new()).await;
    reply_of(response, executors)
}

fn reply_of(response: Response<RouteBody>, executors: &RefCell<Vec<String>>) -> CommandReply {
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected JSON");
    };
    CommandReply {
        status: response.status(),
        headers: response.headers().clone(),
        body: String::from_utf8(body.to_vec()).unwrap(),
        executors: executors.take(),
    }
}

#[tokio::test]
async fn command_failures_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), Some(REMOTE)).await;
            for case in command_failures() {
                let reply = command_failure(&registry, &case).await;
                let body = &reply.body;
                assert_eq!(reply.status, case.status, "{body}");
                assert_eq!(reply.headers.len(), 1, "{:?}", reply.headers);
                assert_eq!(
                    reply.headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(*body, case.reply);
                assert_eq!(reply.executors, case.executors);
            }
            registry.drain().await;
        })
        .await;
}

#[test]
fn command_failures_report_only_the_unexpected_one() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::commands::tests::command_failures_report_only_the_unexpected_one",
    ) {
        let unexpected = format!("[http:error] Unhandled route error: {UNEXPECTED}");
        assert_eq!(stderr.matches(&unexpected).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let workspace = tempfile::tempdir().unwrap();
        let registry = registry(workspace.path(), Some(REMOTE)).await;
        for case in command_failures() {
            command_failure(&registry, &case).await;
        }
        registry.drain().await;
    });
}

const MISSING_AGENT: &str = r#"{"success":false,"error":"agent is required","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const MISSING_AGENT_QUERIES: [&str; 2] = ["", "&agent=%20%20"];

async fn missing_agent_replies(registry: &Rc<ChatRegistry>) -> Vec<CommandReply> {
    let mut replies = Vec::new();
    for agent in MISSING_AGENT_QUERIES {
        let executors = Rc::new(RefCell::new(Vec::new()));
        let inspected = executors.clone();
        let routes = commands_routes(
            registry.clone(),
            async move |_, executor, _| {
                inspected.borrow_mut().push(executor.to_owned());
                Ok(ProjectResolution::Available {
                    effective_project_key: PROJECT.into(),
                })
            },
            async |_, _, _| panic!("command discovery must not run without an agent"),
        );
        let query = format!("chatId={CHAT}{agent}");
        let response = exchange(&routes, &query, CancellationToken::new()).await;
        replies.push(reply_of(response, &executors));
    }
    replies
}

#[tokio::test]
async fn a_missing_agent_keeps_its_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), Some(REMOTE)).await;
            let replies = missing_agent_replies(&registry).await;
            assert_eq!(replies.len(), MISSING_AGENT_QUERIES.len());
            for reply in replies {
                let body = &reply.body;
                assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(reply.headers.len(), 1, "{:?}", reply.headers);
                assert_eq!(
                    reply.headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(*body, MISSING_AGENT);
                assert_eq!(reply.executors, [REMOTE]);
            }
            registry.drain().await;
        })
        .await;
}

#[test]
fn a_missing_agent_is_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::commands::tests::a_missing_agent_is_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let workspace = tempfile::tempdir().unwrap();
        let registry = registry(workspace.path(), Some(REMOTE)).await;
        missing_agent_replies(&registry).await;
        registry.drain().await;
    });
}

struct UnavailableProjectCase {
    reason: ProjectUnavailableReason,
    status: StatusCode,
    reply: &'static str,
}

fn unavailable_projects() -> [UnavailableProjectCase; 4] {
    [
        UnavailableProjectCase {
            reason: ProjectUnavailableReason::NotFound,
            status: StatusCode::NOT_FOUND,
            reply: r#"{"success":false,"error":"Project path not found: /workspace/project","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        },
        UnavailableProjectCase {
            reason: ProjectUnavailableReason::OutsideBase,
            status: StatusCode::FORBIDDEN,
            reply: r#"{"success":false,"error":"Path is outside the allowed base directory","errorCode":"outside_project_base","retryable":false}"#,
        },
        UnavailableProjectCase {
            reason: ProjectUnavailableReason::NotADirectory,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"Project path is not a directory: /workspace/project","errorCode":"PROJECT_PATH_NOT_DIRECTORY","retryable":false}"#,
        },
        UnavailableProjectCase {
            reason: ProjectUnavailableReason::PermissionDenied,
            status: StatusCode::FORBIDDEN,
            reply: r#"{"success":false,"error":"Project folder cannot be accessed: /workspace/project","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        },
    ]
}

#[tokio::test]
async fn unavailable_projects_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), Some(REMOTE)).await;
            for case in unavailable_projects() {
                let executors = Rc::new(RefCell::new(Vec::new()));
                let inspected = executors.clone();
                let reason = case.reason;
                let routes = commands_routes(
                    registry.clone(),
                    async move |_, executor, _| {
                        inspected.borrow_mut().push(executor.to_owned());
                        Ok(ProjectResolution::Unavailable { reason })
                    },
                    async |_, _, _| {
                        panic!("command discovery must not run for an unavailable project")
                    },
                );
                let reply = command_reply(&routes, &executors).await;
                let body = &reply.body;
                assert_eq!(reply.status, case.status, "{body}");
                assert_eq!(reply.headers.len(), 1, "{:?}", reply.headers);
                assert_eq!(
                    reply.headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(*body, case.reply);
                assert_eq!(reply.executors, [REMOTE]);
            }
            registry.drain().await;
        })
        .await;
}
