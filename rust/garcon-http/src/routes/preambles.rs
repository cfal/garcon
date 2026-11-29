//! Ports `server/controller/routes/preambles.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::preambles::{PreambleErrorCode, PreamblesMutationResponse, is_preamble_id};
use garcon_js::{is_safe_integer, json::as_number};
use garcon_stores::preambles::{
    errors::PreambleDomainError, service::PreambleService, store::PreambleStore,
};
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::{malformed_json_response, route_error},
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::json_response,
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
                let body = match parse_json_body(request).await {
                    Ok(body) => body,
                    Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                    Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
                };
                match mutate(&preambles, mutation, &body).await {
                    Ok(response) => Ok(response),
                    Err(error) => response_for_error(error.as_ref()),
                }
            }
        })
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

async fn mutate(preambles: &Rc<PreambleService>, action: Mutation, body: &Value) -> RouteResult {
    let (keys, message): (&[&str], _) = match action {
        Mutation::Create => (
            &["expectedRevision", "preamble"],
            "expectedRevision and preamble are required",
        ),
        Mutation::Update => (
            &["expectedRevision", "id", "preamble"],
            "expectedRevision, id, and preamble are required",
        ),
        Mutation::Remove => (
            &["expectedRevision", "id"],
            "expectedRevision and id are required",
        ),
        Mutation::Reorder => (
            &["expectedRevision", "orderedPreambleIds"],
            "expectedRevision and orderedPreambleIds are required",
        ),
    };
    let invalid = || {
        Ok(route_error(
            message,
            400.0,
            Some(PreambleErrorCode::VALIDATION_FAILED.as_str()),
            None,
        ))
    };
    if !body
        .as_object()
        .is_some_and(|fields| fields.keys().all(|key| keys.contains(&key.as_str())))
    {
        return invalid();
    }
    let revision = as_number(&body["expectedRevision"])
        .filter(|number| *number >= 0.0 && is_safe_integer(*number))
        .map(|number| number as u64);
    let Some(revision) = revision else {
        return invalid();
    };
    let preamble = &body["preamble"];
    let has_preamble = match preamble {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Number(_) => as_number(preamble) != Some(0.0),
        _ => true,
    };
    let id = &body["id"];
    let ids = &body["orderedPreambleIds"];
    let (status, snapshot) = match action {
        Mutation::Create if has_preamble => (
            StatusCode::CREATED,
            preambles.create(revision, preamble).await?,
        ),
        Mutation::Update if is_preamble_id(id) && has_preamble => (
            StatusCode::OK,
            preambles.update(revision, id, preamble).await?,
        ),
        Mutation::Remove if is_preamble_id(id) => {
            (StatusCode::OK, preambles.remove(revision, id).await?)
        }
        Mutation::Reorder
            if ids
                .as_array()
                .is_some_and(|ids| ids.iter().all(is_preamble_id)) =>
        {
            (StatusCode::OK, preambles.reorder(revision, ids).await?)
        }
        _ => return invalid(),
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
    let response = if let Some(domain) = error.downcast_ref::<PreambleDomainError>() {
        json_error(
            &domain.message,
            f64::from(domain.status),
            Some(domain.code.as_str()),
            Some(domain.retryable),
            None,
        )?
    } else {
        json_error_from_unknown(ErrorInput::Error(error), None, None, None)?
    };
    Ok(response.map(Some))
}
