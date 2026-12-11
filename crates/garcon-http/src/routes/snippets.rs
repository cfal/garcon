use std::rc::Rc;

use garcon_base::{
    http_error::{json_error, status_code},
    log::{Logger, create_logger},
};
use garcon_contract::{
    js_safe_u64::JsSafeU64,
    request_json::RequestJson,
    snippets::{SnippetErrorCode, SnippetsMutationResponse},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_stores::snippets::{
    errors::SnippetDomainError, service::SnippetService, store::SnippetStore,
};
use http::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_request, unknown_error_response},
    listener::HttpRequest,
};

pub fn create_snippet_routes(store: &Rc<SnippetStore>) -> RouteMap<Route> {
    let store = store.clone();
    let get = Route::new(RouteMetadata::default(), move |_, _, _| {
        let store = store.clone();
        async move { Ok(json_response(StatusCode::OK, &store.snapshot())?) }
    });
    RouteMap::from([("/api/v1/snippets".into(), [(Method::GET, get)].into())])
}

pub fn create_snippet_mutation_routes(snippets: &Rc<SnippetService>) -> RouteMap<Route> {
    let route = |action| {
        let snippets = snippets.clone();
        let route = Route::new(Default::default(), move |request, _, _| {
            let snippets = snippets.clone();
            async move {
                let request = SnippetRequest::read(action, request).await?;
                match mutate(&snippets, request).await {
                    Ok(response) => Ok(response),
                    Err(error) => {
                        if let Some(domain) = error.downcast_ref::<SnippetDomainError>() {
                            return Ok(json_error(
                                &domain.message,
                                status_code(domain.status),
                                Some(domain.code.as_str()),
                                Some(domain.retryable),
                                None,
                            )
                            .map(Some));
                        }
                        create_logger("routes:snippets")
                            .error(&format!("Unexpected snippets request failure: {error}"));
                        unknown_error_response(error.as_ref())
                    }
                }
            }
        });
        if matches!(action, Mutation::Expand) {
            route
        } else {
            route.workspace_mutation()
        }
    };
    RouteMap::from([
        (
            "/api/v1/snippets".into(),
            [
                (Method::POST, route(Mutation::Create)),
                (Method::PUT, route(Mutation::Update)),
                (Method::DELETE, route(Mutation::Remove)),
            ]
            .into(),
        ),
        (
            "/api/v1/snippets/expand".into(),
            [(Method::POST, route(Mutation::Expand))].into(),
        ),
    ])
}

#[derive(Clone, Copy)]
enum Mutation {
    Create,
    Update,
    Remove,
    Expand,
}

enum SnippetRequest {
    Create(CreateSnippetBody),
    Update(UpdateSnippetBody),
    Remove(RemoveSnippetBody),
    Expand(ExpandSnippetBody),
}

impl SnippetRequest {
    async fn read(
        action: Mutation,
        request: HttpRequest,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let code = SnippetErrorCode::VALIDATION_FAILED.as_str();
        Ok(match action {
            Mutation::Create => Self::Create(read_json_request(request, code).await?),
            Mutation::Update => Self::Update(read_json_request(request, code).await?),
            Mutation::Remove => Self::Remove(read_json_request(request, code).await?),
            Mutation::Expand => Self::Expand(read_json_request(request, code).await?),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSnippetBody {
    expected_revision: JsSafeU64,
    snippet: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSnippetBody {
    expected_revision: JsSafeU64,
    id: NonEmptyTrimmedString,
    snippet: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveSnippetBody {
    expected_revision: JsSafeU64,
    id: NonEmptyTrimmedString,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpandSnippetBody {
    #[serde(default)]
    short_name: Option<RequestJson>,
    #[serde(default)]
    arguments: Option<RequestJson>,
    #[serde(default)]
    context: Option<RequestJson>,
}

impl ExpandSnippetBody {
    fn into_value(self) -> Value {
        let fields = [
            ("shortName", self.short_name),
            ("arguments", self.arguments),
            ("context", self.context),
        ];
        Value::Object(
            fields
                .into_iter()
                .filter_map(|(name, value)| Some((name.to_owned(), value?.into_value())))
                .collect::<Map<_, _>>(),
        )
    }
}

async fn mutate(snippets: &Rc<SnippetService>, request: SnippetRequest) -> RouteResult {
    let (status, snapshot) = match request {
        SnippetRequest::Expand(body) => {
            return Ok(json_response(
                StatusCode::OK,
                &snippets.expand(&body.into_value()).await?,
            )?);
        }
        SnippetRequest::Create(body) => (
            StatusCode::CREATED,
            snippets
                .create(body.expected_revision.get(), body.snippet.as_value())
                .await?,
        ),
        SnippetRequest::Update(body) => (
            StatusCode::OK,
            snippets
                .update(
                    body.expected_revision.get(),
                    body.id.as_str(),
                    body.snippet.as_value(),
                )
                .await?,
        ),
        SnippetRequest::Remove(body) => (
            StatusCode::OK,
            snippets
                .remove(body.expected_revision.get(), body.id.as_str())
                .await?,
        ),
    };
    Ok(json_response(
        status,
        &SnippetsMutationResponse {
            success: true,
            snapshot,
        },
    )?)
}

#[cfg(test)]
mod tests;
