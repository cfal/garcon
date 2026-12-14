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
    resources::ExecutorResult,
};
use http::{Request, header::CACHE_CONTROL};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/agents/cli-updates";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

#[derive(Default)]
struct Cli {
    reads: RefCell<Vec<bool>>,
    starts: Cell<u32>,
    unavailable: bool,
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
        Ok(status_fixture())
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

async fn request(
    executors: Rc<Executors>,
    method: Method,
    query: &str,
    body: Value,
) -> (StatusCode, Value) {
    let routes = create_cli_update_routes(Rc::new(AgentCliUpdateService {
        executors,
        status_timeout_ms: 1_000,
    }));
    let url = Url::parse(&format!("http://localhost{PATH}{query}")).unwrap();
    let request = Request::builder()
        .method(&method)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::buffered(
            serde_json::to_vec(&body).unwrap().into(),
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
    assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected a JSON response");
    };
    (reply.status(), garcon_js::json::from_slice(body).unwrap())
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
