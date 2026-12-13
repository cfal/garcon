use std::{error::Error, rc::Rc};

use garcon_base::http_error::{json_error, status_code};
use garcon_contract::{
    js_safe_u64::JsSafeU64,
    request_json::RequestJson,
    scheduled_prompt_render::{RenderScheduledPromptRequest, RenderScheduledPromptResponse},
    scheduled_prompts::{
        CreateScheduledPromptResponse, RemoveScheduledPromptRequest,
        ReorderScheduledPromptsRequest, SCHEDULED_PROMPT_VALIDATION_FAILED,
        ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
        SetScheduledPromptEnabledRequest, render_scheduled_prompt,
    },
    template_tokens::{TemplateExpansionError, runtime_template_values},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::scheduled_prompts::scheduler::{
    ScheduledPromptCreationResult, ScheduledPromptScheduler,
};
use garcon_js::Clock;
use garcon_stores::scheduled_prompts::store::ScheduledPromptDomainError;
use http::{Method, StatusCode};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
    route_error::RouteError,
};

fn route_failure(error: Box<dyn Error>) -> RouteError {
    match error.downcast::<ScheduledPromptDomainError>() {
        Ok(error) => {
            let error = *error;
            RouteError::envelope(
                status_code(error.status),
                error.code,
                error.message,
                error.retryable,
            )
        }
        Err(error) => RouteError::reported(error),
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
                let request = ScheduledPromptRequest::read(action, request).await?;
                let writing = Rc::clone(&scheduler);
                scheduler
                    .spawn_tracked(async move {
                        mutate(&writing, request)
                            .await
                            .or_else(|error| route_failure(error).into_response())
                    })
                    .await?
            }
        })
        .workspace_mutation();
        routes.entry(path.into()).or_default().insert(method, route);
    }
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
) -> RouteResult {
    let snapshot = match request {
        ScheduledPromptRequest::Create(body) => {
            return created(
                scheduler
                    .create(
                        body.expected_revision.get(),
                        body.scheduled_prompt.as_value(),
                    )
                    .await?,
            );
        }
        ScheduledPromptRequest::ScheduleIn(body) => {
            return created(scheduler.schedule_in(&body.into_value(), None).await?);
        }
        ScheduledPromptRequest::Update(body) => {
            scheduler
                .update(
                    body.id.as_str(),
                    body.expected_revision.get(),
                    body.scheduled_prompt.as_value(),
                )
                .await?
        }
        ScheduledPromptRequest::Enable(body) => {
            scheduler
                .set_enabled(SetScheduledPromptEnabledRequest {
                    expected_revision: body.expected_revision.get(),
                    id: body.id.into_string(),
                    enabled: body.enabled,
                })
                .await?
        }
        ScheduledPromptRequest::Delete(body) => {
            scheduler
                .remove(RemoveScheduledPromptRequest {
                    expected_revision: body.expected_revision.get(),
                    id: body.id.into_string(),
                })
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
mod tests;
