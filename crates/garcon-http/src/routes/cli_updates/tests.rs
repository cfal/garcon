use std::cell::{Cell, RefCell};

use garcon_contract::{
    agent_cli_update::{
        AgentCliInstallMethod, AgentCliUpdateStatus, AgentCliUpdatesResponse,
        AgentCliVersionAdvisory, IDLE_AGENT_CLI_UPDATE_RUN, parse_agent_cli_update_status,
    },
    error_codes::ErrorCode,
};
use garcon_execution::{
    cli_update_service::{CliUpdateExecutors, CliUpdateSource},
    types::ExecutionOperationResult,
};
use garcon_interface::{
    cli_updates::{AgentCliUpdateStatusRequest, AgentCliUpdates},
    errors::{AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError},
    resources::ExecutorResult,
};
use http::{Request, header::CACHE_CONTROL};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
};

use super::*;

const PATH: &str = "/api/v1/agents/cli-updates";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

type Failure = fn() -> Box<dyn std::error::Error>;

#[derive(Default)]
struct Cli {
    reads: RefCell<Vec<bool>>,
    starts: Cell<u32>,
    unavailable: bool,
    start_failure: Option<Failure>,
}

fn status_fixture() -> AgentCliUpdateStatus {
    AgentCliUpdateStatus {
        cli_label: "Synthetic CLI".into(),
        install_method: AgentCliInstallMethod::Npm,
        install_path: Some("/opt/synthetic/cli.js".into()),
        current_version: Some("1.0.0".into()),
        latest_version: Some("1.1.0".into()),
        advisory: AgentCliVersionAdvisory::BehindLatest,
        update_command: Some("synthetic update".into()),
        can_update: true,
        message: None,
        checked_at: "2026-11-20T00:00:00.000Z".into(),
        run: IDLE_AGENT_CLI_UPDATE_RUN,
    }
}

#[async_trait::async_trait(?Send)]
impl AgentCliUpdates for Cli {
    async fn status(
        &self,
        request: AgentCliUpdateStatusRequest,
    ) -> ExecutorResult<AgentCliUpdateStatus> {
        self.reads.borrow_mut().push(request.refresh);
        if self.unavailable {
            return Err("synthetic CLI was not found".into());
        }
        Ok(status_fixture())
    }

    async fn start_update(&self) -> ExecutorResult<AgentCliUpdateStatus> {
        self.starts.set(self.starts.get() + 1);
        match self.start_failure {
            Some(failure) => Err(failure()),
            None => Ok(status_fixture()),
        }
    }
}

#[derive(Default)]
struct Executors {
    requests: RefCell<Vec<String>>,
    codex: Rc<Cli>,
    claude: Rc<Cli>,
    offline: bool,
}

impl CliUpdateExecutors for Executors {
    fn sources_for(&self, executor_id: &str) -> ExecutionOperationResult<Vec<CliUpdateSource>> {
        self.requests.borrow_mut().push(executor_id.into());
        if self.offline && executor_id == REMOTE {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Executor is unavailable",
                503,
                true,
            )
            .into());
        }
        Ok(vec![
            CliUpdateSource {
                agent_id: "codex".into(),
                updates: Some(self.codex.clone()),
            },
            CliUpdateSource {
                agent_id: "claude".into(),
                updates: Some(self.claude.clone()),
            },
            CliUpdateSource {
                agent_id: "shell".into(),
                updates: None,
            },
        ])
    }
}

async fn exchange(
    executors: Rc<Executors>,
    method: Method,
    query: &str,
    body: Value,
) -> (StatusCode, Vec<String>, String) {
    let routes = create_cli_update_routes(Rc::new(AgentCliUpdateService {
        executors,
        status_timeout_ms: 1_000,
    }));
    let url = Url::parse(&format!("http://localhost{PATH}{query}")).unwrap();
    let request = Request::builder()
        .method(&method)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&method],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let mut headers: Vec<String> = reply
        .headers()
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
        .collect();
    headers.sort();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected a JSON response");
    };
    let body = String::from_utf8(body.to_vec()).unwrap();
    (reply.status(), headers, body)
}

