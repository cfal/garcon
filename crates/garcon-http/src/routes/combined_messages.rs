use std::rc::Rc;

use garcon_chats::{
    chat_message_reader::{CaptureResendRead, TranscriptAnchorPageReader},
    chat_processing_activity::ChatProcessingActivity,
    store::ChatRegistry,
};
use garcon_contract::{
    chat_view::{ChatHistoryState, ResendCandidate},
    error_codes::ErrorCode,
    transcript_anchor_page::{TranscriptAnchorDirection, TranscriptAnchorRequest},
};
use garcon_ledger::{errors::LedgerError, view_reader::TranscriptAnchorRead};
use http::{Method, StatusCode};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route::response,
    http_route_types::{Route, RouteResult},
    json_route::read_json_request,
    listener::HttpRequest,
    route_error::RouteError,
};

use super::transcript_history_error::HistoryResponseError;
use super::{
    chat_messages::transcript_json_response,
    transcript_history_error::{stale_transcript_view, transcript_history_error},
};
use garcon_ledger::view_reader::TranscriptHistoryReadError;

#[cfg(test)]
mod tests;

pub struct CombinedMessageRoutes {
    pub registry: Rc<ChatRegistry>,
    pub reader: Rc<dyn TranscriptAnchorPageReader>,
    pub processing: Rc<ChatProcessingActivity>,
    pub resend_candidates: Rc<CaptureResendRead>,
}

pub fn create_combined_message_routes(deps: &Rc<CombinedMessageRoutes>) -> RouteMap<Route> {
    let deps = Rc::clone(deps);
    let post = Route::new(Default::default(), move |request, _, context| {
        let deps = Rc::clone(&deps);
        let audience = context.transcript_presentation_audience();
        async move { combined_messages(&deps, request, audience).await }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/chats/combined-messages".into(),
        [(Method::POST, post)].into(),
    )])
}

async fn combined_messages(
    deps: &CombinedMessageRoutes,
    request: HttpRequest,
    audience: garcon_ledger::presentation::PresentationAudience,
) -> RouteResult {
    let signal = request.body().cancellation().clone();
    let input: TranscriptAnchorRequest =
        read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
    let chat_id = &input.chat_id;
    let missing = || {
        RouteError::envelope(
            StatusCode::NOT_FOUND,
            ErrorCode::SESSION_NOT_FOUND.as_str(),
            "Session not found",
            false,
        )
        .into_response()
    };
    if !deps.registry.has_chat(chat_id) {
        return missing();
    }

    let work = async {
        let read_resend = (input.direction == TranscriptAnchorDirection::Backward
            && input.cursor_ordinal.is_none())
        .then(|| (deps.resend_candidates)(chat_id))
        .transpose()?;
        let page = deps
            .reader
            .anchor_page_for_audience(&input, &signal, audience)
            .await?;
        if signal.is_cancelled() {
            return Ok(response(garcon_base::http_error::status_code(499), None));
        }
        if !deps.registry.has_chat(chat_id) {
            return missing().map_err(HistoryResponseError::Render);
        }
        if input
            .transcript_view_id
            .as_deref()
            .is_some_and(|view| view != page.transcript_view_id.as_str())
        {
            return stale_transcript_view().map_err(HistoryResponseError::Render);
        }
        let resend_candidates = if let Some(read_resend) =
            read_resend.filter(|_| deps.processing.phase(chat_id).is_none())
        {
            read_resend(page.transcript_view_id.to_string(), signal.clone()).await?
        } else {
            vec![]
        };
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct CombinedHistoryReply {
            #[serde(flatten)]
            page: TranscriptAnchorRead,
            history_state: ChatHistoryState,
            chat_id: String,
            resend_candidates: Vec<ResendCandidate>,
        }
        transcript_json_response(CombinedHistoryReply {
            page,
            history_state: ChatHistoryState::Complete,
            chat_id: chat_id.clone(),
            resend_candidates,
        })
        .await
        .map_err(HistoryResponseError::Render)
    };
    let error = match work.await {
        Ok(reply) => return Ok(reply),
        Err(error) => error,
    };
    if signal.is_cancelled() {
        return transcript_history_error(error, chat_id, &signal);
    }
    if !deps.registry.has_chat(chat_id) {
        return missing();
    }
    route_failure(error, chat_id, &signal)
}

fn route_failure(
    error: HistoryResponseError,
    chat_id: &str,
    signal: &CancellationToken,
) -> RouteResult {
    if matches!(
        &error,
        HistoryResponseError::Read(TranscriptHistoryReadError::Ledger(
            LedgerError::BulkOperationAbandoned { .. }
        ))
    ) {
        return RouteError::envelope(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::TRANSCRIPT_READ_INTERRUPTED.as_str(),
            "Transcript read interrupted; retry.",
            true,
        )
        .into_response();
    }
    transcript_history_error(error, chat_id, signal)
}
