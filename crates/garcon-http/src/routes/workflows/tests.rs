use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    net::SocketAddr,
    thread::{ThreadId, current},
};

use garcon_base::errors::abort_error;
use garcon_contract::{
    js_safe_u64::JsSafeU64,
    workflows::{
        WorkflowBudget, WorkflowBudgetUsage, WorkflowBundle, WorkflowObservation,
        WorkflowRunOutstanding, WorkflowRunStatus, WorkflowSimulationKind,
        WorkflowSimulationStatus, WorkflowTarget,
    },
};
use http::{Request, header::CONTENT_TYPE};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowValidateRequest,
    WorkflowValidateResponse,
};

use crate::json_codec::{decode_json_body, encode_json_bounded};

use super::*;

#[derive(Default)]
struct Recorder {
    calls: RefCell<Vec<String>>,
    principals: RefCell<Vec<WorkflowPrincipal>>,
    abort: std::cell::Cell<bool>,
    gate: RefCell<Option<Rc<tokio::sync::Notify>>>,
    entered: Rc<tokio::sync::Notify>,
    completed: RefCell<Vec<String>>,
    bundle_bytes: std::cell::Cell<usize>,
    intents: RefCell<Vec<(String, Option<String>)>>,
}

impl Recorder {
    fn record(&self, request: &WorkflowRequest, call: String) -> ExecutorResult<()> {
        self.calls.borrow_mut().push(call);
        self.principals
            .borrow_mut()
            .push(request.principal().clone());
        if self.abort.get() {
            return Err(abort_error());
        }
        Ok(())
    }
}

fn bundle_digest(bundle: &WorkflowBundle) -> String {
    format!("digest-of-{}", bundle.entry)
}

fn encoded<T: Serialize>(value: &T) -> ExecutorResult<EncodedJson> {
    encode_json_bounded(value, REPLY_LIMIT.bytes)
        .map_err(|error| -> Box<dyn Error> { Box::new(error) })
}

fn decoded<T: DeserializeOwned>(body: &JsonBody) -> ExecutorResult<T> {
    decode_json_body(body, ErrorCode::WORKFLOW_VALIDATION_FAILED.as_str())
        .map_err(|error| -> Box<dyn Error> { error })
}

#[async_trait(?Send)]
impl WorkflowAuthoring for Recorder {
    async fn validate(
        &self,
        request: &WorkflowRequest,
        body: JsonBody,
    ) -> ExecutorResult<EncodedJson> {
        let body: WorkflowValidateRequest = decoded(&body)?;
        self.record(request, format!("validate:{}", body.draft_revision))?;
        encoded(&WorkflowValidateResponse {
            draft_revision: body.draft_revision,
            bundle_digest: bundle_digest(&body.bundle),
            program: None,
            diagnostics: Vec::new(),
        })
    }

    async fn simulate(
        &self,
        request: &WorkflowRequest,
        body: JsonBody,
    ) -> ExecutorResult<EncodedJson> {
        let body: WorkflowSimulateRequest = decoded(&body)?;
        let observations = body
            .scenario
            .iter()
            .map(|fixture| match &fixture.observation {
                WorkflowObservation::Agent { text } => format!("agent={text}"),
                WorkflowObservation::Decision { choice, .. } => format!("decision={choice}"),
                _ => "other".into(),
            })
            .collect::<Vec<_>>()
            .join(",");
        self.record(request, format!("simulate:{observations}"))?;
        encoded(&WorkflowSimulateResponse {
            kind: WorkflowSimulationKind::Simulation,
            draft_revision: body.draft_revision,
            bundle_digest: bundle_digest(&body.bundle),
            scenario_digest: "scenario-digest".into(),
            status: WorkflowSimulationStatus::AwaitingFixture,
            pending: Vec::new(),
            trace: Vec::new(),
            diagnostics: Vec::new(),
            unused_fixtures: Vec::new(),
            truncated: false,
            result: None,
        })
    }
}

fn create_workflow_run_routes(
    runs: Option<Rc<dyn WorkflowRuns>>,
    codec: Rc<JsonCodec>,
) -> RouteMap<Route> {
    create_workflow_run_routes_with_error(runs, codec, ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE)
}

fn run_routes(runs: Rc<dyn WorkflowRuns>) -> RouteMap<Route> {
    create_workflow_run_routes(Some(runs), Rc::new(JsonCodec::new()))
}

fn run(run_id: &str) -> WorkflowRun {
    WorkflowRun {
        run_id: run_id.into(),
        name: "Synthetic workflow".into(),
        status: WorkflowRunStatus::Running,
        origin: Default::default(),
        published: None,
        archived: false,
        bundle_digest: "digest-a".into(),
        journal_version: JsSafeU64::ONE,
        is_unsaved: false,
        created_at: "2026-01-01T00:00:00.000Z".into(),
        updated_at: "2026-01-01T00:00:00.000Z".into(),
    }
}

