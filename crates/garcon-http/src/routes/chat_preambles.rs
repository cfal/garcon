#[cfg(test)]
mod tests;

use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    http_body::{MalformedJsonError, fetch_header_value, parse_request_json},
    http_error::json_error,
};
use garcon_contract::{
    chat_id::ChatId,
    chat_preamble_selection_contracts::{
        CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES, PreambleSelectionCommandType,
        PreambleSelectionPartialErrorCode, PreambleSelectionPreviewResponse,
        UpdateChatPreambleSelectionResponse, parse_preamble_selection_preview_request,
        parse_update_chat_preamble_selection_request,
    },
    preambles::ChatPreambleSelection,
};
use garcon_execution::chat_selection_service::{
    ChatPreambleSelectionPartialError, ChatPreambleSelectionService,
};
use garcon_js::{OptionalNullable, string_to_number};
use garcon_ledger::store::TranscriptReadSignal;
use garcon_stores::preambles::{
    matching::NewChatPreambleContext,
    project_path_service::{ProjectInspector, resolve_project_path},
    selection::{default_ordered_preamble_ids, project_preamble_selection},
    store::PreambleStore,
};
use http::{
    HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, CONTENT_LENGTH},
};
use http_body_util::BodyExt;
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::malformed_json_response,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, unknown_error_response},
    listener::HttpRequest,
};

use super::executor_target::query_value;

pub fn create_chat_preamble_routes(
    service: &Rc<ChatPreambleSelectionService>,
    preambles: Rc<PreambleStore>,
    inspect: Rc<dyn ProjectInspector>,
) -> RouteMap<Route> {
    let get = {
        let service = service.clone();
        Route::new(Default::default(), move |request, url, _| {
            let service = service.clone();
            async move {
                let response: RouteResult = async {
                    let id = query_value(&url, "chatId")
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| {
                            DomainError::new_validation("chatId query parameter is required")
                        })?;
                    let id = ChatId::parse_str(&id).map_err(validation)?;
                    let target = service
                        .target(
                            &id,
                            TranscriptReadSignal::new(request.body().cancellation()),
                        )
                        .await?;
                    Ok(json_response(StatusCode::OK, &target)?)
                }
                .await;
                no_store(response)
            }
        })
    };
    let put = {
        let service = service.clone();
        Route::new(Default::default(), move |request, _, context| {
            let service = service.clone();
            async move {
                let result: RouteResult = async {
                    let input =
                        parse_update_chat_preamble_selection_request(&limited_json(request).await?)
                            .map_err(validation)?;
                    let mutation = input.clone();
                    let outcome = context
                        .workspace_write(async move { service.update(mutation).await })
                        .await?;
                    Ok(json_response(
                        StatusCode::OK,
                        &UpdateChatPreambleSelectionResponse {
                            success: true,
                            command_type: PreambleSelectionCommandType::ChatPreamblesUpdate,
                            client_request_id: input.client_request_id,
                            client_message_id: input.client_message_id,
                            chat_id: input.chat_id.to_string(),
                            transcript_view_id: input.transcript_view_id,
                            status: outcome.status,
                            mutation_revision: outcome.mutation_revision,
                            notice_ordinal: outcome.notice_ordinal,
                            selection: outcome.selection,
                            projection: outcome.projection,
                        },
                    )?)
                }
                .await;
                if let Err(error) = &result
                    && let Some(partial) = error.downcast_ref::<ChatPreambleSelectionPartialError>()
                {
                    return no_store(Ok(json_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        &partial.0,
                    )?));
                }
                no_store(result)
            }
        })
        .workspace_mutation()
    };
    let preview = Route::new(Default::default(), move |request, _, _| {
        let (inspect, preambles) = (inspect.clone(), preambles.clone());
        async move {
            let result: RouteResult = async {
                let input = parse_preamble_selection_preview_request(&limited_json(request).await?)
                    .map_err(validation)?;
                let canonical_project_path = resolve_project_path(
                    inspect.as_ref(),
                    input.project_path,
                    input.executor_id.clone(),
                )
                .await?;
                let catalog = preambles.snapshot();
                let executor_id = input.executor_id.as_deref();
                let ordered_preamble_ids = input.ordered_preamble_ids.unwrap_or_else(|| {
                    default_ordered_preamble_ids(
                        &catalog,
                        &NewChatPreambleContext {
                            canonical_project_path: &canonical_project_path,
                            executor_id,
                            agent_id: input.agent_id.as_str(),
                            tags: &input.tags,
                        },
                    )
                });
                let selection = ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids,
                };
                let projection = project_preamble_selection(
                    &selection,
                    &catalog,
                    &canonical_project_path,
                    executor_id,
                );
                Ok(json_response(
                    StatusCode::OK,
                    &PreambleSelectionPreviewResponse {
                        success: true,
                        canonical_project_path,
                        executor_id: executor_id
                            .map(|id| OptionalNullable::some(id.to_owned()))
                            .unwrap_or(OptionalNullable::ABSENT),
                        ordered_preamble_ids: selection.ordered_preamble_ids,
                        projection,
                    },
                )?)
            }
            .await;
            no_store(result)
        }
    });
    RouteMap::from([
        (
            "/api/v1/chats/preambles".into(),
            [(Method::GET, get), (Method::PUT, put)].into(),
        ),
        (
            "/api/v1/preambles/selection-preview".into(),
            [(Method::POST, preview)].into(),
        ),
    ])
}

