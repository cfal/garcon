use std::path::Path;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::{
    chat_board_error::as_chat_board_error,
    json_file_store::{AtomicBytesWriter, AtomicWriteFailure, JsonFileStore},
};
use garcon_contract::chat_boards::{
    ChatBoardCatalog, ChatBoardId, ChatBoardInvalidationReason, CreateChatBoardRequest,
    DeleteChatBoardRequest, ReorderChatBoardsRequest, UpdateChatBoardRequest, normalize_chat_board,
};
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet};

use super::{
    errors::ChatBoardCatalogCommittedUnknownError, service::ChatBoardService, store::ChatBoardStore,
};

const BUN_ID: &str = "ad055ad1-84b9-44ae-83e6-8670941b7d8d";
const RUST_ID: &str = "00000000-0000-4000-8000-000000000001";
const OTHER_ID: &str = "00000000-0000-4000-8000-000000000002";

#[tokio::test]
async fn starts_empty_and_persists_private_ordered_catalog_mutations() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().to_str().unwrap();
            let store = ChatBoardStore::open(directory).await.unwrap();
            assert_eq!(
                store.snapshot(),
                ChatBoardCatalog {
                    revision: 0,
                    boards: vec![]
                }
            );
            let first = store
                .create_with_generated_id("Delivery".into(), 0, || RUST_ID.into())
                .await
                .unwrap();
            let second = store
                .create_with_generated_id("Support".into(), 1, || OTHER_ID.into())
                .await
                .unwrap();
            assert_eq!(
                (first.result.as_str(), first.catalog.revision),
                (RUST_ID, 1)
            );
            assert_eq!(
                (second.result.as_str(), second.catalog.revision),
                (OTHER_ID, 2)
            );
            let updated =
                normalize_chat_board(&json!({"id": RUST_ID, "name": "Delivery", "columns": [{
                    "id": BUN_ID, "name": "Ready", "match": "all", "tags": ["ready"]
                }]}))
                .unwrap();
            store.update(updated.clone(), 2).await.unwrap();
            store
                .reorder(
                    vec![ChatBoardId::new(OTHER_ID), ChatBoardId::new(RUST_ID)],
                    3,
                )
                .await
                .unwrap();
            #[cfg(unix)]
            garcon_base::private_file::assert_private_file(&root.path().join("chat-boards.json"))
                .await
                .unwrap();
            let reopened = ChatBoardStore::open(directory).await.unwrap().snapshot();
            assert_eq!(reopened.revision, 4);
            assert_eq!(reopened.boards, [second.catalog.boards[1].clone(), updated]);
        })
        .await;
}

#[tokio::test]
async fn bun_and_rust_read_each_others_durable_board_catalogs() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("chat-boards.json");
                std::fs::write(&path, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/chat-boards-disk-seed.json"))).unwrap();
                let before: Value = garcon_js::json::from_str(r#"{"catalog":{"revision":2,"boards":[{"id":"ad055ad1-84b9-44ae-83e6-8670941b7d8d","name":"Original board","columns":[{"id":"7c464326-f23e-405c-8331-24132fd26a15","name":"Active","match":"all","tags":["current","work"]}]}]}}"#).unwrap();
            let store = ChatBoardStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(store.snapshot()).unwrap(),
                before["catalog"]
            );
            assert_eq!(
                fs::read_to_string(&path).await.unwrap(),
                include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/chat-boards-disk-seed.json"))
            );
            let commit = store
                .create_with_generated_id("  Rust board  ".into(), 2, || RUST_ID.into())
                .await
                .unwrap();
            assert_eq!(commit.catalog.boards[0].id.as_str(), BUN_ID);
            assert_eq!(commit.catalog.boards[1].name, "Rust board");
            let after: Value = garcon_js::json::from_str(r#"{"catalog":{"revision":3,"boards":[{"id":"ad055ad1-84b9-44ae-83e6-8670941b7d8d","name":"Original board","columns":[{"id":"7c464326-f23e-405c-8331-24132fd26a15","name":"Active","match":"all","tags":["current","work"]}]},{"id":"00000000-0000-4000-8000-000000000001","name":"Rust board","columns":[]}]}}"#).unwrap();
            assert_eq!(
                serde_json::to_value(&commit.catalog).unwrap(),
                after["catalog"]
            );
            let reopened = ChatBoardStore::open(root.path().to_str().unwrap()).await.unwrap();
                assert_eq!(serde_json::to_value(reopened.snapshot()).unwrap(), after["catalog"]);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&path).await.unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        })
        .await;
}

