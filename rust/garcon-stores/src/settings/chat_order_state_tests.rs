//! Ports the archive tests of the `desired chat order state` group in
//! `settings/__tests__/store.test.js`. The two that need a failing writer sit
//! beside that writer, in `store/tests.rs`.

use std::rc::Rc;

use garcon_contract::chat_order_contracts::{
    PersistedChatOrderGroup, PersistedChatOrderGroup::*, ReorderChatErrorCode,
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

// The part of a saved mutation the original's test reads.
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
            let events = Rc::new(std::cell::RefCell::new(Vec::new()));
            let _stop = store.on_change({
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
            // Only leaving the pinned group changes the remote settings.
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
