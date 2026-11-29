//! Ports `server/controller/routes/chat-search-routes.ts`.

use std::{collections::HashSet, error::Error, rc::Rc, time::Instant};

use async_trait::async_trait;
use garcon_base::{
    domain_error::DomainError,
    errors::{ErrorInput, error_metadata},
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
    log::{Logger, create_logger},
};
use garcon_chats::{chat_list_projector::ChatListProjector, store::ChatRegistry};
use garcon_contract::chat_search::{
    CHAT_SEARCH_MAX_CHAT_IDS, CHAT_SEARCH_MAX_COMPILED_QUERY_BYTES, CHAT_SEARCH_MAX_OFFSET,
    CHAT_SEARCH_MAX_PAGE_SIZE, CHAT_SEARCH_MAX_PREFIX_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT,
    CHAT_SEARCH_MAX_TERMS, CHAT_SEARCH_MAX_WORDS, ChatSearchNavigateRequest,
    ChatSearchNavigateResponse, ChatSearchResponse, ChatSearchResultMode, ChatSearchSort,
    TranscriptSearchChatCounts, TranscriptSearchPhase, TranscriptSearchQueryStatsV1,
    TranscriptSearchRebuildResponse, TranscriptSearchStatusResponse, TranscriptSearchStatusV1,
    compile_chat_search_query,
};
use garcon_contract::{
    chat_id::parse_chat_id,
    chat_order_sort::{ChatOrderTimestamps, chat_activity_time_ms, chat_creation_time_ms},
    error_codes::ErrorCode,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{collation::Collation, is_safe_integer, json::as_number, trim, utf16};
use http::{Method, StatusCode};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    listener::HttpRequest,
};

const MAX_SEARCH_QUERY_CHARS: usize = 4_096;
const MAX_SEARCH_TEXT_TOKEN_CHARS: usize = 1_024;
const MAX_SEARCH_TEXT_CHARS: usize = 8_192;
const MAX_SEARCH_CHAT_ID_CHARS: usize = 512;

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedChatSearchRequest {
    pub query: String,
    pub effective_query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_tokens: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_ids: Option<Vec<String>>,
    pub sort: ChatSearchSort,
    pub mode: ChatSearchResultMode,
    pub offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    pub snippet_limit: usize,
}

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

