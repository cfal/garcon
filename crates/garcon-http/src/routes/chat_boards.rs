use std::{error::Error, rc::Rc};

use garcon_base::chat_board_error::as_chat_board_error;
use garcon_contract::{
    chat_boards::{
        CHAT_BOARD_ERROR_CODES, ChatBoard, ChatBoardCatalog, ChatBoardId,
        ChatBoardMutationResponse, ChatBoardUuid, CreateChatBoardRequest, CreateChatBoardResponse,
        DeleteChatBoardRequest, ReorderChatBoardsRequest, UpdateChatBoardRequest,
        normalize_chat_board,
    },
    js_safe_u64::JsSafeU64,
    request_json::RequestJson,
};
use garcon_js::json::drop_value;
use garcon_stores::chat_boards::service::ChatBoardService;
use http::{Method, StatusCode};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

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
                let request = BoardRequest::read(operation, request).await?;
                match mutate(&service, request).await {
                    Ok(response) => Ok(response),
                    Err(error) => error_response(error.as_ref()),
                }
            }
        })
        .workspace_mutation()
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

enum BoardRequest {
    Create(CreateChatBoardRequest),
    Update(UpdateChatBoardRequest),
    Remove(DeleteChatBoardRequest),
    Reorder(ReorderChatBoardsRequest),
}

impl BoardRequest {
    async fn read(operation: Mutation, request: HttpRequest) -> Result<Self, Box<dyn Error>> {
        let code = CHAT_BOARD_ERROR_CODES.validation_failed;
        Ok(match operation {
            Mutation::Create => {
                let body: CreateBoardBody = read_json_request(request, code).await?;
                Self::Create(CreateChatBoardRequest {
                    expected_revision: body.expected_revision.get(),
                    name: body.name,
                })
            }
            Mutation::Update => {
                let body: UpdateBoardBody = read_json_request(request, code).await?;
                Self::Update(UpdateChatBoardRequest {
                    expected_revision: body.expected_revision.get(),
                    board: body.board,
                })
            }
            Mutation::Remove => {
                let body: RemoveBoardBody = read_json_request(request, code).await?;
                Self::Remove(DeleteChatBoardRequest {
                    expected_revision: body.expected_revision.get(),
                    board_id: ChatBoardId::from(body.board_id),
                })
            }
            Mutation::Reorder => {
                let body: ReorderBoardsBody = read_json_request(request, code).await?;
                Self::Reorder(ReorderChatBoardsRequest {
                    expected_revision: body.expected_revision.get(),
                    ordered_board_ids: body
                        .ordered_board_ids
                        .into_iter()
                        .map(ChatBoardId::from)
                        .collect(),
                })
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateBoardBody {
    expected_revision: JsSafeU64,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateBoardBody {
    expected_revision: JsSafeU64,
    #[serde(deserialize_with = "validated_board")]
    board: ChatBoard,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoveBoardBody {
    expected_revision: JsSafeU64,
    board_id: ChatBoardUuid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReorderBoardsBody {
    expected_revision: JsSafeU64,
    ordered_board_ids: Vec<ChatBoardUuid>,
}

fn validated_board<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ChatBoard, D::Error> {
    let value = RequestJson::deserialize(deserializer)?.into_value();
    let board = normalize_chat_board(&value);
    drop_value(value);
    board.ok_or_else(|| D::Error::custom("expected a valid chat board"))
}

async fn mutate(service: &Rc<ChatBoardService>, request: BoardRequest) -> RouteResult {
    let catalog = match request {
        BoardRequest::Create(request) => {
            let commit = service.create(request).await?;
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
        BoardRequest::Update(request) => service.update(request).await?,
        BoardRequest::Remove(request) => service.remove(request).await?,
        BoardRequest::Reorder(request) => service.reorder(request).await?,
    };
    Ok(json_response(
        StatusCode::OK,
        &ChatBoardMutationResponse {
            success: true,
            catalog,
        },
    )?)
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
    unknown_error_response(error)
}

#[cfg(test)]
mod tests;
