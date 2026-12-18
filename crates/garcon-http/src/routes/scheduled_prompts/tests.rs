use std::{cell::Cell, future::Future, time::Duration};

use super::*;
use bytes::Bytes;
use garcon_contract::{
    agents::AgentExecutionPolicy,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
    scheduled_prompts::{
        NewChatScheduledPromptTarget, ScheduledPrompt, ScheduledPromptExecutionSelection,
    },
};
use garcon_execution::scheduled_prompts::{
    dispatcher::ScheduledPromptDispatchOutcome,
    run_log::ScheduledPromptRunLog,
    scheduler::{
        ScheduledProjectInspector, ScheduledPromptChat, ScheduledPromptDispatch,
        ScheduledPromptSchedulerDependencies, ScheduledPromptValidation, TokioCronRuntime,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::OptionalNullable;
use garcon_js::{clock::ManualClock, date_parse::date_parse};
use garcon_stores::scheduled_prompts::store::{ScheduledPromptDomainError, ScheduledPromptStore};
use http::{Request, Response};
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};
use tokio_util::sync::CancellationToken;

use crate::{
    http_request::request_url,
    http_route::{HttpRouteOptions, HttpRouter},
    http_route_types::{
        AuthenticateHttpRequest, FileRouteResult, HttpRouteContext, RouteBody, RouteFuture,
        RouteResponse, ServerPrincipal,
    },
    listener::RequestBody,
};

fn body(response: &RouteResponse) -> Value {
    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
}

#[test]
fn scheduled_prompt_errors_answer_with_their_status_code_and_own_retryability() {
    for (code, status, retryable) in [
        (
            "SCHEDULED_PROMPT_VALIDATION_FAILED",
            StatusCode::BAD_REQUEST,
            false,
        ),
        (
            "SCHEDULED_PROMPT_REVISION_CONFLICT",
            StatusCode::CONFLICT,
            true,
        ),
        (
            "SCHEDULED_PROMPT_STORAGE_UNAVAILABLE",
            StatusCode::SERVICE_UNAVAILABLE,
            false,
        ),
    ] {
        let mut domain =
            ScheduledPromptDomainError::new(code, "Synthetic refusal", status.as_u16());
        domain.retryable = retryable;
        let response = route_failure(Box::new(domain)).into_response().unwrap();
        assert_eq!(response.status(), status, "{code}");
        assert_eq!(response.headers().len(), 1, "{code}");
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{code}"
        );
        assert_eq!(
            std::str::from_utf8(response.body().as_deref().unwrap()).unwrap(),
            format!(
                r#"{{"success":false,"error":"Synthetic refusal","errorCode":"{code}","retryable":{retryable}}}"#
            ),
            "{code}"
        );
    }
}

#[test]
fn other_scheduled_prompt_failures_stay_reported_and_answer_the_unhandled_error() {
    let root = tempfile::tempdir().unwrap();
    let error = std::fs::read(root.path().join("missing")).unwrap_err();
    let response = route_failure(Box::new(error)).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": true,
        })
    );
}

struct CountingClock(ManualClock, Cell<usize>);

impl Clock for CountingClock {
    fn now_ms(&self) -> i64 {
        self.1.set(self.1.get() + 1);
        self.0.now_ms()
    }
}

#[test]
fn renders_with_the_controller_clock_without_reconciling_or_executing_schedules() {
    let clock = CountingClock(
        ManualClock::new(date_parse("2030-01-02T01:00:00.000Z").unwrap()),
        Cell::new(0),
    );
    let response = render_prompt(
        serde_json::from_value(json!({
            "chatId":"1000000000000001",
            "prompt":"  {{chat_id}} {{current_date}} \\{{chat_id}} {{unknown}}\n",
        }))
        .unwrap(),
        &clock,
    )
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.body().as_deref().unwrap(),
        br#"{"success":true,"chatId":"1000000000000001","expandedText":"  1000000000000001 2030-01-02 {{chat_id}} {{unknown}}\n"}"#
    );
    assert_eq!(clock.1.get(), 1);
}