pub fn parse_search_request(body: &Value) -> Result<NormalizedChatSearchRequest, DomainError> {
    let text_tokens = optional_bounded_string_array(
        body.get("textTokens"),
        "textTokens",
        MAX_SEARCH_TEXT_CHARS,
        MAX_SEARCH_TEXT_TOKEN_CHARS,
        MAX_SEARCH_TEXT_CHARS,
    )?;
    let raw_query = body["query"].as_str().unwrap_or_default();
    if utf16::len(raw_query) > MAX_SEARCH_QUERY_CHARS {
        return Err(DomainError::new_validation(format!(
            "query must be at most {MAX_SEARCH_QUERY_CHARS} characters"
        )));
    }
    let normalized_query = trim(raw_query);
    let token_query;
    let effective_query = if normalized_query.is_empty() {
        token_query = text_tokens
            .as_ref()
            .map_or_else(String::new, |tokens| tokens.join(" "));
        token_query.as_str()
    } else {
        normalized_query
    };
    if effective_query.is_empty() {
        return Err(DomainError::new_validation("query is required"));
    }
    let compiled = compile_chat_search_query(effective_query, text_tokens.as_deref());
    if compiled.clauses.len() > CHAT_SEARCH_MAX_TERMS {
        return Err(DomainError::new_validation(format!(
            "search must contain at most {CHAT_SEARCH_MAX_TERMS} terms"
        )));
    }
    let words: usize = compiled
        .clauses
        .iter()
        .map(|clause| clause.tokens().len())
        .sum();
    if words > CHAT_SEARCH_MAX_WORDS {
        return Err(DomainError::new_validation(format!(
            "search must contain at most {CHAT_SEARCH_MAX_WORDS} words"
        )));
    }
    // INFALLIBLE: a compiled query contains only strings, constants, and arrays of clauses.
    let compiled_bytes = serde_json::to_vec(&compiled)
        .expect("serializable search query")
        .len();
    if compiled_bytes > CHAT_SEARCH_MAX_COMPILED_QUERY_BYTES {
        return Err(DomainError::new_validation("search query is too large"));
    }
    let mode = match body.get("mode").map(Value::as_str) {
        None | Some(Some("page")) => ChatSearchResultMode::Page,
        Some(Some("prefix")) => ChatSearchResultMode::Prefix,
        _ => return Err(DomainError::new_validation("mode must be page or prefix")),
    };
    let offset =
        optional_integer(body.get("offset"), "offset", 0, CHAT_SEARCH_MAX_OFFSET)?.unwrap_or(0);
    let snippet_limit = optional_integer(
        body.get("snippetLimit"),
        "snippetLimit",
        1,
        CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u64,
    )?
    .map_or(CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, |number| number as usize);
    if mode == ChatSearchResultMode::Prefix && (offset != 0 || snippet_limit != 1) {
        return Err(DomainError::new_validation(
            "prefix mode requires offset 0 and snippetLimit 1",
        ));
    }
    let chat_ids = optional_bounded_string_array(
        body.get("chatIds"),
        "chatIds",
        CHAT_SEARCH_MAX_CHAT_IDS,
        MAX_SEARCH_CHAT_ID_CHARS,
        CHAT_SEARCH_MAX_CHAT_IDS * MAX_SEARCH_CHAT_ID_CHARS,
    )?;
    let sort = match body.get("sort").map(Value::as_str) {
        None | Some(Some("relevance")) => ChatSearchSort::Relevance,
        Some(Some("activity")) => ChatSearchSort::Activity,
        Some(Some("created")) => ChatSearchSort::Created,
        _ => {
            return Err(DomainError::new_validation(
                "sort must be relevance, activity, or created",
            ));
        }
    };
    let max_limit = match mode {
        ChatSearchResultMode::Prefix => CHAT_SEARCH_MAX_PREFIX_SIZE,
        ChatSearchResultMode::Page => CHAT_SEARCH_MAX_PAGE_SIZE,
    };
    let limit = optional_integer(body.get("limit"), "limit", 1, max_limit)?;
    Ok(NormalizedChatSearchRequest {
        query: raw_query.into(),
        effective_query: effective_query.into(),
        text_tokens,
        chat_ids,
        sort,
        mode,
        offset,
        limit,
        snippet_limit,
    })
}

fn optional_integer(
    value: Option<&Value>,
    field: &str,
    min: u64,
    max: u64,
) -> Result<Option<u64>, DomainError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let number = as_number(value)
        .filter(|&number| is_safe_integer(number) && (min as f64..=max as f64).contains(&number))
        .ok_or_else(|| {
            DomainError::new_validation(format!("{field} must be an integer from {min} to {max}"))
        })?;
    Ok(Some(number as u64))
}

fn optional_bounded_string_array(
    value: Option<&Value>,
    field: &str,
    max_items: usize,
    max_item_chars: usize,
    max_total_chars: usize,
) -> Result<Option<Vec<String>>, DomainError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let values = value
        .as_array()
        .filter(|entries| entries.iter().all(Value::is_string))
        .ok_or_else(|| {
            DomainError::new_validation(format!("{field} must be an array of strings"))
        })?;
    if values.len() > max_items {
        return Err(DomainError::new_validation(format!(
            "{field} must contain at most {max_items} items"
        )));
    }
    let mut total_chars = 0;
    let mut normalized = Vec::with_capacity(values.len());
    for value in values.iter().filter_map(Value::as_str) {
        let chars = utf16::len(value);
        if chars > max_item_chars {
            return Err(DomainError::new_validation(format!(
                "{field} entries must be at most {max_item_chars} characters"
            )));
        }
        total_chars += chars;
        if total_chars > max_total_chars {
            return Err(DomainError::new_validation(format!("{field} is too large")));
        }
        let value = trim(value);
        if !value.is_empty() {
            normalized.push(value.to_owned());
        }
    }
    Ok(Some(normalized))
}

