use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use garcon_base::{errors::abort_error_with_message, event_loop::EventLoopSteps};
use garcon_contract::{
    chat_filter_query::{
        ChatFilterLineage, ChatFilterSpec, ChatFilterTarget, is_empty_filter, matches_chat_filter,
        parse_chat_filter_query, tokenize_chat_filter,
    },
    chat_id::ChatId,
    chat_list::ChatListEntry,
    chat_order_sort::{ChatOrderTimestamps, chat_activity_time_ms},
    error_codes::ErrorCode,
    executors::effective_executor_id,
    native_session_lookup::parse_native_session_id,
    script::{ScriptChatItem, ScriptChatListPage},
    workspace_reads::{
        ChatCatalogItem, ChatCatalogPage, ChatPage, LIST_CHATS_MAX_LIMIT, ListChatsPage,
        ListChatsRequest, WorkspaceChatSummary,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use tokio_util::sync::CancellationToken;

use crate::{
    chat_list_projector::ChatListProjector,
    store::{ChatOwnership, ChatRegistry},
};

mod search;
#[cfg(test)]
mod tests;
mod window;

pub use search::{
    ChatSearchDep, NormalizedChatSearchRequest, script_search_transcripts, search_transcripts,
};
pub use window::read_chat;

const MAX_SAFE_OFFSET: u64 = 9_007_199_254_740_991;
const MAX_FILTER_BYTES: usize = 16 * 1024;
const PAGE_TOO_LARGE: &str = "chat list result exceeds its byte limit";

#[derive(Debug, Clone, Copy)]
pub struct ChatListAccess<'a> {
    pub executor_id: Option<&'a str>,
    pub transcript_previews: bool,
}

impl ChatListAccess<'_> {
    pub fn includes(&self, executor_id: Option<&str>) -> bool {
        self.executor_id.is_none_or(|allowed| {
            allowed == executor_id.unwrap_or(garcon_contract::executors::LOCAL_EXECUTOR_ID)
        })
    }

    fn permits_chat(&self, registry: &ChatRegistry, chat: &ChatId) -> bool {
        self.executor_id
            .is_none_or(|executor| registry.chat_ownership(chat, executor).is_some())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ChatMatchOrder {
    Registry,
    Activity,
    Created,
}

pub fn checked_chat_filter(filter: Option<&str>) -> Result<ChatFilterSpec, DomainError> {
    let filter = filter.unwrap_or_default();
    if filter.len() > MAX_FILTER_BYTES {
        return Err(DomainError::new_validation("chat filter exceeds 16 KiB"));
    }
    let parsed = parse_chat_filter_query(filter);
    if let Some(token) = parsed.invalid_tokens.first() {
        return Err(DomainError::new_validation(format!(
            "invalid chat filter token: {token}"
        )));
    }
    Ok(parsed.spec)
}

pub fn script_chat_filter(
    filter: Option<&str>,
) -> Result<(ChatFilterSpec, Vec<String>), DomainError> {
    let mut rest = Vec::new();
    let mut sessions = Vec::new();
    for term in tokenize_chat_filter(filter.unwrap_or_default()) {
        if !term.quoted_word()
            && let Some((operator, value)) = term.text.split_once(':')
            && operator.eq_ignore_ascii_case("session")
        {
            if parse_native_session_id(&serde_json::Value::String(value.to_owned())).is_err() {
                return Err(DomainError::new_validation(format!(
                    "invalid chat filter token: {}",
                    term.text
                )));
            }
            if !sessions.iter().any(|seen| seen == value) {
                sessions.push(value.to_owned());
            }
            continue;
        }
        rest.push(term.source);
    }
    Ok((checked_chat_filter(Some(&rest.join(" ")))?, sessions))
}

fn retain_script_chats(
    registry: &ChatRegistry,
    access: ChatListAccess<'_>,
    sessions: &[String],
    ids: &mut Vec<ChatId>,
) {
    if access.executor_id.is_none() {
        ids.retain(|id| {
            registry.chat_mutation_durability(id) == crate::store::ChatMutationDurability::Confirmed
        });
    }
    if sessions.is_empty() {
        return;
    }
    let mut matched: HashSet<ChatId> = HashSet::new();
    for session in sessions {
        for (id, _) in registry.native_session_chats(session, None) {
            matched.insert(id);
        }
    }
    ids.retain(|id| matched.contains(id));
}

fn matches(chat: &ChatListEntry, filter: &ChatFilterSpec, access: ChatListAccess<'_>) -> bool {
    if is_empty_filter(filter) {
        return true;
    }
    matches_chat_filter(
        &ChatFilterTarget {
            id: chat.id.to_string(),
            parent_chat_id: chat.parent_chat_id.as_ref().map(ToString::to_string),
            lineage: chat.lineage.as_ref().map(|lineage| ChatFilterLineage {
                source_chat_id: lineage.source_chat_id.to_string(),
            }),
            title: chat.title.clone(),
            project_path: chat.project_path.clone(),
            agent_id: chat.agent_id.clone(),
            model: chat.model.clone(),
            tags: chat.tags.clone(),
            is_processing: chat.is_processing,
            is_unread: chat.is_unread,
            is_pinned: chat.is_pinned,
            is_archived: chat.is_archived,
            created_at: chat.activity.created_at.clone(),
            last_activity_at: chat.activity.last_activity_at.clone(),
            first_message: access
                .transcript_previews
                .then_some(chat.preview.first_message.as_ref())
                .flatten()
                .cloned(),
            last_message: access
                .transcript_previews
                .then(|| chat.preview.last_message.clone()),
        },
        filter,
    )
}

fn check_signal(signal: &CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err(abort_error_with_message("Aborted").into());
    }
    Ok(())
}

pub async fn matching_chat_ids(
    registry: &ChatRegistry,
    projector: &ChatListProjector,
    filter: &ChatFilterSpec,
    access: ChatListAccess<'_>,
    order: ChatMatchOrder,
    signal: &CancellationToken,
) -> ExecutorResult<Vec<ChatId>> {
    Ok(
        select_chats(registry, projector, filter, access, order, signal)
            .await?
            .0,
    )
}

type SelectedOwners = HashMap<ChatId, ChatOwnership>;

fn still_owned(registry: &ChatRegistry, owners: &SelectedOwners, executor: &str, id: &str) -> bool {
    owners
        .get(id)
        .is_some_and(|token| registry.chat_ownership(id, executor).as_ref() == Some(token))
}

async fn select_chats(
    registry: &ChatRegistry,
    projector: &ChatListProjector,
    filter: &ChatFilterSpec,
    access: ChatListAccess<'_>,
    order: ChatMatchOrder,
    signal: &CancellationToken,
) -> ExecutorResult<(Vec<ChatId>, SelectedOwners)> {
    check_signal(signal)?;
    let mut owners = HashMap::new();
    let membership = projector.membership_snapshot();
    let mut steps = EventLoopSteps::new("workspace.chat_filter");
    let mut matched = Vec::new();
    for id in registry.list_chat_ids() {
        if steps.due() {
            steps.next().await;
            check_signal(signal)?;
        }
        if !access.permits_chat(registry, &id) {
            continue;
        }
        let Some(mut entry) = projector.build_one_with_membership(&id, &membership)? else {
            continue;
        };
        if !access.transcript_previews {
            entry.0.title = projector.metadata_only_title(&id);
        }
        if matches(&entry, filter, access) {
            if let Some(executor) = access.executor_id {
                let Some(token) = registry.chat_ownership(&id, executor) else {
                    continue;
                };
                owners.insert(id.clone(), token);
            }
            let time = match order {
                ChatMatchOrder::Registry => 0,
                ChatMatchOrder::Activity | ChatMatchOrder::Created => {
                    let timestamps = ChatOrderTimestamps {
                        id: id.to_string(),
                        created_at: entry.0.activity.created_at,
                        last_activity_at: entry.0.activity.last_activity_at,
                    };
                    match order {
                        ChatMatchOrder::Created => {
                            garcon_contract::chat_order_sort::chat_creation_time_ms(&timestamps)
                        }
                        _ => chat_activity_time_ms(&timestamps),
                    }
                }
            };
            matched.push((Reverse(time), id));
        }
    }
    let mut ids: Vec<ChatId> = tokio::task::spawn_blocking(move || {
        if !matches!(order, ChatMatchOrder::Registry) {
            matched.sort_unstable();
        }
        matched.into_iter().map(|(_, id)| id).collect()
    })
    .await?;
    check_signal(signal)?;
    if let Some(executor) = access.executor_id {
        ids.retain(|id| still_owned(registry, &owners, executor, id));
    }
    Ok((ids, owners))
}

pub async fn list_chats(
    registry: &ChatRegistry,
    projector: &ChatListProjector,
    request: &ListChatsRequest,
    access: ChatListAccess<'_>,
    max_result_bytes: usize,
    signal: &CancellationToken,
) -> ExecutorResult<ListChatsPage> {
    let (items, page) = build_page(
        registry,
        projector,
        request,
        access,
        PageLimit {
            signal,
            bytes: max_result_bytes,
            items_field: "items",
            too_large: || {
                DomainError::new(ErrorCode::CLI_RESULT_TOO_LARGE, PAGE_TOO_LARGE, 413, false)
            },
        },
        |entry| WorkspaceChatSummary {
            reference: None,
            turn_id: None,
            executor_id: effective_executor_id(entry.executor_id.as_deref()),
            chat_id: entry.id,
            title: entry.title,
            agent_id: entry.agent_id,
            archived: entry.is_archived,
            processing_phase: entry.processing_phase,
        },
    )
    .await?;
    Ok(ListChatsPage { items, page })
}

pub async fn chat_catalog(
    registry: &ChatRegistry,
    projector: &ChatListProjector,
    request: &ListChatsRequest,
    access: ChatListAccess<'_>,
    max_result_bytes: usize,
    signal: &CancellationToken,
) -> ExecutorResult<ChatCatalogPage> {
    let (chats, page) = build_page(
        registry,
        projector,
        request,
        access,
        PageLimit {
            signal,
            bytes: max_result_bytes,
            items_field: "chats",
            too_large: || DomainError::new_validation(PAGE_TOO_LARGE),
        },
        ChatCatalogItem::from,
    )
    .await?;
    Ok(ChatCatalogPage { chats, page })
}

struct PageLimit<'a> {
    signal: &'a CancellationToken,
    bytes: usize,
    items_field: &'static str,
    too_large: fn() -> DomainError,
}

