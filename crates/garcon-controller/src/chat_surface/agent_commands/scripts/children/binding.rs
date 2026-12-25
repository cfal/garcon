use super::Scope;
use garcon_chats::script_invocations::{OwnChange, ReplacedOwners};
use garcon_chats::store::{ChatRemovalReason, RegistryEvent};
use garcon_chats::{agent_delegation::is_direct_delegated_child, store::ChatRegistry};
use garcon_contract::chat_id::ChatId;
use garcon_ledger::store::{LedgerKey, TranscriptLedgerStore};
use std::{cell::Cell, rc::Rc};

#[derive(serde::Serialize)]
pub(in crate::chat_surface::agent_commands::scripts) struct TurnBinding {
    parent: Option<String>,
    child: ChatId,
    ownership_epoch: String,
    parent_revision: Option<u64>,
    #[serde(skip)]
    key: LedgerKey,
}

impl TurnBinding {
    pub(in crate::chat_surface::agent_commands::scripts) fn capture(
        scope: &Scope,
        parent: Option<&str>,
        child: &ChatId,
    ) -> Option<Self> {
        if scope.ownership.has_pending(child) {
            return None;
        }
        Self::from_registry(&scope.chats, &scope.store, parent, child)
    }

    fn from_registry(
        registry: &ChatRegistry,
        store: &TranscriptLedgerStore,
        parent: Option<&str>,
        child: &ChatId,
    ) -> Option<Self> {
        let entry = registry.get_chat(child)?;
        if parent.is_some_and(|parent| {
            !is_direct_delegated_child(parent, child, entry.parent_chat_id.as_deref())
        }) {
            return None;
        }
        Some(Self {
            parent: parent.map(str::to_owned),
            child: child.clone(),
            ownership_epoch: entry.agent_ownership_epoch,
            parent_revision: if parent.is_some() {
                Some(registry.parent_revision(child)?)
            } else {
                None
            },
            key: store.capture_chat_key(child).ok()?,
        })
    }

    pub(in crate::chat_surface::agent_commands::scripts) fn is_current(
        &self,
        scope: &Scope,
    ) -> bool {
        self.is_current_after(scope, &ReplacedOwners::default())
    }

    pub(in crate::chat_surface::agent_commands::scripts) fn is_current_after(
        &self,
        scope: &Scope,
        replaced: &ReplacedOwners,
    ) -> bool {
        let epoch = match replaced.change(&self.child, &self.ownership_epoch) {
            OwnChange::Deleted => return !scope.chats.has_chat(&self.child),
            OwnChange::HandedOff(successor) => successor.epoch,
            OwnChange::None => self.ownership_epoch.clone(),
        };
        !scope.ownership.has_pending(&self.child)
            && self.matches(&scope.chats, &scope.store, &epoch)
    }

