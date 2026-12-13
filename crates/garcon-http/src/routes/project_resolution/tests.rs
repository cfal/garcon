use std::cell::RefCell;

use garcon_base::errors::abort_error;
use garcon_chats::store::ChatRegistryPatch;
use garcon_contract::{executors::LOCAL_EXECUTOR_ID, project_resolution::ProjectUnavailableReason};
use garcon_interface::errors::{
    AgentCallError, AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError,
};
use http::{HeaderMap, Request, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
    routes::executor_target::capture_executor,
};

use super::*;

const CHAT: &str = "1783725900000800";
const OTHER_CHAT: &str = "1783725900000801";
const PROJECT: &str = "/workspace/project";
const EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";

struct Fixture {
    _root: tempfile::TempDir,
    chats: Rc<ChatRegistry>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let seed = json!({"version":6,"sessions":{(CHAT):{
            "agentId":"shell","model":"shell","projectPath":PROJECT,
            "agentOwnershipEpoch":"epoch","agentSettingsById":{},"carryOverSegments":[],
            "parentChatId":null,"lineage":null,"nativeSeedReceipt":null,
            "carryOverMigrationQuarantine":null
        }}});
        tokio::fs::write(root.path().join("chats.json"), seed.to_string())
            .await
            .unwrap();
        let chats = ChatRegistry::open(root.path()).await.unwrap();
        Self { _root: root, chats }
    }

    async fn bind(&self, path: &str, executor: &str) {
        bind(&self.chats, path, executor).await;
    }
}

async fn bind(chats: &Rc<ChatRegistry>, path: &str, executor: &str) {
    chats
        .install_agent_ownership(
            CHAT,
            Some(executor.into()),
            path.into(),
            ChatRegistryPatch::default(),
        )
        .await
        .unwrap()
        .unwrap();
}

fn url(query: &str) -> Url {
    Url::parse(&format!("http://localhost/api/v1/projects/resolve?{query}")).unwrap()
}

async fn exchange(route: &Route, query: &str, signal: CancellationToken) -> Response<RouteBody> {
    let url = url(query);
    let request = Request::builder()
        .method(Method::GET)
        .uri(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(Default::default()),
            signal,
        ))
        .unwrap();
    invoke_raw_route(
        route,
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap()
}

async fn get(route: &Route, query: &str, signal: CancellationToken) -> (StatusCode, Value) {
    let response = exchange(route, query, signal).await;
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let body = match response.body() {
        RouteBody::Buffered(Some(body)) => garcon_js::json::from_slice(body).unwrap(),
        RouteBody::Buffered(None) => Value::Null,
        _ => panic!("unexpected project resolution response body"),
    };
    (response.status(), body)
}

fn available() -> ProjectResolution {
    ProjectResolution::Available {
        effective_project_key: "/real/project".into(),
    }
}

#[tokio::test]
async fn forwards_request_cancellation_and_returns_a_quiet_uncached_499() {
    let fixture = Fixture::new().await;
    let signal = CancellationToken::new();
    let route = project_resolution_route(fixture.chats, {
        let signal = signal.clone();
        async move |path, executor, options: ExecutorCallOptions| {
            assert_eq!(path, PROJECT);
            assert_eq!(executor, None);
            let forwarded = options.signal.unwrap();
            assert!(!forwarded.is_cancelled());
            signal.cancel();
            assert!(forwarded.is_cancelled());
            Err(abort_error())
        }
    });
    assert_eq!(
        get(&route, "projectPath=/workspace/project", signal).await,
        (StatusCode::from_u16(499).unwrap(), Value::Null)
    );
}

#[tokio::test]
async fn resolves_chat_and_raw_path_targets_without_caching() {
    let fixture = Fixture::new().await;
    let route = project_resolution_route(fixture.chats, async |path, executor, _| {
        assert_eq!(executor, None);
        match path.as_str() {
            PROJECT => Ok(available()),
            "/workspace/missing" => Ok(ProjectResolution::Unavailable {
                reason: ProjectUnavailableReason::NotFound,
            }),
            _ => panic!("unexpected path {path}"),
        }
    });
    let (status, body) = get(
        &route,
        &format!("chatId={CHAT}&expectedProjectPath={PROJECT}"),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"target":{"kind":"chat","chatId":CHAT,"projectPath":PROJECT},
            "resolution":{"kind":"available","effectiveProjectKey":"/real/project"}})
    );
    let (status, body) = get(
        &route,
        "projectPath=/workspace/missing",
        CancellationToken::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"target":{"kind":"path","projectPath":"/workspace/missing"},
            "resolution":{"kind":"unavailable","reason":"not-found"}})
    );
}

