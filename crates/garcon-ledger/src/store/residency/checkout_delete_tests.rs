use std::time::Duration;

use tokio::{task::LocalSet, time::timeout};

use super::*;
use crate::store::{InitializeViewInput, TranscriptWatermark};

const WAIT: Duration = Duration::from_secs(5);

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

async fn assert_healthy_reset(store: &Rc<TranscriptLedgerStore>, a: &LedgerKey, b: &LedgerKey) {
    assert_retired(store, a);
    {
        let state = store.state.borrow();
        let residency = &state.connections.residency;
        assert!(
            residency.slot(a).unwrap().deleting,
            "Reset must retain the original Delete tombstone"
        );
    }
    assert!(matches!(
        store.ensure_open_pinned(b).await,
        Err(error) if error.downcast_ref() == Some(&Admission::Retired)
    ));
    let fresh_b = store
        .capture_chat_key(b.chat_id())
        .expect("Reset must readmit B");
    assert_ne!(&fresh_b, b);
    let pin = store
        .probe_existing_pinned(&fresh_b)
        .await
        .unwrap()
        .unwrap();
    let view = store.current_view_for_pin(&fresh_b, &pin).unwrap().unwrap();
    let rows = store
        .append(
            b.chat_id(),
            &view.view_id,
            &[crate::contracts::LedgerRowDraft {
                at: "2026-01-01T00:00:00.000Z".into(),
                provider_meta: None,
                data: crate::contracts::LedgerRowData::Notice {
                    message: "Healthy writer readmitted after Reset".into(),
                    detail: crate::contracts::LedgerNoticeDetail::Other(
                        serde_json::json!({}).into(),
                    ),
                },
            }],
        )
        .unwrap();
    assert_eq!(rows[0].ordinal, 1);
}

