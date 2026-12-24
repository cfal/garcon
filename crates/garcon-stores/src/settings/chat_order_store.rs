use std::{collections::HashSet, rc::Rc};

use garcon_base::log::{Logger, create_logger};
use garcon_contract::chat_id::ChatId;
use garcon_contract::chat_order_contracts::{
    ChatOrderBoundary, ChatOrderPlacement, ChatRelativePosition, PersistedChatOrderGroup,
    ReorderChatErrorCode, ReorderChatRequest, ReorderChatResponse, SetChatOrderStateResponse,
};
use garcon_contract::chat_order_sort::ChatOrderIdComparator;
use garcon_interface::domain_error::AssertAuthority;
use garcon_js::{collation::Collation, json, utf16};
use serde::Serialize;

use super::{ProjectSettings, SettingsChange, SettingsStore};
use super::{order_helpers::dedup, store::Mutation};
use crate::error::StoreResult;

impl SettingsStore {
    pub async fn reconcile_with_registry(&self, registered_chat_ids: &[ChatId]) -> StoreResult<()> {
        self.mutate(|settings| {
            let Some(order) = reconcile_order(
                &settings.pinned_chat_ids,
                &settings.normal_chat_ids,
                &settings.archived_chat_ids,
                registered_chat_ids.iter().map(ChatId::as_str),
            ) else {
                return Ok(Mutation::Unchanged(()));
            };
            settings.pinned_chat_ids = order.pinned_chat_ids;
            settings.normal_chat_ids = order.normal_chat_ids;
            settings.archived_chat_ids = order.archived_chat_ids;
            settings.remote_settings_version += u64::from(order.pinned_changed);
            Ok(Mutation::Save((), Vec::new()))
        })
        .await
    }

    pub async fn ensure_workflow_order(&self, id: &ChatId, archived: bool) -> StoreResult<()> {
        self.mutate(|settings| {
            if [
                &settings.pinned_chat_ids,
                &settings.normal_chat_ids,
                &settings.archived_chat_ids,
            ]
            .into_iter()
            .flatten()
            .any(|entry| entry == id.as_str())
            {
                return Ok(Mutation::Unchanged(()));
            }
            let group = if archived {
                &mut settings.archived_chat_ids
            } else {
                &mut settings.normal_chat_ids
            };
            group.insert(0, id.to_string());
            Ok(Mutation::Save((), vec![list_change("chat-added", id)]))
        })
        .await
    }

    pub async fn ensure_in_normal(&self, chat_id: &ChatId) -> StoreResult<()> {
        let chat_id = chat_id.as_str();
        self.mutate(|settings| {
            let before = pinned_order(settings);
            remove_from_lists(settings, chat_id);
            settings.normal_chat_ids.insert(0, chat_id.into());
            let mut events = pinned_version_change(settings, &before);
            events.push(list_change("chat-added", chat_id));
            Ok(Mutation::Save((), events))
        })
        .await
    }

    pub async fn insert_normal_chat_id_top(&self, chat_id: &ChatId) -> StoreResult<()> {
        let chat_id = chat_id.as_str();
        self.mutate(|settings| {
            move_to_top(&mut settings.normal_chat_ids, chat_id);
            Ok(Mutation::Save((), Vec::new()))
        })
        .await
    }

    pub async fn remove_from_all_order_lists(&self, chat_id: &ChatId) -> StoreResult<()> {
        let chat_id = chat_id.as_str();
        self.mutate(|settings| {
            let before = pinned_order(settings);
            if !remove_from_lists(settings, chat_id) {
                return Ok(Mutation::Unchanged(()));
            }
            Ok(Mutation::Save((), pinned_version_change(settings, &before)))
        })
        .await
    }

