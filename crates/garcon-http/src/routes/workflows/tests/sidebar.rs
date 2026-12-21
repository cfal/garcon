use std::time::Duration;

use garcon_contract::{
    js_safe_u64::JsSafeU64,
    workflows::{
        SidebarAttemptLink, WorkflowRunOrigin, WorkflowRunStatus, WorkflowSidebarAttention,
        WorkflowSidebarResponse, WorkflowSidebarRun,
    },
};
use http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal},
    listener::RequestBody,
};

use super::*;

const SIDEBAR_PATH: &str = "/api/v1/workflows/runs/sidebar";

fn attention(
    running: u32,
    awaiting_decision: u32,
    failed: u32,
    unknown: u32,
    budget_limited: u32,
) -> WorkflowSidebarAttention {
    WorkflowSidebarAttention {
        running,
        awaiting_decision,
        failed,
        unknown,
        budget_limited,
    }
}

fn sidebar_snapshot() -> WorkflowSidebarResponse {
    WorkflowSidebarResponse {
        orders: Default::default(),
        revision: JsSafeU64::new(12).unwrap(),
        run_ids: Some(vec![
            "1783725900000123".parse().unwrap(),
            "1783725900000124".parse().unwrap(),
            "1783725900000125".parse().unwrap(),
        ]),
        runs: vec![
            WorkflowSidebarRun {
                project_path: Default::default(),
                executor_id: Default::default(),
                is_pinned: Default::default(),
                is_archived: Default::default(),
                child_chat_ids: vec!["1700000000000001".parse().unwrap()],
                owned_chat_ids: vec![
                    "1700000000000001".parse().unwrap(),
                    "1700000000000003".parse().unwrap(),
                ],
                run_id: "1783725900000123".into(),
                name: "Synthetic run".into(),
                status: WorkflowRunStatus::Running,
                origin: WorkflowRunOrigin::Manual,
                definition_id: Some("synthetic-definition".into()),
                updated_at: "2026-12-11T00:00:00.000Z".into(),
                journal_version: JsSafeU64::new(7).unwrap(),
                attention: attention(1, 2, 0, 0, 0),
                has_unresolved_attempts: true,
                links: vec![
                    SidebarAttemptLink {
                        operation_id: "run/run-synthetic/0".into(),
                        attempt: 1,
                        chat_id: "1700000000000001".into(),
                        attempt_count: 2,
                        active: false,
                    },
                    SidebarAttemptLink {
                        operation_id: "run/run-synthetic/1".into(),
                        attempt: 2,
                        chat_id: "1700000000000002".into(),
                        attempt_count: 1,
                        active: true,
                    },
                ],
                links_truncated: false,
            },
            WorkflowSidebarRun {
                project_path: Default::default(),
                executor_id: Default::default(),
                is_pinned: Default::default(),
                is_archived: Default::default(),
                child_chat_ids: Vec::new(),
                owned_chat_ids: vec!["1700000000000004".parse().unwrap()],
                run_id: "1783725900000124".into(),
                name: "Scheduled run".into(),
                status: WorkflowRunStatus::Completed,
                origin: WorkflowRunOrigin::Schedule {
                    schedule_id: "schedule-a".into(),
                    slot_utc: "2026-12-10T09:00:00.000Z".into(),
                },
                definition_id: None,
                updated_at: "2026-12-10T09:00:00.000Z".into(),
                journal_version: JsSafeU64::new(3).unwrap(),
                attention: attention(0, 0, 0, 0, 0),
                has_unresolved_attempts: false,
                links: Vec::new(),
                links_truncated: true,
            },
        ],
        has_more_terminal: true,
    }
}

async fn get_with_signal(
    routes: &RouteMap<Route>,
    path_and_query: &str,
    signal: CancellationToken,
    context: HttpRouteContext,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path_and_query}")).unwrap();
    let request = Request::builder()
        .method(Method::GET)
        .uri(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::new()),
            signal,
        ))
        .unwrap();
    let route = &routes[url.path()][&Method::GET];
    let reply = invoke_raw_route(route, request, url, context)
        .await
        .unwrap();
    let status = reply.status();
    let RouteBody::Buffered(body) = reply.into_body() else {
        panic!("workflow responses are buffered");
    };
    let value = body.map_or(Value::Null, |body| {
        garcon_js::json::from_slice(&body).unwrap()
    });
    (status, value)
}