async fn build_page<T: serde::Serialize>(
    registry: &ChatRegistry,
    projector: &ChatListProjector,
    request: &ListChatsRequest,
    access: ChatListAccess<'_>,
    limit: PageLimit<'_>,
    project: impl Fn(ChatListEntry) -> T,
) -> ExecutorResult<(Vec<T>, ChatPage)> {
    if !(1..=LIST_CHATS_MAX_LIMIT).contains(&request.limit) || request.offset > MAX_SAFE_OFFSET {
        return Err(DomainError::new_validation("invalid chat list pagination").into());
    }
    let filter = checked_chat_filter(request.filter.as_deref())?;
    let ids = matching_chat_ids(
        registry,
        projector,
        &filter,
        access,
        ChatMatchOrder::Activity,
        limit.signal,
    )
    .await?;
    let membership = projector.membership_snapshot();
    let total = ids.len() as u64;
    let mut result = Vec::new();
    let mut consumed = 0;
    let mut item_bytes = 0;
    for id in ids
        .iter()
        .skip(usize::try_from(request.offset).unwrap_or(usize::MAX))
        .take(request.limit as usize)
    {
        check_signal(limit.signal)?;
        if !access.permits_chat(registry, id) {
            consumed += 1;
            continue;
        }
        let Some(mut entry) = projector.build_one_with_membership(id, &membership)? else {
            consumed += 1;
            continue;
        };
        if !access.transcript_previews {
            entry.0.title = projector.metadata_only_title(id);
        }
        let item = project(entry.0);
        let bytes = serde_json::to_vec(&item)?.len() + usize::from(!result.is_empty());
        let envelope = page_envelope(limit.items_field, &page_range(request, total, consumed + 1))?;
        if envelope.saturating_add(item_bytes).saturating_add(bytes) > limit.bytes {
            if result.is_empty() {
                return Err((limit.too_large)().into());
            }
            break;
        }
        result.push(item);
        item_bytes += bytes;
        consumed += 1;
    }
    let page = page_range(request, total, consumed);
    if page_envelope(limit.items_field, &page)?.saturating_add(item_bytes) > limit.bytes {
        return Err((limit.too_large)().into());
    }
    Ok((result, page))
}

