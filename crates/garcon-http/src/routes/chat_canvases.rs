use std::{error::Error, rc::Rc};

use garcon_base::http_error::{json_error, status_code};
use garcon_contract::chat_canvas::{
    CANVAS_INVALID, CreateCanvasRequest, DeleteCanvasRequest, DeleteCanvasResponse,
    UpdateCanvasRequest,
};
use garcon_stores::chat_canvas::store::{CanvasError, CanvasStore};
use http::{HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_request, unknown_error_response},
    listener::HttpRequest,
};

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
        .workspace_mutation()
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
    match operation {
        Mutation::Create => {
            let CreateCanvasRequest { id, content } =
                read_json_request(request, CANVAS_INVALID).await?;
            respond(
                store.create(id.into_string(), content).await,
                StatusCode::CREATED,
            )
        }
        Mutation::Update => {
            let UpdateCanvasRequest {
                id,
                content,
                expected_revision,
            } = read_json_request(request, CANVAS_INVALID).await?;
            let updated = store
                .update(id.into_string(), expected_revision.get(), content)
                .await;
            respond(updated, StatusCode::OK)
        }
        Mutation::Remove => {
            let DeleteCanvasRequest {
                id,
                expected_revision,
            } = read_json_request(request, CANVAS_INVALID).await?;
            let removed = store
                .remove(id.into_string(), expected_revision.get())
                .await;
            respond(
                removed.map(|()| DeleteCanvasResponse { success: true }),
                StatusCode::OK,
            )
        }
    }
}

fn respond<T: Serialize>(
    result: std::result::Result<T, impl Into<Box<dyn Error>>>,
    status: StatusCode,
) -> RouteResult {
    match result.map_err(Into::<Box<dyn Error>>::into) {
        Ok(value) => {
            let mut response = json_response(status, &value)?;
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(response)
        }
        Err(error) => {
            if let Some(error) = error.downcast_ref::<CanvasError>() {
                Ok(json_error(
                    &error.message,
                    status_code(error.status),
                    Some(error.code),
                    None,
                    None,
                )
                .map(Some))
            } else {
                unknown_error_response(error.as_ref())
            }
        }
    }
}

#[cfg(test)]
mod tests;
