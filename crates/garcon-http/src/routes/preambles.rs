use std::{collections::BTreeMap, error::Error, rc::Rc};

use garcon_contract::{
    js_safe_u64::JsSafeU64,
    preamble_data::{
        ClearPreambleDataRequest, DeletePreambleDataRequest, ReadPreambleDataRequest,
        SetPreambleDataRequest,
    },
    preambles::{PreambleErrorCode, PreambleUuid, PreamblesMutationResponse},
    request_json::RequestJson,
    script_library::{Library, MAX_LIBRARY_BYTES},
};
use garcon_stores::preambles::{
    errors::preamble_refusal,
    preview_library,
    service::PreambleService,
    store::{
        PreambleStore,
        data::{DataChange, parse_value},
    },
};
use http::{Method, StatusCode};
use http_body_util::{LengthLimitError, Limited};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
    route_error::RouteError,
};

pub fn create_preamble_routes(store: &Rc<PreambleStore>) -> RouteMap<Route> {
    let store = store.clone();
    let get = Route::shared(RouteMetadata::default(), move |_, _| {
        let store = store.clone();
        async move { Ok(json_response(StatusCode::OK, &store.snapshot())?) }
    });
    let preview = Route::new(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        |request, _, _| preview(request),
    );
    RouteMap::from([
        ("/api/v1/preambles".into(), [(Method::GET, get)].into()),
        (
            "/api/v1/preambles/preview".into(),
            [(Method::POST, preview)].into(),
        ),
    ])
}

const PREVIEW_BODY_MAX_BYTES: usize = 6 * MAX_LIBRARY_BYTES + 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreviewRequest {
    script: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewResponse<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a str>,
    groups: BTreeMap<&'a str, PreviewGroup<'a>>,
}

#[derive(Serialize)]
struct PreviewGroup<'a> {
    guidance: &'a str,
    signatures: &'a [String],
    exports: &'a [String],
}

impl<'a> From<&'a Library> for PreviewResponse<'a> {
    fn from(library: &'a Library) -> Self {
        Self {
            name: &library.name,
            description: library.description.as_deref(),
            version: library.version.as_deref(),
            groups: library
                .groups
                .iter()
                .map(|(id, group)| {
                    (
                        id.as_str(),
                        PreviewGroup {
                            guidance: &group.guidance,
                            signatures: &group.signatures,
                            exports: &group.exports,
                        },
                    )
                })
                .collect(),
        }
    }
}

async fn preview(request: HttpRequest) -> RouteResult {
    let code = PreambleErrorCode::VALIDATION_FAILED.as_str();
    let request = request.map(|body| Limited::new(body, PREVIEW_BODY_MAX_BYTES));
    let input: PreviewRequest = match read_json_request(request, code).await {
        Ok(input) => input,
        Err(error) if error.is::<LengthLimitError>() => {
            return RouteError::envelope(
                StatusCode::PAYLOAD_TOO_LARGE,
                code,
                "Preamble preview request too large",
                false,
            )
            .into_response();
        }
        Err(error) => return Err(error),
    };
    let library = match preview_library(&input.script) {
        Ok(library) => library,
        Err(error) => return route_failure(error.into()).into_response(),
    };
    Ok(json_response(
        StatusCode::OK,
        &PreviewResponse::from(&library),
    )?)
}

#[derive(Clone, Copy)]
enum DataAction {
    Read,
    Set,
    Delete,
    Clear,
}

fn data_route(service: &PreambleService, action: DataAction) -> Route {
    let store = service.store.clone();
    Route::new(Default::default(), move |request, _, _| {
        let store = store.clone();
        async move {
            let (id, change) = match data_request(request, action).await {
                Ok(request) => request,
                Err(error) => return error.into_response(),
            };
            match store.preamble_data(id, change).await {
                Ok(response) => Ok(json_response(StatusCode::OK, &response)?),
                Err(error) => route_failure(error.into()).into_response(),
            }
        }
    })
}

async fn data_request(
    request: HttpRequest,
    action: DataAction,
) -> Result<(String, DataChange), Box<RouteError>> {
    let code = PreambleErrorCode::VALIDATION_FAILED.as_str();
    Ok(match action {
        DataAction::Read => {
            let input: ReadPreambleDataRequest = read_json_request(request, code)
                .await
                .map_err(RouteError::from)?;
            (input.id.into_string(), DataChange::Read)
        }
        DataAction::Set => {
            let input: SetPreambleDataRequest = read_json_request(request, code)
                .await
                .map_err(RouteError::from)?;
            (
                input.id.into_string(),
                DataChange::Write {
                    key: input.key,
                    expected: input
                        .expected
                        .map(parse_value)
                        .transpose()
                        .map_err(|error| route_failure(error.into()))?,
                    value: Some(
                        parse_value(input.value).map_err(|error| route_failure(error.into()))?,
                    ),
                    chat_id: None,
                },
            )
        }
        DataAction::Delete => {
            let input: DeletePreambleDataRequest = read_json_request(request, code)
                .await
                .map_err(RouteError::from)?;
            (
                input.id.into_string(),
                DataChange::Write {
                    key: input.key,
                    expected: Some(
                        parse_value(input.expected).map_err(|error| route_failure(error.into()))?,
                    ),
                    value: None,
                    chat_id: None,
                },
            )
        }
        DataAction::Clear => {
            let input: ClearPreambleDataRequest = read_json_request(request, code)
                .await
                .map_err(RouteError::from)?;
            (
                input.id.into_string(),
                DataChange::Clear(input.expected_revision),
            )
        }
    })
}