fn page_envelope(field: &str, page: &ChatPage) -> Result<usize, serde_json::Error> {
    let empty = serde_json::json!({(field): [], "page": page});
    Ok(serde_json::to_vec(&empty)?.len())
}

pub async fn script_chat_list(
    registry: &ChatRegistry,
    projector: &ChatListProjector,
    request: &ListChatsRequest,
    access: ChatListAccess<'_>,
    parent: Option<&str>,
    max_result_bytes: usize,
    signal: &CancellationToken,
) -> ExecutorResult<ScriptChatListPage> {
    if !(1..=LIST_CHATS_MAX_LIMIT).contains(&request.limit) || request.offset > MAX_SAFE_OFFSET {
        return Err(DomainError::new_validation("invalid chat list pagination").into());
    }
    let (filter, sessions) = script_chat_filter(request.filter.as_deref())?;
    let mut ids = matching_chat_ids(
        registry,
        projector,
        &filter,
        access,
        ChatMatchOrder::Activity,
        signal,
    )
    .await?;
    retain_script_chats(registry, access, &sessions, &mut ids);
    let membership = projector.membership_snapshot();
    let total = ids.len() as u64;
    let envelope = serde_json::to_vec(&ScriptChatListPage {
        items: Vec::new(),
        total,
        next_offset: Some(u64::MAX),
    })?
    .len();
    let mut items: Vec<ScriptChatItem> = Vec::new();
    let mut consumed = 0_u64;
    let mut item_bytes = 0_usize;
    for id in ids
        .iter()
        .skip(usize::try_from(request.offset).unwrap_or(usize::MAX))
        .take(request.limit as usize)
    {
        check_signal(signal)?;
        if !access.permits_chat(registry, id) {
            consumed += 1;
            continue;
        }
        let Some(mut entry) = projector.build_one_with_membership(id, &membership)? else {
            consumed += 1;
            continue;
        };
        if !access.transcript_previews {
            entry.0.title = projector.metadata_only_title(id);
        }
        let processing_phase = entry.processing_phase;
        let mut item = ScriptChatItem::from_catalog(
            ChatCatalogItem::from(entry.0),
            processing_phase,
            projector.run_outcome(id),
        );
        if let Some(parent) = parent
            && let Some(current) = registry.get_chat(id.as_str())
            && let Some(launch) = current.script_launch
            && launch.parent_chat_id.as_str() == parent
            && current.parent_chat_id.as_deref() == Some(parent)
        {
            item.reference = launch.reference;
        }
        let added = serde_json::to_vec(&item)?.len() + usize::from(!items.is_empty());
        if envelope.saturating_add(item_bytes).saturating_add(added) > max_result_bytes {
            if items.is_empty() {
                return Err(DomainError::new(
                    ErrorCode::CLI_RESULT_TOO_LARGE,
                    PAGE_TOO_LARGE,
                    413,
                    false,
                )
                .into());
            }
            break;
        }
        item_bytes += added;
        items.push(item);
        consumed += 1;
    }
    let next = request.offset + consumed;
    Ok(ScriptChatListPage {
        items,
        total,
        next_offset: (next < total).then_some(next),
    })
}

fn page_range(request: &ListChatsRequest, total: u64, consumed: u64) -> ChatPage {
    let next = request.offset + consumed;
    let has_more = next < total;
    ChatPage {
        offset: request.offset,
        limit: request.limit,
        total,
        has_more,
        next_offset: has_more.then_some(next),
    }
}
