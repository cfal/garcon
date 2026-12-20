use std::{cell::RefCell, future::Future, path::Path, rc::Rc, time::Duration};

use garcon_base::{
    json_file_store::testing::{fail_directory_sync, hold_rename},
    subscription::Subscription,
};
use garcon_chats::store::{
    ChatIncarnationToken, ChatMutationDurability, ChatOwnership, ChatRegistry, ChatRegistryOptions,
    ChatRegistryPatch, ChatRemovalReason, NewChatRegistryEntry, RegistryError, RegistryEvent,
};
use garcon_contract::{
    chat_id::{ChatId, parse_chat_id},
    error_codes::ErrorCode,
    executors::LOCAL_EXECUTOR_ID,
    preambles::ChatPreambleSelection,
    script_permissions::{ScriptPermissionMode, ScriptPermissions},
};
use tokio::task::LocalSet;

const LOCAL: &str = "1783725900000300";

fn directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("chat-registry-races-")
        .tempdir()
        .unwrap()
}

fn id(chat: &str) -> ChatId {
    parse_chat_id(&serde_json::json!(chat)).unwrap()
}

fn add(registry: &Rc<ChatRegistry>) {
    assert!(
        registry
            .add_chat(NewChatRegistryEntry::new(
                id(LOCAL),
                "codex".into(),
                "fixture-model".into(),
                "/workspace/project".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: Vec::new(),
                },
            ))
            .unwrap()
    );
}

fn stale_patch() -> ChatRegistryPatch {
    ChatRegistryPatch {
        tags: Some(vec!["stale".into()]),
        ..Default::default()
    }
}

async fn settled_registry(root: &Path) -> Rc<ChatRegistry> {
    let registry = ChatRegistry::open_with_options(
        root,
        ChatRegistryOptions {
            save_delay: Duration::from_secs(3600),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    add(&registry);
    registry.flush().await.unwrap();
    registry
}

fn event_log(registry: &Rc<ChatRegistry>) -> (Rc<RefCell<Vec<RegistryEvent>>>, Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let subscription = registry.subscribe(Rc::new(move |event| {
        sink.borrow_mut().push(event.clone());
        Ok(())
    }));
    (events, subscription)
}

struct Successor {
    incarnation: ChatIncarnationToken,
    owner: ChatOwnership,
    permissions: ScriptPermissions,
    revision: u64,
}

fn replace_with_successor(registry: &Rc<ChatRegistry>) -> Successor {
    assert!(
        registry
            .remove_chat(LOCAL, ChatRemovalReason::UserDeletion)
            .unwrap()
    );
    add(registry);
    let policy = registry.script_policy(LOCAL).unwrap();
    Successor {
        incarnation: registry.chat_incarnation(LOCAL).unwrap(),
        owner: registry.chat_ownership(LOCAL, LOCAL_EXECUTOR_ID).unwrap(),
        permissions: policy.script_permissions,
        revision: policy.revision,
    }
}

fn assert_untouched(registry: &ChatRegistry, successor: &Successor) {
    assert_eq!(
        registry.chat_incarnation(LOCAL).unwrap(),
        successor.incarnation
    );
    assert_eq!(
        registry.chat_ownership(LOCAL, LOCAL_EXECUTOR_ID).unwrap(),
        successor.owner
    );
    assert_eq!(
        registry.chat_mutation_durability(LOCAL),
        ChatMutationDurability::Confirmed
    );
    let policy = registry.script_policy(LOCAL).unwrap();
    assert_eq!(policy.script_permissions, successor.permissions);
    assert_eq!(policy.revision, successor.revision);
    assert!(registry.get_chat(LOCAL).unwrap().tags.is_empty());
}

fn assert_reopened(registry: &ChatRegistry, successor: &Successor) {
    assert!(registry.get_chat(LOCAL).unwrap().tags.is_empty());
    let policy = registry.script_policy(LOCAL).unwrap();
    assert_eq!(policy.script_permissions, successor.permissions);
    assert_eq!(policy.revision, successor.revision);
}

fn assert_only_replacement_events(events: &[RegistryEvent]) {
    assert!(matches!(
        events,
        [RegistryEvent::ChatRemoved(removed, _), RegistryEvent::ChatAdded(added)]
            if removed == &id(LOCAL) && added == removed
    ));
}

async fn bounded<T>(case: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(15), case)
        .await
        .expect("registry race case must settle")
}

#[tokio::test]
async fn a_write_waiting_for_the_writer_lock_cannot_reach_a_same_id_successor() {
    LocalSet::new()
        .run_until(bounded(async {
            let root = directory();
            let registry = settled_registry(root.path()).await;
            let original = registry.chat_incarnation(LOCAL).unwrap();
            let (events, _subscription) = event_log(&registry);
            let holder = hold_rename(registry.path(), 0);
            let flushing = registry.clone();
            let mut flush = std::pin::pin!(flushing.flush());
            assert!(futures::poll!(&mut flush).is_pending());
            holder.entered.await.unwrap();
            let mut pending = std::pin::pin!(registry.update_chat_phased(LOCAL, stale_patch()));
            assert!(futures::poll!(&mut pending).is_pending());
            let replacement = replace_with_successor(&registry);
            assert_ne!(replacement.incarnation, original);
            holder.release.send(Ok(())).unwrap();
            flush.as_mut().await.unwrap();
            let refused = pending.as_mut().await;
            assert!(matches!(
                refused,
                Err(RegistryError::Domain(error)) if error.code == ErrorCode::STALE_CHAT_OWNERSHIP
            ));
            assert_untouched(&registry, &replacement);
            assert_only_replacement_events(&events.borrow());
            registry.flush().await.unwrap();
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            assert_reopened(&reopened, &replacement);
            reopened.drain().await;
        }))
        .await;
}

#[tokio::test]
async fn an_unconfirmed_write_in_flight_cannot_mark_a_same_id_successor_unknown() {
    LocalSet::new()
        .run_until(bounded(async {
            for policy_write in [false, true] {
                let root = directory();
                let registry = settled_registry(root.path()).await;
                let (events, _subscription) = event_log(&registry);
                let fault = fail_directory_sync(registry.path().parent().unwrap());
                let gate = hold_rename(registry.path(), 0);
                let writing = registry.clone();
                let pending = tokio::task::spawn_local(async move {
                    let written = if policy_write {
                        writing
                            .set_script_permissions(LOCAL, 0, ScriptPermissions::OFF)
                            .await
                            .map(|_| ())
                    } else {
                        writing
                            .update_chat_flushed(LOCAL, stale_patch())
                            .await
                            .map(|_| ())
                    };
                    match written {
                        Err(RegistryError::Domain(error)) => error.code,
                        other => panic!("expected a stale write, got {other:?}"),
                    }
                });
                gate.entered.await.unwrap();
                let replacement = replace_with_successor(&registry);
                gate.release.send(Ok(())).unwrap();
                assert_eq!(pending.await.unwrap(), ErrorCode::STALE_CHAT_OWNERSHIP);
                drop(fault);
                assert_untouched(&registry, &replacement);
                assert_eq!(
                    registry
                        .script_policy(LOCAL)
                        .unwrap()
                        .script_permissions
                        .mode(),
                    ScriptPermissionMode::Global
                );
                assert_only_replacement_events(&events.borrow());
                registry.flush().await.unwrap();
                let reopened = ChatRegistry::open(root.path()).await.unwrap();
                assert_reopened(&reopened, &replacement);
                reopened.drain().await;
            }
        }))
        .await;
}
