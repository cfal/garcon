use std::{cell::RefCell, rc::Rc};

use garcon_base::subscription::Subscription;
use garcon_contract::chat_order_contracts::{
    BoundaryChatOrderPlacement, ChatOrderBoundary, ChatOrderPlacement, ChatRelativePosition,
    PersistedChatOrderGroup, PersistedChatOrderGroup::*, RelativeChatOrderPlacement,
    ReorderChatErrorCode, ReorderChatRequest, ReorderChatResponse,
};
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::super::{SettingsChange, SettingsStore, SettingsStoreOptions};
use super::{ChatOrderStateMutationResult, FailedChatReorder};

fn order(pinned: &[&str], normal: &[&str], archived: &[&str]) -> Value {
    json!({
        "ui": {}, "paths": {}, "chatNames": {},
        "pinnedChatIds": pinned, "normalChatIds": normal, "archivedChatIds": archived,
    })
}

async fn ordered_store(workspace: &str, order: Value) -> Rc<SettingsStore> {
    let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
        .await
        .unwrap();
    store.save_settings(&order).await.unwrap();
    store
}

fn is_known(chat_id: &str) -> bool {
    ["a", "b", "c"].contains(&chat_id)
}

fn order_events(store: &SettingsStore) -> (Rc<RefCell<Vec<String>>>, Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let stop = store.on_change({
        let events = events.clone();
        Rc::new(move |change| {
            events.borrow_mut().push(match change {
                SettingsChange::List { reason, chat_id } => format!("{reason}:{chat_id}"),
                SettingsChange::RemoteSettings => "remote".to_owned(),
                other => format!("{other:?}"),
            });
            Ok(())
        })
    });
    (events, stop)
}

async fn empty_store() -> (tempfile::TempDir, Rc<SettingsStore>) {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
        .await
        .unwrap();
    (root, store)
}

async fn seeded_store(data: Value) -> (tempfile::TempDir, Rc<SettingsStore>) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("project-settings.json"), data.to_string()).unwrap();
    let store = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
        .await
        .unwrap();
    (root, store)
}

#[tokio::test]
async fn get_pinned_chat_ids_returns_empty_array_by_default() {
    let (_root, store) = empty_store().await;
    assert!(store.snapshot().pinned_chat_ids.is_empty());
}

#[tokio::test]
async fn get_archived_chat_ids_returns_empty_array_by_default() {
    let (_root, store) = empty_store().await;
    assert!(store.snapshot().archived_chat_ids.is_empty());
}

#[tokio::test]
async fn get_normal_chat_ids_returns_empty_array_by_default() {
    let (_root, store) = empty_store().await;
    assert!(store.snapshot().normal_chat_ids.is_empty());
}

#[tokio::test]
async fn get_pinned_chat_ids_reads_from_persisted_settings() {
    let (_root, store) = seeded_store(order(&["a", "b"], &[], &[])).await;
    assert_eq!(store.snapshot().pinned_chat_ids, ["a", "b"]);
}

#[tokio::test]
async fn prepends_to_the_list() {
    let (_root, store) =
        seeded_store(order(&[], &["1700000000000001", "1700000000000002"], &[])).await;
    store
        .insert_normal_chat_id_top(&"1700000000000003".parse().unwrap())
        .await
        .unwrap();
    assert_eq!(
        store.reload().await.unwrap().normal_chat_ids,
        ["1700000000000003", "1700000000000001", "1700000000000002"]
    );
}

#[tokio::test]
async fn moves_existing_entry_to_top_without_duplicating() {
    let (_root, store) =
        seeded_store(order(&[], &["1700000000000001", "1700000000000002"], &[])).await;
    store
        .insert_normal_chat_id_top(&"1700000000000002".parse().unwrap())
        .await
        .unwrap();
    assert_eq!(
        store.reload().await.unwrap().normal_chat_ids,
        ["1700000000000002", "1700000000000001"]
    );
    store
        .insert_normal_chat_id_top(&"1700000000000002".parse().unwrap())
        .await
        .unwrap();
    assert_eq!(
        store.reload().await.unwrap().normal_chat_ids,
        ["1700000000000002", "1700000000000001"]
    );
}

