use std::{cell::RefCell, path::Path, rc::Rc};

use garcon_base::subscription::Subscription;
use serde_json::json;
use tokio::task::LocalSet;

use super::*;
use crate::settings::SettingsStoreOptions;

async fn open(root: &Path) -> Rc<SettingsStore> {
    SettingsStore::open(root.to_str().unwrap(), SettingsStoreOptions::default())
        .await
        .unwrap()
}

fn write_raw(root: &Path, data: Value) {
    std::fs::write(
        root.join("project-settings.json"),
        serde_json::to_vec_pretty(&data).unwrap(),
    )
    .unwrap();
}

type TitleEvents = Rc<RefCell<Vec<(String, String)>>>;

fn name_events(store: &Rc<SettingsStore>) -> (TitleEvents, Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let stop = store.on_change({
        let events = events.clone();
        Rc::new(move |change| {
            if let SettingsChange::SessionName { chat_id, title } = change {
                events.borrow_mut().push((chat_id.clone(), title.clone()));
            }
            Ok(())
        })
    });
    (events, stop)
}

#[tokio::test]
async fn get_chat_name_returns_null_when_unset() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    assert_eq!(store.chat_name("nonexistent"), None);
}

#[tokio::test]
async fn does_not_lose_ensure_in_normal_when_set_session_name_runs_concurrently() {
    let root = tempfile::tempdir().unwrap();
    write_raw(root.path(), json!({"normalChatIds": ["1700000000000002"]}));
    let store = open(root.path()).await;
    let added = "1700000000000004".parse().unwrap();
    let (order, title) = tokio::join!(biased;
        store.ensure_in_normal(&added), store.set_session_name("1700000000000002", "title")
    );
    order.unwrap();
    title.unwrap();
    let reopened = open(root.path()).await;
    assert_eq!(
        reopened.snapshot().normal_chat_ids,
        ["1700000000000004", "1700000000000002"]
    );
    assert_eq!(
        reopened.chat_name("1700000000000002").as_deref(),
        Some("title")
    );
}

#[tokio::test]
async fn set_session_name_writes_and_get_chat_name_reads() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store.set_session_name("abc", "My Title").await.unwrap();
            assert_eq!(store.chat_name("abc").as_deref(), Some("My Title"));
        })
        .await;
}

#[tokio::test]
async fn refused_delegated_metadata_writes_leave_saved_settings_unchanged() {
    use garcon_contract::error_codes::ErrorCode;
    use garcon_interface::domain_error::DomainError;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let id = "1700000000000002";
            write_raw(
                root.path(),
                json!({"normalChatIds":[id],"chatNames":{(id):"Original"}}),
            );
            let store = open(root.path()).await;
            let revoked: AssertAuthority = Rc::new(|| {
                Err(DomainError::new(
                    ErrorCode::CLI_ACCESS_DENIED,
                    "Synthetic revoked authority",
                    403,
                    false,
                ))
            });
            let rename = store
                .set_session_name_with_authority(id, "Replacement", Some(revoked.clone()))
                .await;
            let pin = store
                .set_pinned_with_authority(id.into(), true, |_| true, Some(revoked.clone()))
                .await;
            let archive = store
                .set_archived_with_authority(id.into(), true, |_| true, Some(revoked))
                .await;
            for error in [rename.unwrap_err(), pin.unwrap_err(), archive.unwrap_err()] {
                assert_eq!(
                    error.domain_error().unwrap().code,
                    ErrorCode::CLI_ACCESS_DENIED
                );
            }
            let reopened = open(root.path()).await;
            assert_eq!(reopened.chat_name(id).as_deref(), Some("Original"));
            assert_eq!(reopened.snapshot().normal_chat_ids, [id]);
            assert!(reopened.snapshot().pinned_chat_ids.is_empty());
            assert!(reopened.snapshot().archived_chat_ids.is_empty());
        })
        .await;
}

