use std::{
    cell::{Cell, RefCell},
    future::Future,
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::json_file_store::JsonFileStore;
use garcon_base::{
    json_file_store::testing::{fail_directory_sync, hold_rename},
    subscription::Subscription,
};
use garcon_chats::registry_contracts::{ChatRegistryEntry, ChatRegistrySnapshot};
use garcon_chats::store::{
    ChatIncarnationToken, ChatMutationDurability, ChatOwnership, ChatRegistry, ChatRegistryOptions,
    ChatRegistryPatch, ChatRemovalReason, NewChatRegistryEntry, RegistryError, RegistryEvent,
    RegistryWriteFailure, RegistryWriter,
};
use garcon_contract::{
    chat_id::{ChatId, parse_chat_id},
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
    executors::LOCAL_EXECUTOR_ID,
    preambles::ChatPreambleSelection,
    script_permissions::{ScriptPermissionMode, ScriptPermissions},
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_js::OptionalNullable;
use tokio::task::LocalSet;

const LOCAL: &str = "1783725900000300";
const PEER: &str = "1783725900000301";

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
    add_with_id(registry, LOCAL);
}

fn add_with_id(registry: &Rc<ChatRegistry>, chat: &str) {
    assert!(
        registry
            .add_chat(NewChatRegistryEntry::new(
                id(chat),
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
    registry_with_writer(root, Rc::new(JsonFileStore::default())).await
}

#[derive(Default)]
struct RecordingWriter {
    writes: Cell<usize>,
    renamed_failure: Cell<bool>,
}

#[async_trait(?Send)]
impl RegistryWriter for RecordingWriter {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        self.writes.set(self.writes.get() + 1);
        let result = JsonFileStore::default().write(path, snapshot).await;
        self.renamed_failure
            .set(result.as_ref().is_err_and(|error| error.renamed));
        result
    }
}

async fn registry_with_writer(root: &Path, writer: Rc<dyn RegistryWriter>) -> Rc<ChatRegistry> {
    let registry = ChatRegistry::open_with_options(
        root,
        ChatRegistryOptions {
            writer,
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
    epoch: String,
    entry: ChatRegistryEntry,
    incarnation: ChatIncarnationToken,
    owner: ChatOwnership,
    parent_revision: u64,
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
        epoch: registry.get_chat(LOCAL).unwrap().agent_ownership_epoch,
        entry: registry.get_chat(LOCAL).unwrap(),
        incarnation: registry.chat_incarnation(LOCAL).unwrap(),
        owner: registry.chat_ownership(LOCAL, LOCAL_EXECUTOR_ID).unwrap(),
        parent_revision: registry.parent_revision(LOCAL).unwrap(),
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
    assert_eq!(registry.get_chat(LOCAL).unwrap(), successor.entry);
    assert_eq!(
        registry.parent_revision(LOCAL),
        Some(successor.parent_revision)
    );
}

fn assert_reopened(registry: &ChatRegistry, successor: &Successor) {
    assert_eq!(
        registry.get_chat(LOCAL).unwrap().agent_ownership_epoch,
        successor.epoch
    );
    assert_eq!(
        registry.get_chat(LOCAL).unwrap(),
        reopened_entry(&successor.entry)
    );
    assert_eq!(
        registry.parent_revision(LOCAL),
        Some(successor.parent_revision)
    );
    let policy = registry.script_policy(LOCAL).unwrap();
    assert_eq!(policy.script_permissions, successor.permissions);
    assert_eq!(policy.revision, successor.revision);
}

fn reopened_entry(entry: &ChatRegistryEntry) -> ChatRegistryEntry {
    let mut entry = entry.clone();
    entry.last_read_at = OptionalNullable::NULL;
    entry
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
            for permission_write in [false, true] {
                let root = directory();
                let writer = Rc::new(RecordingWriter::default());
                let registry = registry_with_writer(root.path(), writer.clone()).await;
                let original = registry.get_chat(LOCAL).unwrap();
                let (events, _subscription) = event_log(&registry);
                let fault = fail_directory_sync(registry.path().parent().unwrap());
                let gate = hold_rename(registry.path(), 0);
                let writing = registry.clone();
                let pending = tokio::task::spawn_local(async move {
                    let written = if permission_write {
                        writing
                            .update_chat_flushed(
                                LOCAL,
                                ChatRegistryPatch {
                                    permission_mode: Some(PermissionMode::Plan),
                                    ..Default::default()
                                },
                            )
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
                assert!(writer.renamed_failure.get());
                let intermediate = ChatRegistry::open(root.path()).await.unwrap();
                let candidate = intermediate.get_chat(LOCAL).unwrap();
                assert_eq!(
                    candidate.agent_ownership_epoch,
                    original.agent_ownership_epoch
                );
                assert_ne!(candidate.agent_ownership_epoch, replacement.epoch);
                if permission_write {
                    assert_eq!(candidate.permission_mode, PermissionMode::Plan);
                } else {
                    assert_eq!(candidate.tags, ["stale"]);
                }
                intermediate.drain().await;
                assert_untouched(&registry, &replacement);
                assert_eq!(
                    registry
                        .script_policy(LOCAL)
                        .unwrap()
                        .script_permissions
                        .mode(),
                    ScriptPermissionMode::Executor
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

#[tokio::test]
async fn phased_tags_preserve_session_metadata_changed_during_io() {
    LocalSet::new()
        .run_until(bounded(async {
            let root = directory();
            let registry = settled_registry(root.path()).await;
            let gate = hold_rename(registry.path(), 0);
            let mut pending = std::pin::pin!(registry.update_chat_phased(LOCAL, stale_patch()));
            assert!(futures::poll!(&mut pending).is_pending());
            gate.entered.await.unwrap();
            registry
                .update_chat(
                    LOCAL,
                    ChatRegistryPatch {
                        agent_session_id: Some(Some("current-session".into())),
                        ..Default::default()
                    },
                )
                .unwrap()
                .unwrap();
            gate.release.send(Ok(())).unwrap();
            let installed = pending.await.unwrap().unwrap();
            assert_eq!(
                installed.entry.entry.agent_session_id.as_deref(),
                Some("current-session")
            );
            registry.flush().await.unwrap();
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            let chat = reopened.get_chat(LOCAL).unwrap();
            assert_eq!(chat.tags, ["stale"]);
            assert_eq!(chat.agent_session_id.as_deref(), Some("current-session"));
            reopened.drain().await;
        }))
        .await;
}

#[tokio::test]
async fn queued_executor_handoff_cannot_replace_new_script_authority() {
    LocalSet::new().run_until(bounded(async {
        let root = directory();
        let registry = settled_registry(root.path()).await;
        let gate = hold_rename(registry.path(), 0);
        let write = |executor: &str| registry.install_agent_ownership(LOCAL, Some(executor.into()), "/workspace/project".into(), ChatRegistryPatch::default());
        let destination = "3502b645-222b-49d2-ac39-1c91f9fb1174";
        let mut first = std::pin::pin!(write(destination));
        assert!(futures::poll!(&mut first).is_pending());
        gate.entered.await.unwrap();
        let mut second = std::pin::pin!(write("7d0c2a51-5b7e-4c3a-9f1e-2b6d8c4a0e93"));
        assert!(futures::poll!(&mut second).is_pending());
        gate.release.send(Ok(())).unwrap();
        first.await.unwrap().unwrap();
        assert!(matches!(second.await, Err(RegistryError::Domain(error)) if error.code == ErrorCode::STALE_CHAT_OWNERSHIP));
        let authority = registry.script_policy(LOCAL).unwrap();
        assert_eq!(authority.revision, 1);
        assert_eq!(authority.executor_id, destination);
        assert_eq!(authority.script_permissions.mode(), ScriptPermissionMode::Executor);
        let reopened = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(reopened.script_policy(LOCAL).unwrap().executor_id, destination);
        reopened.drain().await;
        registry.drain().await;
    })).await;
}

#[tokio::test]
async fn queued_chat_script_permissions_write_cannot_replace_a_newer_generation() {
    LocalSet::new().run_until(bounded(async {
        let root = directory();
        let registry = settled_registry(root.path()).await;
        let gate = hold_rename(registry.path(), 0);
        let mut first = std::pin::pin!(registry.set_chat_script_permissions(
            LOCAL,
            0,
            ScriptPermissions::OFF,
        ));
        assert!(futures::poll!(&mut first).is_pending());
        gate.entered.await.unwrap();
        let mut second = std::pin::pin!(registry.set_chat_script_permissions(
            LOCAL,
            0,
            ScriptPermissions::default(),
        ));
        assert!(futures::poll!(&mut second).is_pending());
        gate.release.send(Ok(())).unwrap();
        first.await.unwrap().unwrap();
        assert!(matches!(second.await, Err(RegistryError::Domain(error)) if error.code == ErrorCode::STALE_CHAT_OWNERSHIP));
        let authority = registry.script_policy(LOCAL).unwrap();
        assert_eq!(authority.revision, 1);
        assert_eq!(authority.chat_script_permissions, ScriptPermissions::OFF);
        let reopened = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(
            reopened.script_policy(LOCAL).unwrap().chat_script_permissions,
            ScriptPermissions::OFF
        );
        reopened.drain().await;
        registry.drain().await;
    })).await;
}

#[tokio::test]
async fn observed_path_cannot_overwrite_a_competing_path_change() {
    LocalSet::new().run_until(bounded(async {
        let root = directory();
        let registry = settled_registry(root.path()).await;
        let gate = hold_rename(registry.path(), 0);
        let write = |path: &str| registry.update_observed_project_path(LOCAL, ChatProjectPathUpdatedPayload {
            chat_id: LOCAL.into(),
            project_path: path.into(),
            effective_project_key: path.into(),
            previous_project_path: "/workspace/project".into(),
        });
        let mut first = std::pin::pin!(write("/workspace/first"));
        assert!(futures::poll!(&mut first).is_pending());
        gate.entered.await.unwrap();
        let mut second = std::pin::pin!(write("/workspace/second"));
        assert!(futures::poll!(&mut second).is_pending());
        gate.release.send(Ok(())).unwrap();
        first.await.unwrap().unwrap();
        assert!(matches!(second.await, Err(RegistryError::Domain(error)) if error.code == ErrorCode::STALE_CHAT_OWNERSHIP));
        assert_eq!(registry.get_chat(LOCAL).unwrap().project_path, "/workspace/first");
    })).await;
}

#[tokio::test]
async fn observed_path_cannot_reach_a_same_id_successor() {
    LocalSet::new()
        .run_until(bounded(async {
            let root = directory();
            let registry = settled_registry(root.path()).await;
            let (events, _subscription) = event_log(&registry);
            let gate = hold_rename(registry.path(), 0);
            let mut pending = std::pin::pin!(registry.update_observed_project_path(
                LOCAL,
                ChatProjectPathUpdatedPayload {
                    chat_id: LOCAL.into(),
                    project_path: "/workspace/observed".into(),
                    effective_project_key: "/workspace/observed".into(),
                    previous_project_path: "/workspace/project".into(),
                },
            ));
            assert!(futures::poll!(&mut pending).is_pending());
            gate.entered.await.unwrap();
            let replacement = replace_with_successor(&registry);
            gate.release.send(Ok(())).unwrap();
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

async fn assert_delegation_refused_after_replacement(child: &'static str, parent: &'static str) {
    let root = directory();
    let registry = settled_registry(root.path()).await;
    add_with_id(&registry, PEER);
    registry.flush().await.unwrap();
    let peer = registry.get_chat(PEER).unwrap();
    let peer_parent_revision = registry.parent_revision(PEER).unwrap();
    let (events, _subscription) = event_log(&registry);
    let gate = hold_rename(registry.path(), 0);
    let mut pending =
        std::pin::pin!(registry.set_delegation_parent_phased(child, Some(id(parent)),));
    assert!(futures::poll!(&mut pending).is_pending());
    gate.entered.await.unwrap();
    let replacement = replace_with_successor(&registry);
    gate.release.send(Ok(())).unwrap();
    let refused = pending.as_mut().await;
    assert!(matches!(
        refused,
        Err(RegistryError::Domain(error)) if error.code == ErrorCode::STALE_CHAT_OWNERSHIP
    ));
    assert_untouched(&registry, &replacement);
    assert_eq!(registry.get_chat(PEER).unwrap(), peer);
    assert_eq!(registry.parent_revision(PEER), Some(peer_parent_revision));
    assert_only_replacement_events(&events.borrow());
    registry.flush().await.unwrap();
    let reopened = ChatRegistry::open(root.path()).await.unwrap();
    assert_reopened(&reopened, &replacement);
    assert_eq!(reopened.get_chat(PEER).unwrap(), reopened_entry(&peer));
    assert_eq!(reopened.parent_revision(PEER), Some(peer_parent_revision));
    reopened.drain().await;
}

#[tokio::test]
async fn delegation_cannot_attach_a_child_to_a_same_id_successor() {
    LocalSet::new()
        .run_until(bounded(assert_delegation_refused_after_replacement(
            PEER, LOCAL,
        )))
        .await;
}

#[tokio::test]
async fn delegation_cannot_attach_a_same_id_successor_to_a_parent() {
    LocalSet::new()
        .run_until(bounded(assert_delegation_refused_after_replacement(
            LOCAL, PEER,
        )))
        .await;
}

#[tokio::test]
async fn an_uncertain_rename_schedules_its_own_covering_save() {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(3616), async {
            let root = directory();
            let writer = Rc::new(RecordingWriter::default());
            let registry = registry_with_writer(root.path(), writer.clone()).await;
            let (events, _subscription) = event_log(&registry);
            let before = writer.writes.get();
            let fault = fail_directory_sync(registry.path().parent().unwrap());
            let error = registry.update_chat_flushed(LOCAL, stale_patch()).await.unwrap_err();
            assert!(matches!(error, RegistryError::Write(ref failure) if failure.renamed));
            assert_eq!(registry.chat_mutation_durability(LOCAL), ChatMutationDurability::Unknown);
            assert!(registry.chat_ownership(LOCAL, LOCAL_EXECUTOR_ID).is_none());
            drop(fault);
            let gate = hold_rename(registry.path(), 0);
            tokio::time::pause();
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_secs(3601)).await;
            gate.entered.await.unwrap();
            tokio::time::resume();
            gate.release.send(Ok(())).unwrap();
            registry.drain().await;
            assert_eq!(writer.writes.get(), before + 2);
            assert_eq!(registry.chat_mutation_durability(LOCAL), ChatMutationDurability::Confirmed);
            assert!(registry.chat_ownership(LOCAL, LOCAL_EXECUTOR_ID).is_some());
            assert!(matches!(&events.borrow()[..], [RegistryEvent::ChatDurabilityConfirmed(chat)] if chat.as_str() == LOCAL));
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            assert_eq!(reopened.get_chat(LOCAL).unwrap().tags, ["stale"]);
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_scheduled_save_waiting_for_a_covering_write_skips_the_duplicate() {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(3616), async {
            let root = directory();
            let writer = Rc::new(RecordingWriter::default());
            let registry = registry_with_writer(root.path(), writer.clone()).await;
            let before = writer.writes.get();
            registry.update_chat(LOCAL, stale_patch()).unwrap().unwrap();
            let gate = hold_rename(registry.path(), 0);
            let mut pending =
                std::pin::pin!(registry.update_chat_phased(LOCAL, ChatRegistryPatch::default()));
            assert!(futures::poll!(&mut pending).is_pending());
            gate.entered.await.unwrap();
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(3601)).await;
            tokio::task::yield_now().await;
            tokio::time::resume();
            gate.release.send(Ok(())).unwrap();
            pending.await.unwrap().unwrap();
            registry.drain().await;
            assert_eq!(writer.writes.get(), before + 1);
        }))
        .await
        .unwrap();
}