#[async_trait(?Send)]
impl WorkflowRuns for Recorder {
    async fn definitions(
        &self,
        request: &WorkflowRequest,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionsResponse> {
        self.record(request, format!("definitions:{cursor:?}"))?;
        Ok(WorkflowDefinitionsResponse {
            definitions: Vec::new(),
            next_cursor: None,
        })
    }

    async fn definition(
        &self,
        request: &WorkflowRequest,
        definition_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionResponse> {
        self.record(request, format!("definition:{definition_id}:{cursor:?}"))?;
        let definition = WorkflowDefinition {
            saved_by_chat_id: None,
            definition_id,
            name: "Synthetic workflow".into(),
            revision: 1,
            bundle_digest: "digest-a".into(),
        };
        Ok(WorkflowDefinitionResponse {
            revisions: vec![definition.clone()],
            definition,
            next_cursor: None,
        })
    }

    async fn publish(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowPublishRequest>,
    ) -> ExecutorResult<WorkflowDefinition> {
        let body = intent.body;
        self.record(request, format!("publish:{}", body.definition_id))?;
        Ok(WorkflowDefinition {
            saved_by_chat_id: None,
            definition_id: body.definition_id,
            name: body.name,
            revision: body.expected_revision.unwrap_or(0) + 1,
            bundle_digest: bundle_digest(&body.bundle),
        })
    }

    async fn bundle(
        &self,
        request: &WorkflowRequest,
        digest: String,
    ) -> ExecutorResult<WorkflowBundleResponse> {
        self.record(request, format!("bundle:{digest}"))?;
        let source = match self.bundle_bytes.get() {
            0 => "value = 1".to_owned(),
            bytes => "\u{1}".repeat(bytes),
        };
        Ok(WorkflowBundleResponse {
            bundle_digest: digest,
            bundle: WorkflowBundle {
                run_defaults: None,
                entry: "main.py".into(),
                semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty,
                files: BTreeMap::from([("main.py".into(), source)]),
            },
        })
    }

    async fn preview(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowPreviewRequest>,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        let body = intent.body;
        self.record(request, format!("preview:{}", body.target.executor_id))?;
        Err(invalid_query("preview is not part of this fake"))
    }

    async fn start(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowStartRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        self.intents
            .borrow_mut()
            .push((intent.digest.clone(), intent.data_digest.clone()));
        let body = intent.body;
        self.record(request, format!("start:{}", body.request_id))?;
        Ok(run("run-a"))
    }

    async fn runs(
        &self,
        request: &WorkflowRequest,
        query: WorkflowRunsQuery,
    ) -> ExecutorResult<WorkflowRunsResponse> {
        self.record(
            request,
            format!(
                "runs:{:?}:{}:{:?}",
                query.cursor, query.archived, query.origin
            ),
        )?;
        Ok(WorkflowRunsResponse {
            runs: vec![run("run-a")],
            next_cursor: None,
        })
    }

    async fn run_detail(
        &self,
        request: &WorkflowRequest,
        run_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowRunDetail> {
        self.record(request, format!("detail:{run_id}:{cursor:?}"))?;
        Ok(WorkflowRunDetail {
            launch_target: WorkflowTarget {
                executor_id: "remote".into(),
                ..Default::default()
            },
            launch_budget: WorkflowBudget {
                max_launches: u32::MAX,
            },
            run: run(&run_id),
            diagnostic: None,
            budget: WorkflowBudgetUsage {
                launches_used: 1,
                max_launches: 4,
            },
            outstanding: WorkflowRunOutstanding {
                claimed_attempts: 0,
                unknown_attempts: 0,
                can_archive: false,
                can_abandon: false,
            },
            inputs: BTreeMap::new(),
            trace: Vec::new(),
            pending: Vec::new(),
            pending_truncated: false,
            additions: None,
            next_cursor: None,
            result: None,
        })
    }

    async fn decide(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDecideRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        if body.approve_bypass {
            assert_eq!(
                body.bypass_settings
                    .as_ref()
                    .and_then(|settings| settings.provider_revision),
                Some(7)
            );
        }
        self.record(
            request,
            format!(
                "decide:{}:{}:{}",
                body.operation_id, body.choice, body.approve_bypass
            ),
        )?;
        self.entered.notify_one();
        let gate = self.gate.borrow().clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        self.completed
            .borrow_mut()
            .push(format!("decide:{}", body.operation_id));
        Ok(run(&body.run_id))
    }

    async fn add_item(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowItemRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        self.record(request, format!("item:{}", body.key))?;
        Ok(run(&body.run_id))
    }

    async fn add_operation(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowAddOperationRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        self.record(request, format!("operation:{}", body.action_id))?;
        Ok(run(&body.run_id))
    }

    async fn stop(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        self.record(request, format!("stop:{}", body.run_id))?;
        Ok(run(&body.run_id))
    }

    async fn retry(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRetryRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        self.record(
            request,
            format!("retry:{}:{}", body.operation_id, body.attempt),
        )?;
        Ok(run(&body.run_id))
    }

    async fn abandon(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowAbandonRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        self.record(
            request,
            format!(
                "abandon:{}:{}",
                body.operation_id,
                body.journal_version.get()
            ),
        )?;
        Ok(run(&body.run_id))
    }

    async fn delete_run(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDeleteRunRequest>,
    ) -> ExecutorResult<()> {
        let body = intent.body;
        self.record(
            request,
            format!(
                "delete_run:{}:{}",
                body.run_id,
                json!(body.expected_child_chat_ids)
            ),
        )
    }

    async fn delete_definition(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDeleteDefinitionRequest>,
    ) -> ExecutorResult<()> {
        self.record(
            request,
            format!(
                "delete_definition:{}:{}:{}",
                intent.body.definition_id, intent.body.expected_head, intent.body.request_id
            ),
        )
    }

    async fn archive(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        self.record(request, format!("archive:{}", body.run_id))?;
        Ok(run(&body.run_id))
    }

    async fn rename_run(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRenameRunRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        self.intents
            .borrow_mut()
            .push((intent.digest.clone(), intent.data_digest.clone()));
        let body = intent.body;
        self.record(request, format!("rename_run:{}:{}", body.run_id, body.name))?;
        Ok(WorkflowRun {
            name: body.name,
            ..run(&body.run_id)
        })
    }

    async fn budget_preview(
        &self,
        request: &WorkflowRequest,
        body: WorkflowBudgetPreviewRequest,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        self.record(request, format!("budget-preview:{}", body.run_id))?;
        Err(invalid_query("budget preview is not part of this fake"))
    }

    async fn extend_budget(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowExtendBudgetRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let body = intent.body;
        self.record(
            request,
            format!("extend-budget:{}:{}", body.run_id, body.budget.max_launches),
        )?;
        Ok(run(&body.run_id))
    }
}

fn peer() -> SocketAddr {
    ([127, 0, 0, 1], 1).into()
}

fn browser() -> HttpRouteContext {
    HttpRouteContext::new(Some(ServerPrincipal::Local), peer())
}

async fn call(
    routes: &RouteMap<Route>,
    method: Method,
    path_and_query: &str,
    body: Option<&str>,
    context: HttpRouteContext,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path_and_query}")).unwrap();
    let request = Request::builder()
        .method(&method)
        .uri(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body.unwrap_or("").to_owned().into()),
            Default::default(),
        ))
        .unwrap();
    let route = &routes[url.path()][&method];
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

const VALIDATE: &str = r#"{"draftRevision":3,"bundle":{"semanticsVersion":"garcon-workflows/5 monty-1.7.0","entry":"main.py","files":{"main.py":"async def run(wf, inputs):\n    return 1\nworkflow(name='Example', run=run)"}}}"#;

#[tokio::test]
async fn validates_and_simulates_for_a_browser_principal() {
    let recorder = Rc::new(Recorder::default());
    let routes = create_workflow_authoring_routes(recorder.clone());
    let (status, body) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/validate",
        Some(VALIDATE),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"draftRevision": 3, "bundleDigest": "digest-of-main.py", "diagnostics": []})
    );
    let simulate = json!({
        "draftRevision": 4,
        "bundle": {"semanticsVersion":"garcon-workflows/5 monty-1.7.0","entry": "main.py", "files": {"main.py": "async def run(wf, inputs):\n    return 1\nworkflow(name='Example', run=run)"}},
        "inputs": {"topic": "synthetic"},
        "scenario": [
            {"branchPath": [], "actionId": "write", "occurrence": 1,
             "observation": {"agent": {"text": "draft"}}},
            {"branchPath": [], "actionId": "review", "occurrence": 1,
             "observation": {"decision": {"choice": "approved", "fields": {}}}}
        ],
        "limits": {"maxOperations": 10}
    });
    let (status, body) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/simulate",
        Some(&simulate.to_string()),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["kind"], "simulation");
    assert_eq!(body["status"], "awaiting-fixture");
    assert_eq!(
        *recorder.calls.borrow(),
        ["validate:3", "simulate:agent=draft,decision=approved"]
    );
    assert_eq!(
        *recorder.principals.borrow(),
        [
            WorkflowPrincipal::LocalBrowser,
            WorkflowPrincipal::LocalBrowser
        ]
    );
}