#[tokio::test]
async fn renders_local_date_in_the_configured_timezone() {
    const MARKER: &str = "GARCON_TEST_RENDER_LOCAL_DATE";
    if std::env::var_os(MARKER).is_none() {
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "routes::scheduled_prompts::tests::renders_local_date_in_the_configured_timezone",
            ])
            .env("TZ", "America/Los_Angeles")
            .env(MARKER, "1");
        garcon_cases::child_test::run_passing_child_test(command).await;
        return;
    }

    let clock = CountingClock(
        ManualClock::new(date_parse("2030-01-02T01:00:00.000Z").unwrap()),
        Cell::new(0),
    );
    let response = render_prompt(
        serde_json::from_value(json!({
            "chatId":"1000000000000001",
            "prompt":"  {{chat_id}} {{current_date}} {{current_date_local}} \\{{chat_id}} {{unknown}}\n",
        })).unwrap(),
        &clock,
    ).unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.body().as_deref().unwrap(),
        br#"{"success":true,"chatId":"1000000000000001","expandedText":"  1000000000000001 2030-01-02 2030-01-01 {{chat_id}} {{unknown}}\n"}"#
    );
    assert_eq!(clock.1.get(), 1);
}

#[tokio::test]
async fn rejects_malformed_or_oversized_template_expansion_before_any_schedule_operation() {
    let routes = create_scheduled_prompt_render_routes(Rc::new(ManualClock::default()));
    for input in [
        Value::Null,
        json!({"chatId": "bad", "prompt": "text"}),
        json!({"chatId": "1000000000000001", "prompt": " "}),
        json!({"chatId": "1000000000000001", "prompt": "{{chat_id}}".repeat(16_001)}),
    ] {
        let (status, result) = call(
            &routes,
            Method::POST,
            "/api/v1/scheduled-prompts/render",
            Some(&input),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{input}");
        assert_eq!(
            result["errorCode"], SCHEDULED_PROMPT_VALIDATION_FAILED,
            "{input}"
        );
    }
}

struct ExistingChat;

impl ScheduledPromptValidation for ExistingChat {
    fn get_chat(&self, id: &str) -> Option<ScheduledPromptChat> {
        (id == "123").then(|| ScheduledPromptChat {
            executor_id: None,
            selection: ScheduledPromptExecutionSelection {
                agent_id: "synthetic".into(),
                agent_ownership_epoch: None,
                model: None,
            },
        })
    }

    fn has_agent(&self, _: &str, _: Option<&str>) -> bool {
        true
    }
    fn assert_executor_ready(&self, _: Option<&str>) -> ExecutorResult<()> {
        Ok(())
    }
    fn assert_execution_mode_selection_supported(
        &self,
        _: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<()> {
        Ok(())
    }
    fn chat_execution_policy(&self, _: &str) -> ExecutorResult<AgentExecutionPolicy> {
        Ok(AgentExecutionPolicy::Conversation)
    }
    fn execution_policy(&self, _: &str, _: Option<&str>) -> ExecutorResult<AgentExecutionPolicy> {
        Ok(AgentExecutionPolicy::Conversation)
    }
    fn validate_explicit_preamble_selection(
        &self,
        _: &str,
        _: &NewChatScheduledPromptTarget,
        _: &[String],
    ) -> ExecutorResult<()> {
        Ok(())
    }
}

#[async_trait::async_trait(?Send)]
impl ScheduledProjectInspector for ExistingChat {
    async fn inspect(
        &self,
        _: String,
        _: OptionalNullable<String>,
    ) -> ExecutorResult<ProjectResolution> {
        Ok(ProjectResolution::Unavailable {
            reason: ProjectUnavailableReason::NotFound,
        })
    }
}

#[async_trait::async_trait(?Send)]
impl ScheduledPromptDispatch for ExistingChat {
    async fn dispatch(
        &self,
        _: &ScheduledPrompt,
        _: &str,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        panic!("no occurrence should dispatch during a definition edit");
    }
}

const BASE: &str = "/api/v1/scheduled-prompts";
const FIRST: &str = "2030-01-01T09:00:00.000Z";

struct Fixture {
    routes: RouteMap<Route>,
    store: Rc<ScheduledPromptStore>,
    auth: Rc<garcon_stores::auth::store::AuthAccountStore>,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let clock = Rc::new(ManualClock::new(
            date_parse("2030-01-01T08:00:00.000Z").unwrap(),
        ));
        let store = Rc::new(ScheduledPromptStore::new(
            root.path().to_str().unwrap(),
            Default::default(),
            clock.clone(),
        ));
        let auth = garcon_stores::auth::store::AuthAccountStore::open(
            root.path().to_str().unwrap(),
            clock.clone(),
        )
        .await
        .unwrap();
        let scheduler = ScheduledPromptScheduler::new(ScheduledPromptSchedulerDependencies {
            store: store.clone(),
            run_log: ScheduledPromptRunLog::default(),
            dispatcher: Rc::new(ExistingChat),
            validation: Rc::new(ExistingChat),
            inspect_project: Rc::new(ExistingChat),
            cron: Rc::new(TokioCronRuntime(clock.clone())),
            clock: clock.clone(),
        });
        assert!(scheduler.bind_workflow_dispatch(Rc::new(SyntheticWorkflow)));
        scheduler.start(clock.now_ms()).await.unwrap();
        let routes = create_scheduled_prompt_routes(
            &scheduler,
            Some(TriggerAuthority::new(Some(auth.clone()))),
        );
        Self {
            routes,
            store,
            auth,
            _root: root,
        }
    }

    fn stored_ids(&self) -> Vec<String> {
        self.store
            .list()
            .into_iter()
            .map(|prompt| prompt.id)
            .collect()
    }
}

fn definition() -> Value {
    json!({
        "schedule": {"type":"once","runAtUtc":FIRST},
        "target": {"type":"existing-chat","chatId":"123","busyBehavior":"queue"},
        "prompt": "Continue the work",
    })
}

async fn call(
    routes: &RouteMap<Route>,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    call_as(
        routes,
        method,
        path,
        body,
        HttpRouteContext::new(Some(ServerPrincipal::Local), "127.0.0.1:1".parse().unwrap()),
    )
    .await
}

async fn call_as(
    routes: &RouteMap<Route>,
    method: Method,
    path: &str,
    body: Option<&Value>,
    context: HttpRouteContext,
) -> (StatusCode, Value) {
    json_body(exchange(routes, method, path, body, context).await)
}

async fn exchange(
    routes: &RouteMap<Route>,
    method: Method,
    path: &str,
    body: Option<&Value>,
    context: HttpRouteContext,
) -> Response<RouteBody> {
    let mut builder = Request::builder()
        .method(method.clone())
        .uri(path)
        .header("host", "localhost");
    let bytes = match body {
        Some(body) => {
            builder = builder.header("content-type", "application/json");
            Bytes::from(garcon_js::json::stringify(body).into_bytes())
        }
        None => Bytes::new(),
    };
    let request = builder
        .body(RequestBody::new(
            http_body_util::Full::new(bytes),
            CancellationToken::new(),
        ))
        .unwrap();
    let url = request_url(&request).unwrap();
    crate::http_route::invoke_raw_route(&routes[path][&method], request, url, context)
        .await
        .unwrap()
}

struct SyntheticWorkflow;

#[async_trait::async_trait(?Send)]
impl garcon_execution::scheduled_prompts::scheduler::ScheduledWorkflowDispatch
    for SyntheticWorkflow
{
    fn assert_approver(&self, _: &str, _: Option<u64>) -> ExecutorResult<()> {
        Ok(())
    }

    async fn preview(
        &self,
        config: &WorkflowScheduleConfig,
        _: &CancellationToken,
    ) -> ExecutorResult<garcon_contract::workflows::WorkflowPreviewResponse> {
        Ok(garcon_contract::workflows::WorkflowPreviewResponse {
            preview_digest: "synthetic-plan".into(),
            bundle_digest: "synthetic-bundle".into(),
            inputs_digest: "synthetic-inputs".into(),
            semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty
                .as_str()
                .into(),
            actions: vec![],
            requires_bypass_confirmation: false,
            budget: config.budget.clone(),
            diagnostics: vec![],
        })
    }

    async fn start(
        &self,
        _: garcon_stores::scheduled_prompts::store::WorkflowScheduleGrant,
        _: String,
        _: String,
        _: &CancellationToken,
    ) -> ExecutorResult<String> {
        panic!("workflow enrollment must not start a run");
    }

    async fn close_interrupted(
        &self,
        _: &garcon_stores::scheduled_prompts::store::WorkflowScheduleGrant,
        _: &str,
        _: &str,
    ) -> ExecutorResult<Option<String>> {
        panic!("workflow enrollment must not recover a run");
    }
}

#[tokio::test]
async fn workflow_enrollment_is_bounded_browser_only_and_pins_the_authenticated_account() {
    run(|| async {
        let f = Fixture::new().await;
        let saved = garcon_stores::auth::store::AuthAccount {
            owner_key: "synthetic-owner".into(),
            username: "synthetic-user".into(),
            credential_revision: 7,
            password_hash: "synthetic".into(),
            created_at: None,
        };
        let session = garcon_stores::auth::sessions::AuthBrowserSession {
            owner_key: saved.owner_key.clone(),
            session_id: "c".repeat(64),
            expires_at_ms: u64::MAX,
        };
        let snapshot = f.auth.snapshot().await.unwrap();
        f.auth
            .register(&snapshot, || Ok((saved.clone(), session.clone(), ())))
            .await
            .unwrap();
        let account = || {
            HttpRouteContext::new(
                Some(ServerPrincipal::Authenticated {
                    owner_key: saved.owner_key.clone(),
                    username: saved.username.clone(),
                    expires_at_ms: session.expires_at_ms,
                    credential_revision: saved.credential_revision,
                    session_id: session.session_id.clone(),
                }),
                "127.0.0.1:1".parse().unwrap(),
            )
        };
        let preview_path = "/api/v1/scheduled-prompts/workflows/preview";
        let create_path = "/api/v1/scheduled-prompts/workflows";
        let config = json!({
            "definitionId":"synthetic-workflow", "revision":1,
            "target":{"executorId":"local","projectPath":"/synthetic","agentId":"synthetic"},
            "inputs":{"word":"test"}, "budget":{"maxLaunches":1},
            "schedule":{"type":"once","runAtUtc":FIRST}, "maxFirings":1,
        });
        for path in [preview_path, create_path] {
            let (status, _) = call_as(
                &f.routes,
                Method::POST,
                path,
                Some(&config),
                HttpRouteContext::private_cli(None),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        let mut oversized = config.clone();
        oversized["inputs"]["word"] = json!("x".repeat(WORKFLOW_SCHEDULE_BODY.bytes));
        let (status, _) = call_as(
            &f.routes,
            Method::POST,
            preview_path,
            Some(&oversized),
            account(),
        )
        .await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        let (status, preview) = call_as(
            &f.routes,
            Method::POST,
            preview_path,
            Some(&config),
            account(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        assert_eq!(f.store.revision(), 0);
        let request =
            json!({"config":config, "configDigest":preview["configDigest"], "expectedRevision":0});
        let mut forged = request.clone();
        forged["actor"] = json!("browser:local");
        let (status, _) = call_as(
            &f.routes,
            Method::POST,
            create_path,
            Some(&forged),
            account(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, receipt) = call_as(
            &f.routes,
            Method::POST,
            create_path,
            Some(&request),
            account(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let id = receipt["scheduledPrompt"]["id"].as_str().unwrap();
        assert_eq!(receipt["scheduledPrompt"]["target"]["remainingFirings"], 1);
        assert!(receipt["scheduledPrompt"]["target"].get("actor").is_none());
        let grant = f.store.workflow_grant(id).unwrap();
        assert_eq!(grant.actor, "account:synthetic-owner");
        assert_eq!(grant.username.as_deref(), Some("synthetic-user"));
        assert_eq!(grant.credential_revision, Some(7));
        let enable_path = "/api/v1/scheduled-prompts/enabled";
        let (status, _) = call(
            &f.routes,
            Method::PUT,
            enable_path,
            Some(&json!({"id": id, "enabled":false, "expectedRevision":1})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let enable = json!({"id":id,"enabled":true,"expectedRevision":2});
        let (status, _) = call_as(
            &f.routes,
            Method::PUT,
            enable_path,
            Some(&enable),
            HttpRouteContext::private_cli(None),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call_as(
            &f.routes,
            Method::PUT,
            enable_path,
            Some(&enable),
            account(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(f.store.workflow_grant(id).unwrap().actor, grant.actor);
    })
    .await;
}

async fn create(f: &Fixture, expected_revision: u64) -> Value {
    let (status, created) = call(
        &f.routes,
        Method::POST,
        BASE,
        Some(&json!({"expectedRevision": expected_revision, "scheduledPrompt": definition()})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    created["scheduledPrompt"].clone()
}

async fn run<F, Fut>(test: F)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ()>,
{
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), test())
                .await
                .unwrap();
        })
        .await;
}

struct ScheduleAuth(ServerPrincipal);

impl AuthenticateHttpRequest for ScheduleAuth {
    fn authenticate<'a>(
        &'a self,
        _: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(async { Ok(self.0.clone()) })
    }
}

#[tokio::test]
async fn mounted_schedule_views_never_cache_success_denial_or_scheduler_failure() {
    run(|| async {
        let f = Fixture::new().await;
        let executor = ServerPrincipal::Executor {
            key: "synthetic".into(),
            executor_id: "synthetic".into(),
        };
        for (principal, expected) in [
            (ServerPrincipal::Local, StatusCode::OK),
            (executor, StatusCode::FORBIDDEN),
            (ServerPrincipal::Local, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            if expected == StatusCode::SERVICE_UNAVAILABLE {
                f.store.persistence().seal();
            }
            let router = HttpRouter::new(
                f.routes.clone(),
                HttpRouteOptions {
                    base_path: String::new(),
                    auth_disabled: false,
                    compression_enabled: false,
                    server_instance_id: None,
                    shutting_down: Rc::default(),
                },
                Rc::new(ScheduleAuth(principal)),
            );
            for view in ["summary", "details"] {
                let request = Request::get(format!("{BASE}/{view}"))
                    .header(http::header::HOST, "localhost")
                    .body(RequestBody::new(
                        http_body_util::Full::new(Bytes::new()),
                        CancellationToken::new(),
                    ))
                    .unwrap();
                let response = router.handle(request, ([127, 0, 0, 1], 0).into()).await;
                assert_eq!(response.status(), expected);
                assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn browser_reads_keep_summaries_small_and_cli_snapshots_unchanged() {
    run(|| async {
        let f = Fixture::new().await;
        let summary = "/api/v1/scheduled-prompts/summary";
        let details = "/api/v1/scheduled-prompts/details";
        for path in [summary, details] {
            let route = &f.routes[path][&Method::GET];
            assert!(route.metadata.workspace_mutation);
            assert!(route.metadata.no_store);
            assert!(route.shared_handler().is_none());
            let (status, _) = call_as(
                &f.routes,
                Method::GET,
                path,
                None,
                HttpRouteContext::private_cli(None),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        let first = create(&f, 0).await;
        create(&f, 1).await;
        let (status, _) = call(
            &f.routes,
            Method::PUT,
            "/api/v1/scheduled-prompts/enabled",
            Some(&json!({"id":first["id"],"enabled":false,"expectedRevision":2})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, counts) = call(&f.routes, Method::GET, summary, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            counts,
            json!({"revision":3,"byChatId":{"123":{"enabled":1,"total":2}}})
        );
        let (_, snapshot) = call(&f.routes, Method::GET, BASE, None).await;
        let (status, view) = call(&f.routes, Method::GET, details, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(view, json!({"snapshot":snapshot,"workflowPromptIds":[]}));
        assert!(snapshot.get("workflowPromptIds").is_none());
    })
    .await;
}

#[tokio::test]
async fn returns_the_reconciled_snapshot_and_typed_mutation_envelopes() {
    run(|| async {
        let f = Fixture::new().await;
        let (status, snapshot) = call(&f.routes, Method::GET, BASE, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            snapshot,
            json!({"revision": 0, "prompts": [], "runLog": []})
        );

        let (status, created) = call(
            &f.routes,
            Method::POST,
            BASE,
            Some(&json!({"expectedRevision": 0, "scheduledPrompt": definition()})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(
            created,
            json!({
                "success": true,
                "scheduledPrompt": created["scheduledPrompt"],
                "snapshot": {
                    "revision": 1,
                    "prompts": [created["scheduledPrompt"]],
                    "runLog": [],
                },
            })
        );
    })
    .await;
}

#[tokio::test]
async fn validates_request_shells_before_calling_the_scheduler() {
    run(|| async {
        let f = Fixture::new().await;
        let (status, invalid) =
            call(&f.routes, Method::DELETE, BASE, Some(&json!({"id": ""}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(invalid["errorCode"], SCHEDULED_PROMPT_VALIDATION_FAILED);
        assert_eq!(f.store.revision(), 0);
    })
    .await;
}

#[tokio::test]
async fn creates_a_relative_one_off_scheduled_prompt_without_a_client_revision() {
    run(|| async {
        let f = Fixture::new().await;
        let (status, created) = call(
            &f.routes,
            Method::POST,
            "/api/v1/scheduled-prompts/in",
            Some(&json!({"chatId": "123", "duration": "2h30m", "prompt": "Continue the work"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["success"], true);
        assert_eq!(created["scheduledPrompt"]["target"]["chatId"], "123");
        assert_eq!(created["scheduledPrompt"]["target"]["busyBehavior"], "skip");
        assert_eq!(
            created["scheduledPrompt"]["schedule"]["nextRunAt"],
            "2030-01-01T10:30:00.000Z"
        );
        assert_eq!(created["snapshot"]["revision"], 1);
    })
    .await;
}

#[tokio::test]
async fn preserves_schedule_in_domain_errors() {
    run(|| async {
        let f = Fixture::new().await;
        let (status, failed) = call(
            &f.routes,
            Method::POST,
            "/api/v1/scheduled-prompts/in",
            Some(&json!({"chatId": "123", "duration": "10s", "prompt": "Continue"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(failed["errorCode"], "SCHEDULE_IN_SUB_MINUTE_UNSUPPORTED");
        for (body, code) in [
            (
                json!({"chatId": "123", "duration": 10, "prompt": "Continue"}),
                "SCHEDULE_IN_DURATION_REQUIRED",
            ),
            (json!({}), "SCHEDULE_IN_DURATION_REQUIRED"),
            (Value::Null, SCHEDULED_PROMPT_VALIDATION_FAILED),
            (json!(["10m"]), SCHEDULED_PROMPT_VALIDATION_FAILED),
            (json!("10m"), SCHEDULED_PROMPT_VALIDATION_FAILED),
        ] {
            let (status, failed) = call(
                &f.routes,
                Method::POST,
                "/api/v1/scheduled-prompts/in",
                Some(&body),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(failed["errorCode"], code, "{body}");
        }
    })
    .await;
}

#[tokio::test]
async fn refuses_schedule_in_bodies_that_are_not_objects_before_the_scheduler() {
    for body in [Value::Null, json!(["10m"]), json!(7)] {
        let request = Request::post("/api/v1/scheduled-prompts/in")
            .header("content-type", "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(Bytes::from(
                    garcon_js::json::stringify(&body).into_bytes(),
                )),
                CancellationToken::new(),
            ))
            .unwrap();
        let url = url::Url::parse("http://localhost/api/v1/scheduled-prompts/in").unwrap();
        let mut request = RouteRequest::http(request, url);
        let refused = ScheduledPromptRequest::read(ScheduledPromptRoute::ScheduleIn, &mut request)
            .await
            .err()
            .unwrap();
        assert!(
            refused.is::<crate::json_route::InvalidRequestBody>(),
            "{body}"
        );
    }
}

#[tokio::test]
async fn preserves_domain_status_error_code_and_retryability() {
    run(|| async {
        let f = Fixture::new().await;
        let prompt = create(&f, 0).await;
        let (status, conflict) = call(
            &f.routes,
            Method::PUT,
            BASE,
            Some(&json!({"expectedRevision": 0, "id": prompt["id"], "scheduledPrompt": definition()})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(conflict["errorCode"], "SCHEDULED_PROMPT_REVISION_CONFLICT");
        assert_eq!(conflict["retryable"], true);
    })
    .await;
}

#[tokio::test]
async fn forwards_exact_full_order_mutations() {
    run(|| async {
        let f = Fixture::new().await;
        let first = create(&f, 0).await;
        let second = create(&f, 1).await;
        let (status, reordered) = call(
            &f.routes,
            Method::PUT,
            "/api/v1/scheduled-prompts/reorder",
            Some(&json!({
                "expectedRevision": 2,
                "orderedPromptIds": [second["id"], first["id"]],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reordered["success"], true);
        assert_eq!(reordered["snapshot"]["revision"], 3);
        let snapshot_ids: Vec<&str> = reordered["snapshot"]["prompts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|prompt| prompt["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            snapshot_ids,
            [
                second["id"].as_str().unwrap(),
                first["id"].as_str().unwrap()
            ]
        );
        assert_eq!(
            f.stored_ids(),
            [
                second["id"].as_str().unwrap().to_owned(),
                first["id"].as_str().unwrap().to_owned()
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn validates_and_forwards_explicit_enablement_with_revision_conflicts() {
    run(|| async {
        let f = Fixture::new().await;
        let prompt = create(&f, 0).await;
        let path = "/api/v1/scheduled-prompts/enabled";
        for enabled in [Value::Null, json!("false"), json!(0)] {
            let (status, _) = call(
                &f.routes,
                Method::PUT,
                path,
                Some(&json!({"expectedRevision": 1, "id": prompt["id"], "enabled": enabled})),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        let (status, _) = call(
            &f.routes,
            Method::PUT,
            path,
            Some(&json!({"expectedRevision": 1, "id": prompt["id"]})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(f.store.get(prompt["id"].as_str().unwrap()).unwrap().enabled);
        let (status, disabled) = call(
            &f.routes,
            Method::PUT,
            path,
            Some(&json!({"expectedRevision": 1, "id": prompt["id"], "enabled": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(disabled["snapshot"]["revision"], 2);
        assert!(!f.store.get(prompt["id"].as_str().unwrap()).unwrap().enabled);
        let (status, conflict) = call(
            &f.routes,
            Method::PUT,
            path,
            Some(&json!({"expectedRevision": 1, "id": prompt["id"], "enabled": false})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(conflict["errorCode"], "SCHEDULED_PROMPT_REVISION_CONFLICT");
    })
    .await;
}

#[derive(Default)]
struct ParkedInspection {
    entered: Notify,
    proceed: Notify,
}

#[async_trait::async_trait(?Send)]
impl ScheduledProjectInspector for ParkedInspection {
    async fn inspect(
        &self,
        path: String,
        _: OptionalNullable<String>,
    ) -> ExecutorResult<ProjectResolution> {
        self.entered.notify_one();
        self.proceed.notified().await;
        Ok(ProjectResolution::Available {
            effective_project_key: path,
        })
    }
}

fn create_request(routes: &RouteMap<Route>, body: &Value) -> RouteFuture<'static, FileRouteResult> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/scheduled-prompts")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(Bytes::from(garcon_js::json::stringify(body).into_bytes())),
            CancellationToken::new(),
        ))
        .unwrap();
    let url = request_url(&request).unwrap();
    routes["/api/v1/scheduled-prompts"][&Method::POST].handle(
        request,
        url,
        HttpRouteContext::new(Some(ServerPrincipal::Local), "127.0.0.1:1".parse().unwrap()),
    )
}

fn json_body(response: Response<RouteBody>) -> (StatusCode, Value) {
    let status = response.status();
    let RouteBody::Buffered(Some(bytes)) = response.into_body() else {
        panic!("the route answers with JSON");
    };
    (status, garcon_js::json::from_slice(bytes.as_ref()).unwrap())
}

#[tokio::test]
async fn drain_awaits_an_admitted_write_that_has_not_landed_yet() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let clock = Rc::new(ManualClock::new(
                    date_parse("2030-01-01T08:00:00.000Z").unwrap(),
                ));
                let store = Rc::new(ScheduledPromptStore::new(
                    root.path().to_str().unwrap(),
                    Default::default(),
                    clock.clone(),
                ));
                let inspection = Rc::new(ParkedInspection::default());
                let scheduler =
                    ScheduledPromptScheduler::new(ScheduledPromptSchedulerDependencies {
                        store: store.clone(),
                        run_log: ScheduledPromptRunLog::default(),
                        dispatcher: Rc::new(ExistingChat),
                        validation: Rc::new(ExistingChat),
                        inspect_project: inspection.clone(),
                        cron: Rc::new(TokioCronRuntime(clock.clone())),
                        clock: clock.clone(),
                    });
                scheduler.start(clock.now_ms()).await.unwrap();
                let routes = create_scheduled_prompt_routes(&scheduler, None);
                let writing = tokio::task::spawn_local(create_request(
                    &routes,
                    &json!({
                        "expectedRevision": 0,
                        "scheduledPrompt": {
                            "schedule": {"type":"once","runAtUtc":"2030-01-01T09:00:00.000Z"},
                            "target": {
                                "type":"new-chat", "executorId": null, "agentId": "synthetic-agent",
                                "projectPath":"/synthetic/project", "model":"synthetic",
                                "apiProviderId":null, "modelEndpointId":null, "modelProtocol":null,
                                "thinkingMode":"none", "permissionMode":"default", "agentSettingsById":{},
                                "preambleChoice":{"mode":"defaults"},
                            },
                            "prompt": "Synthetic scheduled input",
                        },
                    }),
                ));
                inspection.entered.notified().await;

                scheduler.stop();
                let mut drain = Box::pin(scheduler.drain());
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut drain)
                        .await
                        .is_err()
                );
                assert_eq!(store.revision(), 0);

                inspection.proceed.notify_one();
                drain.await;
                let (status, created) = json_body(writing.await.unwrap().unwrap());
                assert_eq!(status, StatusCode::CREATED);
                let stored: Value = garcon_js::json::from_slice(
                    &std::fs::read(root.path().join("scheduled-prompts.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(stored["revision"], 1);
                assert_eq!(stored["prompts"][0]["id"], created["scheduledPrompt"]["id"]);
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn oversized_template_expansion_keeps_its_reply_bytes_status_and_headers() {
    let routes = create_scheduled_prompt_render_routes(Rc::new(ManualClock::default()));
    let response = exchange(
        &routes,
        Method::POST,
        "/api/v1/scheduled-prompts/render",
        Some(&json!({"chatId": "1000000000000001", "prompt": "{{chat_id}}".repeat(16_001)})),
        HttpRouteContext::new(Some(ServerPrincipal::Local), "127.0.0.1:1".parse().unwrap()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers().len(), 1, "{:?}", response.headers());
    assert_eq!(
        response.headers()[http::header::CONTENT_TYPE],
        "application/json;charset=utf-8"
    );
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("the route answers with JSON");
    };
    assert_eq!(
        std::str::from_utf8(body).unwrap(),
        r#"{"success":false,"error":"Expanded template exceeds 256000 characters","errorCode":"SCHEDULED_PROMPT_VALIDATION_FAILED","retryable":false}"#
    );
}