#[tokio::test]
async fn rejects_missing_chats_and_stale_bindings_before_inspection() {
    let fixture = Fixture::new().await;
    let route = project_resolution_route(fixture.chats, async |_, _, _| {
        panic!("invalid binding reached project inspection");
    });
    for (query, status, code) in [
        (
            format!("chatId={OTHER_CHAT}&expectedProjectPath={PROJECT}"),
            StatusCode::NOT_FOUND,
            "SESSION_NOT_FOUND",
        ),
        (
            format!("chatId={CHAT}&expectedProjectPath=/workspace/old"),
            StatusCode::CONFLICT,
            "PROJECT_PATH_CHANGED",
        ),
    ] {
        let (actual, body) = get(&route, &query, CancellationToken::new()).await;
        assert_eq!(actual, status);
        assert_eq!(body["errorCode"], code);
    }
}

async fn assert_stale_after_inspection(path: &'static str, executor: &'static str) {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.bind(PROJECT, EXECUTOR).await;
            let observed = Rc::new(RefCell::new(Vec::new()));
            let route = project_resolution_route(fixture.chats.clone(), {
                let chats = fixture.chats.clone();
                let observed = observed.clone();
                async move |path_at_inspection, executor_at_inspection: Option<&str>, _| {
                    observed.borrow_mut().push((
                        path_at_inspection,
                        executor_at_inspection.map(str::to_owned),
                    ));
                    bind(&chats, path, executor).await;
                    Ok(available())
                }
            });
            let (status, body) = get(
                &route,
                &format!("chatId={CHAT}&expectedProjectPath={PROJECT}&executorId={EXECUTOR}"),
                CancellationToken::new(),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(body["errorCode"], "PROJECT_PATH_CHANGED");
            assert_eq!(
                *observed.borrow(),
                [(PROJECT.into(), Some(EXECUTOR.into()))]
            );
            fixture.chats.drain().await;
        })
        .await;
}

#[tokio::test]
async fn rejects_a_binding_changed_during_inspection() {
    assert_stale_after_inspection("/workspace/new", EXECUTOR).await;
}

#[tokio::test]
async fn project_admission_and_resolution_reject_executor_changes_across_awaited_inspection() {
    assert_stale_after_inspection(PROJECT, LOCAL_EXECUTOR_ID).await;
}

