//! Ports `server/controller/routes/scheduled-prompts.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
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
    json::{as_number, is_truthy},
    trim,
};
use garcon_stores::scheduled_prompts::store::ScheduledPromptDomainError;
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    listener::HttpRequest,
};

const VALIDATION_FAILED: &str = "SCHEDULED_PROMPT_VALIDATION_FAILED";

fn expected_revision(value: &Value) -> Option<u64> {
    as_number(value)
        .filter(|&number| is_safe_integer(number) && number >= 0.0)
        .map(|number| number as u64)
}

fn scheduled_prompt_error(error: &(dyn Error + 'static)) -> RouteResult {
    let response = if let Some(error) = error.downcast_ref::<ScheduledPromptDomainError>() {
        json_error(
            &error.message,
            f64::from(error.status),
            Some(&error.code),
            Some(error.retryable),
            None,
        )?
    } else {
        json_error_from_unknown(ErrorInput::Error(error), None, None, None)?
    };
    Ok(response.map(Some))
}

fn validation_failed(message: &'static str) -> RouteResult {
    Ok(route_error(message, 400.0, Some(VALIDATION_FAILED), None))
}

async fn read_body(request: HttpRequest) -> Result<Value, Box<dyn Error>> {
    match parse_json_body(request).await {
        Ok(body) => Ok(body),
        Err(JsonBodyError::Malformed(error)) => Err(error.into()),
        Err(JsonBodyError::Read(error)) => Err(error as Box<dyn Error>),
    }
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
                400.0,
                Some(VALIDATION_FAILED),
                None,
                None,
            )?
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
            let body = read_body(request).await?;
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
                let body = read_body(request).await?;
                // The original lets an admitted write settle after a client disconnects.
                let writing = Rc::clone(&scheduler);
                scheduler
                    .spawn_tracked(async move {
                        mutate(&writing, action, &body)
                            .await
                            .or_else(|error| scheduled_prompt_error(error.as_ref()))
                    })
                    .await?
            }
        });
        routes.entry(path.into()).or_default().insert(method, route);
    }
    routes
}

async fn mutate(
    scheduler: &Rc<ScheduledPromptScheduler>,
    action: ScheduledPromptRoute,
    body: &Value,
) -> RouteResult {
    let revision = expected_revision(&body["expectedRevision"]);
    let id = body["id"].as_str().map(trim).filter(|id| !id.is_empty());
    let definition = &body["scheduledPrompt"];
    let snapshot = match action {
        ScheduledPromptRoute::Create => {
            let Some(revision) = revision.filter(|_| is_truthy(definition)) else {
                return validation_failed("expectedRevision and scheduledPrompt are required");
            };
            return created(scheduler.create(revision, definition).await?);
        }
        ScheduledPromptRoute::ScheduleIn => {
            if !body.is_object() && !body.is_array() {
                return validation_failed("chatId, duration, and prompt are required");
            }
            return created(scheduler.schedule_in(body, None).await?);
        }
        ScheduledPromptRoute::Update => {
            let (Some(revision), Some(id)) = (revision.filter(|_| is_truthy(definition)), id)
            else {
                return validation_failed("expectedRevision, id, and scheduledPrompt are required");
            };
            scheduler.update(id, revision, definition).await?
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
    use std::time::Duration;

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

    #[test]
    fn renders_with_the_controller_clock_without_reconciling_schedules() {
        let clock = ManualClock::new(date_parse("2030-01-02T01:00:00.000Z").unwrap());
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
    }

    #[test]
    fn rejects_invalid_templates_and_rendered_expansion_over_the_limit() {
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

    fn reply_json(reply: &crate::http_route_types::RouteResponse) -> Value {
        garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn preserves_mutation_shells_and_revision_conflicts() {
        tokio::task::LocalSet::new()
            .run_until(async {
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    let root = tempfile::tempdir().unwrap();
                    let clock = Rc::new(ManualClock::new(
                        date_parse("2030-01-01T08:00:00.000Z").unwrap(),
                    ));
                    let store = Rc::new(ScheduledPromptStore::new(
                        root.path().to_str().unwrap(),
                        Default::default(),
                        clock.clone(),
                    ));
                    let scheduler =
                        ScheduledPromptScheduler::new(ScheduledPromptSchedulerDependencies {
                            store: store.clone(),
                            run_log: ScheduledPromptRunLog::default(),
                            dispatcher: Rc::new(ExistingChat),
                            validation: Rc::new(ExistingChat),
                            inspect_project: Rc::new(ExistingChat),
                            cron: Rc::new(TokioCronRuntime(clock.clone())),
                            clock: clock.clone(),
                        });
                    scheduler.start(clock.now_ms()).await.unwrap();
                    let created = mutate(
                        &scheduler,
                        ScheduledPromptRoute::ScheduleIn,
                        &json!({
                            "chatId":"123", "duration":"1h", "prompt":"Synthetic prompt"
                        }),
                    )
                    .await
                    .unwrap();
                    assert_eq!(created.status(), StatusCode::CREATED);
                    let created = reply_json(&created);
                    assert_eq!(created["snapshot"]["revision"], 1);
                    assert_eq!(created["scheduledPrompt"]["target"]["busyBehavior"], "skip");
                    assert_eq!(
                        created["scheduledPrompt"],
                        created["snapshot"]["prompts"][0]
                    );
                    let id = &created["scheduledPrompt"]["id"];
                    let invalid = mutate(
                        &scheduler,
                        ScheduledPromptRoute::Enable,
                        &json!({
                            "expectedRevision":1, "id":id, "enabled":"false"
                        }),
                    )
                    .await
                    .unwrap();
                    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
                    assert_eq!(
                        reply_json(&invalid)["error"],
                        "expectedRevision, id, and enabled are required"
                    );
                    let conflict = mutate(
                        &scheduler,
                        ScheduledPromptRoute::Enable,
                        &json!({
                            "expectedRevision":0, "id":id, "enabled":false
                        }),
                    )
                    .await
                    .or_else(|error| scheduled_prompt_error(error.as_ref()))
                    .unwrap();
                    assert_eq!(conflict.status(), StatusCode::CONFLICT);
                    assert_eq!(
                        reply_json(&conflict)["errorCode"],
                        "SCHEDULED_PROMPT_REVISION_CONFLICT"
                    );
                    assert_eq!(reply_json(&conflict)["retryable"], true);
                    assert_eq!(store.revision(), 1);
                    scheduler.stop();
                })
                .await
                .unwrap();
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
        let Route::Ported { handler, .. } = &routes["/api/v1/scheduled-prompts"][&Method::POST]
        else {
            panic!("create is mounted");
        };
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
