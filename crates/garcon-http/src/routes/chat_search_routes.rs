use std::{collections::HashSet, error::Error, rc::Rc, time::Instant};

use async_trait::async_trait;
use garcon_base::{
    domain_error::DomainError,
    errors::{abort_error_with_message, is_abort_error},
    event_loop::spawn_started,
    http_error::json_error,
    log::{Logger, create_logger},
};
use garcon_chats::{
    chat_list_projector::ChatListProjector, store::ChatRegistry,
    workspace_reads::search_transcripts,
};
use garcon_contract::chat_search::{
    ChatSearchNavigateRequest, ChatSearchNavigateResponse, ChatSearchSort,
    TranscriptSearchChatCounts, TranscriptSearchPhase, TranscriptSearchQueryStatsV1,
    TranscriptSearchRebuildResponse, TranscriptSearchStatusResponse, TranscriptSearchStatusV1,
};
use garcon_contract::{
    chat_id::ChatId,
    chat_order_sort::{ChatOrderTimestamps, chat_activity_time_ms, chat_creation_time_ms},
    error_codes::ErrorCode,
    workspace_reads::{CHAT_SEARCH_PAGE_PATH, SearchTranscriptsRequest},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{is_safe_integer, json::as_number};
use garcon_link::cli_protocol::{CLI_ENVELOPE_BYTES, CLI_REPLY_BYTES};
use http::{Method, StatusCode};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult, own_detached},
    json_route::{json_response, read_json_body, unknown_error_response},
};

pub use garcon_chats::workspace_reads::{
    ChatSearchDep, NormalizedChatSearchRequest, parse_search_request,
};