    pub(super) fn watch_deletion(&self, registry: &ChatRegistry) -> impl Fn() -> bool + use<> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Status {
            Watching,
            Deleted,
            Invalidated,
        }
        let child = self.child.clone();
        let check_parent = self.parent.is_some();
        let deleted = Rc::new(Cell::new(Status::Watching));
        let subscription = registry.subscribe(Rc::new({
            let deleted = deleted.clone();
            move |event| {
                match event {
                    RegistryEvent::ChatRemoved(id, ChatRemovalReason::UserDeletion)
                        if id == &child && deleted.get() == Status::Watching =>
                    {
                        deleted.set(Status::Deleted)
                    }
                    RegistryEvent::ChatAdded(id)
                    | RegistryEvent::ChatRemoved(id, _)
                    | RegistryEvent::ChatScriptAuthorityUpdated(id)
                        if id == &child =>
                    {
                        deleted.set(Status::Invalidated)
                    }
                    RegistryEvent::ChatParentUpdated(id) if check_parent && id == &child => {
                        deleted.set(Status::Invalidated)
                    }
                    _ => {}
                }
                Ok(())
            }
        }));
        move || {
            let _keep_alive = &subscription;
            deleted.get() == Status::Deleted
        }
    }

    fn matches(&self, registry: &ChatRegistry, store: &TranscriptLedgerStore, epoch: &str) -> bool {
        self.parent_revision
            .is_none_or(|revision| registry.parent_revision(&self.child) == Some(revision))
            && store.capture_chat_key(&self.child).as_ref().ok() == Some(&self.key)
            && registry.get_chat(&self.child).is_some_and(|entry| {
                entry.agent_ownership_epoch == epoch
                    && self.parent.as_deref().is_none_or(|parent| {
                        is_direct_delegated_child(
                            parent,
                            &self.child,
                            entry.parent_chat_id.as_deref(),
                        )
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        preambles::ChatPreambleSelection, script_permissions::ScriptPermissions,
    };
    use garcon_execution::control_state::ScriptControlCheck;
    use std::rc::Rc;

    #[tokio::test]
    async fn editable_changes_preserve_admitted_binding_until_parent_reattachment() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let registry = ChatRegistry::open(root.path()).await.unwrap();
                let parent = ChatId::parse_str("1796000000000500").unwrap();
                let child = ChatId::parse_str("1796000000000501").unwrap();
                for id in [&parent, &child] {
                    let mut entry = NewChatRegistryEntry::new(
                        id.clone(),
                        "claude".into(),
                        "synthetic-model".into(),
                        "/synthetic".into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: Vec::new(),
                        },
                    );
                    if id == &child {
                        entry.entry.parent_chat_id = Some(parent.clone());
                    }
                    assert!(registry.add_chat(entry).unwrap());
                }
                let store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().join("ledgers").to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let original_key = store.register_chat_key(&child).unwrap();
                let capture = || {
                    TurnBinding::from_registry(&registry, &store, Some(&parent), &child).unwrap()
                };
                let queued = |binding: TurnBinding| {
                    let registry = registry.clone();
                    let store = store.clone();
                    ScriptControlCheck::for_reply(
                        Default::default(),
                        false,
                        Rc::default(),
                        move || binding.matches(&registry, &store, &binding.ownership_epoch),
                    )
                };
                let any = TurnBinding::from_registry(&registry, &store, None, &child).unwrap();
                let captured = capture();
                let stale_deletion = captured.watch_deletion(&registry);
                let approved = garcon_js::json::to_vec(&captured).unwrap();
                let pending = queued(capture());
                assert!(captured.matches(&registry, &store, &captured.ownership_epoch));
                assert!(pending.is_current());
                let launch = registry.get_chat(&child).unwrap().script_permissions;
                for choice in [ScriptPermissions::OFF, ScriptPermissions::default()] {
                    let revision = registry.script_policy(&child).unwrap().revision;
                    registry
                        .set_chat_script_permissions(&child, revision, choice.clone())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(captured.matches(&registry, &store, &captured.ownership_epoch));
                    assert!(pending.is_current());
                    assert!(!stale_deletion());
                    assert_eq!(
                        registry.get_chat(&child).unwrap().chat_script_permissions,
                        choice
                    );
                    assert_eq!(
                        registry.get_chat(&child).unwrap().script_permissions,
                        launch
                    );
                }
                registry
                    .set_delegation_parent_phased(&child, None)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(!captured.matches(&registry, &store, &captured.ownership_epoch));
                registry
                    .set_delegation_parent_phased(&child, Some(parent.clone()))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(any.matches(&registry, &store, &any.ownership_epoch));
                let fresh = capture();
                assert_eq!(captured.ownership_epoch, fresh.ownership_epoch);
                assert_ne!(approved, garcon_js::json::to_vec(&fresh).unwrap());
                assert!(!captured.matches(&registry, &store, &captured.ownership_epoch));
                assert!(!pending.is_current());
                let reattached = queued(capture());
                assert!(reattached.is_current());
                store.delete_chat(&original_key).await.unwrap();
                let replacement = store.register_chat_key(&child).unwrap();
                assert_ne!(original_key, replacement);
                assert!(!fresh.matches(&registry, &store, &fresh.ownership_epoch));
                assert!(!reattached.is_current());
                assert!(queued(capture()).is_current());
                let deletion = capture().watch_deletion(&registry);
                let entry = registry.get_chat(&child).unwrap();
                assert!(!deletion());
                assert!(
                    registry
                        .remove_chat(&child, ChatRemovalReason::UserDeletion)
                        .unwrap()
                );
                assert!(deletion());
                assert!(!stale_deletion());
                assert!(
                    registry
                        .add_chat(NewChatRegistryEntry {
                            id: child.clone(),
                            entry
                        })
                        .unwrap()
                );
                assert!(!deletion());
                registry.drain().await;
            })
            .await;
    }
}