#[tokio::test]
async fn removes_pinned_chats_bumps_the_remote_version_and_emits_changes() {
    let (_root, store) =
        seeded_store(order(&["1700000000000001"], &["1700000000000002"], &[])).await;
    let (events, _stop) = order_events(&store);
    store
        .ensure_in_normal(&"1700000000000001".parse().unwrap())
        .await
        .unwrap();
    let state = store.reload().await.unwrap();
    assert!(state.pinned_chat_ids.is_empty());
    assert_eq!(
        state.normal_chat_ids,
        ["1700000000000001", "1700000000000002"]
    );
    assert_eq!(state.remote_settings_version, 1);
    assert_eq!(
        &*events.borrow(),
        &["remote", "chat-added:1700000000000001"]
    );
}

#[tokio::test]
async fn removes_the_id_from_pinned_normal_and_archived() {
    let (_root, store) = seeded_store(order(
        &["1700000000000001", "1700000000000002"],
        &["1700000000000003", "1700000000000001"],
        &["1700000000000001", "d"],
    ))
    .await;
    let (events, _stop) = order_events(&store);
    store
        .remove_from_all_order_lists(&"1700000000000001".parse().unwrap())
        .await
        .unwrap();
    let state = store.reload().await.unwrap();
    assert_eq!(state.pinned_chat_ids, ["1700000000000002"]);
    assert_eq!(state.normal_chat_ids, ["1700000000000003"]);
    assert_eq!(state.archived_chat_ids, ["d"]);
    assert_eq!(state.remote_settings_version, 1);
    assert_eq!(&*events.borrow(), &["remote"]);
}

#[tokio::test]
async fn is_a_no_op_when_id_is_not_in_any_list() {
    let (root, store) = seeded_store(order(
        &["1700000000000001"],
        &["1700000000000002"],
        &["1700000000000003"],
    ))
    .await;
    let file = root.path().join("project-settings.json");
    let bytes = std::fs::read(&file).unwrap();
    let (events, _stop) = order_events(&store);
    store
        .remove_from_all_order_lists(&"1700000000000005".parse().unwrap())
        .await
        .unwrap();
    let state = store.snapshot();
    assert_eq!(state.pinned_chat_ids, ["1700000000000001"]);
    assert_eq!(state.normal_chat_ids, ["1700000000000002"]);
    assert_eq!(state.archived_chat_ids, ["1700000000000003"]);
    assert_eq!(bytes, std::fs::read(file).unwrap());
    assert!(events.borrow().is_empty());
}

#[tokio::test]
async fn adds_missing_chat_ids_to_normal_chat_ids() {
    let (_root, store) = seeded_store(order(&["1700000000000001"], &[], &[])).await;
    store
        .reconcile_with_registry(&[
            "1700000000000001".parse().unwrap(),
            "1700000000000002".parse().unwrap(),
            "1700000000000003".parse().unwrap(),
        ])
        .await
        .unwrap();
    let state = store.reload().await.unwrap();
    assert_eq!(state.pinned_chat_ids, ["1700000000000001"]);
    assert_eq!(
        state.normal_chat_ids,
        ["1700000000000003", "1700000000000002"]
    );
}

#[tokio::test]
async fn removes_unknown_ids_from_ordering_lists() {
    let (_root, store) = seeded_store(order(
        &["1700000000000001", "gone"],
        &["also-gone"],
        &["archived-gone"],
    ))
    .await;
    store
        .reconcile_with_registry(&["1700000000000001".parse().unwrap()])
        .await
        .unwrap();
    let state = store.reload().await.unwrap();
    assert_eq!(state.pinned_chat_ids, ["1700000000000001"]);
    assert!(state.normal_chat_ids.is_empty());
    assert!(state.archived_chat_ids.is_empty());
}

#[tokio::test]
async fn resolves_cross_list_duplicates_by_precedence() {
    let (_root, store) = seeded_store(order(
        &["1700000000000001"],
        &["1700000000000001", "1700000000000002"],
        &["1700000000000001"],
    ))
    .await;
    store
        .reconcile_with_registry(&[
            "1700000000000001".parse().unwrap(),
            "1700000000000002".parse().unwrap(),
        ])
        .await
        .unwrap();
    let state = store.reload().await.unwrap();
    assert_eq!(state.pinned_chat_ids, ["1700000000000001"]);
    assert_eq!(state.normal_chat_ids, ["1700000000000002"]);
    assert!(state.archived_chat_ids.is_empty());
}

#[tokio::test]
async fn pins_a_normal_chat_and_emits_list_changed_plus_remote_settings_changed() {
    let (_root, store) = seeded_store(order(&[], &["a", "b"], &[])).await;
    let (events, _stop) = order_events(&store);
    assert!(store.toggle_pin("a").await.unwrap());
    let state = store.reload().await.unwrap();
    assert_eq!(state.pinned_chat_ids, ["a"]);
    assert_eq!(state.normal_chat_ids, ["b"]);
    assert_eq!(state.remote_settings_version, 1);
    assert_eq!(&*events.borrow(), &["remote", "pinned-toggled:a"]);
}