#[tokio::test]
async fn emits_the_exact_committed_revision_and_reason_once() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("chat-boards.json");
        let store = ChatBoardStore::open(root.path().to_str().unwrap()).await.unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let observer = events.clone();
        let service = ChatBoardService::new(store, Some(Rc::new(|| RUST_ID.into())), Some(Rc::new(move |event| {
            let durable: ChatBoardCatalog = garcon_js::json::from_slice(&std::fs::read(&path)?)?;
            observer.borrow_mut().push(json!({"durableRevision": durable.revision, "event": event}));
            Ok(())
        })));
        let created = service.create(CreateChatBoardRequest { name: "Board".into(), expected_revision: 0 }).await.unwrap();
        let mut changed = created.catalog.boards[0].clone();
        changed.name = "Renamed".into();
        service.update(UpdateChatBoardRequest { board: changed, expected_revision: 1 }).await.unwrap();
        service.reorder(ReorderChatBoardsRequest { ordered_board_ids: vec![ChatBoardId::new(RUST_ID)], expected_revision: 2 }).await.unwrap();
        let stale: Box<dyn std::error::Error> = service.remove(DeleteChatBoardRequest { board_id: ChatBoardId::new(RUST_ID), expected_revision: 2 }).await.unwrap_err().into();
        let stale = as_chat_board_error(stale.as_ref()).unwrap();
        assert_eq!(stale.code, "CHAT_BOARD_REVISION_CONFLICT");
        assert_eq!(stale.catalog.as_ref().map(|catalog| catalog.revision), Some(3));
        service.remove(DeleteChatBoardRequest { board_id: ChatBoardId::new(RUST_ID), expected_revision: 3 }).await.unwrap();
        let reasons = [ChatBoardInvalidationReason::Created, ChatBoardInvalidationReason::Updated, ChatBoardInvalidationReason::Reordered, ChatBoardInvalidationReason::Removed];
        let events = events.borrow();
        assert_eq!(events.len(), reasons.len());
        for (i, (event, reason)) in events.iter().zip(reasons).enumerate() {
            let revision = i + 1;
            assert_eq!(*event, json!({"durableRevision":revision,"event":{"type":"chat-boards-invalidated","revision":revision,"reason":reason}}));
        }
    }).await;
}

struct UnconfirmedWrite;

#[async_trait::async_trait(?Send)]
impl AtomicBytesWriter for UnconfirmedWrite {
    async fn write_bytes(
        &self,
        path: &Path,
        payload: &[u8],
    ) -> std::result::Result<(), AtomicWriteFailure> {
        JsonFileStore::default().write_bytes(path, payload).await?;
        Err(AtomicWriteFailure::new(
            true,
            std::io::Error::other("directory sync").into(),
        ))
    }
}

struct RejectFirstWrite(Cell<bool>);

#[async_trait::async_trait(?Send)]
impl AtomicBytesWriter for RejectFirstWrite {
    async fn write_bytes(
        &self,
        path: &Path,
        payload: &[u8],
    ) -> std::result::Result<(), AtomicWriteFailure> {
        if self.0.replace(false) {
            return Err(AtomicWriteFailure::new(
                false,
                std::io::Error::other("before rename").into(),
            ));
        }
        JsonFileStore::default().write_bytes(path, payload).await
    }
}