#[tokio::test]
async fn reset_readmits_b_after_a_failed_delete_writer_is_physically_closed() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let a = store.register_chat_key("a").unwrap();
            let b = store.register_chat_key("b").unwrap();
            seed(&store, &a).await;
            seed(&store, &b).await;
            let statement = {
                let _pin = store.pin_installed(&a).unwrap();
                store.hold_writer_statement_for_test("a").unwrap()
            };
            let eviction = store.try_begin_idle_checkout(&a).unwrap().unwrap();
            let writer = store.take_entry(&eviction).unwrap().unwrap();
            let mut delete = Box::pin(store.delete_chat(&a));
            assert!(futures::poll!(&mut delete).is_pending());
            let opener = store.opener();
            let refused = opener.close_off_loop(a.clone(), writer).outcome().await;
            assert!(matches!(refused, CloseOutcome::CloseFailed { .. }));
            store.finish_close(&eviction, Some(refused)).unwrap_err();
            let delete_error = timeout(WAIT, delete).await.unwrap().unwrap_err();
            drop(statement);

            timeout(WAIT, store.reset_managed())
                .await
                .unwrap()
                .expect("a proven-closed delete tombstone must not fail Reset");
            assert_healthy_reset(&store, &a, &b).await;
            assert!(
                root.path().join("a/ledger-v4.sqlite").is_file(),
                "Reset must not rename the pending deletion"
            );
            assert!(
                delete_error
                    .to_string()
                    .starts_with("Ledger writer close failed:"),
                "Delete must report inherited physical refusal, got {delete_error}"
            );
            let cause = delete_error.source().unwrap();
            assert_eq!(
                crate::errors::safe_fence_diagnostic(cause).cause_code,
                "SQLITE_BUSY"
            );
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reset_localizes_a_known_lost_close_and_keeps_its_delete_tombstone() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let a = store.register_chat_key("a").unwrap();
            let b = store.register_chat_key("b").unwrap();
            seed(&store, &a).await;
            seed(&store, &b).await;
            let closing = store.begin_checkout(&a, CheckoutReason::Close).unwrap();
            let writer = store.take_entry(&closing).unwrap().unwrap();
            let mut delete = Box::pin(store.delete_chat(&a));
            assert!(futures::poll!(&mut delete).is_pending());
            let opener = store.opener();
            let _close_panic = opener.panic_in_next_close();
            let lost = opener.close_off_loop(a.clone(), writer).outcome().await;
            assert!(matches!(lost, CloseOutcome::Lost(_)));
            let original = store.finish_close(&closing, Some(lost)).unwrap_err();
            let delete_error = timeout(WAIT, delete).await.unwrap().unwrap_err();
            let reset_error = timeout(WAIT, store.reset_managed())
                .await
                .unwrap()
                .unwrap_err();
            assert!(reset_error.is::<LedgerError>());
            assert!(
                store.capture_chat_key("b").is_ok(),
                "known lost A must not seal B after Reset"
            );
            assert_healthy_reset(&store, &a, &b).await;
            assert!(root.path().join("a/ledger-v4.sqlite").is_file());
            assert!(
                delete_error
                    .to_string()
                    .starts_with("Ledger writer close failed:"),
                "Delete must report the lost close, got {delete_error}"
            );
            let inherited = delete_error.source().unwrap();
            assert_eq!(
                inherited.source().unwrap().to_string(),
                original.to_string()
            );
            assert_eq!(
                reset_error.source().unwrap().to_string(),
                original.to_string()
            );
            assert!(
                store.close_managed_for_shutdown().await.is_err(),
                "unknown release cannot clear the terminal lease guard"
            );
            assert_eq!(
                store.capture_chat_key("b").unwrap_err().downcast_ref(),
                Some(&Admission::Sealed)
            );
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn pinned_close_or_full_arbitrates_delete_and_drains_without_duplicate_physical_work() {
    use crate::storage_gate::Recorder;

    LocalSet::new()
        .run_until(async {
            for mode in [DrainMode::Reset, DrainMode::Shutdown] {
                for full in [false, true] {
                    for delete_first in [false, true] {
                        let root = tempfile::tempdir().unwrap();
                        let recorder = Recorder::install(root.path());
                        let _loop_marker = recorder.mark_controller_loop();
                        let store = Rc::new(
                            TranscriptLedgerStore::new_managed(
                                root.path().to_str().unwrap(),
                                Default::default(),
                            )
                            .unwrap(),
                        );
                        let key = store.register_chat_key("target").unwrap();
                        let head = seed(&store, &key).await;
                        let pin = store.pin_installed(&key).unwrap();
                        let before = serde_json::to_value(recorder.sqlite_threads()).unwrap();
                        let mut predecessor = Box::pin(async {
                            if full {
                                store
                                    .checkpoint_managed_for_handoff(&key, head)
                                    .await
                                    .map(|_| ())
                            } else {
                                store.close_managed_chat(&key).await
                            }
                        });
                        assert!(futures::poll!(&mut predecessor).is_pending());
                        let mut delete = Box::pin(store.delete_chat(&key));
                        let mut drain = Box::pin(async {
                            if mode == DrainMode::Reset {
                                store.reset_managed().await
                            } else {
                                store.close_managed_for_shutdown().await
                            }
                        });
                        if delete_first {
                            assert!(futures::poll!(&mut delete).is_pending());
                            assert_retired(&store, &key);
                        }
                        assert!(futures::poll!(&mut drain).is_pending());
                        if !delete_first {
                            let failure = delete.as_mut().await.unwrap_err();
                            let expected = if mode == DrainMode::Reset {
                                Admission::CheckoutBusy
                            } else {
                                Admission::Sealed
                            };
                            assert_eq!(failure.downcast_ref(), Some(&expected));
                        }
                        assert!(root.path().join("target/ledger-v4.sqlite").is_file());
                        drop(pin);

                        timeout(WAIT, async {
                            if delete_first {
                                delete.await.unwrap();
                            }
                            predecessor.await.unwrap();
                            drain.await.unwrap();
                        })
                        .await
                        .unwrap();
                        let after = serde_json::to_value(recorder.sqlite_threads()).unwrap();
                        for (name, expected) in [
                            ("closeHandle", 1),
                            ("passiveCheckpoint", 1),
                            ("fullCheckpoint", u64::from(full)),
                        ] {
                            let delta = |thread| {
                                after[name][thread].as_u64().unwrap_or(0)
                                    - before[name][thread].as_u64().unwrap_or(0)
                            };
                            assert_eq!(delta("onLoop"), 0, "{name}");
                            assert_eq!(delta("offLoop"), expected, "{name}");
                        }
                        assert_eq!(root.path().join("target").exists(), !delete_first);
                        if mode == DrainMode::Reset {
                            store.close_managed_for_shutdown().await.unwrap();
                        }
                    }
                }
            }
        })
        .await;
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
async fn delete_first_remains_a_transfer_during_rename_even_if_drain_begins() {
    use crate::storage_gate::{IoKind, Recorder};

    LocalSet::new()
        .run_until(async {
            for mode in [DrainMode::Reset, DrainMode::Shutdown] {
                let root = tempfile::tempdir().unwrap();
                let recorder = Recorder::install(root.path());
                let _loop_marker = recorder.mark_controller_loop();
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
async fn full_sql_failure_returns_the_writer_into_the_terminal_delete_fence() {
    use crate::storage_gate::{IoKind, Recorder, hold_io_for_test};
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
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
                std::path::Path::new(&directory).join("target/ledger-v4.sqlite"),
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
            assert!(matches!(
                full_error.downcast_ref(),
                Some(crate::errors::LedgerError::Fenced { .. })
            ));
            assert_eq!(
                crate::errors::safe_fence_diagnostic(full_error.as_ref()).cause_code,
                "SQLITE_AUTH",
            );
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
async fn prospect_close_does_not_prune_the_pending_delete_before_rename() {
    use crate::storage_gate::{IoKind, Recorder};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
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

struct ForeignHeldClose {
    _root: tempfile::TempDir,
    _store: Rc<TranscriptLedgerStore>,
    statement: crate::store::close_fault::HeldWriterStatement,
}

async fn hand_opener_a_connection_that_fails_to_close(
    store: &TranscriptLedgerStore,
    key: &LedgerKey,
) -> ForeignHeldClose {
    let root = tempfile::tempdir().unwrap();
    let other = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let other_key = other.register_chat_key(key.chat_id()).unwrap();
    seed(&other, &other_key).await;
    let statement = {
        let _pin = other.pin_installed(&other_key).unwrap();
        other.hold_writer_statement_for_test(key.chat_id()).unwrap()
    };
    let close = other
        .begin_checkout(&other_key, CheckoutReason::Close)
        .unwrap();
    other.wait_checkout(&close).await.unwrap();
    let entry = other.take_entry(&close).unwrap().unwrap();
    other
        .finish_close(&close, Some(CloseOutcome::Closed))
        .unwrap();
    let opener = store.opener();
    drop(opener.close_off_loop(key.clone(), entry));
    timeout(WAIT, async {
        while !opener.holds_failed_close(key) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    ForeignHeldClose {
        _root: root,
        _store: other,
        statement,
    }
}

async fn run_migration_custody(
    store: &Rc<TranscriptLedgerStore>,
    key: &LedgerKey,
) -> (bool, LedgerResult<()>) {
    let ran = Rc::new(std::cell::Cell::new(false));
    let work_ran = ran.clone();
    let result = timeout(
        WAIT,
        store.with_migration_custody(
            key,
            tokio_util::sync::CancellationToken::new(),
            Box::new(move || {
                work_ran.set(true);
                Box::pin(async { ((), crate::store::MigrationCustodyEffect::Unchanged) })
            }),
        ),
    )
    .await
    .unwrap();
    (ran.get(), result)
}

#[tokio::test]
async fn migration_custody_refuses_after_closing_its_writer_while_the_opener_holds_another() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let a = store.register_chat_key("a").unwrap();
            seed(&store, &a).await;
            let held = hand_opener_a_connection_that_fails_to_close(&store, &a).await;

            let (ran, refused) = run_migration_custody(&store, &a).await;
            assert!(!ran, "migration work must not run beside a held connection");
            let refused = refused.unwrap_err();
            assert!(
                matches!(
                    refused.downcast_ref::<LedgerError>(),
                    Some(LedgerError::Fenced { .. })
                ),
                "got {refused}"
            );
            assert!(!store.state.borrow().connections.entries.contains_key("a"));

            drop(held.statement);
            let (ran, admitted) = run_migration_custody(&store, &a).await;
            admitted.unwrap();
            assert!(ran, "migration runs once the held connection really closes");
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn migration_custody_keeps_a_refused_writer_while_the_opener_holds_another() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let a = store.register_chat_key("a").unwrap();
            seed(&store, &a).await;
            let statement = {
                let _pin = store.pin_installed(&a).unwrap();
                store.hold_writer_statement_for_test("a").unwrap()
            };
            let held = hand_opener_a_connection_that_fails_to_close(&store, &a).await;
            let close = store.begin_checkout(&a, CheckoutReason::Close).unwrap();
            store.wait_checkout(&close).await.unwrap();
            let writer = store.take_entry(&close).unwrap().unwrap();
            let refused = store
                .opener()
                .close_off_loop(a.clone(), writer)
                .outcome()
                .await;
            assert!(matches!(refused, CloseOutcome::CloseFailed { .. }));
            store.finish_close(&close, Some(refused)).unwrap_err();
            drop(statement);

            let (ran, refused) = run_migration_custody(&store, &a).await;
            assert!(!ran, "migration work must not run beside a held connection");
            refused.unwrap_err();
            assert!(
                store
                    .state
                    .borrow()
                    .connections
                    .failed_close
                    .contains_key("a"),
                "Migrate must not take the refused writer while the opener holds another"
            );
            drop(held.statement);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}
