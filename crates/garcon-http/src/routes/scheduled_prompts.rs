//! Scheduled prompt routes.

use std::{error::Error, rc::Rc};

use garcon_base::{
    http_body::MalformedJsonError,
    http_error::{json_error, status_code},
};
use garcon_contract::{
    scheduled_prompt_render::{
        RenderScheduledPromptResponse, parse_render_scheduled_prompt_request,
    },
    scheduled_prompts::{
        CreateScheduledPromptResponse, RemoveScheduledPromptRequest,
        ReorderScheduledPromptsRequest, ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
        SetScheduledPromptEnabledRequest, render_scheduled_prompt,
    },
    template_tokens::{TemplateExpansionError, runtime_template_values},
};
use garcon_execution::scheduled_prompts::scheduler::{
    ScheduledPromptCreationResult, ScheduledPromptScheduler,
};
use garcon_js::{
    Clock, is_safe_integer,
    json::{as_number, is_truthy, parse_with_unpaired_surrogate_sources},
    trim,
};
use garcon_stores::scheduled_prompts::store::ScheduledPromptDomainError;
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body, read_json_body_with, unknown_error_response},
};

const VALIDATION_FAILED: &str = "SCHEDULED_PROMPT_VALIDATION_FAILED";

fn expected_revision(value: &Value) -> Option<u64> {
    as_number(value)
        .filter(|&number| is_safe_integer(number) && number >= 0.0)
        .map(|number| number as u64)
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

fn validation_failed(message: &'static str) -> RouteResult {
    Ok(route_error(
        message,
        StatusCode::BAD_REQUEST,
        Some(VALIDATION_FAILED),
        None,
    ))
}

fn render_prompt(body: &Value, clock: &dyn Clock) -> RouteResult {
    let Some(input) = parse_render_scheduled_prompt_request(body) else {
        return validation_failed("A valid chatId and prompt are required");
    };
    let values = runtime_template_values(&input.chat_id, clock.now_ms())?;
    let expanded_text = match render_scheduled_prompt(&input.prompt, &values) {
        Ok(text) => text,
        Err(TemplateExpansionError::TooLong(error)) => {
            return Ok(json_error(
                error.to_string(),
                StatusCode::BAD_REQUEST,
                Some(VALIDATION_FAILED),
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
            let body = read_json_body(request).await?;
            render_prompt(&body, &*clock).or_else(|error| scheduled_prompt_error(error.as_ref()))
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

fn parse_schedule_edit_body(text: &str) -> Result<(Value, Option<String>), MalformedJsonError> {
    if text.is_empty() {
        return Ok((Value::Object(Default::default()), None));
    }
    let (mut body, [name, title, prompt]) = parse_with_unpaired_surrogate_sources(
        text,
        [
            &["scheduledPrompt", "name"],
            &["scheduledPrompt", "target", "chatTitleTemplate"],
            &["scheduledPrompt", "prompt"],
        ],
    )
    .map_err(|_| MalformedJsonError)?;
    if name.is_some() {
        body["scheduledPrompt"]["name"] = Value::Bool(false);
    }
    if title.is_some() {
        body["scheduledPrompt"]["target"]["chatTitleTemplate"] = Value::Bool(false);
    }
    Ok((body, prompt.map(str::to_owned)))
}

fn parse_schedule_in_body(text: &str) -> Result<(Value, Option<String>), MalformedJsonError> {
    if text.is_empty() {
        return Ok((Value::Object(Default::default()), None));
    }
    let (body, [prompt]) = parse_with_unpaired_surrogate_sources(text, [&["prompt"]])
        .map_err(|_| MalformedJsonError)?;
    Ok((body, prompt.map(str::to_owned)))
}

pub fn create_scheduled_prompt_routes(
    scheduled_prompts: &Rc<ScheduledPromptScheduler>,
) -> RouteMap<Route> {
    let get = {
        let scheduler = Rc::clone(scheduled_prompts);
        Route::new(Default::default(), move |_, _, _| {
            let scheduler = Rc::clone(&scheduler);
            async move {
                let reconciling = Rc::clone(&scheduler);
                scheduler
                    .spawn_tracked(async move {
                        match reconciling.snapshot_after_reconciliation().await {
                            Ok(snapshot) => Ok(json_response(StatusCode::OK, &snapshot)?),
                            Err(error) => scheduled_prompt_error(error.as_ref()),
                        }
                    })
                    .await?
            }
        })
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
        let route = Route::new(Default::default(), move |request, _, _| {
            let scheduler = Rc::clone(&scheduler);
            async move {
                let (body, raw_prompt) = match action {
                    ScheduledPromptRoute::Create | ScheduledPromptRoute::Update => {
                        read_json_body_with(request, parse_schedule_edit_body).await?
                    }
                    ScheduledPromptRoute::ScheduleIn => {
                        read_json_body_with(request, parse_schedule_in_body).await?
                    }
                    _ => (read_json_body(request).await?, None),
                };
                // The original lets an admitted write settle after a client disconnects.
                let writing = Rc::clone(&scheduler);
                scheduler
                    .spawn_tracked(async move {
                        mutate(&writing, action, &body, raw_prompt)
                            .await
                            .or_else(|error| scheduled_prompt_error(error.as_ref()))
                    })
                    .await?
            }
        })
        .workspace_mutation();
        routes.entry(path.into()).or_default().insert(method, route);
    }
    routes
}

async fn mutate(
    scheduler: &Rc<ScheduledPromptScheduler>,
    action: ScheduledPromptRoute,
    body: &Value,
    raw_prompt: Option<String>,
) -> RouteResult {
    let revision = expected_revision(&body["expectedRevision"]);
    let id = body["id"].as_str().map(trim).filter(|id| !id.is_empty());
    let definition = &body["scheduledPrompt"];
    let snapshot = match action {
        ScheduledPromptRoute::Create => {
            let Some(revision) = revision.filter(|_| is_truthy(definition)) else {
                return validation_failed("expectedRevision and scheduledPrompt are required");
            };
            return created(
                scheduler
                    .create_with_raw_prompt(revision, definition, raw_prompt)
                    .await?,
            );
        }
        ScheduledPromptRoute::ScheduleIn => {
            if !body.is_object() && !body.is_array() {
                return validation_failed("chatId, duration, and prompt are required");
            }
            return created(
                scheduler
                    .schedule_in_with_raw_prompt(body, None, raw_prompt)
                    .await?,
            );
        }
        ScheduledPromptRoute::Update => {
            let (Some(revision), Some(id)) = (revision.filter(|_| is_truthy(definition)), id)
            else {
                return validation_failed("expectedRevision, id, and scheduledPrompt are required");
            };
            scheduler
                .update_with_raw_prompt(id, revision, definition, raw_prompt)
                .await?
        }
        ScheduledPromptRoute::Enable => {
            let (Some(expected_revision), Some(id), Some(enabled)) =
                (revision, id, body["enabled"].as_bool())
            else {
                return validation_failed("expectedRevision, id, and enabled are required");
            };
            scheduler
                .set_enabled(SetScheduledPromptEnabledRequest {
                    expected_revision,
                    id: id.into(),
                    enabled,
                })
                .await?
        }
        ScheduledPromptRoute::Delete => {
            let (Some(expected_revision), Some(id)) = (revision, id) else {
                return validation_failed("expectedRevision and id are required");
            };
            scheduler
                .remove(RemoveScheduledPromptRequest {
                    expected_revision,
                    id: id.into(),
                })
                .await?
        }
        ScheduledPromptRoute::Reorder => {
            let ids = body["orderedPromptIds"].as_array().and_then(|ids| {
                ids.iter()
                    .map(|value| value.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            });
            let (Some(expected_revision), Some(ordered_prompt_ids)) = (revision, ids) else {
                return validation_failed("expectedRevision and orderedPromptIds are required");
            };
            scheduler
                .reorder(ReorderScheduledPromptsRequest {
                    expected_revision,
                    ordered_prompt_ids,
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
            ScheduledPromptTarget,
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
        // The render routes take a clock and no scheduler, so no schedule can run here.
        let response = render_prompt(
            &json!({
                "chatId":"1000000000000001",
                "prompt":"  {{chat_id}} {{current_date}} \\{{chat_id}} {{unknown}}\n",
            }),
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
            &json!({
                "chatId":"1000000000000001",
                "prompt":"  {{chat_id}} {{current_date}} {{current_date_local}} \\{{chat_id}} {{unknown}}\n",
            }),
            &clock,
        ).unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.body().as_deref().unwrap(),
            br#"{"success":true,"chatId":"1000000000000001","expandedText":"  1000000000000001 2030-01-02 2030-01-01 {{chat_id}} {{unknown}}\n"}"#
        );
        assert_eq!(clock.1.get(), 1);
    }

    #[test]
    fn rejects_malformed_or_oversized_template_expansion_before_any_schedule_operation() {
        let clock = ManualClock::default();
        for (input, message) in [
            (Value::Null, "A valid chatId and prompt are required"),
            (
                json!({"chatId": "bad", "prompt": "text"}),
                "A valid chatId and prompt are required",
            ),
            (
                json!({"chatId": "1000000000000001", "prompt": "{{chat_id}}".repeat(2500)}),
                "Expanded template exceeds 32000 characters",
            ),
        ] {
            let response = render_prompt(&input, &clock).unwrap();
            let result: Value =
                garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(result["error"], message);
            assert_eq!(result["errorCode"], VALIDATION_FAILED);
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
            let scheduler = ScheduledPromptScheduler::new(ScheduledPromptSchedulerDependencies {
                store: store.clone(),
                run_log: ScheduledPromptRunLog::default(),
                dispatcher: Rc::new(ExistingChat),
                validation: Rc::new(ExistingChat),
                inspect_project: Rc::new(ExistingChat),
                cron: Rc::new(TokioCronRuntime(clock.clone())),
                clock: clock.clone(),
            });
            scheduler.start(clock.now_ms()).await.unwrap();
            let routes = create_scheduled_prompt_routes(&scheduler);
            Self {
                routes,
                store,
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

    #[test]
    fn schedule_edit_rejects_only_the_ill_formed_name_or_title() {
        use garcon_contract::scheduled_prompts::normalize_scheduled_prompt_definition_input;

        let edit = |name: &str, title: &str| {
            let text = format!(
                r#"{{"scheduledPrompt":{{
                    "schedule":{{"type":"once","runAtUtc":"{FIRST}"}},
                    "name":{name},
                    "target":{{"type":"new-chat","agentId":"synthetic","projectPath":"/synthetic",
                        "model":"synthetic","apiProviderId":null,"modelEndpointId":null,"modelProtocol":null,
                        "permissionMode":"default","thinkingMode":"none","agentSettingsById":{{}},
                        "preambleChoice":{{"mode":"defaults"}},"chatTitleTemplate":{title}}},
                    "prompt":"Continue the work"
                }},"unrelated":"\ud800"}}"#,
            );
            let (body, raw_prompt) = parse_schedule_edit_body(&text).unwrap();
            assert!(raw_prompt.is_none());
            normalize_scheduled_prompt_definition_input(&body["scheduledPrompt"])
        };
        for (name, title) in [
            (r#""Invalid name \ud800""#, r#""Title""#),
            (r#""Name""#, r#""Invalid title \udc00""#),
        ] {
            assert!(edit(name, title).is_none());
        }
        let accepted = edit(
            r#""overwritten \ud800","name":"Replacement \ufffd""#,
            r#""Title \ufffd""#,
        )
        .unwrap();
        assert_eq!(accepted.name.as_deref(), Some("Replacement \u{fffd}"));
        let ScheduledPromptTarget::NewChat(target) = accepted.target else {
            panic!("expected a new-chat target");
        };
        assert_eq!(
            target.chat_title_template.as_deref(),
            Some("Title \u{fffd}")
        );
    }

    #[test]
    fn scheduled_surrogate_source_is_retained_only_for_the_effective_prompt() {
        let (body, raw) = parse_schedule_edit_body(
            r#"{"scheduledPrompt":{"prompt":"before","pr\u006fmpt":"after \ud800"}}"#,
        )
        .unwrap();
        assert_eq!(body["scheduledPrompt"]["prompt"], "after \u{fffd}");
        assert_eq!(raw.as_deref(), Some(r#""after \ud800""#));
        assert_eq!(
            parse_schedule_in_body(r#"{"prompt":"after \ud800"}"#)
                .unwrap()
                .1
                .as_deref(),
            raw.as_deref()
        );
        assert!(
            parse_schedule_edit_body(
                r#"{"scheduledPrompt":{"prompt":"\ufffd"},"ignored":"\ud800"}"#
            )
            .unwrap()
            .1
            .is_none()
        );
    }

    // Sends a request the way the listener hands one to a route.
    async fn call(
        routes: &RouteMap<Route>,
        method: Method,
        path: &str,
        body: Option<&Value>,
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
        let handler = &routes[path][&method].handler;
        json_body(
            handler(
                request,
                url,
                HttpRouteContext::new(Some(ServerPrincipal::Local), "127.0.0.1:1".parse().unwrap()),
            )
            .await
            .unwrap(),
        )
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
            assert_eq!(invalid["errorCode"], VALIDATION_FAILED);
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
        })
        .await;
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

    // Builds a request the way the listener hands one to the route.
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
                    let routes = create_scheduled_prompt_routes(&scheduler);
                    // The create is admitted, then parks inside its project inspection.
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