#[tokio::test]
async fn preserves_state_after_a_pre_rename_failure_and_fences_a_post_rename_outcome() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().to_str().unwrap();
            let path = root.path().join("chat-boards.json");
            let store = ChatBoardStore::open_with_writer(
                directory,
                Rc::new(RejectFirstWrite(Cell::new(true))),
            )
            .await
            .unwrap();
            let before = store.snapshot();
            let error = store
                .create_with_generated_id("Delivery".into(), 0, || RUST_ID.into())
                .await
                .err()
                .unwrap();
            assert_eq!(error.to_string(), "before rename");
            assert_eq!(store.snapshot(), before);
            assert!(!fs::try_exists(&path).await.unwrap());
            let commit = store
                .create_with_generated_id("Delivery".into(), 0, || RUST_ID.into())
                .await
                .unwrap();
            assert_eq!(commit.catalog.revision, 1);

            let fenced = ChatBoardStore::open_with_writer(directory, Rc::new(UnconfirmedWrite))
                .await
                .unwrap();
            let error: Box<dyn std::error::Error> = fenced
                .create_with_generated_id("Support".into(), 1, || OTHER_ID.into())
                .await
                .err()
                .unwrap()
                .into();
            assert!(error.is::<ChatBoardCatalogCommittedUnknownError>());
            let committed = fenced.snapshot();
            assert_eq!(committed.revision, 2);
            assert_eq!(committed.boards[1].id.as_str(), OTHER_ID);
            let bytes = fs::read(&path).await.unwrap();
            let error: Box<dyn std::error::Error> = fenced
                .remove(ChatBoardId::new(OTHER_ID), 2)
                .await
                .err()
                .unwrap()
                .into();
            assert_eq!(
                as_chat_board_error(error.as_ref()).unwrap().code,
                "CHAT_BOARD_CATALOG_SAVE_UNKNOWN"
            );
            assert_eq!(fenced.snapshot(), committed);
            assert_eq!(fs::read(&path).await.unwrap(), bytes);
            assert_eq!(
                ChatBoardStore::open(directory).await.unwrap().snapshot(),
                committed
            );
        })
        .await;
}

#[tokio::test]
async fn publishes_an_invalidation_but_fences_changes_after_unconfirmed_durability() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ChatBoardStore::open_with_writer(
                root.path().to_str().unwrap(),
                Rc::new(UnconfirmedWrite),
            )
            .await
            .unwrap();
            let events = Rc::new(RefCell::new(Vec::new()));
            let observer = events.clone();
            let service = ChatBoardService::new(
                store.clone(),
                Some(Rc::new(|| RUST_ID.into())),
                Some(Rc::new(move |event| {
                    observer.borrow_mut().push(serde_json::to_value(event)?);
                    Ok(())
                })),
            );
            let error: Box<dyn std::error::Error> = service
                .create(CreateChatBoardRequest {
                    name: "Board".into(),
                    expected_revision: 0,
                })
                .await
                .err()
                .unwrap()
                .into();
            let error = as_chat_board_error(error.as_ref()).unwrap();
            assert_eq!(error.code, "CHAT_BOARD_CATALOG_SAVE_UNKNOWN");
            assert_eq!(error.status, 503);
            assert_eq!(store.snapshot().revision, 1);
            assert_eq!(store.snapshot().boards[0].id.as_str(), RUST_ID);
            let error: Box<dyn std::error::Error> =
                service.acquire_revision(1).await.err().unwrap().into();
            assert_eq!(
                as_chat_board_error(error.as_ref()).unwrap().code,
                "CHAT_BOARD_CATALOG_SAVE_UNKNOWN"
            );
            let error: Box<dyn std::error::Error> = service
                .remove(DeleteChatBoardRequest {
                    board_id: ChatBoardId::new(RUST_ID),
                    expected_revision: 1,
                })
                .await
                .unwrap_err()
                .into();
            assert_eq!(
                as_chat_board_error(error.as_ref()).unwrap().code,
                "CHAT_BOARD_CATALOG_SAVE_UNKNOWN"
            );
            assert_eq!(
                *events.borrow(),
                [json!({"type":"chat-boards-invalidated","revision":1,"reason":"created"})]
            );
        })
        .await;
}