#[tokio::test]
async fn passes_the_authenticated_account_as_the_principal() {
    let recorder = Rc::new(Recorder::default());
    let routes = create_workflow_authoring_routes(recorder.clone());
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
    let (status, _) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/validate",
        Some(VALIDATE),
        context,
    )
    .await;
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
async fn refuses_every_route_to_the_private_cli_and_delegated_executors() {
    let recorder = Rc::new(Recorder::default());
    let authoring = create_workflow_authoring_routes(recorder.clone());
    let runs = run_routes(recorder.clone());
    let contexts = || {
        [
            HttpRouteContext::private_cli(None),
            HttpRouteContext::delegated("executor-a".into(), || Ok(())),
            HttpRouteContext::new(None, peer()),
        ]
    };
    for routes in [&authoring, &runs] {
        for (path, methods) in routes {
            for method in methods.keys() {
                for context in contexts() {
                    let (status, body) =
                        call(routes, method.clone(), path, Some(VALIDATE), context).await;
                    assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
                    assert_eq!(body["errorCode"], "WORKFLOW_BROWSER_REQUIRED");
                }
            }
        }
    }
    assert!(recorder.calls.borrow().is_empty());
}

#[tokio::test]
async fn refuses_malformed_bodies_before_reaching_the_service() {
    let recorder = Rc::new(Recorder::default());
    let authoring = create_workflow_authoring_routes(recorder.clone());
    let runs = run_routes(recorder.clone());
    for (routes, path, body) in [
        (
            &authoring,
            "/api/v1/workflows/validate",
            r#"{"draftRevision":3,"bundle":{"entry":"main.py","files":{"main.py":"value = 1"}}}"#,
        ),
        (
            &authoring,
            "/api/v1/workflows/validate",
            r#"{"draftRevision":3,"bundle":{"semanticsVersion":"unknown","entry":"main.py","files":{"main.py":"value = 1"}}}"#,
        ),
        (&authoring, "/api/v1/workflows/validate", "{}"),
        (
            &authoring,
            "/api/v1/workflows/validate",
            r#"{"draftRevision":"3","bundle":{"semanticsVersion":"garcon-workflows/5 monty-1.7.0","entry":"a","files":{}}}"#,
        ),
        (
            &authoring,
            "/api/v1/workflows/validate",
            r#"{"draftRevision":3,"bundle":{"semanticsVersion":"garcon-workflows/5 monty-1.7.0","entry":"a","files":{}},"extra":1}"#,
        ),
        (
            &authoring,
            "/api/v1/workflows/simulate",
            r#"{"draftRevision":3,"bundle":{"semanticsVersion":"garcon-workflows/5 monty-1.7.0","entry":"a","files":{}},"inputs":{},"scenario":[{"branchPath":[],"actionId":"a","occurrence":1,"observation":{"agent":{"text":"x"},"shell":{}}}],"limits":{"maxOperations":1}}"#,
        ),
        (
            &runs,
            "/api/v1/workflows/runs/abandon",
            r#"{"requestId":"r","runId":"run-a","operationId":"o","attempt":1,"journalVersion":2,"confirm":false}"#,
        ),
        (&runs, "/api/v1/workflows/runs/stop", r#"{"runId":"run-a"}"#),
    ] {
        let (status, reply) = call(routes, Method::POST, path, Some(body), browser()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}");
        assert_eq!(reply["errorCode"], "WORKFLOW_VALIDATION_FAILED", "{path}");
    }
    for (routes, path) in [
        (&authoring, "/api/v1/workflows/simulate"),
        (&runs, "/api/v1/workflows/runs/decide"),
    ] {
        let (status, _) = call(routes, Method::POST, path, Some("{"), browser()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    assert!(recorder.calls.borrow().is_empty());
}

#[tokio::test]
async fn unavailable_live_routes_keep_browser_validation_and_shutdown_precedence() {
    let routes = create_workflow_run_routes(None, Rc::new(JsonCodec::new()));
    let stop = "/api/v1/workflows/runs/stop";
    let stop_body = r#"{"requestId":"stop-a","runId":"run-a"}"#;
    let (status, reply) = call(
        &routes,
        Method::POST,
        stop,
        Some("{"),
        HttpRouteContext::private_cli(None),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(reply["errorCode"], "WORKFLOW_BROWSER_REQUIRED");

    for (method, path, body) in [
        (Method::GET, "/api/v1/workflows/definitions?cursor=", None),
        (Method::GET, "/api/v1/workflows/definitions/detail", None),
        (Method::GET, "/api/v1/workflows/bundles", None),
        (Method::GET, "/api/v1/workflows/runs?origin=synthetic", None),
        (Method::GET, "/api/v1/workflows/runs/detail", None),
        (Method::POST, "/api/v1/workflows/preview", Some("{}")),
        (
            Method::POST,
            "/api/v1/workflows/runs/budget-preview",
            Some("{}"),
        ),
        (Method::POST, stop, Some("{}")),
    ] {
        let (status, reply) = call(&routes, method, path, body, browser()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(reply["errorCode"], "WORKFLOW_VALIDATION_FAILED", "{path}");
    }

    for (method, path, body) in [
        (Method::GET, "/api/v1/workflows/runs", None),
        (Method::POST, stop, Some(stop_body)),
    ] {
        let (status, reply) = call(&routes, method, path, body, browser()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            reply,
            json!({
                "success": false,
                "error": "Workflow storage is unavailable. Restart the server or restore a valid database.",
                "errorCode": "WORKFLOW_STORAGE_UNAVAILABLE",
                "retryable": true,
            })
        );
    }

    let incompatible = create_workflow_run_routes_with_error(
        None,
        Rc::new(JsonCodec::new()),
        ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE,
    );
    for (method, path, body) in [
        (Method::GET, "/api/v1/workflows/runs", None),
        (Method::POST, stop, Some(stop_body)),
    ] {
        let (status, reply) = call(&incompatible, method, path, body, browser()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reply["errorCode"], "WORKFLOW_SCHEMA_INCOMPATIBLE");
        assert_eq!(reply["retryable"], false);
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("fresh development workspace")
        );
    }

    let fence = crate::http_route_types::WorkspaceWriteFence::default();
    fence.close();
    let (status, reply) = call(
        &routes,
        Method::POST,
        stop,
        Some(stop_body),
        browser().with_workspace_writes(Some(fence)),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply["errorCode"], "SERVER_SHUTTING_DOWN");
}

#[tokio::test]
async fn reports_a_cancelled_service_call_as_client_closed() {
    let recorder = Rc::new(Recorder::default());
    recorder.abort.set(true);
    let routes = create_workflow_authoring_routes(recorder.clone());
    let (status, body) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/validate",
        Some(VALIDATE),
        browser(),
    )
    .await;
    assert_eq!(status.as_u16(), 499);
    assert_eq!(body, Value::Null);
}

#[tokio::test]
async fn reads_queries_and_wraps_run_mutations() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    let (status, body) = call(
        &routes,
        Method::GET,
        "/api/v1/workflows/runs?archived=true&cursor=c1&origin=schedule",
        None,
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runs"][0]["journalVersion"], 1);
    assert_eq!(body["runs"][0]["origin"]["kind"], "manual");
    let (status, body) = call(
        &routes,
        Method::GET,
        "/api/v1/workflows/runs/detail?runId=run-b",
        None,
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["run"]["runId"], "run-b");
    assert_eq!(body["launchTarget"]["executorId"], "remote");
    assert_eq!(body["launchBudget"], json!({}));
    assert_eq!(body["budget"]["maxLaunches"], 4);
    for (path, query) in [
        ("/api/v1/workflows/runs/detail", ""),
        ("/api/v1/workflows/runs/detail", "?runId="),
        ("/api/v1/workflows/definitions/detail", "?id"),
        ("/api/v1/workflows/bundles", "?digest="),
        ("/api/v1/workflows/runs", "?archived=yes"),
        ("/api/v1/workflows/runs", "?origin=unknown"),
        ("/api/v1/workflows/definitions", "?cursor="),
    ] {
        let (status, body) = call(
            &routes,
            Method::GET,
            &format!("{path}{query}"),
            None,
            browser(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}{query}");
        assert_eq!(body["errorCode"], "WORKFLOW_VALIDATION_FAILED");
    }
    let (status, body) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/runs/decide",
        Some(
            r#"{"requestId":"r1","runId":"run-c","operationId":"op-1","choice":"approved","fields":{}}"#,
        ),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["run"]["runId"], "run-c");
    for (approval, expected) in [("true", StatusCode::OK), ("1", StatusCode::BAD_REQUEST)] {
        let (status, _) = call(
            &routes,
            Method::POST,
            "/api/v1/workflows/runs/decide",
            Some(&format!(r#"{{"requestId":"late","runId":"run-c","operationId":"op-2","choice":"","fields":{{}},"approveBypass":{approval},"bypassSettings":{{"providerRevision":7}}}}"#)),
            browser(),
        )
        .await;
        assert_eq!(status, expected);
    }
    let (status, _) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/runs/abandon",
        Some(
            r#"{"requestId":"r2","runId":"run-c","operationId":"op-1","attempt":1,"journalVersion":7,"confirm":true}"#,
        ),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        *recorder.calls.borrow(),
        [
            "runs:Some(\"c1\"):true:Some(Schedule)",
            "detail:run-b:None",
            "decide:op-1:approved:false",
            "decide:op-2::true",
            "abandon:op-1:7",
        ]
    );
}

#[test]
fn marks_only_durable_run_actions_as_workspace_mutations() {
    let routes = run_routes(Rc::new(Recorder::default()));
    let mut mutations = Vec::new();
    for (path, methods) in &routes {
        for (method, route) in methods {
            if route.metadata.workspace_mutation {
                mutations.push(format!("{method} {path}"));
            }
            assert!(route.metadata.no_store, "{method} {path}");
        }
    }
    assert_eq!(
        mutations,
        [
            "POST /api/v1/workflows/definitions/publish",
            "POST /api/v1/workflows/runs",
            "POST /api/v1/workflows/runs/decide",
            "POST /api/v1/workflows/runs/items",
            "POST /api/v1/workflows/runs/operations",
            "POST /api/v1/workflows/runs/stop",
            "POST /api/v1/workflows/runs/retry",
            "POST /api/v1/workflows/runs/abandon",
            "POST /api/v1/workflows/runs/delete",
            "POST /api/v1/workflows/definitions/delete",
            "POST /api/v1/workflows/runs/archive",
            "POST /api/v1/workflows/runs/rename",
            "POST /api/v1/workflows/runs/extend-budget",
        ]
    );
    let authoring = create_workflow_authoring_routes(Rc::new(Recorder::default()));
    assert_eq!(
        authoring.keys().map(String::as_str).collect::<Vec<_>>(),
        ["/api/v1/workflows/validate", "/api/v1/workflows/simulate"]
    );
    assert!(
        authoring
            .values()
            .flat_map(|methods| methods.values())
            .all(|route| !route.metadata.workspace_mutation)
    );
    assert!(authoring.keys().all(|path| !routes.contains_key(path)));
}

fn start_body(request_id: &str, inputs: Value) -> String {
    json!({
        "source":{"published":{"definitionId":"example","revision":1}},
        "target": {"executorId": "local", "projectPath": "/projects/synthetic", "agentId": "agent-a"},
        "inputs": inputs,
        "budget": {"maxLaunches": 2},
        "requestId": request_id,
        "previewDigest": "sha256:preview",
        "confirmBypass": false
    })
    .to_string()
}

#[tokio::test]
async fn live_start_requires_a_saved_revision_and_accepts_an_omitted_limit() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    let mut body: Value = garcon_js::json::from_str(&start_body("saved", json!({}))).unwrap();
    body["budget"] = json!({});
    let (status, _) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/runs",
        Some(&body.to_string()),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body["source"] = json!({"draft":{"bundle":{"semanticsVersion":"garcon-workflows/5 monty-1.7.0","entry":"main.py","files":{"main.py":"value = 1"}}}});
    let (status, _) = call(
        &routes,
        Method::POST,
        "/api/v1/workflows/runs",
        Some(&body.to_string()),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(recorder.intents.borrow().len(), 1);
}

#[tokio::test]
async fn digests_each_decoded_intent_and_its_data_consistently() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    for body in [
        start_body("start-1", json!({"topic": "synthetic", "count": 2})),
        r#"{"confirmBypass":false,"previewDigest":"sha256:preview","requestId":"start-1","budget":{"maxLaunches":2},"inputs":{"count":2,"topic":"synthetic"},"target":{"agentId":"agent-a","projectPath":"/projects/synthetic","executorId":"local"},"source":{"published":{"definitionId":"example","revision":1}}}"#.to_owned(),
        start_body("start-1", json!({"topic": "different", "count": 2})),
        start_body("start-2", json!({"topic": "synthetic", "count": 2})),
    ] {
        let (status, _) = call(&routes, Method::POST, "/api/v1/workflows/runs", Some(&body), browser()).await;
        assert_eq!(status, StatusCode::OK);
    }
    let intents = recorder.intents.borrow();
    let [first, reordered, changed, renamed] = intents.as_slice() else {
        panic!("four starts");
    };
    assert_eq!(first, reordered);
    assert!(first.0.starts_with("sha256:"));
    assert!(
        first
            .1
            .as_deref()
            .is_some_and(|digest| digest.starts_with("sha256:"))
    );
    assert_ne!(changed.0, first.0);
    assert_ne!(changed.1, first.1);
    assert_ne!(renamed.0, first.0);
    assert_eq!(renamed.1, first.1);
}

struct IntentThreadProbe {
    data: WorkflowData,
    decoded_at: ThreadId,
    serialized_at: Cell<Option<ThreadId>>,
    digested_at: Cell<Option<ThreadId>>,
}

impl<'de> Deserialize<'de> for IntentThreadProbe {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            data: WorkflowData::deserialize(deserializer)?,
            decoded_at: current().id(),
            serialized_at: Cell::new(None),
            digested_at: Cell::new(None),
        })
    }
}

