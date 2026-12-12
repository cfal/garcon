use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    http_error::{json_error, status_code},
};
use garcon_contract::{
    error_codes::ErrorCode,
    js_safe_u64::JsSafeU64,
    request_json::RequestJson,
    scheduled_prompt_render::{RenderScheduledPromptRequest, RenderScheduledPromptResponse},
    scheduled_prompts::{
        CreateScheduledPromptResponse, CreateWorkflowScheduleRequest, RemoveScheduledPromptRequest,
        ReorderScheduledPromptsRequest, SCHEDULED_PROMPT_VALIDATION_FAILED,
        ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
        SetScheduledPromptEnabledRequest, WorkflowScheduleConfig, render_scheduled_prompt,
    },
    template_tokens::{TemplateExpansionError, runtime_template_values},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::scheduled_prompts::scheduler::{
    ScheduledPromptCreationResult, ScheduledPromptScheduler, WorkflowScheduleApprover,
};
use garcon_js::Clock;
use garcon_stores::scheduled_prompts::store::ScheduledPromptDomainError;
use http::{Method, StatusCode};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_codec::{ByteLimit, decode_json_body, read_bounded_body},
    json_route::{json_response, read_json_request, unknown_error_response},
    listener::HttpRequest,
};

use super::{
    workflow_approval::TriggerAuthority,
    workflows::{WORKFLOW_BODIES, browser_route, request_too_large},
};

const WORKFLOW_SCHEDULE_BODY: ByteLimit = ByteLimit {
    bytes: 32 * 1024,
    exceeded: request_too_large,
};

async fn read_workflow_schedule<T: DeserializeOwned>(
    request: HttpRequest,
) -> Result<T, Box<dyn Error>> {
    let body = read_bounded_body(request, WORKFLOW_SCHEDULE_BODY, WORKFLOW_BODIES).await?;
    let raw: RequestJson = decode_json_body(&body, SCHEDULED_PROMPT_VALIDATION_FAILED)
        .map_err(|error| -> Box<dyn Error> { error })?;
    garcon_js::json::from_str(&garcon_js::json::stringify(raw.as_value())).map_err(|_| {
        DomainError::new(
            ErrorCode::WORKFLOW_VALIDATION_FAILED,
            "Invalid workflow schedule request.",
            400,
            false,
        )
        .into()
    })
}