#[tokio::test]
async fn accepts_only_the_two_exact_query_forms() {
    let fixture = Fixture::new().await;
    let route = project_resolution_route(fixture.chats, async |_, _, _| {
        panic!("invalid selector reached project inspection");
    });
    for query in [
        "",
        "chatId=1783725900000800",
        "projectPath=%2Fworkspace%2Fproject&extra=true",
        "projectPath=%2Fa&projectPath=%2Fb",
        "chatId=1783725900000800&expectedProjectPath=%2Fa&projectPath=%2Fa",
    ] {
        let (status, _) = get(&route, query, CancellationToken::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
async fn returns_unexpected_inspection_failures_without_caching_them() {
    let fixture = Fixture::new().await;
    let route = project_resolution_route(fixture.chats, async |_, _, _| {
        Err("synthetic device failed".into())
    });
    let (status, body) = get(
        &route,
        "projectPath=/workspace/project",
        CancellationToken::new(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body,
        json!({"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true})
    );
}

#[tokio::test]
async fn executor_selectors_resolve_chat_ownership_and_reject_stale_or_invalid_targets() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.bind(PROJECT, EXECUTOR).await;
            for (query, expected) in [
                (String::new(), LOCAL_EXECUTOR_ID),
                (format!("executorId={EXECUTOR}"), EXECUTOR),
                (format!("chatId={CHAT}"), EXECUTOR),
            ] {
                let target = capture_executor(&url(&query), &fixture.chats).unwrap();
                assert_eq!(target.executor_id, expected);
            }
            for (query, code) in [
                (
                    "executorId=invalid".to_string(),
                    ErrorCode::VALIDATION_FAILED,
                ),
                ("executorId=".into(), ErrorCode::VALIDATION_FAILED),
                (
                    "executorId=local&executorId=local".into(),
                    ErrorCode::VALIDATION_FAILED,
                ),
                (
                    format!("chatId={CHAT}&executorId=local"),
                    ErrorCode::STALE_CHAT_OWNERSHIP,
                ),
            ] {
                let Err(error) = capture_executor(&url(&query), &fixture.chats) else {
                    panic!("accepted {query}");
                };
                assert_eq!(error.code, code);
                if code == ErrorCode::VALIDATION_FAILED {
                    assert_eq!(error.message, "Invalid executor ID");
                }
            }
            fixture.chats.drain().await;
        })
        .await;
}

const UNEXPECTED: &str = "synthetic project inspection failure";

type Failure = fn() -> Box<dyn std::error::Error>;

#[derive(Clone, Copy)]
enum Inspection {
    Fails(Failure),
    Rebinds(&'static str),
}

struct InspectionFailure {
    inspection: Inspection,
    status: StatusCode,
    reply: &'static str,
}

fn inspection_failures() -> [InspectionFailure; 4] {
    [
        InspectionFailure {
            inspection: Inspection::Fails(|| {
                ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::Unknown,
                    "synthetic session lost during project inspection",
                )
                .into()
            }),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"synthetic session lost during project inspection","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
        },
        InspectionFailure {
            inspection: Inspection::Fails(|| {
                AgentCallError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    "synthetic executor offline",
                )
                .into()
            }),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"synthetic executor offline","errorCode":"UNAVAILABLE","retryable":false}"#,
        },
        InspectionFailure {
            inspection: Inspection::Fails(|| std::io::Error::other(UNEXPECTED).into()),
            status: StatusCode::INTERNAL_SERVER_ERROR,
            reply: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
        },
        InspectionFailure {
            inspection: Inspection::Rebinds(LOCAL_EXECUTOR_ID),
            status: StatusCode::CONFLICT,
            reply: r#"{"success":false,"error":"The chat project changed","errorCode":"PROJECT_PATH_CHANGED","retryable":false}"#,
        },
    ]
}

struct InspectionReply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
    executors: Vec<Option<String>>,
}

async fn inspection_failure(chats: &Rc<ChatRegistry>, case: &InspectionFailure) -> InspectionReply {
    let executors = Rc::new(RefCell::new(Vec::new()));
    let inspection = case.inspection;
    let route = project_resolution_route(chats.clone(), {
        let (chats, executors) = (chats.clone(), executors.clone());
        async move |_, executor: Option<&str>, _| {
            executors.borrow_mut().push(executor.map(str::to_owned));
            match inspection {
                Inspection::Fails(failure) => Err(failure()),
                Inspection::Rebinds(executor) => {
                    bind(&chats, PROJECT, executor).await;
                    Ok(available())
                }
            }
        }
    });
    let response = exchange(
        &route,
        &format!("chatId={CHAT}&expectedProjectPath={PROJECT}&executorId={EXECUTOR}"),
        CancellationToken::new(),
    )
    .await;
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected JSON");
    };
    InspectionReply {
        status: response.status(),
        headers: response.headers().clone(),
        body: String::from_utf8(body.to_vec()).unwrap(),
        executors: executors.take(),
    }
}

#[tokio::test]
async fn inspection_failures_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.bind(PROJECT, EXECUTOR).await;
            for case in inspection_failures() {
                let reply = inspection_failure(&fixture.chats, &case).await;
                let body = &reply.body;
                assert_eq!(reply.status, case.status, "{body}");
                assert_eq!(reply.headers.len(), 2, "{:?}", reply.headers);
                assert_eq!(
                    reply.headers[CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(reply.headers[CACHE_CONTROL], "no-store");
                assert_eq!(*body, case.reply);
                assert_eq!(reply.executors, [Some(EXECUTOR.to_owned())]);
            }
            fixture.chats.drain().await;
        })
        .await;
}

#[test]
fn inspection_failures_report_only_the_unexpected_one() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::project_resolution::tests::inspection_failures_report_only_the_unexpected_one",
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
        let fixture = Fixture::new().await;
        fixture.bind(PROJECT, EXECUTOR).await;
        for case in inspection_failures() {
            inspection_failure(&fixture.chats, &case).await;
        }
        fixture.chats.drain().await;
    });
}