pub fn parse_search_navigate_request(
    body: &Value,
) -> Result<ChatSearchNavigateRequest, DomainError> {
    let invalid = || DomainError::new_validation("Invalid search navigation request");
    let present_string = |field| {
        body[field]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(invalid)
    };
    let chat_id = present_string("chatId")?;
    let transcript_view_id = present_string("transcriptViewId")?;
    let ordinal = as_number(&body["ordinal"])
        .filter(|&number| is_safe_integer(number) && number >= 1.0)
        .ok_or_else(invalid)?;
    Ok(ChatSearchNavigateRequest {
        chat_id: chat_id.into(),
        transcript_view_id: transcript_view_id.into(),
        ordinal: ordinal as u64,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum SearchRebuildError {
    #[error("{message}")]
    Settings { code: &'static str, message: String },
    #[error(transparent)]
    Other(Box<dyn Error>),
}

#[async_trait(?Send)]
pub trait TranscriptSearchMaintenanceDep {
    async fn rebuild(&self) -> Result<(), SearchRebuildError>;
}

pub struct ChatSearchRouteDeps {
    pub registry: Rc<ChatRegistry>,
    pub chat_list_projector: Rc<ChatListProjector>,
    pub search_index: Option<Rc<dyn ChatSearchDep>>,
    pub search_maintenance: Option<Rc<dyn TranscriptSearchMaintenanceDep>>,
}

pub fn create_chat_search_routes(deps: Rc<ChatSearchRouteDeps>) -> RouteMap<Route> {
    let search_page = {
        let deps = deps.clone();
        Route::new(Default::default(), move |request, _, context| {
            let deps = deps.clone();
            async move {
                let signal = request.body().cancellation().clone();
                let request: SearchTranscriptsRequest =
                    super::workspace_reads::read_request(request).await?;
                context.assert_current()?;
                let index = deps.search_index.as_deref().ok_or_else(unavailable)?;
                let page = search_transcripts(
                    (&deps.registry, &deps.chat_list_projector, index),
                    &request,
                    context.chat_list_access(),
                    CLI_REPLY_BYTES - CLI_ENVELOPE_BYTES * 2,
                    &signal,
                )
                .await?;
                let reply = super::chat_messages::transcript_json_response(page).await?;
                context.assert_current()?;
                Ok(reply)
            }
        })
    };
    let search = {
        let deps = deps.clone();
        Route::new(Default::default(), move |request, _, _| {
            let deps = deps.clone();
            async move {
                let signal = request.body().cancellation().clone();
                let body = read_json_body(request).await?;
                deps.post_search_chats(&body, &signal).await
            }
        })
        .workspace_mutation()
    };
    let navigate = {
        let deps = deps.clone();
        Route::new(Default::default(), move |request, _, _| {
            let deps = deps.clone();
            async move {
                let body = read_json_body(request).await?;
                deps.post_search_navigate(&body)
                    .or_else(|error| unknown_error_response(error.as_ref()))
            }
        })
        .workspace_mutation()
    };
    let rebuild = {
        let deps = deps.clone();
        Route::new(Default::default(), move |request, _, context| {
            let deps = deps.clone();
            async move {
                context
                    .workspace_write(async move {
                        deps.post_search_rebuild(|| request.body().disable_idle_timeout())
                            .await
                    })
                    .await
            }
        })
        .workspace_mutation()
    };
    let status = Route::new(Default::default(), move |_, _, _| {
        let deps = deps.clone();
        async move {
            Ok(json_response(
                StatusCode::OK,
                &current_search_status(deps.search_index.as_deref()),
            )?)
        }
    });
    RouteMap::from([
        (
            CHAT_SEARCH_PAGE_PATH.into(),
            [(Method::POST, search_page)].into(),
        ),
        (
            "/api/v1/chats/search".into(),
            [(Method::POST, search)].into(),
        ),
        (
            "/api/v1/chats/search/navigate".into(),
            [(Method::POST, navigate)].into(),
        ),
        (
            "/api/v1/chats/search/rebuild".into(),
            [(Method::POST, rebuild)].into(),
        ),
        (
            "/api/v1/chats/search/status".into(),
            [(Method::GET, status)].into(),
        ),
    ])
}

impl ChatSearchRouteDeps {
    async fn post_search_chats(&self, body: &Value, signal: &CancellationToken) -> RouteResult {
        let started = Instant::now();
        let mut admission = None;
        let result = async {
            let index = self.search_index.as_deref().ok_or_else(unavailable)?;
            let request = parse_search_request(body)?;
            check_signal(signal)?;
            let admitted_started = Instant::now();
            let ids =
                self.searchable_chat_ids(request.chat_ids.as_deref(), request.sort, signal)?;
            admission = Some((
                admitted_started.elapsed(),
                request.chat_ids.is_some(),
                request.chat_ids.as_ref().map_or(0, Vec::len),
                ids.len(),
            ));
            check_signal(signal)?;
            let mut result = index.search(&request, &ids, signal).await?;
            result.query = request.query;
            Ok::<_, Box<dyn Error>>(json_response(StatusCode::OK, &result)?)
        }
        .await;
        match result {
            Ok(response) => Ok(response),
            Err(error) => {
                if error
                    .downcast_ref::<DomainError>()
                    .is_some_and(|error| error.code == ErrorCode::SEARCH_TIMEOUT)
                    && let Some((elapsed, explicit, requested, admitted)) = admission
                {
                    let total = started.elapsed();
                    create_logger("routes:chat-search").warn(&format!(
                        "Transcript search route timed out: SEARCH_TIMEOUT explicitChatIds={explicit} requestedChatCount={requested} admittedChatCount={admitted} candidateAdmissionMs={} controllerMs={} totalMs={}",
                        elapsed.as_millis(), total.saturating_sub(elapsed).as_millis(), total.as_millis()
                    ));
                }
                if signal.is_cancelled() && is_abort_error(error.as_ref()) {
                    return Ok(crate::http_route::response(
                        StatusCode::from_u16(499).expect("client closed status"),
                        None,
                    ));
                }
                unknown_error_response(error.as_ref())
            }
        }
    }

    fn searchable_chat_ids(
        &self,
        requested: Option<&[String]>,
        sort: ChatSearchSort,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<String>> {
        let sessions = if let Some(requested) = requested {
            let mut seen = HashSet::new();
            requested
                .iter()
                .filter(|id| seen.insert(id.as_str()))
                .filter_map(|id| {
                    let session = self.registry.get_chat(id)?;
                    ChatId::parse_str(id).ok().map(|id| (id, session))
                })
                .collect()
        } else {
            self.registry.list_all_chats()
        };
        check_signal(signal)?;
        let entries = self
            .chat_list_projector
            .build_many(&sessions)?
            .into_values()
            .map(|entry| entry.0);
        let time_for = match sort {
            ChatSearchSort::Relevance => {
                return Ok(entries.map(|entry| entry.id.to_string()).collect());
            }
            ChatSearchSort::Created => chat_creation_time_ms,
            ChatSearchSort::Activity => chat_activity_time_ms,
        };
        let mut timestamps: Vec<_> = entries
            .map(|entry| {
                let times = ChatOrderTimestamps {
                    id: entry.id.to_string(),
                    created_at: entry.activity.created_at,
                    last_activity_at: entry.activity.last_activity_at,
                };
                (time_for(&times), times.id)
            })
            .collect();
        timestamps.sort_by(|(left_time, left_id), (right_time, right_id)| {
            right_time
                .cmp(left_time)
                .then_with(|| left_id.cmp(right_id))
        });
        Ok(timestamps.into_iter().map(|(_, id)| id).collect())
    }

    fn post_search_navigate(&self, body: &Value) -> RouteResult {
        let request = parse_search_navigate_request(body)?;
        let chat_id = request.chat_id;
        if !self.registry.has_chat(&chat_id) {
            return Ok(route_error(
                "Session not found",
                StatusCode::NOT_FOUND,
                Some("SESSION_NOT_FOUND"),
                None,
            ));
        }
        let valid = match &self.search_index {
            Some(index) => index.validate_result_view(&chat_id, &request.transcript_view_id)?,
            None => false,
        };
        if !valid {
            return Ok(route_error(
                "The search result no longer matches the chat",
                StatusCode::CONFLICT,
                Some("SEARCH_RESULT_STALE"),
                None,
            ));
        }
        Ok(json_response(
            StatusCode::OK,
            &ChatSearchNavigateResponse {
                chat_id,
                ordinal: request.ordinal,
            },
        )?)
    }

    async fn post_search_rebuild(&self, disable_idle_timeout: impl FnOnce()) -> RouteResult {
        let (Some(index), Some(maintenance)) = (&self.search_index, &self.search_maintenance)
        else {
            return unknown_error_response(&unavailable());
        };
        disable_idle_timeout();
        let maintenance = maintenance.clone();
        let rebuild = own_detached(
            "http.search.rebuild",
            async move { maintenance.rebuild().await },
        );
        match spawn_started(rebuild).await?? {
            Ok(()) => Ok(json_response(
                StatusCode::OK,
                &TranscriptSearchRebuildResponse {
                    success: true,
                    status: current_search_status(Some(index.as_ref())),
                },
            )?),
            Err(SearchRebuildError::Settings { code, message }) => {
                let status = if code == ErrorCode::TRANSCRIPT_SEARCH_DISABLED.as_str() {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                Ok(json_error(message, status, Some(code), Some(false), None).map(Some))
            }
            Err(SearchRebuildError::Other(error)) => unknown_error_response(error.as_ref()),
        }
    }
}

fn check_signal(signal: &CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err(abort_error_with_message("Aborted").into());
    }
    Ok(())
}

fn unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::SEARCH_INDEX_UNAVAILABLE,
        "Chat search index is not available",
        503,
        true,
    )
}

fn current_search_status(index: Option<&dyn ChatSearchDep>) -> TranscriptSearchStatusResponse {
    if let Some(index) = index {
        return TranscriptSearchStatusResponse {
            status: index.status(),
            query_stats: index.query_stats(),
        };
    }
    TranscriptSearchStatusResponse {
        status: TranscriptSearchStatusV1 {
            version: 1,
            phase: TranscriptSearchPhase::Disabled,
            chats: TranscriptSearchChatCounts {
                total: 0,
                indexed: 0,
                pending: 0,
                failed: 0,
                unindexed: 0,
            },
            queued_jobs: 0,
            resync: None,
            backlog_rows: 0,
            active_chat: None,
            last_error_code: None,
            updated_at: "1970-01-01T00:00:00.000Z".into(),
        },
        query_stats: TranscriptSearchQueryStatsV1 {
            served: 0,
            timed_out: 0,
            rejected_busy: 0,
            p50_ms: 0,
            p95_ms: 0,
            max_ms: 0,
            admission_p50_ms: 0,
            admission_p95_ms: 0,
            admission_max_ms: 0,
            total_p50_ms: 0,
            total_p95_ms: 0,
            total_max_ms: 0,
        },
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
use garcon_contract::chat_search::ChatSearchResponse;