#[tokio::test]
async fn serves_the_exact_sidebar_snapshot_body() {
    let recorder = Rc::new(Recorder::default());
    *recorder.sidebar.borrow_mut() = Some(sidebar_snapshot());
    let routes = run_routes(recorder.clone());
    let (status, body) = call(&routes, Method::GET, SIDEBAR_PATH, None, browser()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "revision": 12,
            "runIds": ["1783725900000123","1783725900000124","1783725900000125"],
            "runs": [
                {
                    "runId": "1783725900000123",
                    "name": "Synthetic run",
                    "status": "running",
                    "origin": {"kind": "manual"},
                    "definitionId": "synthetic-definition",
                    "updatedAt": "2026-12-11T00:00:00.000Z",
                    "journalVersion": 7,
                    "attention": {
                        "running": 1,
                        "awaitingDecision": 2,
                        "failed": 0,
                        "unknown": 0,
                        "budgetLimited": 0
                    },
                    "hasUnresolvedAttempts": true,
                    "links": [
                        {
                            "operationId": "run/run-synthetic/0",
                            "attempt": 1,
                            "chatId": "1700000000000001",
                            "attemptCount": 2
                        },
                        {
                            "operationId": "run/run-synthetic/1",
                            "attempt": 2,
                            "chatId": "1700000000000002",
                            "attemptCount": 1,
                            "active": true
                        }
                    ],
                    "childChatIds":["1700000000000001"],
                    "ownedChatIds":["1700000000000001","1700000000000003"],
                    "isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
                    "linksTruncated": false
                },
                {
                    "runId": "1783725900000124",
                    "name": "Scheduled run",
                    "status": "completed",
                    "origin": {
                        "kind": "schedule",
                        "scheduleId": "schedule-a",
                        "slotUtc": "2026-12-10T09:00:00.000Z"
                    },
                    "updatedAt": "2026-12-10T09:00:00.000Z",
                    "journalVersion": 3,
                    "attention": {
                        "running": 0,
                        "awaitingDecision": 0,
                        "failed": 0,
                        "unknown": 0,
                        "budgetLimited": 0
                    },
                    "hasUnresolvedAttempts": false,
                    "links": [],
                    "childChatIds":[],
                    "ownedChatIds":["1700000000000004"],
                    "isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
                    "linksTruncated": true
                }
            ],
            "orders":{"pinned":[],"normal":[],"archived":[]},
            "hasMoreTerminal": true
        })
    );
    assert!(body["runs"][1].get("definitionId").is_none());
    assert_eq!(*recorder.calls.borrow(), ["sidebar"]);
    assert_eq!(
        *recorder.principals.borrow(),
        [WorkflowPrincipal::LocalBrowser]
    );
}

#[tokio::test]
async fn passes_the_authenticated_account_to_the_sidebar_read() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    let context = HttpRouteContext::new(
        Some(ServerPrincipal::Authenticated {
            owner_key: "owner-a".into(),
            username: "user-a".into(),
            expires_at_ms: 1,
            credential_revision: 1,
            session_id: "session-a".into(),
        }),
        peer(),
    );
    let (status, _) = call(&routes, Method::GET, SIDEBAR_PATH, None, context).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        *recorder.principals.borrow(),
        [WorkflowPrincipal::Account {
            owner_key: "owner-a".into(),
            username: "user-a".into(),
        }]
    );
}

