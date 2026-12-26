use std::collections::{HashSet, VecDeque};

use garcon_js::{
    Number,
    clock::{parse_iso_timestamp, to_iso_string},
    is_safe_integer,
    json::as_number,
    trim, unicode, utf16,
};
use icu_normalizer::DecomposingNormalizer;
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeStruct};
use serde_json::{Map, Value};

use crate::chat_filter_query::{
    ChatFilterTerm, filter_whitespace, has_chat_filter_whitespace, parse_chat_filter_query,
    tokenize_chat_filter,
};
use crate::js_safe_u64::JsSafeU64;

pub const CHAT_SEARCH_MAX_TERMS: usize = 16;
pub const CHAT_SEARCH_MAX_WORDS: usize = 32;
pub const CHAT_SEARCH_MAX_COMPILED_QUERY_BYTES: usize = 64 * 1024;
pub const CHAT_SEARCH_MIN_PREFIX_CHARS: usize = 3;
pub const CHAT_SEARCH_DEFAULT_PAGE_SIZE: u64 = 20;
pub const CHAT_SEARCH_MAX_PAGE_SIZE: u64 = 100;
pub const CHAT_SEARCH_MAX_PREFIX_SIZE: u64 = 500;
pub const CHAT_SEARCH_MAX_OFFSET: u64 = 9_999;
pub const CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT: usize = 3;
pub const CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT: usize = 20;
pub const CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS: usize = 520;
pub const CHAT_SEARCH_MAX_CHAT_IDS: usize = 10_000;
pub const CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSearchRole {
    User,
    Assistant,
    Tool,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSearchSort {
    Relevance,
    Activity,
    Created,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSearchResultMode {
    Page,
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatSearchQueryV1 {
    pub version: u8,
    pub clauses: Vec<ChatSearchClauseV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ChatSearchClauseV1 {
    Phrase {
        tokens: Vec<ChatSearchTokenV1>,
    },
    AllWords {
        tokens: Vec<ChatSearchTokenV1>,
    },
    Literal {
        text: String,
        tokens: Vec<ChatSearchTokenV1>,
    },
}

impl ChatSearchClauseV1 {
    pub fn tokens(&self) -> &[ChatSearchTokenV1] {
        match self {
            Self::Phrase { tokens } | Self::AllWords { tokens } | Self::Literal { tokens, .. } => {
                tokens
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSearchTokenMatch {
    Exact,
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatSearchTokenV1 {
    pub text: String,
    pub normalized: String,
    #[serde(rename = "match")]
    pub match_kind: ChatSearchTokenMatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<ChatSearchRole>,
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_tokens: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<ChatSearchSort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<ChatSearchResultMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet_limit: Option<Number>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSearchAllowedChat {
    pub chat_id: String,
    pub transcript_view_id: String,
    pub through_ordinal: u64,
}

macro_rules! coerced_names {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant,)+
            #[serde(untagged)]
            CoercedArray([Box<$name>; 1]),
        }

        impl $name {
            fn deserialize_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = String::deserialize(deserializer)?;
                match value.as_str() {
                    $($text => Ok(Self::$variant),)+
                    _ => Err(de::Error::unknown_variant(&value, &[$($text),+])),
                }
            }
        }
    };
}

coerced_names!(ChatSearchSnippetRole { User => "user", Assistant => "assistant", Tool => "tool", System => "system" });
impl From<ChatSearchRole> for ChatSearchSnippetRole {
    fn from(role: ChatSearchRole) -> Self {
        match role {
            ChatSearchRole::User => Self::User,
            ChatSearchRole::Assistant => Self::Assistant,
            ChatSearchRole::Tool => Self::Tool,
            ChatSearchRole::System => Self::System,
        }
    }
}

coerced_names!(ChatSearchFailureStage { Adoption => "adoption", Ledger => "ledger", Indexing => "indexing" });
coerced_names!(ChatSearchFailureRecovery { SourceRequired => "source-required", IndexRetry => "index-retry", Unknown => "unknown" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSearchSnippet {
    #[serde(deserialize_with = "safe_count")]
    pub ordinal: u64,
    #[serde(deserialize_with = "ChatSearchSnippetRole::deserialize_name")]
    pub role: ChatSearchSnippetRole,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub timestamp: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchNavigateRequest {
    #[serde(deserialize_with = "navigation_id")]
    pub chat_id: String,
    #[serde(deserialize_with = "navigation_id")]
    pub transcript_view_id: String,
    pub ordinal: std::num::NonZeroU64,
}

fn navigation_id<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let id = String::deserialize(input)?;
    if id.is_empty() {
        return Err(de::Error::custom("expected a nonempty navigation ID"));
    }
    Ok(id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchNavigateResponse {
    pub chat_id: String,
    pub ordinal: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchResult {
    pub chat_id: String,
    pub transcript_view_id: String,
    pub score: Number,
    #[serde(deserialize_with = "safe_count")]
    pub matched_message_count: u64,
    pub snippets: Vec<ChatSearchSnippet>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchIndexStatus {
    #[serde(deserialize_with = "safe_count")]
    pub indexed_chat_count: u64,
    #[serde(deserialize_with = "safe_count")]
    pub pending_chat_count: u64,
    #[serde(deserialize_with = "safe_count")]
    pub failed_chat_count: u64,
    #[serde(deserialize_with = "safe_count")]
    pub unindexed_chat_count: u64,
    #[serde(deserialize_with = "safe_count")]
    pub unsupported_chat_count: u64,
    pub results_truncated: bool,
    pub failed_chats: Vec<ChatSearchFailedChat>,
    #[serde(deserialize_with = "safe_count")]
    pub failed_chats_omitted_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchFailedChat {
    pub chat_id: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub transcript_view_id: Option<String>,
    #[serde(deserialize_with = "ChatSearchFailureStage::deserialize_name")]
    pub stage: ChatSearchFailureStage,
    pub error_code: String,
    #[serde(deserialize_with = "nullable_safe_count")]
    pub indexed_through_ordinal: Option<u64>,
    #[serde(deserialize_with = "nullable_safe_count")]
    pub target_through_ordinal: Option<u64>,
    #[serde(deserialize_with = "ChatSearchFailureRecovery::deserialize_name")]
    pub recovery: ChatSearchFailureRecovery,
}

pub fn classify_chat_search_failure_recovery(
    stage: &ChatSearchFailureStage,
    error_code: &str,
) -> ChatSearchFailureRecovery {
    if matches!(
        stage,
        ChatSearchFailureStage::Adoption | ChatSearchFailureStage::Ledger
    ) || matches!(
        error_code,
        "HISTORY_LOAD_FAILED"
            | "LEDGER_FENCED"
            | "SOURCE_TRANSCRIPT_UNAVAILABLE"
            | "TRANSCRIPT_UNAVAILABLE"
    ) || error_code.starts_with("SQLITE_")
    {
        return ChatSearchFailureRecovery::SourceRequired;
    }
    if *stage == ChatSearchFailureStage::Indexing && error_code.starts_with("SEARCH_") {
        return ChatSearchFailureRecovery::IndexRetry;
    }
    ChatSearchFailureRecovery::Unknown
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchPage {
    #[serde(deserialize_with = "safe_count")]
    pub offset: u64,
    #[serde(deserialize_with = "safe_count")]
    pub limit: u64,
    #[serde(deserialize_with = "safe_count")]
    pub total: u64,
    pub has_more: bool,
    #[serde(deserialize_with = "nullable_safe_count")]
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchResponse {
    pub query: String,
    pub mode: ChatSearchResultMode,
    pub snippet_limit: Number,
    pub results: Vec<ChatSearchResult>,
    pub page: ChatSearchPage,
    pub index: ChatSearchIndexStatus,
    #[serde(deserialize_with = "safe_count")]
    pub removed_stale_result_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Invalid chat search response: {0}")]
pub struct InvalidChatSearchResponse(&'static str);

pub(crate) fn deserialize_workspace_search<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Box<ChatSearchResponse>, D::Error> {
    let mut unknown = false;
    let response = serde_ignored::deserialize(deserializer, |_| unknown = true)?;
    if unknown {
        return Err(de::Error::custom("unknown workspace search response field"));
    }
    Ok(response)
}

impl ChatSearchResponse {
    pub fn validate_for(
        &self,
        request: &ChatSearchRequest,
    ) -> Result<(), InvalidChatSearchResponse> {
        use InvalidChatSearchResponse as Invalid;
        if self.query != request.query {
            return Err(Invalid("query does not match request"));
        }
        let mode = request.mode.unwrap_or(ChatSearchResultMode::Page);
        if self.mode != mode {
            return Err(Invalid("mode does not match request"));
        }
        let snippet_limit = request
            .snippet_limit
            .unwrap_or(Number(CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT as f64));
        if self.snippet_limit != snippet_limit {
            return Err(Invalid("snippetLimit does not match request"));
        }
        let ChatSearchPage {
            offset,
            limit,
            total,
            has_more,
            next_offset,
        } = self.page;
        let maximum_limit = if mode == ChatSearchResultMode::Prefix {
            CHAT_SEARCH_MAX_PREFIX_SIZE
        } else {
            CHAT_SEARCH_MAX_PAGE_SIZE
        };
        if offset > CHAT_SEARCH_MAX_OFFSET
            || offset as f64 != request.offset.unwrap_or(Number(0.0)).0
        {
            return Err(Invalid("offset does not match request"));
        }
        if !(1..=maximum_limit).contains(&limit)
            || limit as f64
                != request
                    .limit
                    .unwrap_or(Number(CHAT_SEARCH_DEFAULT_PAGE_SIZE as f64))
                    .0
        {
            return Err(Invalid("limit does not match request"));
        }
        if mode == ChatSearchResultMode::Prefix && (offset != 0 || snippet_limit.0 != 1.0) {
            return Err(Invalid("prefix projection"));
        }
        if has_more != next_offset.is_some() {
            return Err(Invalid("cursor presence"));
        }
        if next_offset.is_some_and(|next| {
            next <= offset || next > CHAT_SEARCH_MAX_OFFSET || next > offset + limit || next > total
        }) {
            return Err(Invalid("cursor bounds"));
        }
        let visible = self.results.len() as u64;
        let accounted = visible.saturating_add(self.removed_stale_result_count);
        if accounted > limit || accounted > total.saturating_sub(offset) {
            return Err(Invalid("result window"));
        }
        if self.results.iter().any(|result| {
            result.chat_id.is_empty()
                || result.transcript_view_id.is_empty()
                || !result.score.0.is_finite()
                || result.snippets.len() as f64 > snippet_limit.0
                || result.snippets.iter().any(|snippet| {
                    snippet.ordinal == 0
                        || request
                            .role
                            .is_some_and(|role| ChatSearchSnippetRole::from(role) != snippet.role)
                })
        }) {
            return Err(Invalid("result"));
        }
        self.index.validate_failed_chats()
    }
}

impl ChatSearchIndexStatus {
    fn validate_failed_chats(&self) -> Result<(), InvalidChatSearchResponse> {
        let mut seen = HashSet::new();
        if self.failed_chats.len() > CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS
            || self
                .failed_chat_count
                .checked_sub(self.failed_chats_omitted_count)
                != Some(self.failed_chats.len() as u64)
            || self.failed_chats.iter().any(|chat| {
                chat.chat_id.len() != 16
                    || !chat.chat_id.bytes().all(|byte| byte.is_ascii_digit())
                    || !seen.insert(chat.chat_id.as_str())
                    || chat
                        .transcript_view_id
                        .as_ref()
                        .is_some_and(|id| id.is_empty() || utf16::len(id) > 512)
                    || !valid_error_code(&chat.error_code)
                    || chat
                        .indexed_through_ordinal
                        .zip(chat.target_through_ordinal)
                        .is_some_and(|(indexed, target)| indexed > target)
            })
        {
            return Err(InvalidChatSearchResponse("failed chat details"));
        }
        Ok(())
    }
}

pub fn compile_chat_search_query(query: &str, text_tokens: Option<&[String]>) -> ChatSearchQueryV1 {
    let terms = if let Some(tokens) = text_tokens.filter(|tokens| !tokens.is_empty()) {
        let mut originals: IndexMap<String, VecDeque<_>> = IndexMap::new();
        for term in parse_chat_filter_query(query).text_terms {
            originals
                .entry(trim(&term.text).to_lowercase())
                .or_default()
                .push_back(term);
        }
        tokens
            .iter()
            .map(|text| {
                originals
                    .get_mut(&trim(text).to_lowercase())
                    .and_then(VecDeque::pop_front)
                    .unwrap_or_else(|| ChatFilterTerm {
                        text: text.clone(),
                        quoted: has_chat_filter_whitespace(text),
                        source: text.clone(),
                    })
            })
            .collect()
    } else {
        tokenize_chat_filter(trim(query))
    };
    let clauses = terms
        .iter()
        .enumerate()
        .map(|(index, term)| {
            compile_search_clause(
                term,
                text_tokens
                    .and_then(|tokens| tokens.get(index))
                    .map(String::as_str),
            )
        })
        .filter(|clause| !clause.tokens().is_empty())
        .collect();
    ChatSearchQueryV1 {
        version: 1,
        clauses,
    }
}

fn compile_search_clause(term: &ChatFilterTerm, browser_text: Option<&str>) -> ChatSearchClauseV1 {
    let is_word = |category: unicode::Category| category.is_letter() || category.is_number();
    let source_text = if term.quoted && !term.source.starts_with(['"', '\'']) {
        &term.source
    } else {
        &term.text
    };
    let literal = source_text.chars().any(|ch| {
        let category = unicode::category(ch);
        !is_word(category) && !category.is_mark() && !category.is_format() && !filter_whitespace(ch)
    });
    let text = if literal {
        source_text
    } else {
        browser_text.unwrap_or(source_text)
    };
    let phrase = term.quoted || has_chat_filter_whitespace(text);
    let normalizer = DecomposingNormalizer::new_nfd();
    let tokens = text
        .split(|ch| ch != '_' && !is_word(unicode::category(ch)))
        .filter(|word| !word.is_empty())
        .map(|word| {
            let normalized = normalizer
                .normalize(word)
                .chars()
                .filter(|&ch| !unicode::category(ch).is_mark())
                .collect::<String>()
                .to_lowercase();
            let match_kind =
                if !literal && !phrase && word.chars().count() >= CHAT_SEARCH_MIN_PREFIX_CHARS {
                    ChatSearchTokenMatch::Prefix
                } else {
                    ChatSearchTokenMatch::Exact
                };
            ChatSearchTokenV1 {
                text: word.to_owned(),
                normalized,
                match_kind,
            }
        })
        .collect();
    if literal {
        ChatSearchClauseV1::Literal {
            text: text
                .split(filter_whitespace)
                .filter(|piece| !piece.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            tokens,
        }
    } else if phrase {
        ChatSearchClauseV1::Phrase { tokens }
    } else {
        ChatSearchClauseV1::AllWords { tokens }
    }
}

fn safe_count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    JsSafeU64::deserialize(deserializer).map(JsSafeU64::get)
}

fn nullable_safe_count<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    Option::<JsSafeU64>::deserialize(deserializer).map(|value| value.map(JsSafeU64::get))
}

fn nonnegative_integer(value: &Value) -> Option<u64> {
    as_number(value)
        .filter(|&number| is_safe_integer(number) && number >= 0.0)
        .map(|number| number as u64)
}

fn nullable<T>(
    value: Option<&Value>,
    parse: impl FnOnce(&Value) -> Option<T>,
) -> Option<Option<T>> {
    match value? {
        Value::Null => Some(None),
        value => parse(value).map(Some),
    }
}

fn valid_error_code(code: &str) -> bool {
    code.len() <= 64
        && code.as_bytes().split_first().is_some_and(|(first, rest)| {
            first.is_ascii_uppercase()
                && rest
                    .iter()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_')
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptSearchPhase {
    Disabled,
    Opening,
    Rebuilding,
    Ready,
    Degraded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSearchStatusV1 {
    pub version: u8,
    pub phase: TranscriptSearchPhase,
    pub chats: TranscriptSearchChatCounts,
    pub queued_jobs: u64,
    pub resync: Option<TranscriptSearchResync>,
    pub backlog_rows: u64,
    pub active_chat: Option<TranscriptSearchActiveChat>,
    pub last_error_code: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchChatCounts {
    #[serde(deserialize_with = "safe_count")]
    pub total: u64,
    #[serde(deserialize_with = "safe_count")]
    pub indexed: u64,
    #[serde(deserialize_with = "safe_count")]
    pub pending: u64,
    #[serde(deserialize_with = "safe_count")]
    pub failed: u64,
    #[serde(deserialize_with = "safe_count")]
    pub unindexed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TranscriptSearchResync {
    #[serde(deserialize_with = "safe_count")]
    pub completed_chats: u64,
    #[serde(deserialize_with = "safe_count")]
    pub total_chats: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchActiveChat {
    #[serde(deserialize_with = "safe_count")]
    pub position: u64,
    #[serde(deserialize_with = "safe_count")]
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TranscriptSearchQueryStatsV1 {
    #[serde(deserialize_with = "safe_count")]
    pub served: u64,
    #[serde(deserialize_with = "safe_count")]
    pub timed_out: u64,
    #[serde(deserialize_with = "safe_count")]
    pub rejected_busy: u64,
    #[serde(deserialize_with = "safe_count")]
    pub p50_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub p95_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub max_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub admission_p50_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub admission_p95_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub admission_max_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub total_p50_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub total_p95_ms: u64,
    #[serde(deserialize_with = "safe_count")]
    pub total_max_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptSearchStatusResponse {
    pub status: TranscriptSearchStatusV1,
    pub query_stats: TranscriptSearchQueryStatsV1,
}

impl Serialize for TranscriptSearchStatusResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let status = &self.status;
        let mut wire = serializer.serialize_struct("TranscriptSearchStatusResponse", 10)?;
        wire.serialize_field("version", &status.version)?;
        wire.serialize_field("phase", &status.phase)?;
        wire.serialize_field("chats", &status.chats)?;
        wire.serialize_field("queuedJobs", &status.queued_jobs)?;
        wire.serialize_field("resync", &status.resync)?;
        wire.serialize_field("backlogRows", &status.backlog_rows)?;
        wire.serialize_field("activeChat", &status.active_chat)?;
        wire.serialize_field("lastErrorCode", &status.last_error_code)?;
        wire.serialize_field("updatedAt", &status.updated_at)?;
        wire.serialize_field("queryStats", &self.query_stats)?;
        wire.end()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TranscriptSearchStatusWire {
    version: u8,
    phase: TranscriptSearchPhase,
    chats: TranscriptSearchChatCounts,
    #[serde(deserialize_with = "safe_count")]
    queued_jobs: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    resync: Option<TranscriptSearchResync>,
    #[serde(deserialize_with = "safe_count")]
    backlog_rows: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    active_chat: Option<TranscriptSearchActiveChat>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    last_error_code: Option<String>,
    updated_at: String,
    query_stats: TranscriptSearchQueryStatsV1,
}

impl<'de> Deserialize<'de> for TranscriptSearchStatusResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = TranscriptSearchStatusWire::deserialize(deserializer)?;
        let chats = wire.chats;
        if wire.version != 1
            || chats.indexed + chats.pending + chats.failed + chats.unindexed < chats.total
            || wire
                .resync
                .is_some_and(|resync| resync.completed_chats > resync.total_chats)
            || wire
                .active_chat
                .is_some_and(|active| active.position > active.total)
            || wire
                .last_error_code
                .as_deref()
                .is_some_and(|code| !valid_error_code(code))
            || !is_canonical_search_timestamp(&wire.updated_at)
        {
            return Err(de::Error::custom("invalid transcript search status"));
        }
        Ok(Self {
            status: TranscriptSearchStatusV1 {
                version: wire.version,
                phase: wire.phase,
                chats,
                queued_jobs: wire.queued_jobs,
                resync: wire.resync,
                backlog_rows: wire.backlog_rows,
                active_chat: wire.active_chat,
                last_error_code: wire.last_error_code,
                updated_at: wire.updated_at,
            },
            query_stats: wire.query_stats,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchRebuildResponse {
    pub success: bool,
    pub status: TranscriptSearchStatusResponse,
}

const TRANSCRIPT_SEARCH_STATUS_KEYS: &[&str] = &[
    "version",
    "phase",
    "chats",
    "queuedJobs",
    "resync",
    "backlogRows",
    "activeChat",
    "lastErrorCode",
    "updatedAt",
];
const TRANSCRIPT_SEARCH_CHAT_KEYS: &[&str] =
    &["total", "indexed", "pending", "failed", "unindexed"];
pub fn is_transcript_search_status_v1(value: &Value) -> Option<TranscriptSearchStatusV1> {
    if !has_exact_keys(value, TRANSCRIPT_SEARCH_STATUS_KEYS) {
        return None;
    }
    parse_status_fields(value)
}

fn parse_status_fields(value: &Value) -> Option<TranscriptSearchStatusV1> {
    if as_number(&value["version"]) != Some(1.0) {
        return None;
    }
    let phase = match value["phase"].as_str()? {
        "disabled" => TranscriptSearchPhase::Disabled,
        "opening" => TranscriptSearchPhase::Opening,
        "rebuilding" => TranscriptSearchPhase::Rebuilding,
        "ready" => TranscriptSearchPhase::Ready,
        "degraded" => TranscriptSearchPhase::Degraded,
        "failed" => TranscriptSearchPhase::Failed,
        _ => return None,
    };
    let chats = parse_chat_counts(&value["chats"])?;
    let queued_jobs = nonnegative_integer(&value["queuedJobs"])?;
    let backlog_rows = nonnegative_integer(&value["backlogRows"])?;
    let resync = nullable(value.get("resync"), parse_resync)?;
    let active_chat = nullable(value.get("activeChat"), parse_active_chat)?;
    let last_error_code = nullable(value.get("lastErrorCode"), |code| {
        code.as_str()
            .filter(|code| valid_error_code(code))
            .map(str::to_owned)
    })?;
    let updated_at = value["updatedAt"].as_str()?;
    if !is_canonical_search_timestamp(updated_at) {
        return None;
    }
    Some(TranscriptSearchStatusV1 {
        version: 1,
        phase,
        chats,
        queued_jobs,
        resync,
        backlog_rows,
        active_chat,
        last_error_code,
        updated_at: updated_at.to_owned(),
    })
}

fn is_canonical_search_timestamp(updated_at: &str) -> bool {
    parse_iso_timestamp(updated_at)
        .and_then(|value| to_iso_string(value).ok())
        .as_deref()
        == Some(updated_at)
}

fn parse_chat_counts(value: &Value) -> Option<TranscriptSearchChatCounts> {
    if !has_exact_keys(value, TRANSCRIPT_SEARCH_CHAT_KEYS) {
        return None;
    }
    let total = nonnegative_integer(&value["total"])?;
    let indexed = nonnegative_integer(&value["indexed"])?;
    let pending = nonnegative_integer(&value["pending"])?;
    let failed = nonnegative_integer(&value["failed"])?;
    let unindexed = nonnegative_integer(&value["unindexed"])?;
    (indexed + pending + failed + unindexed >= total).then_some(TranscriptSearchChatCounts {
        total,
        indexed,
        pending,
        failed,
        unindexed,
    })
}

fn parse_resync(value: &Value) -> Option<TranscriptSearchResync> {
    if !has_exact_keys(value, &["completedChats", "totalChats"]) {
        return None;
    }
    let completed_chats = nonnegative_integer(&value["completedChats"])?;
    let total_chats = nonnegative_integer(&value["totalChats"])?;
    (total_chats >= completed_chats).then_some(TranscriptSearchResync {
        completed_chats,
        total_chats,
    })
}

fn parse_active_chat(value: &Value) -> Option<TranscriptSearchActiveChat> {
    if !has_exact_keys(value, &["position", "total"]) {
        return None;
    }
    let position = nonnegative_integer(&value["position"])?;
    let total = nonnegative_integer(&value["total"])?;
    (total >= position).then_some(TranscriptSearchActiveChat { position, total })
}

fn has_exact_keys(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|raw: &Map<String, Value>| {
        raw.len() == expected.len() && expected.iter().all(|key| raw.contains_key(*key))
    })
}