#[tokio::test]
async fn rejects_oversized_new_titles_without_changing_stored_legacy_titles() {
    let root = tempfile::tempdir().unwrap();
    let legacy = "x".repeat(4097);
    write_raw(
        root.path(),
        json!({"ui": {}, "paths": {}, "chatNames": {"abc": legacy}}),
    );
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            assert_eq!(store.chat_name("abc").as_deref(), Some(legacy.as_str()));
            let error = store.set_session_name("abc", &legacy).await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "Chat title must be at most 4096 UTF-8 bytes"
            );
            assert!(
                store
                    .set_session_name_if_absent("new", &legacy)
                    .await
                    .is_err()
            );

            let reopened = open(root.path()).await;
            assert_eq!(reopened.chat_name("abc").as_deref(), Some(legacy.as_str()));
            assert_eq!(reopened.chat_name("new"), None);
            reopened.set_session_name("abc", "Repaired").await.unwrap();
            assert_eq!(reopened.chat_name("abc").as_deref(), Some("Repaired"));
        })
        .await;
}

#[tokio::test]
async fn set_session_name_with_empty_string_deletes_the_entry() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store.set_session_name("abc", "My Title").await.unwrap();
            store.set_session_name("abc", "").await.unwrap();
            assert_eq!(store.chat_name("abc"), None);
        })
        .await;
}

#[tokio::test]
async fn set_session_name_with_whitespace_only_deletes_the_entry() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store.set_session_name("abc", "My Title").await.unwrap();
            store.set_session_name("abc", "   ").await.unwrap();
            assert_eq!(store.chat_name("abc"), None);
        })
        .await;
}

#[tokio::test]
async fn set_session_name_trims_whitespace() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_session_name("abc", "  Trimmed Title  ")
                .await
                .unwrap();
            assert_eq!(store.chat_name("abc").as_deref(), Some("Trimmed Title"));
        })
        .await;
}

#[tokio::test]
async fn set_session_name_if_absent_preserves_an_explicit_title_queued_first() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            let explicit = store.set_session_name("abc", "Explicit Title");
            let generated = store.set_session_name_if_absent("abc", "Generated Title");
            let (explicit, generated) = tokio::join!(explicit, generated);

            assert!(!generated.unwrap());
            explicit.unwrap();
            assert_eq!(store.chat_name("abc").as_deref(), Some("Explicit Title"));
        })
        .await;
}

#[tokio::test]
async fn set_session_name_if_absent_persists_when_no_title_exists() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            assert!(
                store
                    .set_session_name_if_absent("abc", "Generated Title")
                    .await
                    .unwrap()
            );
            assert_eq!(store.chat_name("abc").as_deref(), Some("Generated Title"));
        })
        .await;
}

#[tokio::test]
async fn remove_session_name_deletes_the_entry() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_session_name("1700000000000001", "My Title")
                .await
                .unwrap();
            store
                .remove_session_name(&"1700000000000001".parse().unwrap())
                .await
                .unwrap();
            assert_eq!(store.chat_name("1700000000000001"), None);
        })
        .await;
}

#[tokio::test]
async fn remove_session_name_is_a_no_op_for_missing_keys() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .remove_session_name(&"1700000000000005".parse().unwrap())
                .await
                .unwrap();
            let settings = store.reload().await.unwrap();
            assert_eq!(
                serde_json::to_value(&settings.chat_names).unwrap(),
                json!({})
            );
        })
        .await;
}

#[tokio::test]
async fn emits_session_name_changed_when_a_non_empty_name_is_set() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            let (events, _stop) = name_events(&store);
            store.set_session_name("abc", "My Title").await.unwrap();
            assert_eq!(
                &*events.borrow(),
                &[("abc".to_owned(), "My Title".to_owned())]
            );
        })
        .await;
}

#[tokio::test]
async fn emits_session_name_changed_with_empty_string_when_name_is_cleared() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store.set_session_name("abc", "My Title").await.unwrap();
            let (events, _stop) = name_events(&store);
            store.set_session_name("abc", "").await.unwrap();
            assert_eq!(&*events.borrow(), &[("abc".to_owned(), String::new())]);
        })
        .await;
}

#[tokio::test]
async fn does_not_persist_or_emit_when_the_normalized_title_is_unchanged() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let file = root.path().join("project-settings.json");
            let store = open(root.path()).await;
            store.set_session_name("abc", "My Title").await.unwrap();
            let (events, _stop) = name_events(&store);
            let before = std::fs::read(&file).unwrap();

            let update = store.set_session_name("abc", "  My Title  ").await.unwrap();

            assert_eq!((update.title.as_str(), update.changed), ("My Title", false));
            assert!(events.borrow().is_empty());
            assert_eq!(std::fs::read(&file).unwrap(), before);
        })
        .await;
}
