//! Ports `server/controller/routes/snippets.ts`.

use std::rc::Rc;

use garcon_base::{
    http_error::json_error,
    log::{Logger, create_logger},
};
use garcon_contract::snippets::{SnippetErrorCode, SnippetsMutationResponse};
use garcon_js::{is_safe_integer, json::as_number};
use garcon_stores::snippets::{
    errors::SnippetDomainError, service::SnippetService, store::SnippetStore,
};
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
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
        Route::new(Default::default(), move |request, _, _| {
            let snippets = snippets.clone();
            async move {
                let body = read_json_body(request).await?;
                match mutate(&snippets, action, &body).await {
                    Ok(response) => Ok(response),
                    Err(error) => {
                        if let Some(domain) = error.downcast_ref::<SnippetDomainError>() {
                            return Ok(json_error(
                                &domain.message,
                                f64::from(domain.status),
                                Some(domain.code.as_str()),
                                Some(domain.retryable),
                                None,
                            )?
                            .map(Some));
                        }
                        create_logger("routes:snippets")
                            .error(&format!("Unexpected snippets request failure: {error}"));
                        unknown_error_response(error.as_ref())
                    }
                }
            }
        })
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

async fn mutate(snippets: &Rc<SnippetService>, action: Mutation, body: &Value) -> RouteResult {
    if matches!(action, Mutation::Expand) {
        return Ok(json_response(
            StatusCode::OK,
            &snippets.expand(body).await?,
        )?);
    }
    let revision = as_number(&body["expectedRevision"])
        .filter(|number| *number >= 0.0 && is_safe_integer(*number))
        .map(|number| number as u64);
    let id = body["id"].as_str();
    let snippet = &body["snippet"];
    let has_snippet = match snippet {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Number(_) => as_number(snippet) != Some(0.0),
        _ => true,
    };
    let (status, snapshot) = match (action, revision, id, has_snippet) {
        (Mutation::Create, Some(revision), _, true) => (
            StatusCode::CREATED,
            snippets.create(revision, snippet).await?,
        ),
        (Mutation::Update, Some(revision), Some(id), true) => (
            StatusCode::OK,
            snippets.update(revision, id, snippet).await?,
        ),
        (Mutation::Remove, Some(revision), Some(id), _) => {
            (StatusCode::OK, snippets.remove(revision, id).await?)
        }
        (action, _, _, _) => {
            let message = match action {
                Mutation::Create => "expectedRevision and snippet are required",
                Mutation::Update => "expectedRevision, id, and snippet are required",
                Mutation::Remove => "expectedRevision and id are required",
                // INFALLIBLE: expansion returns before reading the revision and ID.
                Mutation::Expand => unreachable!("expansion does not use revisions"),
            };
            return Ok(route_error(
                message,
                400.0,
                Some(SnippetErrorCode::VALIDATION_FAILED.as_str()),
                None,
            ));
        }
    };
    Ok(json_response(
        status,
        &SnippetsMutationResponse {
            success: true,
            snapshot,
        },
    )?)
}