async fn request(
    executors: Rc<Executors>,
    method: Method,
    query: &str,
    body: Value,
) -> (StatusCode, Value) {
    let (status, headers, body) = exchange(executors, method, query, body).await;
    assert!(
        headers.contains(&format!("{CACHE_CONTROL}: no-store")),
        "{headers:?}"
    );
    (
        status,
        garcon_js::json::from_slice(body.as_bytes()).unwrap(),
    )
}

#[tokio::test]
async fn reads_statuses_for_the_requested_executor_and_refresh_mode() {
    LocalSet::new()
        .run_until(async {
            let executors = Rc::new(Executors {
                claude: Rc::new(Cli {
                    unavailable: true,
                    ..Default::default()
                }),
                ..Default::default()
            });
            let (status, body) = request(
                executors.clone(),
                Method::GET,
                &format!("?executorId={REMOTE}&refresh=1"),
                Value::Null,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let response: AgentCliUpdatesResponse = serde_json::from_value(body).unwrap();
            assert_eq!(response.statuses.len(), 1);
            assert_eq!(response.statuses["codex"], status_fixture());
            assert_eq!(response.failures.len(), 1);
            assert_eq!(response.failures["claude"], "synthetic CLI was not found");
            let (status, body) = request(
                executors.clone(),
                Method::GET,
                "?agent=codex&agent=shell",
                Value::Null,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let response: AgentCliUpdatesResponse = serde_json::from_value(body).unwrap();
            assert_eq!(response.statuses.len(), 1);
            assert!(response.failures.is_empty());
            assert_eq!(
                executors.requests.borrow().as_slice(),
                [REMOTE, LOCAL_EXECUTOR_ID]
            );
            assert_eq!(*executors.codex.reads.borrow(), [true, false]);
            assert_eq!(*executors.claude.reads.borrow(), [true]);
        })
        .await;
}

#[tokio::test]
async fn starts_an_update_for_the_agent_and_executor_in_the_body() {
    let executors = Rc::new(Executors::default());
    let (status, body) = request(
        executors.clone(),
        Method::POST,
        "",
        json!({
            "agentId": "codex", "executorId": REMOTE,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        parse_agent_cli_update_status(&body).unwrap(),
        status_fixture()
    );
    for invalid in [
        json!({"executorId": REMOTE}),
        json!({"agentId": "codex", "executorId": "not-an-executor"}),
    ] {
        assert_eq!(
            request(executors.clone(), Method::POST, "", invalid)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(executors.requests.borrow().as_slice(), [REMOTE]);
    assert_eq!(executors.codex.starts.get(), 1);
    assert_eq!(executors.claude.starts.get(), 0);
}

#[tokio::test]
async fn maps_unsupported_updates_and_unavailable_executors_to_their_http_status() {
    LocalSet::new()
        .run_until(async {
            let executors = Rc::new(Executors {
                offline: true,
                ..Default::default()
            });
            let (status, body) = request(
                executors.clone(),
                Method::POST,
                "",
                json!({"agentId": "shell"}),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(body["errorCode"], "OPERATION_UNSUPPORTED");
            assert_eq!(body["retryable"], false);

            let (status, body) = request(
                executors.clone(),
                Method::GET,
                &format!("?executorId={REMOTE}"),
                Value::Null,
            )
            .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["errorCode"], "EXECUTOR_UNAVAILABLE");
            assert_eq!(body["retryable"], true);
        })
        .await;
}

const UNEXPECTED: &str = "synthetic CLI update failure";
const UNCACHED_JSON: [&str; 2] = [
    "cache-control: no-store",
    "content-type: application/json;charset=utf-8",
];

struct UpdateFailure {
    method: Method,
    query: &'static str,
    body: Value,
    offline: bool,
    start_failure: Option<Failure>,
    status: StatusCode,
    reply: &'static str,
}

fn update_failures() -> [UpdateFailure; 4] {
    [
        UpdateFailure {
            method: Method::POST,
            query: "",
            body: json!({"agentId": "codex", "executorId": REMOTE}),
            offline: false,
            start_failure: Some(|| {
                ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::Unknown,
                    "synthetic session lost while starting the update",
                )
                .into()
            }),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"synthetic session lost while starting the update","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
        },
        UpdateFailure {
            method: Method::POST,
            query: "",
            body: json!({"agentId": "codex", "executorId": REMOTE}),
            offline: false,
            start_failure: Some(|| std::io::Error::other(UNEXPECTED).into()),
            status: StatusCode::INTERNAL_SERVER_ERROR,
            reply: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
        },
        UpdateFailure {
            method: Method::POST,
            query: "",
            body: json!({"agentId": "synthetic", "executorId": REMOTE}),
            offline: false,
            start_failure: None,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"Unknown agent: synthetic","errorCode":"UNSUPPORTED_AGENT","retryable":false}"#,
        },
        UpdateFailure {
            method: Method::GET,
            query: "?executorId=22222222-2222-4222-8222-222222222222",
            body: Value::Null,
            offline: true,
            start_failure: None,
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"Executor is unavailable","errorCode":"EXECUTOR_UNAVAILABLE","retryable":true}"#,
        },
    ]
}

struct UpdateReply {
    case: UpdateFailure,
    executors: Vec<String>,
    status: StatusCode,
    headers: Vec<String>,
    body: String,
}

async fn update_failure(case: UpdateFailure) -> UpdateReply {
    let executors = Rc::new(Executors {
        codex: Rc::new(Cli {
            start_failure: case.start_failure,
            ..Default::default()
        }),
        offline: case.offline,
        ..Default::default()
    });
    let (status, headers, body) = exchange(
        executors.clone(),
        case.method.clone(),
        case.query,
        case.body.clone(),
    )
    .await;
    UpdateReply {
        case,
        executors: executors.requests.take(),
        status,
        headers,
        body,
    }
}

async fn update_failure_replies() -> Vec<UpdateReply> {
    let mut replies = Vec::new();
    for case in update_failures() {
        replies.push(update_failure(case).await);
    }
    replies
}

#[tokio::test]
async fn update_failures_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            for reply in update_failure_replies().await {
                let body = &reply.body;
                assert_eq!(reply.status, reply.case.status, "{body}");
                assert_eq!(reply.headers, UNCACHED_JSON, "{body}");
                assert_eq!(*body, reply.case.reply);
                assert_eq!(reply.executors, [REMOTE]);
            }
        })
        .await;
}