    pub async fn toggle_pin(&self, chat_id: &str) -> StoreResult<bool> {
        self.mutate(|settings| {
            let was_pinned = remove_id(&mut settings.pinned_chat_ids, chat_id);
            if was_pinned {
                move_to_top(&mut settings.normal_chat_ids, chat_id);
            } else {
                remove_id(&mut settings.normal_chat_ids, chat_id);
                remove_id(&mut settings.archived_chat_ids, chat_id);
                if settings.ui["pinnedInsertPosition"].as_str() == Some("bottom") {
                    settings.pinned_chat_ids.push(chat_id.into());
                } else {
                    settings.pinned_chat_ids.insert(0, chat_id.into());
                }
            }
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                !was_pinned,
                vec![
                    SettingsChange::RemoteSettings,
                    list_change("pinned-toggled", chat_id),
                ],
            ))
        })
        .await
    }

    pub async fn toggle_archive(&self, chat_id: &str) -> StoreResult<bool> {
        self.mutate(|settings| {
            let before = pinned_order(settings);
            let was_archived = remove_id(&mut settings.archived_chat_ids, chat_id);
            if was_archived {
                move_to_top(&mut settings.normal_chat_ids, chat_id);
            } else {
                remove_id(&mut settings.pinned_chat_ids, chat_id);
                remove_id(&mut settings.normal_chat_ids, chat_id);
                settings.archived_chat_ids.insert(0, chat_id.into());
            }
            let mut events = pinned_version_change(settings, &before);
            events.push(list_change("archive-toggled", chat_id));
            Ok(Mutation::Save(!was_archived, events))
        })
        .await
    }

    pub fn is_archived(&self, chat_id: &str) -> bool {
        self.snapshot()
            .archived_chat_ids
            .iter()
            .any(|id| id == chat_id)
    }

    pub async fn archive_workflow_branch(self: &Rc<Self>, ids: Vec<String>) -> StoreResult<()> {
        self.mutate_detached(move |settings| {
            let archived = settings.archived_chat_ids.iter().collect::<HashSet<_>>();
            let mut added = ids
                .into_iter()
                .filter(|id| !archived.contains(id))
                .collect::<Vec<_>>();
            if added.is_empty() {
                return Ok(Mutation::Unchanged(()));
            }
            let before = pinned_order(settings);
            let moving = added.iter().collect::<HashSet<_>>();
            settings.pinned_chat_ids.retain(|id| !moving.contains(id));
            settings.normal_chat_ids.retain(|id| !moving.contains(id));
            let mut events = pinned_version_change(settings, &before);
            events.extend(added.iter().map(|id| list_change("archive-toggled", id)));
            added.reverse();
            added.append(&mut settings.archived_chat_ids);
            settings.archived_chat_ids = added;
            Ok(Mutation::Save((), events))
        })
        .await
    }

    pub async fn set_archived(
        self: &Rc<Self>,
        chat_id: String,
        is_archived: bool,
        is_known_chat: impl Fn(&str) -> bool + 'static,
    ) -> StoreResult<ChatOrderStateMutationResult> {
        self.set_archived_with_authority(chat_id, is_archived, is_known_chat, None)
            .await
    }

    pub async fn set_archived_with_authority(
        self: &Rc<Self>,
        chat_id: String,
        is_archived: bool,
        is_known_chat: impl Fn(&str) -> bool + 'static,
        authority: Option<AssertAuthority>,
    ) -> StoreResult<ChatOrderStateMutationResult> {
        self.mutate_detached(move |settings| {
            if let Some(check) = authority {
                check()?;
            }
            let chat_id = chat_id.as_str();
            if !is_known_chat(chat_id) {
                return Ok(Mutation::Unchanged(session_not_found()));
            }
            let before = order_snapshot(settings);
            let before_pinned = pinned_order(settings);
            let current = resolve_or_reconcile_group(settings, chat_id);
            let mut order_group = current;
            if is_archived && current != PersistedChatOrderGroup::Archived {
                remove_from_every_order_group(settings, chat_id);
                settings.archived_chat_ids.insert(0, chat_id.into());
                order_group = PersistedChatOrderGroup::Archived;
            } else if !is_archived && current == PersistedChatOrderGroup::Archived {
                remove_from_every_order_group(settings, chat_id);
                settings.normal_chat_ids.insert(0, chat_id.into());
                order_group = PersistedChatOrderGroup::Normal;
            }
            let changed = before != order_snapshot(settings);
            let result = ChatOrderStateMutationResult::Saved(SetChatOrderStateResponse {
                success: true,
                chat_id: chat_id.to_owned(),
                order_group,
                is_pinned: order_group == PersistedChatOrderGroup::Pinned,
                is_archived: order_group == PersistedChatOrderGroup::Archived,
                changed,
            });
            if !changed {
                return Ok(Mutation::Unchanged(result));
            }
            let mut events = pinned_version_change(settings, &before_pinned);
            events.push(list_change("archive-toggled", chat_id));
            Ok(Mutation::Save(result, events))
        })
        .await
    }

    pub async fn set_pinned_with_authority(
        self: &Rc<Self>,
        chat_id: String,
        is_pinned: bool,
        is_known_chat: impl Fn(&str) -> bool + 'static,
        authority: Option<AssertAuthority>,
    ) -> StoreResult<ChatOrderStateMutationResult> {
        self.mutate_detached(move |settings| {
            if let Some(check) = authority {
                check()?;
            }
            if !is_known_chat(&chat_id) {
                return Ok(Mutation::Unchanged(session_not_found()));
            }
            let before = order_snapshot(settings);
            let before_pinned = pinned_order(settings);
            let mut group = resolve_or_reconcile_group(settings, &chat_id);
            if is_pinned && group != PersistedChatOrderGroup::Pinned {
                remove_from_every_order_group(settings, &chat_id);
                if settings.ui["pinnedInsertPosition"].as_str() == Some("bottom") {
                    settings.pinned_chat_ids.push(chat_id.clone());
                } else {
                    settings.pinned_chat_ids.insert(0, chat_id.clone());
                }
                group = PersistedChatOrderGroup::Pinned;
            } else if !is_pinned && group == PersistedChatOrderGroup::Pinned {
                remove_from_every_order_group(settings, &chat_id);
                settings.normal_chat_ids.insert(0, chat_id.clone());
                group = PersistedChatOrderGroup::Normal;
            }
            let changed = before != order_snapshot(settings);
            let result = ChatOrderStateMutationResult::Saved(SetChatOrderStateResponse {
                success: true,
                chat_id: chat_id.clone(),
                order_group: group,
                is_pinned: group == PersistedChatOrderGroup::Pinned,
                is_archived: group == PersistedChatOrderGroup::Archived,
                changed,
            });
            if !changed {
                return Ok(Mutation::Unchanged(result));
            }
            let mut events = pinned_version_change(settings, &before_pinned);
            events.push(list_change("pinned-toggled", &chat_id));
            Ok(Mutation::Save(result, events))
        })
        .await
    }

    pub async fn reorder_chat(
        self: &Rc<Self>,
        request: ReorderChatRequest,
        is_known_chat: impl Fn(&str) -> bool + 'static,
    ) -> StoreResult<Result<ReorderChatResponse, FailedChatReorder>> {
        self.mutate_detached(move |settings| {
            let ReorderChatRequest { chat_id, placement } = request;
            let not_found = |error: &str| {
                Mutation::Unchanged(Err(FailedChatReorder {
                    error: error.into(),
                    error_code: ReorderChatErrorCode::SessionNotFound,
                    status: 404,
                }))
            };
            if !is_known_chat(&chat_id) {
                return Ok(not_found("Chat not found"));
            }
            if let ChatOrderPlacement::Relative(relative) = &placement
                && !is_known_chat(&relative.reference_chat_id)
            {
                return Ok(not_found("Reference chat not found"));
            }
            let before = order_snapshot(settings);
            let group = resolve_or_reconcile_group(settings, &chat_id);
            if let ChatOrderPlacement::Relative(relative) = &placement
                && resolve_or_reconcile_group(settings, &relative.reference_chat_id) != group
            {
                return Ok(Mutation::Unchanged(Err(FailedChatReorder {
                    error: "Cross-group reorder is not allowed".into(),
                    error_code: ReorderChatErrorCode::OrderCrossGroup,
                    status: 400,
                })));
            }
            remove_from_every_order_group(settings, &chat_id);
            let target = match group {
                PersistedChatOrderGroup::Pinned => &mut settings.pinned_chat_ids,
                PersistedChatOrderGroup::Normal => &mut settings.normal_chat_ids,
                PersistedChatOrderGroup::Archived => &mut settings.archived_chat_ids,
            };
            let index = match placement {
                ChatOrderPlacement::Boundary(boundary) => match boundary.boundary {
                    ChatOrderBoundary::Top => 0,
                    ChatOrderBoundary::Bottom => target.len(),
                },
                ChatOrderPlacement::Relative(relative) => {
                    let index = target
                        .iter()
                        .position(|id| *id == relative.reference_chat_id)
                        .ok_or("Resolved reorder reference is absent")?;
                    index + usize::from(relative.position == ChatRelativePosition::After)
                }
            };
            target.insert(index, chat_id.clone());
            let changed = before != order_snapshot(settings);
            let result = Ok(ReorderChatResponse {
                success: true,
                chat_id: chat_id.clone(),
                order_group: group,
                changed,
            });
            if !changed {
                return Ok(Mutation::Unchanged(result));
            }
            let mut events = pinned_version_change(settings, &before[0]);
            events.push(list_change("chats-reordered", &chat_id));
            Ok(Mutation::Save(result, events))
        })
        .await
    }

    pub async fn sort_chat_order(
        &self,
        compare: &ChatOrderIdComparator<'_>,
        compare_pinned: Option<&ChatOrderIdComparator<'_>>,
    ) -> StoreResult<bool> {
        self.mutate(|settings| {
            let before = order_snapshot(settings);
            let mut anchor = None;
            for (index, list) in [
                &mut settings.pinned_chat_ids,
                &mut settings.normal_chat_ids,
                &mut settings.archived_chat_ids,
            ]
            .into_iter()
            .enumerate()
            {
                list.sort_by(|left, right| {
                    let rank = if index == 0
                        && let Some(compare_pinned) = &compare_pinned
                    {
                        compare_pinned(left, right)
                    } else {
                        compare(left, right)
                    };
                    rank.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
                });
                if anchor.is_none() && *list != before[index] {
                    anchor = list.first().cloned();
                }
            }
            let Some(anchor) = anchor else {
                return Ok(Mutation::Unchanged(false));
            };
            let before_pinned = dedup(before[0].iter().map(String::as_str));
            let mut events = pinned_version_change(settings, &before_pinned);
            events.push(list_change("chats-reordered", &anchor));
            Ok(Mutation::Save(true, events))
        })
        .await
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedChatReorder {
    pub error: String,
    pub error_code: ReorderChatErrorCode,
    pub status: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatOrderStateMutationResult {
    Saved(SetChatOrderStateResponse),
    Failed(FailedChatReorder),
}

fn session_not_found() -> ChatOrderStateMutationResult {
    ChatOrderStateMutationResult::Failed(FailedChatReorder {
        error: "Chat not found".into(),
        error_code: ReorderChatErrorCode::SessionNotFound,
        status: 404,
    })
}

type OrderSnapshot = [Vec<String>; 3];

fn order_snapshot(settings: &ProjectSettings) -> OrderSnapshot {
    [
        settings.pinned_chat_ids.clone(),
        settings.normal_chat_ids.clone(),
        settings.archived_chat_ids.clone(),
    ]
}

fn resolve_or_reconcile_group(
    settings: &mut ProjectSettings,
    chat_id: &str,
) -> PersistedChatOrderGroup {
    let (pinned, normal, archived) = (
        settings.pinned_chat_ids.iter().any(|id| id == chat_id),
        settings.normal_chat_ids.iter().any(|id| id == chat_id),
        settings.archived_chat_ids.iter().any(|id| id == chat_id),
    );
    match (pinned, normal, archived) {
        (true, _, _) => PersistedChatOrderGroup::Pinned,
        (_, true, _) => PersistedChatOrderGroup::Normal,
        (_, _, true) => PersistedChatOrderGroup::Archived,
        _ => {
            settings.normal_chat_ids.push(chat_id.to_owned());
            PersistedChatOrderGroup::Normal
        }
    }
}

fn remove_from_every_order_group(settings: &mut ProjectSettings, chat_id: &str) {
    for list in [
        &mut settings.pinned_chat_ids,
        &mut settings.normal_chat_ids,
        &mut settings.archived_chat_ids,
    ] {
        *list = dedup(list.iter().map(String::as_str))
            .into_iter()
            .filter(|id| id != chat_id)
            .collect();
    }
}

fn list_change(reason: &str, chat_id: &str) -> SettingsChange {
    SettingsChange::List {
        reason: reason.into(),
        chat_id: chat_id.into(),
    }
}

fn pinned_order(settings: &ProjectSettings) -> Vec<String> {
    dedup(settings.pinned_chat_ids.iter().map(String::as_str))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReconciledOrder {
    pinned_chat_ids: Vec<String>,
    normal_chat_ids: Vec<String>,
    archived_chat_ids: Vec<String>,
    pinned_changed: bool,
}

fn reconcile_order<'a>(
    pinned: &[String],
    normal: &[String],
    archived: &[String],
    registered: impl IntoIterator<Item = &'a str>,
) -> Option<ReconciledOrder> {
    const LIST_NAMES: [&str; 3] = ["pinnedChatIds", "normalChatIds", "archivedChatIds"];
    let logger = create_logger("settings:chat-order");
    let before_pinned = dedup(pinned.iter().map(String::as_str));
    let mut lists = [
        before_pinned.clone(),
        dedup(normal.iter().map(String::as_str)),
        dedup(archived.iter().map(String::as_str)),
    ];
    let registered: Vec<&str> = registered.into_iter().collect();
    let known: HashSet<&str> = registered.iter().copied().collect();
    let mut dirty = false;
    for (list, name) in lists.iter_mut().zip(LIST_NAMES) {
        let removed = remove_matching(list, |id| !known.contains(id));
        if !removed.is_empty() {
            logger.info(&format!(
                "chat-order: removed unknown chat IDs from {name}: {}",
                json::stringify(&serde_json::json!(removed))
            ));
            dirty = true;
        }
    }
    let mut claimed = HashSet::new();
    for (list, name) in lists.iter_mut().zip(LIST_NAMES) {
        let removed = remove_matching(list, |id| !claimed.insert(id.to_owned()));
        if !removed.is_empty() {
            logger.info(&format!(
                "chat-order: removed duplicate chat IDs from {name}: {}",
                json::stringify(&serde_json::json!(removed))
            ));
            dirty = true;
        }
    }
    let mut missing: Vec<String> = registered
        .iter()
        .filter(|id| claimed.insert((**id).to_owned()))
        .map(|id| (*id).to_owned())
        .collect();
    let [pinned_chat_ids, mut normal_chat_ids, archived_chat_ids] = lists;
    if !missing.is_empty() {
        let compare = Collation::english();
        missing.sort_by(|left, right| {
            utf16::len(right)
                .cmp(&utf16::len(left))
                .then_with(|| compare.compare(right, left))
        });
        logger.info(&format!(
            "chat-order: added missing chat IDs to normalChatIds: {}",
            json::stringify(&serde_json::json!(missing))
        ));
        missing.extend(normal_chat_ids);
        normal_chat_ids = missing;
        dirty = true;
    }
    dirty.then(|| ReconciledOrder {
        pinned_changed: pinned_chat_ids != before_pinned,
        pinned_chat_ids,
        normal_chat_ids,
        archived_chat_ids,
    })
}

fn remove_matching(ids: &mut Vec<String>, mut matches: impl FnMut(&str) -> bool) -> Vec<String> {
    let mut removed = Vec::new();
    ids.retain(|id| {
        if matches(id) {
            removed.push(id.clone());
            false
        } else {
            true
        }
    });
    removed
}

fn pinned_version_change(settings: &mut ProjectSettings, before: &[String]) -> Vec<SettingsChange> {
    if pinned_order(settings) == before {
        Vec::new()
    } else {
        settings.remote_settings_version += 1;
        vec![SettingsChange::RemoteSettings]
    }
}

fn remove_from_lists(settings: &mut ProjectSettings, chat_id: &str) -> bool {
    let pinned = remove_id(&mut settings.pinned_chat_ids, chat_id);
    let normal = remove_id(&mut settings.normal_chat_ids, chat_id);
    let archived = remove_id(&mut settings.archived_chat_ids, chat_id);
    pinned || normal || archived
}

fn remove_id(ids: &mut Vec<String>, chat_id: &str) -> bool {
    let before = ids.len();
    ids.retain(|id| id != chat_id);
    ids.len() != before
}

fn move_to_top(ids: &mut Vec<String>, chat_id: &str) {
    remove_id(ids, chat_id);
    ids.insert(0, chat_id.into());
}

#[cfg(test)]
mod chat_order_state_tests;
#[cfg(test)]
mod registry_reconciliation_tests;
