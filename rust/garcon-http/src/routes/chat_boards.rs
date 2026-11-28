//! Ports `server/controller/routes/chat-boards.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    chat_board_error::{ChatBoardDomainError, as_chat_board_error},
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_contract::chat_boards::{
    CHAT_BOARD_ERROR_CODES, ChatBoardCatalog, ChatBoardMutationResponse, CreateChatBoardRequest,
    CreateChatBoardResponse, DeleteChatBoardRequest, ReorderChatBoardsRequest,
    UpdateChatBoardRequest, is_chat_board_id, normalize_chat_board,
};
use garcon_js::{is_safe_integer, json::as_number};
use garcon_stores::chat_boards::service::ChatBoardService;
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    compose_routes::RouteMap,
    http_route::malformed_json_response,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

#[derive(Clone, Copy)]
enum Mutation {
    Create,
    Update,
    Remove,
    Reorder,
}

pub fn create_chat_board_routes(service: &Rc<ChatBoardService>) -> RouteMap<Route> {
    let read_service = service.clone();
    let read = Route::new(Default::default(), move |_, _, _| {
        let catalog = read_service.snapshot();
        async move { Ok(json_response(StatusCode::OK, &catalog)?) }
    });
    let mutation = |operation| {
        let service = service.clone();
        Route::new(Default::default(), move |request, _, _| {
            let service = service.clone();
            async move {
                let value = match parse_json_body(request).await {
                    Ok(value) => value,
                    Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                    Err(JsonBodyError::Read(error)) => return Err::<_, Box<dyn Error>>(error),
                };
                match mutate(&service, operation, &value).await {
                    Ok(response) => Ok(response),
                    Err(error) => error_response(error.as_ref()),
                }
            }
        })
    };
    RouteMap::from([
        (
            "/api/v1/chat-boards".into(),
            [
                (Method::GET, read),
                (Method::POST, mutation(Mutation::Create)),
                (Method::PUT, mutation(Mutation::Update)),
                (Method::DELETE, mutation(Mutation::Remove)),
            ]
            .into(),
        ),
        (
            "/api/v1/chat-boards/order".into(),
            [(Method::PUT, mutation(Mutation::Reorder))].into(),
        ),
    ])
}

async fn mutate(service: &Rc<ChatBoardService>, operation: Mutation, value: &Value) -> RouteResult {
    let (key, error) = match operation {
        Mutation::Create => ("name", "expectedRevision and name are required"),
        Mutation::Update => ("board", "expectedRevision and a valid board are required"),
        Mutation::Remove => ("boardId", "expectedRevision and boardId are required"),
        Mutation::Reorder => (
            "orderedBoardIds",
            "expectedRevision and orderedBoardIds are required",
        ),
    };
    let invalid =
        || ChatBoardDomainError::new(CHAT_BOARD_ERROR_CODES.validation_failed, error, 400, false);
    let record = record_with_only_keys(value, &["expectedRevision", key]).ok_or_else(invalid)?;
    let expected_revision = record
        .get("expectedRevision")
        .and_then(as_number)
        .filter(|&n| is_safe_integer(n) && n >= 0.0)
        .map(|n| n as u64)
        .ok_or_else(invalid)?;
    let field = record.get(key).ok_or_else(invalid)?;
    let catalog = match operation {
        Mutation::Create => {
            let commit = service
                .create(CreateChatBoardRequest {
                    expected_revision,
                    name: field.as_str().ok_or_else(invalid)?.into(),
                })
                .await?;
            return Ok(json_response(
                StatusCode::CREATED,
                &CreateChatBoardResponse {
                    response: ChatBoardMutationResponse {
                        success: true,
                        catalog: commit.catalog,
                    },
                    board_id: commit.result,
                },
            )?);
        }
        Mutation::Update => {
            service
                .update(UpdateChatBoardRequest {
                    expected_revision,
                    board: normalize_chat_board(field).ok_or_else(invalid)?,
                })
                .await?
        }
        Mutation::Remove => {
            service
                .remove(DeleteChatBoardRequest {
                    expected_revision,
                    board_id: board_id(field).ok_or_else(invalid)?,
                })
                .await?
        }
        Mutation::Reorder => {
            service
                .reorder(ReorderChatBoardsRequest {
                    expected_revision,
                    ordered_board_ids: field
                        .as_array()
                        .and_then(|ids| ids.iter().map(board_id).collect())
                        .ok_or_else(invalid)?,
                })
                .await?
        }
    };
    Ok(json_response(
        StatusCode::OK,
        &ChatBoardMutationResponse {
            success: true,
            catalog,
        },
    )?)
}

fn record_with_only_keys<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    value
        .as_object()
        .filter(|record| record.keys().all(|key| keys.contains(&key.as_str())))
}

fn board_id(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|_| is_chat_board_id(value))
        .map(str::to_owned)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardError<'a> {
    success: bool,
    error: &'a str,
    error_code: &'a str,
    retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog: Option<&'a ChatBoardCatalog>,
}

fn error_response(error: &(dyn Error + 'static)) -> RouteResult {
    if let Some(error) = as_chat_board_error(error) {
        return Ok(json_response(
            StatusCode::from_u16(error.status)?,
            &BoardError {
                success: false,
                error: &error.message,
                error_code: &error.code,
                retryable: error.retryable,
                catalog: error.catalog.as_ref(),
            },
        )?);
    }
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None)?.map(Some))
}