#[tokio::test]
async fn registers_only_a_read_only_get_route_without_path_aliases() {
    let routes = run_routes(Rc::new(Recorder::default()));
    let methods = &routes[SIDEBAR_PATH];
    assert_eq!(methods.len(), 1);
    assert!(methods.contains_key(&Method::GET));
    let route = &methods[&Method::GET];
    assert!(route.metadata.no_store);
    assert!(!route.metadata.workspace_mutation);
    assert!(!routes.contains_key("/api/v1/workflows/runs/sidebar/"));
    assert!(!routes.contains_key("/api/v1/workflows/sidebar"));
}

#[tokio::test]
async fn passes_the_history_offset_to_the_sidebar_read() {
    let recorder = Rc::new(Recorder::default());
    let mut page = sidebar_response();
    page.run_ids = None;
    *recorder.sidebar.borrow_mut() = Some(page);
    let routes = run_routes(recorder.clone());
    let (status, body) = call(
        &routes,
        Method::GET,
        &format!("{SIDEBAR_PATH}?offset=256"),
        None,
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("runIds").is_none());
    assert_eq!(*recorder.calls.borrow(), ["sidebar:256"]);
}

#[tokio::test]
async fn rejects_invalid_sidebar_query_parameters_before_the_service() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    for query in [
        "?executorId=other",
        "?owner=owner-a",
        "?principal=owner-a",
        "?archived=true",
        "?origin=manual",
        "?cursor=1",
        "?limit=5",
        "?offset=-1",
        "?offset=1&offset=2",
        "?offset=abc",
        "?foo=bar",
        "?executorId=local&executorId=other",
    ] {
        let (status, body) = call(
            &routes,
            Method::GET,
            &format!("{SIDEBAR_PATH}{query}"),
            None,
            browser(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["errorCode"], "WORKFLOW_VALIDATION_FAILED", "{query}");
        assert_eq!(body["retryable"], false, "{query}");
    }
    assert!(recorder.calls.borrow().is_empty());

    let unavailable = create_workflow_run_routes(None, Rc::new(JsonCodec::new()));
    let (status, body) = call(
        &unavailable,
        Method::GET,
        &format!("{SIDEBAR_PATH}?executorId=other"),
        None,
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errorCode"], "WORKFLOW_VALIDATION_FAILED");
}

#[tokio::test]
async fn refuses_non_browser_principals_without_calling_the_sidebar_service() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    for context in [
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated("executor-a".into(), || Ok(())),
        HttpRouteContext::new(None, peer()),
    ] {
        let (status, body) = call(&routes, Method::GET, SIDEBAR_PATH, None, context).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["errorCode"], "WORKFLOW_BROWSER_REQUIRED");
    }
    assert!(recorder.calls.borrow().is_empty());
}

#[tokio::test]
async fn unavailable_and_incompatible_journals_keep_the_checked_error_mapping() {
    let routes = create_workflow_run_routes(None, Rc::new(JsonCodec::new()));
    let (status, body) = call(&routes, Method::GET, SIDEBAR_PATH, None, browser()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({
            "success": false,
            "error": "Workflow storage is unavailable. Restart the server or restore a valid database.",
            "errorCode": "WORKFLOW_STORAGE_UNAVAILABLE",
            "retryable": true,
        })
    );

    let incompatible = create_workflow_run_routes_with_error(
        None,
        Rc::new(JsonCodec::new()),
        ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE,
    );
    let (status, body) = call(&incompatible, Method::GET, SIDEBAR_PATH, None, browser()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["errorCode"], "WORKFLOW_SCHEMA_INCOMPATIBLE");
    assert_eq!(body["retryable"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("fresh development workspace")
    );
}

#[tokio::test]
async fn refuses_a_sidebar_reply_over_the_transport_limit() {
    let recorder = Rc::new(Recorder::default());
    let mut response = sidebar_response();
    response.runs[0].name = "x".repeat(REPLY_LIMIT.bytes + 1);
    *recorder.sidebar.borrow_mut() = Some(response);
    let routes = run_routes(recorder.clone());
    let (status, body) = call(&routes, Method::GET, SIDEBAR_PATH, None, browser()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({
            "success": false,
            "error": format!("The workflow reply exceeds {} bytes.", REPLY_LIMIT.bytes),
            "errorCode": "WORKFLOW_EVALUATION_UNAVAILABLE",
            "retryable": false,
        })
    );
    assert_eq!(*recorder.calls.borrow(), ["sidebar"]);
}

#[tokio::test]
async fn surfaces_a_malformed_sidebar_snapshot_as_an_error() {
    let recorder = Rc::new(Recorder::default());
    let mut response = sidebar_response();
    let duplicate = response.runs[0].clone();
    response.runs.push(duplicate);
    *recorder.sidebar.borrow_mut() = Some(response);
    let routes = run_routes(recorder.clone());
    let (status, body) = call(&routes, Method::GET, SIDEBAR_PATH, None, browser()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body,
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": true,
        })
    );
    assert_eq!(*recorder.calls.borrow(), ["sidebar"]);
}