fn scheduled_prompt_error(error: &(dyn Error + 'static)) -> RouteResult {
    if let Some(error) = error.downcast_ref::<ScheduledPromptDomainError>() {
        Ok(json_error(
            &error.message,
            status_code(error.status),
            Some(&error.code),
            Some(error.retryable),
            None,
        )
        .map(Some))
    } else {
        unknown_error_response(error)
    }
}

fn render_prompt(input: RenderScheduledPromptRequest, clock: &dyn Clock) -> RouteResult {
    let values = runtime_template_values(&input.chat_id, clock.now_ms())?;
    let expanded_text = match render_scheduled_prompt(&input.prompt, &values) {
        Ok(text) => text,
        Err(TemplateExpansionError::TooLong(error)) => {
            return Ok(json_error(
                error.to_string(),
                StatusCode::BAD_REQUEST,
                Some(SCHEDULED_PROMPT_VALIDATION_FAILED),
                None,
                None,
            )
            .map(Some));
        }
        Err(error) => return Err(error.into()),
    };
    Ok(json_response(
        StatusCode::OK,
        &RenderScheduledPromptResponse {
            success: true,
            chat_id: input.chat_id,
            expanded_text,
        },
    )?)
}

pub fn create_scheduled_prompt_render_routes(clock: Rc<dyn Clock>) -> RouteMap<Route> {
    let render = Route::new(Default::default(), move |request, _, _| {
        let clock = Rc::clone(&clock);
        async move {
            let input = read_json_request(request, SCHEDULED_PROMPT_VALIDATION_FAILED).await?;
            render_prompt(input, &*clock).or_else(|error| scheduled_prompt_error(error.as_ref()))
        }
    });
    RouteMap::from([(
        "/api/v1/scheduled-prompts/render".into(),
        [(Method::POST, render)].into(),
    )])
}

#[derive(Clone, Copy)]
enum ScheduledPromptRoute {
    Create,
    Update,
    Delete,
    Enable,
    Reorder,
    ScheduleIn,
}

pub fn create_scheduled_prompt_routes(
    scheduled_prompts: &Rc<ScheduledPromptScheduler>,
    authority: Option<TriggerAuthority>,
) -> RouteMap<Route> {
    let get = {
        let scheduler = Rc::clone(scheduled_prompts);
        Route::new(
            Default::default(),
            move |_, _, context: crate::http_route_types::HttpRouteContext| {
                let scheduler = Rc::clone(&scheduler);
                async move {
                    let reconciling = Rc::clone(&scheduler);
                    scheduler
                        .spawn_tracked(async move {
                            match reconciling
                                .snapshot_after_reconciliation_checked(|| {
                                    Ok(context.assert_current()?)
                                })
                                .await
                            {
                                Ok(snapshot) => Ok(json_response(StatusCode::OK, &snapshot)?),
                                Err(error) => scheduled_prompt_error(error.as_ref()),
                            }
                        })
                        .await?
                }
            },
        )
        .workspace_mutation()
    };
    let base = "/api/v1/scheduled-prompts";
    let mut routes = RouteMap::from([(base.into(), [(Method::GET, get)].into())]);
    for (path, method, action) in [
        (base, Method::POST, ScheduledPromptRoute::Create),
        (base, Method::PUT, ScheduledPromptRoute::Update),
        (base, Method::DELETE, ScheduledPromptRoute::Delete),
        (
            "/api/v1/scheduled-prompts/enabled",
            Method::PUT,
            ScheduledPromptRoute::Enable,
        ),
        (
            "/api/v1/scheduled-prompts/reorder",
            Method::PUT,
            ScheduledPromptRoute::Reorder,
        ),
        (
            "/api/v1/scheduled-prompts/in",
            Method::POST,
            ScheduledPromptRoute::ScheduleIn,
        ),
    ] {
        let scheduler = Rc::clone(scheduled_prompts);
        let authority = authority.clone();
        let route = Route::new(
            Default::default(),
            move |request: HttpRequest, _, context: crate::http_route_types::HttpRouteContext| {
                let scheduler = Rc::clone(&scheduler);
                let authority = authority.clone();
                async move {
                    let browser_signal = context
                        .browser_principal()
                        .map(|_| request.body().cancellation().clone());
                    let request = ScheduledPromptRequest::read(action, request).await?;
                    let writing = Rc::clone(&scheduler);
                    scheduler
                        .spawn_tracked(async move {
                            mutate(
                                &writing,
                                request,
                                browser_signal.as_ref(),
                                &context,
                                authority.as_ref(),
                            )
                            .await
                            .or_else(|error| scheduled_prompt_error(error.as_ref()))
                        })
                        .await?
                }
            },
        )
        .workspace_mutation();
        routes.entry(path.into()).or_default().insert(method, route);
    }
    let Some(authority) = authority else {
        return routes;
    };
    let preview = {
        let scheduler = Rc::clone(scheduled_prompts);
        let authority = authority.clone();
        browser_route(move |request, _, access, context| {
            let scheduler = Rc::clone(&scheduler);
            let authority = authority.clone();
            async move {
                context.assert_current()?;
                authority.capture(context.browser_principal())?;
                let config: WorkflowScheduleConfig = read_workflow_schedule(request).await?;
                let preview = match scheduler
                    .preview_workflow_schedule(config, access.signal())
                    .await
                {
                    Ok(preview) => preview,
                    Err(error) => return scheduled_prompt_error(error.as_ref()),
                };
                Ok(json_response(StatusCode::OK, &preview)?)
            }
        })
    };
    let create = {
        let scheduler = Rc::clone(scheduled_prompts);
        browser_route(move |request, _, access, context| {
            let scheduler = Rc::clone(&scheduler);
            let authority = authority.clone();
            async move {
                context.assert_current()?;
                let captured = authority.capture(context.browser_principal())?;
                let request: CreateWorkflowScheduleRequest =
                    read_workflow_schedule(request).await?;
                let approver = WorkflowScheduleApprover {
                    actor: captured.actor,
                    username: captured.username,
                    credential_revision: captured.credential_revision,
                };
                let signal = access.signal().clone();
                let writing = Rc::clone(&scheduler);
                scheduler
                    .spawn_tracked(async move {
                        match writing
                            .create_workflow_schedule_checked(request, approver, &signal, || {
                                context.assert_current()?;
                                authority.capture(context.browser_principal())?;
                                Ok(())
                            })
                            .await
                        {
                            Ok(result) => created(result),
                            Err(error) => scheduled_prompt_error(error.as_ref()),
                        }
                    })
                    .await?
            }
        })
        .workspace_mutation()
    };
    routes.insert(
        format!("{base}/workflows/preview"),
        [(Method::POST, preview)].into(),
    );
    routes.insert(format!("{base}/workflows"), [(Method::POST, create)].into());
    routes
}

enum ScheduledPromptRequest {
    Create(CreateBody),
    Update(UpdateBody),
    Delete(DeleteBody),
    Enable(EnableBody),
    Reorder(ReorderBody),
    ScheduleIn(ScheduleInBody),
}

impl ScheduledPromptRequest {
    async fn read(
        action: ScheduledPromptRoute,
        request: HttpRequest,
    ) -> Result<Self, Box<dyn Error>> {
        let code = SCHEDULED_PROMPT_VALIDATION_FAILED;
        Ok(match action {
            ScheduledPromptRoute::Create => Self::Create(read_json_request(request, code).await?),
            ScheduledPromptRoute::Update => Self::Update(read_json_request(request, code).await?),
            ScheduledPromptRoute::Delete => Self::Delete(read_json_request(request, code).await?),
            ScheduledPromptRoute::Enable => Self::Enable(read_json_request(request, code).await?),
            ScheduledPromptRoute::Reorder => Self::Reorder(read_json_request(request, code).await?),
            ScheduledPromptRoute::ScheduleIn => {
                Self::ScheduleIn(read_json_request(request, code).await?)
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    expected_revision: JsSafeU64,
    scheduled_prompt: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateBody {
    expected_revision: JsSafeU64,
    id: NonEmptyTrimmedString,
    scheduled_prompt: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteBody {
    expected_revision: JsSafeU64,
    id: NonEmptyTrimmedString,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnableBody {
    expected_revision: JsSafeU64,
    id: NonEmptyTrimmedString,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReorderBody {
    expected_revision: JsSafeU64,
    ordered_prompt_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleInBody {
    #[serde(default)]
    chat_id: Option<RequestJson>,
    #[serde(default)]
    duration: Option<RequestJson>,
    #[serde(default)]
    prompt: Option<RequestJson>,
    #[serde(default, deserialize_with = "present_or_null")]
    expected_selection: Option<Option<RequestJson>>,
}

fn present_or_null<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<RequestJson>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

impl ScheduleInBody {
    fn into_value(self) -> Value {
        let fields = [
            ("chatId", self.chat_id.map(RequestJson::into_value)),
            ("duration", self.duration.map(RequestJson::into_value)),
            ("prompt", self.prompt.map(RequestJson::into_value)),
            (
                "expectedSelection",
                self.expected_selection
                    .map(|selection| selection.map_or(Value::Null, RequestJson::into_value)),
            ),
        ];
        Value::Object(
            fields
                .into_iter()
                .filter_map(|(name, value)| Some((name.to_owned(), value?)))
                .collect::<Map<_, _>>(),
        )
    }
}

async fn mutate(
    scheduler: &Rc<ScheduledPromptScheduler>,
    request: ScheduledPromptRequest,
    browser_signal: Option<&CancellationToken>,
    context: &crate::http_route_types::HttpRouteContext,
    authority: Option<&TriggerAuthority>,
) -> RouteResult {
    let check = || Ok(context.assert_current()?);
    let snapshot = match request {
        ScheduledPromptRequest::Create(body) => {
            return created(
                scheduler
                    .create_checked(
                        body.expected_revision.get(),
                        body.scheduled_prompt.as_value(),
                        check,
                    )
                    .await?,
            );
        }
        ScheduledPromptRequest::ScheduleIn(body) => {
            return created(scheduler.schedule_in(&body.into_value(), None).await?);
        }
        ScheduledPromptRequest::Update(body) => {
            scheduler
                .update_checked(
                    body.id.as_str(),
                    body.expected_revision.get(),
                    body.scheduled_prompt.as_value(),
                    check,
                )
                .await?
        }
        ScheduledPromptRequest::Enable(body) => {
            let request = SetScheduledPromptEnabledRequest {
                expected_revision: body.expected_revision.get(),
                id: body.id.into_string(),
                enabled: body.enabled,
            };
            match browser_signal {
                Some(signal) => {
                    let acquire =
                        request.enabled && scheduler.is_published_workflow_schedule(&request.id);
                    scheduler
                        .set_enabled_from_browser_checked(request, signal, || {
                            check()?;
                            if acquire {
                                let authority = authority
                                    .ok_or_else(garcon_stores::auth::service::invalid_principal)?;
                                authority.capture(context.browser_principal())?;
                            }
                            Ok(())
                        })
                        .await?
                }
                None => scheduler.set_enabled_checked(request, check).await?,
            }
        }
        ScheduledPromptRequest::Delete(body) => {
            scheduler
                .remove_checked(
                    RemoveScheduledPromptRequest {
                        expected_revision: body.expected_revision.get(),
                        id: body.id.into_string(),
                    },
                    check,
                )
                .await?
        }
        ScheduledPromptRequest::Reorder(body) => {
            scheduler
                .reorder(ReorderScheduledPromptsRequest {
                    expected_revision: body.expected_revision.get(),
                    ordered_prompt_ids: body.ordered_prompt_ids,
                })
                .await?
        }
    };
    mutation_response(snapshot)
}

fn created(result: ScheduledPromptCreationResult) -> RouteResult {
    Ok(json_response(
        StatusCode::CREATED,
        &CreateScheduledPromptResponse {
            success: true,
            scheduled_prompt: result.scheduled_prompt,
            snapshot: result.snapshot,
        },
    )?)
}

fn mutation_response(snapshot: ScheduledPromptsSnapshot) -> RouteResult {
    Ok(json_response(
        StatusCode::OK,
        &ScheduledPromptsMutationResponse {
            success: true,
            snapshot,
        },
    )?)
}

#[cfg(test)]
mod tests {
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
    use garcon_stores::scheduled_prompts::store::ScheduledPromptStore;
    use http::{Request, Response};
    use serde_json::json;
    use tokio::{sync::Notify, task::LocalSet};
    use tokio_util::sync::CancellationToken;

    use crate::{
        http_request::request_url,
        http_route_types::{
            FileRouteResult, HttpRouteContext, RouteBody, RouteFuture, ServerPrincipal,
        },
        listener::RequestBody,
    };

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
                .args(["--exact", "routes::scheduled_prompts::tests::renders_local_date_in_the_configured_timezone"])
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
            json!({"chatId": "1000000000000001", "prompt": "{{chat_id}}".repeat(2500)}),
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
        fn execution_policy(
            &self,
            _: &str,
            _: Option<&str>,
        ) -> ExecutorResult<AgentExecutionPolicy> {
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
            .body(RequestBody::buffered(bytes, CancellationToken::new()))
            .unwrap();
        let url = request_url(&request).unwrap();
        json_body(
            crate::http_route::invoke_raw_route(&routes[path][&method], request, url, context)
                .await
                .unwrap(),
        )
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
                semantics_version: "v1".into(),
                actions: vec![],
                fork_pairs: vec![],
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
                owner_key: "synthetic-owner".into(), username: "synthetic-user".into(), credential_revision: 7,
                password_hash: "synthetic".into(), created_at: None,
            };
            let session = garcon_stores::auth::sessions::AuthBrowserSession {
                owner_key: saved.owner_key.clone(), session_id: "c".repeat(64), expires_at_ms: u64::MAX,
            };
            let snapshot = f.auth.snapshot().await.unwrap();
            f.auth.register(&snapshot, || Ok((saved.clone(), session.clone(), ()))).await.unwrap();
            let account = || HttpRouteContext::new(Some(ServerPrincipal::Authenticated {
                owner_key: saved.owner_key.clone(), username: saved.username.clone(),
                expires_at_ms: session.expires_at_ms, credential_revision: saved.credential_revision, session_id: session.session_id.clone(),
            }), "127.0.0.1:1".parse().unwrap());
            let preview_path = "/api/v1/scheduled-prompts/workflows/preview";
            let create_path = "/api/v1/scheduled-prompts/workflows";
            let config = json!({
                "definitionId":"synthetic-workflow", "revision":1,
                "target":{"executorId":"local","projectPath":"/synthetic","agentId":"synthetic"},
                "inputs":{"word":"test"}, "budget":{"maxLaunches":1},
                "schedule":{"type":"once","runAtUtc":FIRST}, "maxFirings":1,
            });
            for path in [preview_path, create_path] {
                let (status, _) = call_as(&f.routes, Method::POST, path, Some(&config), HttpRouteContext::private_cli(None)).await;
                assert_eq!(status, StatusCode::FORBIDDEN);
            }
            let mut oversized = config.clone();
            oversized["inputs"]["word"] = json!("x".repeat(WORKFLOW_SCHEDULE_BODY.bytes));
            let (status, _) = call_as(&f.routes, Method::POST, preview_path, Some(&oversized), account()).await;
            assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
            let (status, preview) = call_as(&f.routes, Method::POST, preview_path, Some(&config), account()).await;
            assert_eq!(status, StatusCode::OK, "{preview}");
            assert_eq!(f.store.revision(), 0);
            let request = json!({"config":config, "configDigest":preview["configDigest"], "expectedRevision":0});
            let mut forged = request.clone();
            forged["actor"] = json!("browser:local");
            let (status, _) = call_as(&f.routes, Method::POST, create_path, Some(&forged), account()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let (status, receipt) = call_as(&f.routes, Method::POST, create_path, Some(&request), account()).await;
            assert_eq!(status, StatusCode::CREATED, "{receipt}");
            let id = receipt["scheduledPrompt"]["id"].as_str().unwrap();
            assert_eq!(receipt["scheduledPrompt"]["target"]["remainingFirings"], 1);
            assert!(receipt["scheduledPrompt"]["target"].get("actor").is_none());
            let grant = f.store.workflow_grant(id).unwrap();
            assert_eq!(grant.actor, "account:synthetic-owner");
            assert_eq!(grant.username.as_deref(), Some("synthetic-user"));
            assert_eq!(grant.credential_revision, Some(7));
            let enable_path = "/api/v1/scheduled-prompts/enabled";
            let (status, _) = call(&f.routes, Method::PUT, enable_path, Some(&json!({"id": id, "enabled":false, "expectedRevision":1}))).await;
            assert_eq!(status, StatusCode::OK);
            let enable = json!({"id":id,"enabled":true,"expectedRevision":2});
            let (status, _) = call_as(&f.routes, Method::PUT, enable_path, Some(&enable), HttpRouteContext::private_cli(None)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let (status, _) = call_as(&f.routes, Method::PUT, enable_path, Some(&enable), account()).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(f.store.workflow_grant(id).unwrap().actor, grant.actor);
        }).await;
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
                .body(RequestBody::buffered(
                    Bytes::from(garcon_js::json::stringify(&body).into_bytes()),
                    CancellationToken::new(),
                ))
                .unwrap();
            let refused = ScheduledPromptRequest::read(ScheduledPromptRoute::ScheduleIn, request)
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

    fn create_request(
        routes: &RouteMap<Route>,
        body: &Value,
    ) -> RouteFuture<'static, FileRouteResult> {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/scheduled-prompts")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .body(RequestBody::buffered(
                Bytes::from(garcon_js::json::stringify(body).into_bytes()),
                CancellationToken::new(),
            ))
            .unwrap();
        let url = request_url(&request).unwrap();
        let handler = &routes["/api/v1/scheduled-prompts"][&Method::POST].handler;
        handler.clone()(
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
}