impl Serialize for IntentThreadProbe {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.serialized_at.set(Some(current().id()));
        self.data.serialize(serializer)
    }
}

impl BoundedPayload for IntentThreadProbe {
    fn digested(&self) -> Option<&WorkflowData> {
        self.digested_at.set(Some(current().id()));
        Some(&self.data)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn decodes_and_serializes_intent_off_the_route_thread() {
    let codec = Rc::new(JsonCodec::new());
    let route = browser_route({
        let codec = codec.clone();
        move |request, _, access, context| {
            let codec = codec.clone();
            async move {
                let route_thread = current().id();
                let transport = Transport {
                    codec: &codec,
                    access: &access,
                    context: &context,
                    limit: SMALL_COMMAND_BODY,
                };
                let intent = transport.intent::<IntentThreadProbe>(request).await?;
                assert_eq!(current().id(), route_thread);
                assert_ne!(
                    intent.body.decoded_at, route_thread,
                    "typed intent decoded on the route"
                );
                assert_eq!(
                    intent.body.serialized_at.get(),
                    Some(intent.body.decoded_at),
                    "canonical serialization did not run on the decode worker"
                );
                assert_eq!(
                    intent.body.digested_at.get(),
                    Some(intent.body.decoded_at),
                    "data digest input was not taken on the decode worker"
                );
                assert!(intent.data_digest.is_some());
                Ok(http::Response::new(None))
            }
        }
    });
    let url = Url::parse("http://localhost/test/intent").unwrap();
    let request = Request::post(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::new()),
            CancellationToken::new(),
        ))
        .unwrap();
    let reply = invoke_raw_route(&route, request, url, browser()).await;
    codec.close_and_join().await;
    assert_eq!(reply.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn refuses_oversized_workflow_payloads_before_the_service() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    let wide = "x".repeat(300 << 10);
    for (path, body) in [
        ("/api/v1/workflows/runs", start_body("start-1", json!({"topic": wide}))),
        (
            "/api/v1/workflows/preview",
            json!({
                "source":{"published":{"definitionId":"example","revision":1}},
                "target": {"executorId": "local", "projectPath": "/projects/synthetic", "agentId": "agent-a"},
                "inputs": {"topic": wide},
                "budget": {"maxLaunches": 2}
            })
            .to_string(),
        ),
        (
            "/api/v1/workflows/runs/decide",
            json!({"requestId": "r", "runId": "run-a", "operationId": "op", "choice": "c",
                   "fields": {"note": wide}})
            .to_string(),
        ),
        (
            "/api/v1/workflows/runs/items",
            json!({"requestId": "r", "runId": "run-a", "producerOperationId": "op",
                   "signalId": "s", "key": "k", "data": {"note": wide}})
            .to_string(),
        ),
        (
            "/api/v1/workflows/runs/operations",
            json!({"requestId": "r", "runId": "run-a", "causeOperationId": "op",
                   "actionId": "a", "data": {"note": wide}})
            .to_string(),
        ),
    ] {
        let (status, reply) = call(&routes, Method::POST, path, Some(&body), browser()).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        assert_eq!(reply["errorCode"], "WORKFLOW_REQUEST_TOO_LARGE", "{path}");
        assert_eq!(reply["retryable"], false, "{path}");
    }
    assert!(recorder.calls.borrow().is_empty());
}

mod transport;

#[tokio::test]
async fn large_branch_deletion_forwards_the_confirmed_membership_within_the_data_limit() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    let path = "/api/v1/workflows/runs/delete";
    let children: Vec<_> = (0..8192)
        .map(|index| (1_700_000_000_000_000_u64 + index).to_string())
        .collect();
    let body = json!({
        "runId": "1783725900000123",
        "requestId": "00000000-0000-4000-8000-000000000001",
        "expectedChildChatIds": children,
    })
    .to_string();
    assert!(body.len() > SMALL_COMMAND_BODY.bytes);
    let (status, reply) = call(&routes, Method::POST, path, Some(&body), browser()).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        *recorder.calls.borrow(),
        [format!("delete_run:1783725900000123:{}", json!(children))]
    );

    let oversized = " ".repeat(DATA_COMMAND_BODY.bytes + 1);
    let (status, reply) = call(&routes, Method::POST, path, Some(&oversized), browser()).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(reply["errorCode"], "WORKFLOW_REQUEST_TOO_LARGE");
    assert_eq!(recorder.calls.borrow().len(), 1);
}