#[tokio::test]
async fn unpins_a_pinned_chat_and_moves_to_normal() {
    let (_root, store) = seeded_store(order(&["a", "b"], &["c"], &[])).await;
    assert!(!store.toggle_pin("a").await.unwrap());
    let state = store.reload().await.unwrap();
    assert_eq!(state.pinned_chat_ids, ["b"]);
    assert_eq!(state.normal_chat_ids, ["a", "c"]);
}

#[tokio::test]
async fn respects_pinned_insert_position_bottom() {
    let mut data = order(&["x"], &["a"], &[]);
    data["ui"] = json!({"pinnedInsertPosition": "bottom"});
    let (_root, store) = seeded_store(data).await;
    assert!(store.toggle_pin("a").await.unwrap());
    assert_eq!(store.reload().await.unwrap().pinned_chat_ids, ["x", "a"]);
}

#[tokio::test]
async fn archives_a_normal_chat_and_emits_list_changed() {
    let (_root, store) = seeded_store(order(&[], &["a", "b"], &[])).await;
    let (events, _stop) = order_events(&store);
    assert!(store.toggle_archive("a").await.unwrap());
    let state = store.reload().await.unwrap();
    assert_eq!(state.archived_chat_ids, ["a"]);
    assert_eq!(state.normal_chat_ids, ["b"]);
    assert_eq!(state.remote_settings_version, 0);
    assert_eq!(&*events.borrow(), &["archive-toggled:a"]);
}

#[tokio::test]
async fn unarchives_a_chat_and_moves_to_normal() {
    let (_root, store) = seeded_store(order(&[], &["b"], &["a"])).await;
    assert!(!store.toggle_archive("a").await.unwrap());
    let state = store.reload().await.unwrap();
    assert!(state.archived_chat_ids.is_empty());
    assert_eq!(state.normal_chat_ids, ["a", "b"]);
}

#[tokio::test]
async fn removes_from_pinned_when_archiving_and_emits_remote_settings_changed() {
    let (_root, store) = seeded_store(order(&["a", "b"], &[], &[])).await;
    let (events, _stop) = order_events(&store);
    assert!(store.toggle_archive("a").await.unwrap());
    let state = store.reload().await.unwrap();
    assert_eq!(state.pinned_chat_ids, ["b"]);
    assert_eq!(state.archived_chat_ids, ["a"]);
    assert_eq!(state.remote_settings_version, 1);
    assert_eq!(&*events.borrow(), &["remote", "archive-toggled:a"]);
}

#[tokio::test]
async fn pins_once_and_preserves_order_persistence_version_and_events_on_retry() {
    LocalSet::new()
        .run_until(async {
            let (root, store) = seeded_store(order(&[], &["a", "b"], &[])).await;
            let (events, _stop) = order_events(&store);
            let path = root.path().join("project-settings.json");
            assert_eq!(
                saved(
                    &store
                        .set_pinned_with_authority("a".into(), true, is_known, None)
                        .await
                        .unwrap()
                ),
                (Pinned, true, false, true)
            );
            let version = store.snapshot().remote_settings_version;
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(
                saved(
                    &store
                        .set_pinned_with_authority("a".into(), true, is_known, None)
                        .await
                        .unwrap()
                ),
                (Pinned, true, false, false)
            );
            let state = store.reload().await.unwrap();
            assert_eq!(state.pinned_chat_ids, ["a"]);
            assert_eq!(state.remote_settings_version, version);
            assert_eq!(std::fs::read(path).unwrap(), bytes);
            assert_eq!(&*events.borrow(), &["remote", "pinned-toggled:a"]);
        })
        .await;
}

#[tokio::test]
async fn persists_a_placement_and_emits_the_generic_list_invalidation() {
    LocalSet::new()
        .run_until(async {
            let (_root, store) = seeded_store(order(&[], &["a", "b", "c"], &[])).await;
            let (events, _stop) = order_events(&store);
            let request = ReorderChatRequest {
                chat_id: "c".into(),
                placement: ChatOrderPlacement::Relative(RelativeChatOrderPlacement::new(
                    "a".into(),
                    ChatRelativePosition::Before,
                )),
            };
            let response = store
                .reorder_chat(request, is_known)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                response,
                ReorderChatResponse {
                    success: true,
                    chat_id: "c".into(),
                    order_group: Normal,
                    changed: true
                }
            );
            assert_eq!(
                store.reload().await.unwrap().normal_chat_ids,
                ["c", "a", "b"]
            );
            assert_eq!(&*events.borrow(), &["chats-reordered:c"]);
        })
        .await;
}

