//! Ports `server/controller/routes/chat-canvases.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::chat_canvas::{
    CanvasContent, ChatCanvas, DeleteCanvasResponse, is_canvas_id, is_canvas_revision,
    parse_canvas_content,
};
use garcon_stores::chat_canvas::store::{CanvasError, CanvasStore};
use http::{HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde::Serialize;
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::malformed_json_response,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    listener::HttpRequest,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy)]
enum Mutation {
    Create,
    Update,
    Remove,
}

pub fn create_canvas_routes(store: &Rc<CanvasStore>) -> RouteMap<Route> {
    let get_store = store.clone();
    let get = Route::new(Default::default(), move |_, url, _| {
        let store = get_store.clone();
        async move {
            let id = url
                .query_pairs()
                .find_map(|(key, id)| (key == "id").then(|| id.into_owned()));
            match id {
                Some(id) => respond(store.get(&id).await, StatusCode::OK),
                None => respond(store.list().await, StatusCode::OK),
            }
        }
    });
    let mutation_route = |operation| {
        let store = store.clone();
        Route::new(Default::default(), move |request, _, _| {
            let store = store.clone();
            async move { mutate(&store, request, operation).await }
        })
    };
    RouteMap::from([(
        "/api/v1/chat-canvases".into(),
        [
            (Method::GET, get),
            (Method::POST, mutation_route(Mutation::Create)),
            (Method::PUT, mutation_route(Mutation::Update)),
            (Method::DELETE, mutation_route(Mutation::Remove)),
        ]
        .into(),
    )])
}

async fn mutate(store: &Rc<CanvasStore>, request: HttpRequest, operation: Mutation) -> RouteResult {
    let body = match parse_json_body(request).await {
        Ok(body) => body,
        Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
        Err(JsonBodyError::Read(error)) => return Err(error),
    };
    match operation {
        Mutation::Create => respond(create(store, &body).await, StatusCode::CREATED),
        Mutation::Update => respond(update(store, &body).await, StatusCode::OK),
        Mutation::Remove => respond(remove(store, &body).await, StatusCode::OK),
    }
}

async fn create(store: &Rc<CanvasStore>, body: &Value) -> Result<ChatCanvas> {
    let id = id(body).ok_or_else(|| invalid("Canvas ID is required"))?;
    store.create(id.into(), content(body)?).await
}

async fn update(store: &Rc<CanvasStore>, body: &Value) -> Result<ChatCanvas> {
    let (id, revision) = id_and_revision(body)?;
    store.update(id.into(), revision, content(body)?).await
}

async fn remove(store: &Rc<CanvasStore>, body: &Value) -> Result<DeleteCanvasResponse> {
    let (id, revision) = id_and_revision(body)?;
    store.remove(id.into(), revision).await?;
    Ok(DeleteCanvasResponse { success: true })
}

fn id(body: &Value) -> Option<&str> {
    body.get("id")
        .filter(|value| is_canvas_id(value))
        .and_then(Value::as_str)
}

fn id_and_revision(body: &Value) -> Result<(&str, u64)> {
    match (id(body), is_canvas_revision(&body["expectedRevision"])) {
        (Some(id), Some(revision)) => Ok((id, revision)),
        _ => Err(invalid("Canvas ID and revision are required").into()),
    }
}

fn content(body: &Value) -> Result<CanvasContent> {
    Ok(parse_canvas_content(&body["content"]).map_err(|_| invalid("Invalid canvas content"))?)
}

fn invalid(message: &'static str) -> CanvasError {
    CanvasError::new("CANVAS_INVALID", message, 400)
}

fn respond<T: Serialize>(result: Result<T>, status: StatusCode) -> RouteResult {
    match result {
        Ok(value) => {
            let mut response = json_response(status, &value)?;
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(response)
        }
        Err(error) => {
            let response = if let Some(error) = error.downcast_ref::<CanvasError>() {
                json_error(
                    &error.message,
                    f64::from(error.status),
                    Some(error.code),
                    None,
                    None,
                )?
            } else {
                json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?
            };
            Ok(response.map(Some))
        }
    }
}