#[tokio::test]
async fn deletion_requires_the_complete_owned_set() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    let path = "/api/v1/workflows/runs/delete";
    for body in [
        r#"{"runId":"1783725900000123","requestId":"delete"}"#,
        r#"{"runId":"1783725900000123","requestId":"delete","expectedChildChatIds":null}"#,
        r#"{"runId":"1783725900000123","requestId":"delete","deleteChildChats":true}"#,
        r#"{"runId":"1783725900000123","requestId":"delete","deleteChildChats":false,"expectedChildChatIds":[]}"#,
        r#"{"runId":"1783725900000123","requestId":"delete","expectedChildChatIds":["bad"]}"#,
        r#"{"runId":"1783725900000123","requestId":"delete","expectedChildChatIds":["1700000000000001","1700000000000001"]}"#,
    ] {
        let (status, _) = call(&routes, Method::POST, path, Some(body), browser()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert!(recorder.calls.borrow().is_empty());
    for body in [
        r#"{"runId":"1783725900000123","requestId":"delete","expectedChildChatIds":[]}"#,
        r#"{"runId":"1783725900000123","requestId":"branch","expectedChildChatIds":["1700000000000001","1700000000000002"]}"#,
    ] {
        let (status, reply) = call(&routes, Method::POST, path, Some(body), browser()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(reply.is_null());
    }
    let path = "/api/v1/workflows/definitions/delete";
    for body in [
        r#"{"definitionId":"example"}"#,
        r#"{"definitionId":"example","expectedHead":2}"#,
        r#"{"definitionId":"example","requestId":"delete"}"#,
    ] {
        let (status, _) = call(&routes, Method::POST, path, Some(body), browser()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = call(
        &routes,
        Method::POST,
        path,
        Some(r#"{"definitionId":"example","expectedHead":2,"requestId":"delete"}"#),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        *recorder.calls.borrow(),
        [
            r#"delete_run:1783725900000123:[]"#,
            r#"delete_run:1783725900000123:["1700000000000001","1700000000000002"]"#,
            "delete_definition:example:2:delete"
        ]
    );
}

#[tokio::test]
async fn renames_a_run_for_a_browser_and_refuses_bad_bodies_and_non_browsers() {
    let recorder = Rc::new(Recorder::default());
    let routes = run_routes(recorder.clone());
    let path = "/api/v1/workflows/runs/rename";
    assert!(!routes.get(path).unwrap().contains_key(&Method::GET));

    let (status, reply) = call(
        &routes,
        Method::POST,
        path,
        Some(r#"{"requestId":"rename-1","runId":"run-r","name":"Renamed run"}"#),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["run"]["runId"], "run-r");
    assert_eq!(reply["run"]["name"], "Renamed run");
    assert!(reply.get("runId").is_none());
    assert_eq!(*recorder.calls.borrow(), ["rename_run:run-r:Renamed run"]);
    assert_eq!(
        *recorder.principals.borrow(),
        [WorkflowPrincipal::LocalBrowser]
    );
    {
        let intents = recorder.intents.borrow();
        assert!(intents[0].0.starts_with("sha256:"));
        assert_eq!(intents[0].1, None);
    }

    for body in [
        r#"{}"#.to_owned(),
        r#"{"runId":"run-r","name":"ok"}"#.to_owned(),
        r#"{"requestId":"r","name":"ok"}"#.to_owned(),
        r#"{"requestId":"r","runId":"run-r"}"#.to_owned(),
        r#"{"requestId":"r","runId":"run-r","name":"ok","title":"extra"}"#.to_owned(),
        r#"{"requestId":"r","runId":"run-r","name":""}"#.to_owned(),
        r#"{"requestId":"r","runId":"run-r","name":" \t "}"#.to_owned(),
        json!({"requestId":"r","runId":"run-r","name":"é".repeat(257)}).to_string(),
        json!({"requestId":"r","runId":"run-r","name":"x".repeat(513)}).to_string(),
        r#"{"requestId":"r","runId":"run-r","name":42}"#.to_owned(),
        r#"{"requestId":null,"runId":"run-r","name":"ok"}"#.to_owned(),
        r#"{"requestId":"r","runId":42,"name":"ok"}"#.to_owned(),
    ] {
        let (status, reply) = call(&routes, Method::POST, path, Some(&body), browser()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} {reply}");
        assert_eq!(reply["errorCode"], "WORKFLOW_VALIDATION_FAILED", "{body}");
    }
    let (status, reply) = call(&routes, Method::POST, path, Some("{"), browser()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
    assert_eq!(recorder.calls.borrow().len(), 1);

    for context in [
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated("executor-a".into(), || Ok(())),
        HttpRouteContext::new(None, peer()),
        HttpRouteContext::new(
            Some(ServerPrincipal::Executor {
                key: "executor-a".into(),
                executor_id: "executor-a".into(),
            }),
            peer(),
        ),
    ] {
        let (status, reply) = call(
            &routes,
            Method::POST,
            path,
            Some(r#"{"requestId":"r","runId":"run-r","name":"denied"}"#),
            context,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(reply["errorCode"], "WORKFLOW_BROWSER_REQUIRED");
    }
    assert_eq!(recorder.calls.borrow().len(), 1);
}
