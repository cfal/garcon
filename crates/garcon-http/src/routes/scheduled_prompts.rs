use std::{error::Error, rc::Rc};

use garcon_contract::{
    error_codes::ErrorCode,
    js_safe_u64::JsSafeU64,
    request_json::RequestJson,
    scheduled_prompt_render::{RenderScheduledPromptRequest, RenderScheduledPromptResponse},
    scheduled_prompts::{
        CreateScheduledPromptResponse, CreateWorkflowScheduleRequest,
        PreviewWorkflowScheduleUpdateRequest, RemoveScheduledPromptRequest,
        ReorderScheduledPromptsRequest, SCHEDULED_PROMPT_VALIDATION_FAILED,
        ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
        SetScheduledPromptEnabledRequest, UpdateWorkflowScheduleRequest, WorkflowScheduleConfig,
        render_scheduled_prompt,
    },
    template_tokens::{TemplateExpansionError, runtime_template_values},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::scheduled_prompts::scheduler::{
    ScheduledPromptCreationResult, ScheduledPromptScheduler, WorkflowScheduleApprover,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::Clock;
use garcon_stores::scheduled_prompts::store::scheduled_prompt_refusal;
use http::{HeaderMap, HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_codec::{ByteLimit, decode_json_body, read_bounded_body},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
    route_error::RouteError,
    route_request::RouteRequest,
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

fn route_failure(error: Box<dyn Error>) -> RouteError {
    if let Some(refusal) = scheduled_prompt_refusal(error.as_ref()) {
        return RouteError::refusal(refusal);
    }
    RouteError::reported(error)
}

fn render_prompt(input: RenderScheduledPromptRequest, clock: &dyn Clock) -> RouteResult {
    let values = runtime_template_values(&input.chat_id, clock.now_ms())?;
    let expanded_text = match render_scheduled_prompt(&input.prompt, &values) {
        Ok(text) => text,
        Err(TemplateExpansionError::TooLong(error)) => {
            return RouteError::envelope(
                StatusCode::BAD_REQUEST,
                SCHEDULED_PROMPT_VALIDATION_FAILED,
                error.to_string(),
                false,
            )
            .into_response();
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

pub(crate) fn create_scheduled_prompt_render_routes(clock: Rc<dyn Clock>) -> RouteMap<Route> {
    let render = Route::new(Default::default(), move |request, _, _| {
        let clock = Rc::clone(&clock);
        async move {
            let input = read_json_request(request, SCHEDULED_PROMPT_VALIDATION_FAILED).await?;
            render_prompt(input, &*clock).or_else(|error| route_failure(error).into_response())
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

#[derive(Clone, Copy)]
enum BrowserScheduleRead {
    Summary,
    Details,
}

fn browser_schedule_read(
    scheduler: Rc<ScheduledPromptScheduler>,
    read: BrowserScheduleRead,
) -> Route {
    Route::new(
        RouteMetadata {
            no_store: true,
            response_headers: HeaderMap::from_iter([(
                CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            )]),
            ..Default::default()
        },
        move |_, _, context| {
            let scheduler = Rc::clone(&scheduler);
            async move {
                if context.browser_principal().is_none() {
                    return RouteError::envelope(
                        StatusCode::FORBIDDEN,
                        ErrorCode::CLI_ACCESS_DENIED.as_str(),
                        "This schedule view requires browser access.",
                        false,
                    )
                    .into_response();
                }
                let reading = Rc::clone(&scheduler);
                scheduler
                    .spawn_tracked(async move {
                        let check = || Ok(context.assert_current()?);
                        match read {
                            BrowserScheduleRead::Summary => reading
                                .summary_after_reconciliation_checked(check)
                                .await
                                .and_then(|view| Ok(json_response(StatusCode::OK, &view)?)),
                            BrowserScheduleRead::Details => reading
                                .details_after_reconciliation_checked(check)
                                .await
                                .and_then(|view| Ok(json_response(StatusCode::OK, &view)?)),
                        }
                        .or_else(|error| route_failure(error).into_response())
                    })
                    .await?
            }
        },
    )
    .workspace_mutation()
}

pub fn create_scheduled_prompt_routes(
    scheduled_prompts: &Rc<ScheduledPromptScheduler>,
    authority: Option<TriggerAuthority>,
) -> RouteMap<Route> {
    let get = {
        let scheduler = Rc::clone(scheduled_prompts);
        Route::shared(Default::default(), move |_, context| {
            let scheduler = Rc::clone(&scheduler);
            async move {
                let reconciling = Rc::clone(&scheduler);
                scheduler
                    .spawn_tracked(async move {
                        match reconciling
                            .snapshot_after_reconciliation_checked(|| Ok(context.assert_current()?))
                            .await
                        {
                            Ok(snapshot) => Ok(json_response(StatusCode::OK, &snapshot)?),
                            Err(error) => route_failure(error).into_response(),
                        }
                    })
                    .await?
            }
        })
        .workspace_mutation()
    };
    let base = "/api/v1/scheduled-prompts";
    let mut routes = RouteMap::from([(base.into(), [(Method::GET, get)].into())]);
    for (path, read) in [
        (
            "/api/v1/scheduled-prompts/summary",
            BrowserScheduleRead::Summary,
        ),
        (
            "/api/v1/scheduled-prompts/details",
            BrowserScheduleRead::Details,
        ),
    ] {
        let route = browser_schedule_read(Rc::clone(scheduled_prompts), read);
        routes.insert(path.into(), [(Method::GET, route)].into());
    }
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
        let route = Route::shared(Default::default(), move |mut request, context| {
            let scheduler = Rc::clone(&scheduler);
            let authority = authority.clone();
            async move {
                let browser_signal = context
                    .browser_principal()
                    .map(|_| request.cancellation().clone());
                let request = ScheduledPromptRequest::read(action, &mut request).await?;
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
                        .or_else(|error| route_failure(error).into_response())
                    })
                    .await?
            }
        })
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
                    Err(error) => return route_failure(error).into_response(),
                };
                Ok(json_response(StatusCode::OK, &preview)?)
            }
        })
    };
    let create = {
        let scheduler = Rc::clone(scheduled_prompts);
        let authority = authority.clone();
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
                            Err(error) => route_failure(error).into_response(),
                        }
                    })
                    .await?
            }
        })
        .workspace_mutation()
    };
    let update_preview = {
        let scheduler = Rc::clone(scheduled_prompts);
        let authority = authority.clone();
        browser_route(move |request, _, access, context| {
            let scheduler = Rc::clone(&scheduler);
            let authority = authority.clone();
            async move {
                context.assert_current()?;
                authority.capture(context.browser_principal())?;
                let request: PreviewWorkflowScheduleUpdateRequest =
                    read_workflow_schedule(request).await?;
                let preview = match scheduler
                    .preview_workflow_schedule_update(request, access.signal())
                    .await
                {
                    Ok(preview) => preview,
                    Err(error) => return route_failure(error).into_response(),
                };
                Ok(json_response(StatusCode::OK, &preview)?)
            }
        })
    };
    let update = {
        let scheduler = Rc::clone(scheduled_prompts);
        let authority = authority.clone();
        browser_route(move |request, _, access, context| {
            let scheduler = Rc::clone(&scheduler);
            let authority = authority.clone();
            async move {
                context.assert_current()?;
                let captured = authority.capture(context.browser_principal())?;
                let request: UpdateWorkflowScheduleRequest =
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
                            .update_workflow_schedule_checked(request, approver, &signal, || {
                                context.assert_current()?;
                                authority.capture(context.browser_principal())?;
                                Ok(())
                            })
                            .await
                        {
                            Ok(result) => updated(result),
                            Err(error) => route_failure(error).into_response(),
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
    routes.insert(
        format!("{base}/workflows/update-preview"),
        [(Method::POST, update_preview)].into(),
    );
    routes.insert(
        format!("{base}/workflows"),
        [(Method::POST, create), (Method::PUT, update)].into(),
    );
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
        request: &mut RouteRequest,
    ) -> Result<Self, Box<dyn Error>> {
        let code = SCHEDULED_PROMPT_VALIDATION_FAILED;
        Ok(match action {
            ScheduledPromptRoute::Create => Self::Create(request.read_json_request(code).await?),
            ScheduledPromptRoute::Update => Self::Update(request.read_json_request(code).await?),
            ScheduledPromptRoute::Delete => Self::Delete(request.read_json_request(code).await?),
            ScheduledPromptRoute::Enable => Self::Enable(request.read_json_request(code).await?),
            ScheduledPromptRoute::Reorder => Self::Reorder(request.read_json_request(code).await?),
            ScheduledPromptRoute::ScheduleIn => {
                Self::ScheduleIn(request.read_json_request(code).await?)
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
                        Some(body.expected_revision.get()),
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

fn workflow_schedule_response(
    status: StatusCode,
    result: ScheduledPromptCreationResult,
) -> RouteResult {
    Ok(json_response(
        status,
        &CreateScheduledPromptResponse {
            success: true,
            scheduled_prompt: result.scheduled_prompt,
            snapshot: result.snapshot,
        },
    )?)
}

fn created(result: ScheduledPromptCreationResult) -> RouteResult {
    workflow_schedule_response(StatusCode::CREATED, result)
}

fn updated(result: ScheduledPromptCreationResult) -> RouteResult {
    workflow_schedule_response(StatusCode::OK, result)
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
mod tests;