#[tokio::test]
async fn serializes_competing_same_revision_mutations() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ChatBoardStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let (first, second) = tokio::join!(
                store.create_with_generated_id("First".into(), 0, || RUST_ID.into()),
                store.create_with_generated_id("Second".into(), 0, || OTHER_ID.into()),
            );
            let (committed, loser) = match (first, second) {
                (Ok(commit), Err(error)) | (Err(error), Ok(commit)) => (commit, error),
                _ => panic!("expected exactly one revision-zero mutation to commit"),
            };
            let loser: Box<dyn std::error::Error> = loser.into();
            let loser = as_chat_board_error(loser.as_ref()).unwrap();
            assert_eq!(loser.code, "CHAT_BOARD_REVISION_CONFLICT");
            assert_eq!(loser.catalog.as_ref(), Some(&committed.catalog));
            let before = store.snapshot();
            assert_eq!(before.revision, 1);
            assert_eq!(before.boards.len(), 1);
        })
        .await;
}

#[tokio::test]
async fn checks_revision_before_state_validation_and_requires_an_exact_reorder_permutation() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ChatBoardStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let before = store
                .create_with_generated_id("Delivery".into(), 0, || RUST_ID.into())
                .await
                .unwrap()
                .catalog;
            let stale: Box<dyn std::error::Error> = store
                .remove(ChatBoardId::new(OTHER_ID), 0)
                .await
                .err()
                .unwrap()
                .into();
            let stale = as_chat_board_error(stale.as_ref()).unwrap();
            assert_eq!(stale.code, "CHAT_BOARD_REVISION_CONFLICT");
            assert_eq!(stale.catalog.as_ref(), Some(&before));
            let bad_order: Box<dyn std::error::Error> = store
                .reorder(Vec::new(), before.revision)
                .await
                .err()
                .unwrap()
                .into();
            assert_eq!(
                as_chat_board_error(bad_order.as_ref()).unwrap().code,
                "CHAT_BOARD_VALIDATION_FAILED"
            );
            assert_eq!(store.snapshot(), before);
        })
        .await;
}

#[tokio::test]
async fn reports_malformed_persisted_data_with_its_path_and_leaves_it_untouched() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("chat-boards.json");
    let truncated = br#"{"version":1,"revision":0,"boards":["#;
    fs::write(&path, truncated).await.unwrap();
    let error = ChatBoardStore::open(root.path().to_str().unwrap())
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains(path.to_str().unwrap()),
        "{error}"
    );
    assert_eq!(fs::read(&path).await.unwrap(), truncated);
}

#[tokio::test]
async fn names_persisted_data_that_is_not_json_without_echoing_it() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("chat-boards.json");
    let invalid = br#"{"boards": SYNTHETIC_SENTINEL}"#;
    fs::write(&path, invalid).await.unwrap();
    let error = ChatBoardStore::open(root.path().to_str().unwrap())
        .await
        .err()
        .unwrap();
    let message = error.to_string();
    assert!(message.contains(path.to_str().unwrap()), "{message}");
    assert!(
        message.contains("chat-boards.json is not valid JSON"),
        "{message}"
    );
    assert!(!message.contains("SYNTHETIC_SENTINEL"), "{message}");
    assert_eq!(fs::read(&path).await.unwrap(), invalid);
}

#[tokio::test]
async fn does_not_turn_a_committed_mutation_into_a_failure_when_a_listener_throws() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ChatBoardStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let service = ChatBoardService::new(
                store,
                Some(Rc::new(|| RUST_ID.into())),
                Some(Rc::new(|_| Err("listener failed".into()))),
            );
            let response = service
                .create(CreateChatBoardRequest {
                    expected_revision: 0,
                    name: "Board".into(),
                })
                .await
                .unwrap();
            assert_eq!(response.catalog.revision, 1);
            assert_eq!(service.snapshot(), response.catalog);
        })
        .await;
}