#[tokio::test]
async fn resolves_the_section_after_an_earlier_queued_group_mutation() {
    LocalSet::new().run_until(async {
        let (_root, store) = seeded_store(order(&[], &["a", "b", "c"], &[])).await;
        let request = ReorderChatRequest {
            chat_id: "a".into(),
            placement: ChatOrderPlacement::Boundary(BoundaryChatOrderPlacement::new(
                ChatOrderBoundary::Bottom,
            )),
        };
        let (archive, reorder) = tokio::join!(biased; store.toggle_archive("a"), store.reorder_chat(request, is_known));
        assert!(archive.unwrap());
        assert_eq!(reorder.unwrap().unwrap(), ReorderChatResponse { success: true, chat_id: "a".into(), order_group: Archived, changed: false });
        let state = store.reload().await.unwrap();
        assert_eq!(state.normal_chat_ids, ["b", "c"]);
        assert_eq!(state.archived_chat_ids, ["a"]);
    }).await;
}

fn saved(result: &ChatOrderStateMutationResult) -> (PersistedChatOrderGroup, bool, bool, bool) {
    let ChatOrderStateMutationResult::Saved(response) = result else {
        panic!("the mutation is saved: {result:?}");
    };
    (
        response.order_group,
        response.is_pinned,
        response.is_archived,
        response.changed,
    )
}

#[tokio::test]
async fn archives_once_leaves_pinned_state_and_unarchives_only_archived_chats() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = ordered_store(workspace, order(&["a"], &["b"], &["c"])).await;
            let version = store.snapshot().remote_settings_version;
            let (events, _stop) = order_events(&store);

            assert_eq!(
                saved(
                    &store
                        .set_archived("a".to_owned(), true, is_known)
                        .await
                        .unwrap()
                ),
                (Archived, false, true, true)
            );
            assert_eq!(
                saved(
                    &store
                        .set_archived("a".to_owned(), true, is_known)
                        .await
                        .unwrap()
                ),
                (Archived, false, true, false)
            );
            assert_eq!(
                saved(
                    &store
                        .set_archived("b".to_owned(), false, is_known)
                        .await
                        .unwrap()
                ),
                (Normal, false, false, false)
            );
            assert_eq!(
                saved(
                    &store
                        .set_archived("c".to_owned(), false, is_known)
                        .await
                        .unwrap()
                ),
                (Normal, false, false, true)
            );

            let snapshot = store.snapshot();
            assert_eq!(snapshot.pinned_chat_ids, Vec::<String>::new());
            assert_eq!(snapshot.normal_chat_ids, ["c", "b"]);
            assert_eq!(snapshot.archived_chat_ids, ["a"]);
            assert_eq!(snapshot.remote_settings_version, version + 1);
            assert_eq!(
                &*events.borrow(),
                &["remote", "archive-toggled:a", "archive-toggled:c"]
            );
            assert!(store.is_archived("a"));
            assert!(!store.is_archived("b"));
            assert!(!store.is_archived("missing"));
            drop(snapshot);
            store.drain_catalog_mutations().await;
            drop(store);
            drop(_stop);

            let reopened = SettingsStore::open(workspace, SettingsStoreOptions::default())
                .await
                .unwrap();
            assert!(reopened.is_archived("a"));
            assert_eq!(reopened.snapshot().normal_chat_ids, ["c", "b"]);
        })
        .await;
}

#[tokio::test]
async fn rechecks_chat_existence_inside_the_serialized_desired_state_mutation() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ordered_store(root.path().to_str().unwrap(), order(&[], &["a"], &[])).await;
            assert_eq!(
                store
                    .set_archived("missing".to_owned(), true, is_known)
                    .await
                    .unwrap(),
                ChatOrderStateMutationResult::Failed(FailedChatReorder {
                    error: "Chat not found".into(),
                    error_code: ReorderChatErrorCode::SessionNotFound,
                    status: 404,
                })
            );
            let snapshot = store.snapshot();
            assert_eq!(snapshot.archived_chat_ids, Vec::<String>::new());
            assert_eq!(snapshot.normal_chat_ids, ["a"]);
            drop(snapshot);
            store.drain_catalog_mutations().await;
        })
        .await;
}