#[tokio::test]
async fn returns_errors_from_the_controller_unchanged() {
    let abort = Rc::new(Recorder::default());
    abort.abort.set(true);
    let abort_routes = run_routes(abort.clone());
    let (status, body) = call(&abort_routes, Method::GET, SIDEBAR_PATH, None, browser()).await;
    assert_eq!(status.as_u16(), 499);
    assert_eq!(body, Value::Null);
    assert_eq!(*abort.calls.borrow(), ["sidebar"]);

    let conflict = Rc::new(Recorder::default());
    *conflict.sidebar_error.borrow_mut() = Some(DomainError::new(
        ErrorCode::WORKFLOW_CONFLICT,
        "Synthetic sidebar conflict.",
        409,
        false,
    ));
    let conflict_routes = run_routes(conflict.clone());
    let (status, body) = call(&conflict_routes, Method::GET, SIDEBAR_PATH, None, browser()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({
            "success": false,
            "error": "Synthetic sidebar conflict.",
            "errorCode": "WORKFLOW_CONFLICT",
            "retryable": false,
        })
    );
}

#[tokio::test]
async fn cancelled_sidebar_reads_return_499_and_carry_the_request_signal() {
    LocalSet::new()
        .run_until(async {
            let recorder = Rc::new(Recorder::default());
            let routes = run_routes(recorder.clone());

            let pre_cancelled = CancellationToken::new();
            pre_cancelled.cancel();
            let (status, body) =
                get_with_signal(&routes, SIDEBAR_PATH, pre_cancelled, browser()).await;
            assert_eq!(status.as_u16(), 499);
            assert_eq!(body, Value::Null);
            assert!(recorder.calls.borrow().is_empty());

            let gate = Rc::new(Notify::new());
            *recorder.gate.borrow_mut() = Some(gate.clone());
            let signal = CancellationToken::new();
            let url = Url::parse(&format!("http://localhost{SIDEBAR_PATH}")).unwrap();
            let request = Request::get(url.as_str())
                .body(RequestBody::new(
                    http_body_util::Full::new(bytes::Bytes::new()),
                    signal.clone(),
                ))
                .unwrap();
            let route = &routes[SIDEBAR_PATH][&Method::GET];
            let mut pending = Box::pin(invoke_raw_route(route, request, url, browser()));
            let entered = recorder.entered.clone();
            tokio::time::timeout(Duration::from_secs(10), async {
                tokio::select! {
                    biased;
                    () = entered.notified() => {}
                    reply = &mut pending => panic!(
                        "the sidebar read finished before cancellation: {:?}",
                        reply.map(|reply| reply.status())
                    ),
                }
            })
            .await
            .expect("the sidebar read starts");
            assert_eq!(*recorder.calls.borrow(), ["sidebar"]);
            let captured = recorder
                .sidebar_signal
                .borrow()
                .clone()
                .expect("the sidebar request carries a cancellation signal");
            assert!(!captured.is_cancelled());
            signal.cancel();
            let reply = tokio::time::timeout(Duration::from_secs(10), pending)
                .await
                .expect("the sidebar read cancels")
                .unwrap();
            assert_eq!(reply.status().as_u16(), 499);
            assert!(captured.is_cancelled());
            gate.notify_one();
        })
        .await;
}
