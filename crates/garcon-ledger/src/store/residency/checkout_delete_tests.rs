use std::time::Duration;

use tokio::{task::LocalSet, time::timeout};

use super::*;
#[cfg(feature = "test-support")]
use crate::store::{InitializeViewInput, TranscriptWatermark};

const WAIT: Duration = Duration::from_secs(5);

#[cfg(feature = "test-support")]
async fn seed(store: &Rc<TranscriptLedgerStore>, key: &LedgerKey) -> TranscriptWatermark {
    let view = store
        .seed_current_view(
            key,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .await
        .unwrap();
    TranscriptWatermark {
        view_id: view.view_id,
        ordinal: 0,
    }
}

#[cfg(feature = "test-support")]
fn assert_retired(store: &TranscriptLedgerStore, key: &LedgerKey) {
    assert_eq!(
        store.pin_installed(key).err().unwrap().downcast_ref(),
        Some(&Admission::Retired),
    );
    assert_eq!(
        store
            .register_chat_key(key.chat_id())
            .unwrap_err()
            .downcast_ref(),
        Some(&Admission::Retired),
    );
}

#[tokio::test]
async fn drain_first_rejects_delete_without_installing_a_terminal_intent() {
    LocalSet::new()
        .run_until(async {
            for mode in [DrainMode::Reset, DrainMode::Shutdown] {
                let root = tempfile::tempdir().unwrap();
                let store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let key = store.register_chat_key("target").unwrap();
                let drain = store.begin_ledger_drain(mode).unwrap();
                let failure = store.delete_chat(&key).await.unwrap_err();
                let expected = if mode == DrainMode::Reset {
                    Admission::CheckoutBusy
                } else {
                    Admission::Sealed
                };
                assert_eq!(failure.downcast_ref(), Some(&expected));
                timeout(WAIT, store.wait_for_ledger_transfers(&drain))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(store.ledger_drain_keys(&drain).unwrap().is_empty());
                store.finish_ledger_drain(drain, Ok(())).unwrap();
                if mode == DrainMode::Reset {
                    let next = store.capture_chat_key("target").unwrap();
                    assert_ne!(key, next);
                    store.delete_chat(&next).await.unwrap();
                    store.close_managed_for_shutdown().await.unwrap();
                }
            }
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
#[ignore = "runs alone with the shared serving recorder"]
async fn delete_first_remains_a_transfer_during_rename_even_if_drain_begins() {
    use crate::storage_gate::{IoKind, Recorder};

    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::shared();
            let _loop_marker = recorder.mark_controller_loop();
            for mode in [DrainMode::Reset, DrainMode::Shutdown] {
                let root = tempfile::tempdir().unwrap();
                let store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let key = store.register_chat_key("target").unwrap();
                seed(&store, &key).await;
                let mut hold = store.hold_next_trash_rename_for_test("target").unwrap();
                let mut delete = Box::pin(store.delete_chat(&key));
                tokio::select! {
                    result = &mut delete => panic!("Delete settled before rename: {result:?}"),
                    result = timeout(WAIT, hold.entered()) => { result.unwrap().unwrap(); }
                }
                drop(delete);
                let drain = store.begin_ledger_drain(mode).unwrap();
                {
                    let mut join = Box::pin(store.wait_for_ledger_transfers(&drain));
                    assert!(
                        futures::poll!(&mut join).is_pending(),
                        "the drain must join admitted rename"
                    );
                    assert_eq!(
                        store.ledger_drain_keys(&drain).unwrap_err().downcast_ref(),
                        Some(&Admission::CheckoutBusy)
                    );
                    assert!(root.path().join("target").exists());
                    hold.release();
                    timeout(WAIT, join).await.unwrap().unwrap();
                }
                assert!(!root.path().join("target").exists());
                assert!(store.ledger_drain_keys(&drain).unwrap().is_empty());
                store.finish_ledger_drain(drain, Ok(())).unwrap();
                let [receipt] = <[_; 1]>::try_from(recorder.take_io()).ok().unwrap();
                assert_eq!(receipt.kind, IoKind::TrashRename);
                assert!(receipt.success);
                if mode == DrainMode::Reset {
                    assert_eq!(
                        store.capture_chat_key("target").unwrap_err().downcast_ref(),
                        Some(&Admission::UnknownChat)
                    );
                    store.close_managed_for_shutdown().await.unwrap();
                }
            }
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
#[ignore = "runs alone with the shared serving recorder"]
async fn full_sql_failure_returns_the_writer_into_the_terminal_delete_fence() {
    use crate::storage_gate::{IoKind, Recorder, hold_io_for_test};
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::shared();
            let _loop_marker = recorder.mark_controller_loop();
            let root = tempfile::tempdir().unwrap();
            let directory =
                crate::directories::ensure_ledger_root_directory(root.path().to_str().unwrap())
                    .unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(&directory, Default::default()).unwrap(),
            );
            let key = store.register_chat_key("target").unwrap();
            let head = seed(&store, &key).await;
            let pin = store.pin_installed(&key).unwrap();
            store
                .read("target", |entry| {
                    entry
                        .db
                        .authorizer(Some(|context: AuthContext<'_>| match context.action {
                            AuthAction::Pragma {
                                pragma_name: "wal_checkpoint",
                                pragma_value: Some("FULL"),
                            } => Authorization::Deny,
                            _ => Authorization::Allow,
                        }))?;
                    Ok(())
                })
                .unwrap();
            drop(pin);
            let mut held = hold_io_for_test(
                IoKind::FullCheckpoint,
                std::path::Path::new(&directory).join("target/ledger.sqlite"),
            )
            .unwrap();
            let mut full = Box::pin(store.checkpoint_managed_for_handoff(&key, head));
            tokio::select! {
                result = &mut full => panic!("FULL settled before SQLite entered: {result:?}"),
                result = timeout(WAIT, held.entered()) => { result.unwrap().unwrap(); }
            }
            let mut delete = Box::pin(store.delete_chat(&key));
            assert!(futures::poll!(&mut delete).is_pending());
            assert_retired(&store, &key);
            let mut close = store.hold_next_physical_close_for_test("target").unwrap();
            held.release();
            let full_error = timeout(WAIT, full).await.unwrap().unwrap_err();
            assert!(full_error.is::<crate::sqlite_operations::QueryFailure>());
            timeout(WAIT, close.entered()).await.unwrap().unwrap();
            assert_retired(&store, &key);
            close.release();
            timeout(WAIT, delete).await.unwrap().unwrap();
            assert!(!root.path().join("target").exists());
            let [full, close] = <[_; 2]>::try_from(recorder.take_io()).ok().unwrap();
            assert_eq!(full.kind, IoKind::FullCheckpoint);
            assert!(!full.success);
            assert_eq!(close.kind, IoKind::PhysicalClose);
            assert!(close.success);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
#[ignore = "runs alone with the shared serving recorder"]
async fn prospect_close_does_not_prune_the_pending_delete_before_rename() {
    use crate::storage_gate::{IoKind, Recorder};

    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::shared();
            let _loop_marker = recorder.mark_controller_loop();
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let prospect = store.reserve_prospective_chat("target").await.unwrap();
            let key = prospect.key().clone();
            seed(&store, &key).await;
            let mut close = store.hold_next_physical_close_for_test("target").unwrap();
            drop(prospect);
            timeout(WAIT, close.entered()).await.unwrap().unwrap();
            let mut delete = Box::pin(store.delete_chat(&key));
            assert!(futures::poll!(&mut delete).is_pending());
            assert_retired(&store, &key);
            let mut rename = store.hold_next_trash_rename_for_test("target").unwrap();
            close.release();
            timeout(WAIT, rename.entered()).await.unwrap().unwrap();
            assert_retired(&store, &key);
            assert!(root.path().join("target").exists());
            rename.release();
            timeout(WAIT, delete).await.unwrap().unwrap();
            let [closed, renamed] = <[_; 2]>::try_from(recorder.take_io()).ok().unwrap();
            assert_eq!(closed.kind, IoKind::PhysicalClose);
            assert_eq!(renamed.kind, IoKind::TrashRename);
            assert!(!root.path().join("target").exists());
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}
