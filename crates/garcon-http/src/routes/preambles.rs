use std::{error::Error, rc::Rc};

use garcon_base::http_error::{json_error, status_code};
use garcon_contract::{
    js_safe_u64::JsSafeU64,
    preambles::{PreambleErrorCode, PreambleUuid, PreamblesMutationResponse},
    request_json::RequestJson,
};
use garcon_stores::preambles::{
    errors::PreambleDomainError, service::PreambleService, store::PreambleStore,
};
use http::{Method, StatusCode};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_request, unknown_error_response},
    listener::HttpRequest,
};

pub fn create_preamble_routes(store: &Rc<PreambleStore>) -> RouteMap<Route> {
    let store = store.clone();
    let get = Route::new(RouteMetadata::default(), move |_, _, _| {
        let store = store.clone();
        async move { Ok(json_response(StatusCode::OK, &store.snapshot())?) }
    });
    RouteMap::from([("/api/v1/preambles".into(), [(Method::GET, get)].into())])
}

pub fn create_preamble_mutation_routes(preambles: &Rc<PreambleService>) -> RouteMap<Route> {
    let route = |mutation| {
        let preambles = preambles.clone();
        Route::new(Default::default(), move |request, _, _| {
            let preambles = preambles.clone();
            async move {
                let request = PreambleRequest::read(mutation, request).await?;
                match mutate(&preambles, request).await {
                    Ok(response) => Ok(response),
                    Err(error) => response_for_error(error.as_ref()),
                }
            }
        })
        .workspace_mutation()
    };
    RouteMap::from([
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
    Reorder,
}

enum PreambleRequest {
    Create(CreatePreambleBody),
    Update(UpdatePreambleBody),
    Remove(RemovePreambleBody),
    Reorder(ReorderPreamblesBody),
}

impl PreambleRequest {
    async fn read(mutation: Mutation, request: HttpRequest) -> Result<Self, Box<dyn Error>> {
        let code = PreambleErrorCode::VALIDATION_FAILED.as_str();
        Ok(match mutation {
            Mutation::Create => Self::Create(read_json_request(request, code).await?),
            Mutation::Update => Self::Update(read_json_request(request, code).await?),
            Mutation::Remove => Self::Remove(read_json_request(request, code).await?),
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

fn response_for_error(error: &(dyn Error + 'static)) -> RouteResult {
    if let Some(domain) = error.downcast_ref::<PreambleDomainError>() {
        Ok(json_error(
            &domain.message,
            status_code(domain.status),
            Some(domain.code.as_str()),
            Some(domain.retryable),
            None,
        )
        .map(Some))
    } else {
        unknown_error_response(error)
    }
}

#[cfg(test)]
mod tests;