#[test]
fn update_failures_report_only_the_unexpected_one() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::cli_updates::tests::update_failures_report_only_the_unexpected_one",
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
        assert_eq!(update_failure_replies().await.len(), 4);
    });
}

#[tokio::test]
async fn update_admission_defaults_only_absent_or_null_targets_and_trims_the_agent() {
    let executors = Rc::new(Executors::default());
    for body in [
        json!({"agentId": " codex ", "extra": true}),
        json!({"agentId": "\u{feff}codex\u{3000}", "executorId": null}),
        json!({"agentId": "codex", "executorId": LOCAL_EXECUTOR_ID}),
        json!({"agentId": "\tcodex\n", "executorId": REMOTE}),
    ] {
        let (status, reply) = request(executors.clone(), Method::POST, "", body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
    assert_eq!(
        executors.requests.borrow().as_slice(),
        [
            LOCAL_EXECUTOR_ID,
            LOCAL_EXECUTOR_ID,
            LOCAL_EXECUTOR_ID,
            REMOTE
        ]
    );
    assert_eq!(executors.codex.starts.get(), 4);
}

#[tokio::test]
async fn update_refusals_validate_executor_before_agent_without_dispatch() {
    let executors = Rc::new(Executors::default());
    let invalid = "Invalid executor ID";
    let missing = "agentId is required";
    for (body, message) in [
        (json!({"agentId": "codex", "executorId": ""}), invalid),
        (json!({"agentId": "codex", "executorId": false}), invalid),
        (json!({"agentId": null, "executorId": "bad"}), invalid),
        (json!({"executorId": []}), invalid),
        (json!({"agentId": 42, "executorId": false}), invalid),
        (json!({"executorId": false, "agentId": 42}), invalid),
        (json!({"executorId": null, "agentId": false}), missing),
        (
            json!({"agentId": "\u{feff}  ", "executorId": REMOTE}),
            missing,
        ),
        (json!({"agentId": 42}), missing),
        (json!({"agentId": null}), missing),
        (json!([REMOTE, "codex"]), missing),
        (Value::Null, missing),
    ] {
        let (status, reply) = request(executors.clone(), Method::POST, "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            reply,
            json!({"success":false, "error":message, "errorCode":"VALIDATION_FAILED", "retryable":false})
        );
    }
    assert!(executors.requests.borrow().is_empty());
}