#[derive(Debug, thiserror::Error)]
#[error("Request body exceeds the size limit")]
struct BodyTooLarge;

async fn limited_json(mut request: HttpRequest) -> Result<Value, Box<dyn Error>> {
    let declared = fetch_header_value(request.headers(), &CONTENT_LENGTH)
        .map_or(0.0, |length| string_to_number(&length));
    if declared.is_finite() && declared > CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES as f64 {
        return Err(BodyTooLarge.into());
    }
    let mut bytes = Vec::new();
    while let Some(frame) = request.body_mut().frame().await {
        let frame = frame.map_err(|error| -> Box<dyn Error> { error })?;
        if let Ok(chunk) = frame.into_data() {
            if bytes.len() + chunk.len() > CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES {
                return Err(BodyTooLarge.into());
            }
            bytes.extend_from_slice(&chunk);
        }
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| MalformedJsonError::Syntax)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    Ok(parse_request_json(text)?)
}

fn validation(error: impl std::fmt::Display) -> DomainError {
    DomainError::new_validation(error.to_string())
}

fn no_store(result: RouteResult) -> RouteResult {
    let mut response = match result {
        Ok(response) => response,
        Err(error) if error.is::<BodyTooLarge>() => json_error(
            format!("Request body exceeds {CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES} bytes"),
            StatusCode::PAYLOAD_TOO_LARGE,
            None,
            None,
            None,
        )
        .map(Some),
        Err(error) => {
            if let Some(&malformed) = error.downcast_ref::<MalformedJsonError>() {
                malformed_json_response(malformed)
            } else if let Some(partial) = error.downcast_ref::<ChatPreambleSelectionPartialError>()
            {
                let code = match partial.0.error_code {
                    PreambleSelectionPartialErrorCode::NoticeFailed => {
                        "PREAMBLE_SELECTION_NOTICE_FAILED"
                    }
                    PreambleSelectionPartialErrorCode::SaveUnknown => {
                        "PREAMBLE_SELECTION_SAVE_UNKNOWN"
                    }
                };
                json_error(
                    &partial.0.message,
                    StatusCode::SERVICE_UNAVAILABLE,
                    Some(code),
                    Some(false),
                    None,
                )
                .map(Some)
            } else {
                unknown_error_response(error.as_ref())?
            }
        }
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}
