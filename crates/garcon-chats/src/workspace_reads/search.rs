use async_trait::async_trait;
use garcon_contract::{
    chat_filter_query::is_empty_filter,
    chat_id::ChatId,
    chat_search::{
        CHAT_SEARCH_MAX_CHAT_IDS, CHAT_SEARCH_MAX_COMPILED_QUERY_BYTES, CHAT_SEARCH_MAX_OFFSET,
        CHAT_SEARCH_MAX_PAGE_SIZE, CHAT_SEARCH_MAX_PREFIX_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT,
        CHAT_SEARCH_MAX_TERMS, CHAT_SEARCH_MAX_WORDS, ChatSearchResponse, ChatSearchResultMode,
        ChatSearchSort, TranscriptSearchQueryStatsV1, TranscriptSearchStatusV1,
        compile_chat_search_query,
    },
    error_codes::ErrorCode,
    workspace_reads::{SearchTranscriptsPage, SearchTranscriptsRequest},
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{is_safe_integer, json::as_number, trim, utf16};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{ChatListAccess, ChatMatchOrder, check_signal, checked_chat_filter, matching_chat_ids};
use crate::{chat_list_projector::ChatListProjector, store::ChatRegistry};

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
    let compiled_bytes = serde_json::to_vec(&compiled)
        .map_err(|_| DomainError::new_validation("search query cannot be encoded"))?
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

pub async fn search_transcripts(
    (registry, projector, index): (&ChatRegistry, &ChatListProjector, &dyn ChatSearchDep),
    request: &SearchTranscriptsRequest,
    access: ChatListAccess<'_>,
    max_result_bytes: usize,
    signal: &CancellationToken,
) -> ExecutorResult<SearchTranscriptsPage> {
    let filter = checked_chat_filter(request.filter.as_deref())?;
    let normalized = parse_search_request(&serde_json::to_value(request.index_request())?)?;
    let order = match normalized.sort {
        ChatSearchSort::Relevance => ChatMatchOrder::Registry,
        ChatSearchSort::Activity => ChatMatchOrder::Activity,
        ChatSearchSort::Created => ChatMatchOrder::Created,
    };
    let registry_revision = registry.ownership_revision();
    let candidates = matching_chat_ids(registry, projector, &filter, access, order, signal).await?;
    let ids: Vec<_> = candidates.into_iter().map(|id| id.to_string()).collect();
    if !is_empty_filter(&filter) && ids.len() > CHAT_SEARCH_MAX_CHAT_IDS {
        return Err(DomainError::new_validation(format!(
            "chat filter selected {} chats; narrow it to {CHAT_SEARCH_MAX_CHAT_IDS} or fewer",
            ids.len()
        ))
        .into());
    }
    let search = index.search(&normalized, &ids, signal).await;
    check_signal(signal)?;
    if access.executor_id.is_some() && registry.ownership_revision() != registry_revision {
        return Err(DomainError::new(
            ErrorCode::CLI_SERVICE_BUSY,
            "Chat ownership changed during search; retry the page",
            503,
            true,
        )
        .into());
    }
    let mut search = search?;
    search.query = normalized.query;
    let mut metadata = Vec::new();
    let mut scoped_results = Vec::with_capacity(search.results.len());
    let membership = projector.membership_snapshot();
    for hit in std::mem::take(&mut search.results) {
        let entry = ChatId::parse_str(&hit.chat_id)
            .ok()
            .filter(|id| access.permits_chat(registry, id))
            .map(|id| projector.build_one_with_membership(&id, &membership))
            .transpose()?
            .flatten();
        if let Some(entry) = entry {
            if !access.includes(entry.executor_id.as_deref()) {
                search.removed_stale_result_count += 1;
                continue;
            }
            metadata.push(entry.0.into());
        } else if access.executor_id.is_some() {
            search.removed_stale_result_count += 1;
            continue;
        }
        scoped_results.push(hit);
    }
    search.results = scoped_results;
    let reply = SearchTranscriptsPage {
        search,
        candidate_chat_count: ids.len(),
        metadata,
    };
    let (reply, size) = tokio::task::spawn_blocking(move || {
        let bytes = garcon_js::json::to_vec(&reply)?;
        Ok::<_, serde_json::Error>((reply, bytes.len()))
    })
    .await??;
    check_signal(signal)?;
    if access.executor_id.is_some() && registry.ownership_revision() != registry_revision {
        return Err(DomainError::new(
            ErrorCode::CLI_SERVICE_BUSY,
            "Chat ownership changed during search; retry the page",
            503,
            true,
        )
        .into());
    }
    if size > max_result_bytes {
        return Err(DomainError::new(
            ErrorCode::CLI_RESULT_TOO_LARGE,
            "Search page exceeds its byte limit; narrow the filter or page size",
            413,
            false,
        )
        .into());
    }
    Ok(reply)
}