pub fn create_preamble_mutation_routes(preambles: &Rc<PreambleService>) -> RouteMap<Route> {
    let route = |mutation| {
        let preambles = preambles.clone();
        Route::new(Default::default(), move |request, _, _| {
            let preambles = preambles.clone();
            async move {
                let request = PreambleRequest::read(mutation, request).await?;
                mutate(&preambles, request)
                    .await
                    .or_else(|error| route_failure(error).into_response())
            }
        })
        .workspace_mutation()
    };
    RouteMap::from([
        (
            "/api/v1/preambles/data".into(),
            [
                (Method::POST, data_route(preambles, DataAction::Read)),
                (
                    Method::PUT,
                    data_route(preambles, DataAction::Set).workspace_mutation(),
                ),
                (
                    Method::DELETE,
                    data_route(preambles, DataAction::Delete).workspace_mutation(),
                ),
            ]
            .into(),
        ),
        (
            "/api/v1/preambles/data/clear".into(),
            [(
                Method::POST,
                data_route(preambles, DataAction::Clear).workspace_mutation(),
            )]
            .into(),
        ),
        (
            "/api/v1/preambles".into(),
            [
                (Method::POST, route(Mutation::Create)),
                (Method::PUT, route(Mutation::Update)),
                (Method::DELETE, route(Mutation::Remove)),
            ]
            .into(),
        ),
        (
            "/api/v1/preambles/restore".into(),
            [(Method::POST, route(Mutation::Restore))].into(),
        ),
        (
            "/api/v1/preambles/reorder".into(),
            [(Method::PUT, route(Mutation::Reorder))].into(),
        ),
    ])
}

#[derive(Clone, Copy)]
enum Mutation {
    Create,
    Update,
    Remove,
    Restore,
    Reorder,
}

enum PreambleRequest {
    Create(CreatePreambleBody),
    Update(UpdatePreambleBody),
    Remove(RemovePreambleBody),
    Restore(RestorePreamblesBody),
    Reorder(ReorderPreamblesBody),
}

impl PreambleRequest {
    async fn read(mutation: Mutation, request: HttpRequest) -> Result<Self, Box<dyn Error>> {
        let code = PreambleErrorCode::VALIDATION_FAILED.as_str();
        Ok(match mutation {
            Mutation::Create => Self::Create(read_json_request(request, code).await?),
            Mutation::Update => Self::Update(read_json_request(request, code).await?),
            Mutation::Remove => Self::Remove(read_json_request(request, code).await?),
            Mutation::Restore => Self::Restore(read_json_request(request, code).await?),
            Mutation::Reorder => Self::Reorder(read_json_request(request, code).await?),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreatePreambleBody {
    expected_revision: JsSafeU64,
    preamble: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePreambleBody {
    expected_revision: JsSafeU64,
    id: PreambleUuid,
    preamble: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemovePreambleBody {
    expected_revision: JsSafeU64,
    id: PreambleUuid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestorePreamblesBody {
    expected_revision: JsSafeU64,
    ids: Vec<PreambleUuid>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReorderPreamblesBody {
    expected_revision: JsSafeU64,
    ordered_preamble_ids: Vec<PreambleUuid>,
}

async fn mutate(preambles: &Rc<PreambleService>, request: PreambleRequest) -> RouteResult {
    let (status, snapshot) = match request {
        PreambleRequest::Create(body) => (
            StatusCode::CREATED,
            preambles
                .create(body.expected_revision.get(), body.preamble.as_value())
                .await?,
        ),
        PreambleRequest::Update(body) => (
            StatusCode::OK,
            preambles
                .update(
                    body.expected_revision.get(),
                    &Value::String(body.id.into_string()),
                    body.preamble.as_value(),
                )
                .await?,
        ),
        PreambleRequest::Remove(body) => (
            StatusCode::OK,
            preambles
                .remove(
                    body.expected_revision.get(),
                    &Value::String(body.id.into_string()),
                )
                .await?,
        ),
        PreambleRequest::Restore(body) => {
            let ids = body
                .ids
                .into_iter()
                .map(|id| Value::String(id.into_string()))
                .collect();
            (
                StatusCode::OK,
                preambles
                    .restore(body.expected_revision.get(), &Value::Array(ids))
                    .await?,
            )
        }
        PreambleRequest::Reorder(body) => {
            let ids = body
                .ordered_preamble_ids
                .into_iter()
                .map(|id| Value::String(id.into_string()))
                .collect();
            (
                StatusCode::OK,
                preambles
                    .reorder(body.expected_revision.get(), &Value::Array(ids))
                    .await?,
            )
        }
    };
    Ok(json_response(
        status,
        &PreamblesMutationResponse {
            success: true,
            snapshot,
        },
    )?)
}

fn route_failure(error: Box<dyn Error>) -> RouteError {
    if let Some(refusal) = preamble_refusal(error.as_ref()) {
        return RouteError::refusal(refusal);
    }
    RouteError::reported(error)
}

#[cfg(test)]
mod tests;