#[async_trait(?Send)]
pub trait ChatSearchDep {
    fn validate_result_view(&self, chat_id: &str, transcript_view_id: &str)
    -> ExecutorResult<bool>;
    fn status(&self) -> TranscriptSearchStatusV1;
    fn query_stats(&self) -> TranscriptSearchQueryStatsV1;
    async fn search(
        &self,
        request: &NormalizedChatSearchRequest,
        allowed_chat_ids: &[String],
        signal: &CancellationToken,
    ) -> ExecutorResult<ChatSearchResponse>;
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
    let search = {
        let deps = deps.clone();
        Route::new(Default::default(), move |request, _, _| {
            let deps = deps.clone();
            async move {
                let signal = request.body().cancellation().clone();
                let body = read_body(request).await?;
                deps.post_search_chats(&body, &signal).await
            }
        })
    };
    let navigate = {
        let deps = deps.clone();
        Route::new(Default::default(), move |request, _, _| {
            let deps = deps.clone();
            async move {
                let body = read_body(request).await?;
                deps.post_search_navigate(&body)
                    .or_else(|error| error_response(error.as_ref()))
            }
        })
    };
    let rebuild = {
        let deps = deps.clone();
        Route::new(Default::default(), move |request, _, _| {
            let deps = deps.clone();
            async move {
                deps.post_search_rebuild(|| request.body().disable_idle_timeout())
                    .await
            }
        })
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
                if signal.is_cancelled() && error_metadata(error.as_ref()).name == "AbortError" {
                    // INFALLIBLE: 499 is a valid HTTP status code.
                    return Ok(crate::http_route::response(
                        StatusCode::from_u16(499).expect("client closed status"),
                        None,
                    ));
                }
                error_response(error.as_ref())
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
                    parse_chat_id(&Value::String(id.clone()))
                        .ok()
                        .map(|id| (id, session))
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
                .then_with(|| Collation::english().compare(left_id, right_id))
        });
        Ok(timestamps.into_iter().map(|(_, id)| id).collect())
    }

    fn post_search_navigate(&self, body: &Value) -> RouteResult {
        let request = parse_search_navigate_request(body)?;
        let chat_id = request.chat_id;
        if !self.registry.has_chat(&chat_id) {
            return Ok(route_error(
                "Session not found",
                404.0,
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
                409.0,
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
            return error_response(&unavailable());
        };
        disable_idle_timeout();
        let maintenance = maintenance.clone();
        match tokio::task::spawn_local(async move { maintenance.rebuild().await }).await? {
            Ok(()) => Ok(json_response(
                StatusCode::OK,
                &TranscriptSearchRebuildResponse {
                    success: true,
                    status: current_search_status(Some(index.as_ref())),
                },
            )?),
            Err(SearchRebuildError::Settings { code, message }) => {
                let status = if code == ErrorCode::TRANSCRIPT_SEARCH_DISABLED.as_str() {
                    409.0
                } else {
                    500.0
                };
                Ok(json_error(message, status, Some(code), Some(false), None)?.map(Some))
            }
            Err(SearchRebuildError::Other(error)) => error_response(error.as_ref()),
        }
    }
}

fn check_signal(signal: &CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err(garcon_base::errors::NamedError {
            name: "AbortError".into(),
            message: "Aborted".into(),
            code: None,
        }
        .into());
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

fn error_response(error: &(dyn Error + 'static)) -> RouteResult {
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None)?.map(Some))
}

async fn read_body(request: HttpRequest) -> Result<Value, Box<dyn Error>> {
    match parse_json_body(request).await {
        Ok(body) => Ok(body),
        Err(JsonBodyError::Malformed(error)) => Err(error.into()),
        Err(JsonBodyError::Read(error)) => Err(error as Box<dyn Error>),
    }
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
