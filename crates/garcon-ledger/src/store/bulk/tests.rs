use rusqlite::{
    Connection,
    hooks::{AuthAction, AuthContext, Authorization, TransactionOperation},
};

use super::*;
use crate::{
    contracts::{LedgerRowData, transcript_view_id},
    errors::safe_fence_diagnostic,
    sqlite_operations::get_transaction_rollback_failure,
    store::{LedgerKeyError, PinAcquireError, WritablePinError},
};

fn managed_row(id: usize) -> LedgerRowDraft {
    let at = "2026-01-01T00:00:00.000Z";
    LedgerRowDraft {
        at: at.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: crate::input_submission::input_detail(
                garcon_contract::chat_types::UserMessage {
                    timestamp: at.into(),
                    content: format!("input {id}"),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                Vec::new(),
                Some(format!("client-{id}")),
                false,
            ),
        },
    }
}

fn stage_input<'a>(name: &str, rows: &'a [LedgerRowDraft]) -> StageViewInput<'a> {
    StageViewInput {
        view_id: transcript_view_id(name).unwrap(),
        content_start_ordinal: 1,
        rows,
    }
}

async fn seed_empty(
    store: &Rc<TranscriptLedgerStore>,
    key: &LedgerKey,
    name: &str,
) -> TranscriptView {
    store
        .seed_current_view(
            key,
            InitializeViewInput {
                view_id: Some(transcript_view_id(name).unwrap()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn close_refuses_an_obsolete_view_checkout_then_succeeds_after_cleanup() {
    use garcon_base::panic_containment::test_fault;
    use std::time::Duration;

    use crate::fault_points;

    let wait = Duration::from_secs(10);
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("ledger").unwrap();
            let old = seed_empty(&store, &key, "old").await;
            let mut staged = store
                .stage_view_for_key(
                    &key,
                    &old.view_id,
                    stage_input("new", &[managed_row(1)]),
                    None,
                )
                .await
                .unwrap();
            let mut hold = test_fault::hold(
                fault_points::DELETE_STAGING_BATCH,
                &store.ledger_directory_for_test("ledger"),
            );
            let pin = store.pin_installed(&key).unwrap();
            let (replacement, cleanup) = store
                .replace_view_with_cleanup_for_test(&mut staged, &pin)
                .unwrap();
            drop(pin);
            tokio::time::timeout(wait, hold.entered()).await.unwrap();

            let busy = tokio::time::timeout(wait, store.close_chat_for_test("ledger"))
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(
                busy.downcast_ref(),
                Some(&LedgerAdmissionError::CheckoutBusy)
            );

            hold.release();
            tokio::time::timeout(wait, cleanup).await.unwrap().unwrap();
            let pin = store.pin_installed(&key).unwrap();
            assert_eq!(
                store.current_view_for_pin(&key, &pin).unwrap(),
                Some(replacement)
            );
            store
                .read("ledger", |entry| {
                    assert!(
                        crate::connection_setup::view_record(&entry.db, &old.view_id, "staging")?
                            .is_none()
                    );
                    Ok(())
                })
                .unwrap();
            drop(pin);
            store.close_chat_for_test("ledger").await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn managed_discard_waits_for_the_last_serving_pin_without_reserving_a_checkout() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let store = Rc::new(TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default()).unwrap());
        let key = store.register_chat_key("ledger").unwrap();
        let old = seed_empty(&store, &key, "old").await;
        let mut staged = store.stage_view_for_key(&key, &old.view_id, stage_input("new", &[managed_row(1)]), None).await.unwrap();
        let serving = store.pin_installed(&key).unwrap();
        store.replace_managed_current_view(&mut staged, &serving).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(store.current_rows("ledger").unwrap().len(), 1);
        drop(store.pin_installed(&key).expect("waiting discard must not fence an active producer"));
        let db = Connection::open(root.path().join("ledger/ledger-v4.sqlite")).unwrap();
        let old_exists = || db.query_row(
            "SELECT EXISTS(SELECT 1 FROM transcript_views WHERE view_id = 'old' AND status = 'staging')",
            [], |row| row.get::<_, bool>(0)).unwrap();
        assert!(old_exists(), "discard may not take an active producer's writer");
        drop(serving);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while old_exists() { tokio::task::yield_now().await; }
        }).await.expect("retained ID must not block its own discard");
        drop(db);
        store.close_managed_for_shutdown().await.unwrap();
    }).await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn cancelled_replacement_batch_joins_delete_before_same_id_reuse() {
    use crate::storage_gate::{IoKind, Recorder, hold_io_for_test};
    use std::time::Duration;

    let wait = Duration::from_secs(10);
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let recorder = Recorder::install(root.path());
        let _loop_marker = recorder.mark_controller_loop();
        let directory = crate::directories::ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
        let store = Rc::new(TranscriptLedgerStore::new_managed(&directory, Default::default()).unwrap());
        let key = store.register_chat_key("ledger").unwrap();
        let healthy = store.register_chat_key("healthy").unwrap();
        let old = seed_empty(&store, &key, "old").await;
        let other = seed_empty(&store, &healthy, "healthy").await;
        let path = std::path::Path::new(&directory).join("ledger/ledger-v4.sqlite");
        let mut hold = hold_io_for_test(IoKind::BulkStage, path.clone()).unwrap();
        let rows: Vec<_> = (0..501).map(managed_row).collect();
        let mut stage = Box::pin(store.stage_view_for_key(&key, &old.view_id, stage_input("same-view-id", &rows), None));
        tokio::select! {
            result = &mut stage => panic!("replacement settled before the held transaction: {:?}", result.err()),
            entered = tokio::time::timeout(wait, hold.entered()) => { entered.unwrap().unwrap(); }
        }
        let db = Connection::open(path).unwrap();
        let committed = crate::ledger_v4::test_support::view_row_count(&db, "same-view-id");
        assert_eq!(committed, 0, "held SQL must not expose a partial batch");
        assert_eq!(store.existing_current_view("ledger").unwrap().as_ref(), Some(&old));
        drop(db);
        let pin = store.pin_installed(&healthy).unwrap();
        assert_eq!(store.append("healthy", &other.view_id, &[managed_row(0)]).unwrap()[0].ordinal, 1);
        drop(pin);

        drop(stage);
        let mut delete = Box::pin(store.delete_chat(&key));
        assert!(futures::poll!(&mut delete).is_pending(), "Delete must join the taken StageBatch");
        assert_eq!(
            store.delete_chat(&key).await.unwrap_err().downcast_ref(),
            Some(&LedgerAdmissionError::CheckoutBusy),
        );
        assert!(matches!(store.ensure_open_pinned(&key).await, Err(WritablePinError::Acquire(PinAcquireError::Admission(LedgerAdmissionError::Retired)))));
        assert!(store.reserve_prospective_chat("ledger").await.is_err());
        drop(delete);
        let mut closing = store.hold_next_physical_close_for_test("ledger").unwrap();
        hold.release();
        tokio::time::timeout(wait, closing.entered()).await.unwrap().unwrap();
        assert!(matches!(
            store.pin_installed(&key),
            Err(crate::store::PinInstalledError::Admission(LedgerAdmissionError::Retired))
        ));
        assert!(store.register_chat_key("ledger").is_err());
        let db = Connection::open(root.path().join("ledger/ledger-v4.sqlite")).unwrap();
        let visible: String = db.query_row(
            "SELECT view_id FROM transcript_views WHERE status = 'current'", [], |row| row.get(0)
        ).unwrap();
        assert_eq!(visible, old.view_id.as_str(), "return must not promote behind the deletion fence");
        drop(db);
        closing.release();
        wait_for_removed(&store, "ledger", wait).await;
        let fresh = store.register_chat_key("ledger").unwrap();
        assert_ne!(key, fresh);
        let view = seed_empty(&store, &fresh, "same-view-id").await;
        assert_eq!(store.existing_current_view("ledger").unwrap(), Some(view));
        let [batch, close] = <[_; 2]>::try_from(recorder.take_io()).ok().unwrap();
        assert_eq!(batch.kind, IoKind::BulkStage);
        assert_eq!(close.kind, IoKind::PhysicalClose);
        assert!(batch.completed_us <= close.entered_us);
        assert!([batch, close].into_iter().all(|receipt| !receipt.entered_on_loop && receipt.success));
        store.close_managed_for_shutdown().await.unwrap();
    }).await;
}

#[cfg(feature = "test-support")]
async fn wait_for_removed(store: &TranscriptLedgerStore, chat: &str, timeout: std::time::Duration) {
    tokio::time::timeout(timeout, async {
        loop {
            match store.capture_chat_key(chat).unwrap_err() {
                LedgerKeyError::Admission(LedgerAdmissionError::UnknownChat) => break,
                LedgerKeyError::Admission(LedgerAdmissionError::Retired) => {
                    tokio::task::yield_now().await
                }
                other => panic!("lost deletion fence waiting for removal: {other:?}"),
            }
        }
    })
    .await
    .expect("the tracked Delete must remove the slot after dropping its requester");
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn delete_fences_during_idle_eviction_and_never_inherits_a_failed_close_as_success() {
    use crate::storage_gate::{IoKind, Recorder};
    use std::time::Duration;

    let wait = Duration::from_secs(10);
    tokio::task::LocalSet::new().run_until(async {
        for close_refused in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let store = Rc::new(TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default()).unwrap());
            let key = store.register_chat_key("ledger").unwrap();
            seed_empty(&store, &key, "before-delete").await;
            let statement = close_refused.then(|| {
                let _pin = store.pin_installed(&key).unwrap();
                store.hold_writer_statement_for_test("ledger").unwrap()
            });
            let mut hold = store.hold_next_physical_close_for_test("ledger").unwrap();
            let mut eviction = Box::pin(store.evict_if_idle(&key));
            tokio::select! {
                result = &mut eviction => panic!("idle eviction returned before entering close: {result:?}"),
                entered = tokio::time::timeout(wait, hold.entered()) => { entered.unwrap().unwrap(); }
            }
            let mut delete = Box::pin(store.delete_chat(&key));
            let first = futures::poll!(&mut delete);
            assert!(first.is_pending(), "Delete must join the held idle eviction, got {first:?}");
            assert_eq!(store.delete_chat(&key).await.unwrap_err().downcast_ref(), Some(&LedgerAdmissionError::CheckoutBusy));
            assert!(matches!(store.ensure_open_pinned(&key).await, Err(WritablePinError::Acquire(PinAcquireError::Admission(LedgerAdmissionError::Retired)))));
            if close_refused {
                hold.release();
                let failure = tokio::time::timeout(wait, delete).await.unwrap().unwrap_err();
                assert_eq!(safe_fence_diagnostic(failure.source().unwrap()).cause_code, "SQLITE_BUSY");
                assert!(tokio::time::timeout(wait, eviction).await.unwrap().is_err());
                assert!(root.path().join("ledger/ledger-v4.sqlite").is_file(), "failed close must not rename");
                assert!(store.register_chat_key("ledger").is_err(), "failed close must not allow reuse");
                drop(statement);
                store.delete_chat(&key).await.unwrap();
            } else {
                drop(delete);
                hold.release();
                tokio::time::timeout(wait, eviction).await.unwrap().unwrap();
                wait_for_removed(&store, "ledger", wait).await;
            }
            let [receipt] = <[_; 1]>::try_from(recorder.take_io()).ok().unwrap();
            assert_eq!(receipt.kind, IoKind::PhysicalClose);
            assert!(!receipt.entered_on_loop);
            assert_eq!(receipt.success, !close_refused);
            assert!(!root.path().join("ledger").exists());
            let successor = store.register_chat_key("ledger").unwrap();
            assert_ne!(successor, key);
            store.close_managed_for_shutdown().await.unwrap();
        }
    }).await;
}

#[tokio::test]
async fn lost_stage_return_cannot_rename_reopen_or_report_a_clean_shutdown() {
    use crate::store::residency::CheckoutReason;
    use std::time::Duration;

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("ledger").unwrap();
            seed_empty(&store, &key, "before-loss").await;
            let pin = store.pin_installed(&key).unwrap();
            let ticket = store
                .reserve_staging_checkout(&key, &pin)
                .unwrap()
                .ok()
                .unwrap();
            drop(pin);
            let entry = store.take_entry(&ticket).unwrap().unwrap();
            let mut delete = Box::pin(store.delete_chat(&key));
            assert!(futures::poll!(&mut delete).is_pending());
            assert!(matches!(
                store.ensure_open_pinned(&key).await,
                Err(WritablePinError::Acquire(PinAcquireError::Admission(
                    LedgerAdmissionError::Retired
                )))
            ));

            let lost = tokio::task::spawn_blocking(move || {
                let _entry = entry;
                panic!("synthetic loss of the checked-out writer");
            })
            .await
            .unwrap_err();
            assert!(store.finish_return_lost::<()>(ticket, lost).is_err());
            let failure = tokio::time::timeout(Duration::from_secs(5), delete)
                .await
                .unwrap()
                .unwrap_err();
            assert!(
                failure
                    .source()
                    .is_some_and(|cause| cause.is::<LedgerError>())
            );
            assert!(root.path().join("ledger/ledger-v4.sqlite").is_file());
            assert_eq!(
                store
                    .begin_checkout(&key, CheckoutReason::Close)
                    .err()
                    .unwrap()
                    .downcast_ref(),
                Some(&LedgerAdmissionError::Retired),
            );
            assert!(store.reserve_prospective_chat("ledger").await.is_err());
            assert!(store.close_managed_for_shutdown().await.is_err());
            assert!(matches!(
                store.capture_chat_key("ledger"),
                Err(LedgerKeyError::Admission(LedgerAdmissionError::Sealed)),
            ));
        })
        .await;
}

#[tokio::test]
async fn cancelling_an_untaken_eviction_does_not_revoke_a_waiting_delete() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("ledger").unwrap();
            seed_empty(&store, &key, "before-delete").await;
            let eviction = store.try_begin_idle_checkout(&key).unwrap().unwrap();
            let mut delete = Box::pin(store.delete_chat(&key));
            assert!(futures::poll!(&mut delete).is_pending());
            store.cancel_checkout(eviction).unwrap();
            assert!(matches!(
                store.ensure_open_pinned(&key).await,
                Err(WritablePinError::Acquire(PinAcquireError::Admission(
                    LedgerAdmissionError::Retired
                )))
            ));
            tokio::time::timeout(std::time::Duration::from_secs(5), delete)
                .await
                .unwrap()
                .unwrap();
            assert!(!root.path().join("ledger").exists());
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn managed_seed_keeps_order_and_deduplicates_across_batches() {
    fn seed(rows: &[LedgerRowDraft]) -> InitializeViewInput<'_> {
        InitializeViewInput {
            view_id: None,
            content_start_ordinal: 1,
            rows,
        }
    }
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let store = Rc::new(TranscriptLedgerStore::new_managed(
            root.path().to_str().unwrap(), Default::default(),
        ).unwrap());
        let key = store.register_chat_key("ledger").unwrap();
        let mut rows: Vec<_> = (0..501).map(managed_row).collect();
        rows.push(rows[0].clone());
        assert!(matches!(
            store.seed_current_view(&key, seed(&rows)).await,
            Err(SeedError::Draft(crate::staging_views::DraftError::Ledger(LedgerError::Schema(message)))) if message.contains("duplicate client message IDs")
        ));
        assert_eq!(store.existing_current_view("ledger").unwrap(), None);
        rows.pop();
        let view = store.seed_current_view(&key, seed(&rows)).await.unwrap();
        let db = Connection::open(root.path().join("ledger/ledger-v4.sqlite")).unwrap();
        let mut query = db.prepare("SELECT submissions.ordinal, submissions.client_message_id
            FROM transcript_submissions AS submissions
            JOIN transcript_views AS views ON views.view_seq = submissions.view_seq
            WHERE views.view_id = ? ORDER BY submissions.ordinal").unwrap();
        let persisted = query.query_map([view.view_id.as_str()], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
            .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert_eq!(persisted, (0..501).map(|id| (id + 1, format!("client-{id}"))).collect::<Vec<_>>());
        let invalid = [managed_row(0), managed_row(0)];
        assert!(matches!(
            store.seed_current_view(&key, seed(&invalid)).await,
            Err(SeedError::Draft(crate::staging_views::DraftError::Ledger(LedgerError::Schema(_))))
        ));
        let invalid_boundary = InitializeViewInput { content_start_ordinal: 3, ..seed(&[]) };
        assert!(matches!(store.seed_current_view(&key, invalid_boundary).await, Err(SeedError::Codec(_))));
        assert_eq!(store.existing_current_view("ledger").unwrap(), Some(view));
        drop(query);
        drop(db);
        store.close_managed_for_shutdown().await.unwrap();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn managed_stage_sql_failure_keeps_its_typed_cause_and_the_old_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("ledger").unwrap();
            let old = store
                .seed_current_view(
                    &key,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[managed_row(1)],
                    },
                )
                .await
                .unwrap();
            let pin = store.pin_installed(&key).unwrap();
            store
                .read("ledger", |entry| {
                    entry
                        .db
                        .authorizer(Some(|context: AuthContext<'_>| match context.action {
                            AuthAction::Transaction { operation } => match operation {
                                TransactionOperation::Begin | TransactionOperation::Rollback => {
                                    Authorization::Allow
                                }
                                _ => Authorization::Deny,
                            },
                            _ => Authorization::Allow,
                        }))?;
                    Ok(())
                })
                .unwrap();
            drop(pin);
            let result = store
                .stage_view_for_key(
                    &key,
                    &old.view_id,
                    StageViewInput {
                        view_id: transcript_view_id("replacement").unwrap(),
                        content_start_ordinal: 1,
                        rows: &[managed_row(2)],
                    },
                    None,
                )
                .await;
            let error = result
                .err()
                .expect("SQL failure must survive the worker return");
            assert!(matches!(
                error.downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(
                safe_fence_diagnostic(error.as_ref()).cause_code,
                "SQLITE_AUTH"
            );
            assert_eq!(
                store.existing_current_view("ledger").unwrap(),
                Some(old.clone())
            );
            let pin = store.pin_installed(&key).unwrap();
            assert_eq!(store.current_rows("ledger").unwrap().len(), 1);
            assert_eq!(store.current_view_for_pin(&key, &pin).unwrap(), Some(old));
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn staging_and_seed_commit_failures_preserve_visibility_with_or_without_a_rollback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (seed, fail_at) in [(false, 2), (true, 2), (true, 4)] {
                for fail_rollback in [false, true] {
                    let case =
                        format!("seed={seed} fail_at={fail_at} fail_rollback={fail_rollback}");
                    let root = tempfile::tempdir().unwrap();
                    let store = Rc::new(
                        TranscriptLedgerStore::new_managed(
                            root.path().to_str().unwrap(),
                            Default::default(),
                        )
                        .unwrap(),
                    );
                    let key = store.register_chat_key("ledger").unwrap();
                    let pin = store.ensure_open_pinned(&key).await.unwrap();
                    let view = (!seed).then(|| {
                        store
                            .initialize_current_view(
                                "ledger",
                                InitializeViewInput {
                                    view_id: Some(transcript_view_id("authoritative").unwrap()),
                                    content_start_ordinal: 1,
                                    rows: &[],
                                },
                            )
                            .unwrap()
                    });
                    store
                        .read("ledger", |entry| {
                            let mut commits = 0;
                            entry.db.authorizer(Some(move |context: AuthContext<'_>| {
                                let AuthAction::Transaction { operation } = context.action else {
                                    return Authorization::Allow;
                                };
                                match operation {
                                    TransactionOperation::Begin => Authorization::Allow,
                                    TransactionOperation::Rollback if fail_rollback => {
                                        Authorization::Deny
                                    }
                                    TransactionOperation::Rollback => Authorization::Allow,
                                    _ => {
                                        commits += 1;
                                        if commits == fail_at {
                                            Authorization::Deny
                                        } else {
                                            Authorization::Allow
                                        }
                                    }
                                }
                            }))?;
                            Ok(())
                        })
                        .unwrap();
                    drop(pin);

                    let work = transcript_view_id("failed-stage").unwrap();
                    let rows = (0..1200).map(managed_row).collect::<Vec<_>>();
                    let failure = if seed {
                        store
                            .seed_current_view(
                                &key,
                                InitializeViewInput {
                                    view_id: Some(work),
                                    content_start_ordinal: 1,
                                    rows: &rows,
                                },
                            )
                            .await
                            .err()
                            .map(Box::<dyn std::error::Error>::from)
                    } else {
                        store
                            .stage_view_for_key(
                                &key,
                                &view.as_ref().unwrap().view_id,
                                stage_input(work.as_str(), &rows),
                                None,
                            )
                            .await
                            .err()
                    }
                    .unwrap_or_else(|| panic!("{case}: the commit failure must surface"));
                    assert_eq!(
                        safe_fence_diagnostic(failure.as_ref()).cause_code,
                        "SQLITE_AUTH",
                        "{case}"
                    );
                    let rollback_failed =
                        std::iter::successors(Some(failure.as_ref()), |error| error.source())
                            .any(|error| get_transaction_rollback_failure(error).is_some());
                    assert_eq!(rollback_failed, fail_rollback, "{case}");
                    let db = Connection::open(root.path().join("ledger/ledger-v4.sqlite")).unwrap();
                    let durable = db
                        .prepare("SELECT view_id FROM transcript_views WHERE status = 'current'")
                        .unwrap()
                        .query_map([], |row| row.get::<_, String>(0))
                        .unwrap()
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .unwrap();
                    assert_eq!(
                        durable,
                        view.iter()
                            .map(|view| view.view_id.to_string())
                            .collect::<Vec<_>>(),
                        "{case}"
                    );
                    drop(db);
                    if fail_rollback {
                        let fenced: Box<dyn std::error::Error> = store
                            .probe_existing_pinned(&key)
                            .await
                            .err()
                            .unwrap_or_else(|| panic!("{case}: reads must be fenced"))
                            .into();
                        assert_eq!(
                            safe_fence_diagnostic(fenced.as_ref()).cause_code,
                            "SQLITE_AUTH",
                            "{case}"
                        );
                    } else {
                        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                        assert_eq!(
                            store.current_view_for_pin(&key, &pin).unwrap(),
                            view,
                            "{case}"
                        );
                        assert!(
                            store
                                .initialize_current_view(
                                    "ledger",
                                    InitializeViewInput {
                                        view_id: None,
                                        content_start_ordinal: 1,
                                        rows: &[],
                                    },
                                )
                                .is_err(),
                            "{case}"
                        );
                        drop(pin);
                    }
                    store.close_managed_for_shutdown().await.unwrap();
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn each_seed_refusal_erases_to_the_box_its_source_built() {
    use std::{convert::Infallible, error::Error};

    use garcon_js::clock::InvalidTimeValue;
    use tokio_util::sync::CancellationToken;

    use super::seed_error::SeedError;
    use crate::{
        errors::LedgerCodecError,
        failure_fences::{SharedLedgerFailure, StoreAccessError},
        staging_views::StagingAbandoned,
        store::{CurrentViewError, LegacyUpgradeRefusal, StoreClosed, TranscriptReadSignal},
    };

    const CHAT: &str = "seed";
    type Seed = SeedError<Box<dyn Error>>;
    fn projection(error: &(dyn Error + 'static)) -> String {
        let metadata = crate::errors::transcript_failure_metadata(error);
        format!(
            "{error} | {error:?} | {}/{}",
            metadata.name,
            metadata.code.unwrap_or("-")
        )
    }
    fn erased(error: Seed) -> String {
        projection(Box::<dyn Error>::from(error).as_ref())
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("blocked").unwrap();
            std::fs::write(root.path().join("blocked"), b"synthetic").unwrap();
            let Err(PinAcquireError::ProbeFailed(probe)) = store.probe_existing_pinned(&key).await
            else {
                panic!("a chat directory that is a file must fail its probe");
            };
            let lost = tokio::task::spawn_local(std::future::pending::<()>());
            lost.abort();
            let lost = lost.await.unwrap_err();
            let lost_built = projection(&lost);
            let failure = SharedLedgerFailure::new("synthetic seed failure".into());
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let abort = || TranscriptReadSignal::new(&cancelled).abort_error();
            let schema =
                |message: &str| -> Box<dyn Error> { LedgerError::Schema(message.into()).into() };
            let stale = || LedgerError::StaleView {
                chat_id: CHAT.into(),
                requested_view_id: "requested".into(),
                current_view_id: "current".into(),
            };
            let legacy = || {
                WritablePinError::LegacyUpgrade(LegacyUpgradeRefusal::Permanent {
                    chat_id: CHAT.into(),
                })
            };
            let directory = || {
                CurrentViewError::InvalidDirectoryName(LedgerCodecError::Type(
                    "synthetic directory name".into(),
                ))
            };
            let cases: Vec<(&str, Seed, Box<dyn Error>)> = vec![
                (
                    "caller",
                    SeedError::Caller(schema("synthetic caller refusal")),
                    schema("synthetic caller refusal"),
                ),
                ("aborted", SeedError::Aborted(abort()), abort()),
                ("closed", SeedError::Closed, StoreClosed.into()),
                (
                    "closed view",
                    CurrentViewError::StoreClosed.into(),
                    CurrentViewError::StoreClosed.into(),
                ),
                (
                    "closed store access",
                    StoreAccessError::<Infallible>::Closed.into(),
                    StoreAccessError::<Infallible>::Closed.into(),
                ),
                (
                    "admission",
                    LedgerAdmissionError::Retired.into(),
                    LedgerAdmissionError::Retired.into(),
                ),
                (
                    "pin admission",
                    PinAcquireError::Admission(LedgerAdmissionError::CheckoutBusy).into(),
                    PinAcquireError::Admission(LedgerAdmissionError::CheckoutBusy).into(),
                ),
                (
                    "view admission",
                    CurrentViewError::Admission(LedgerAdmissionError::NotInstalled).into(),
                    CurrentViewError::Admission(LedgerAdmissionError::NotInstalled).into(),
                ),
                (
                    "writable pin admission",
                    WritablePinError::Acquire(PinAcquireError::Admission(
                        LedgerAdmissionError::Sealed,
                    ))
                    .into(),
                    WritablePinError::Acquire(PinAcquireError::Admission(
                        LedgerAdmissionError::Sealed,
                    ))
                    .into(),
                ),
                (
                    "fenced store access",
                    StoreAccessError::<Infallible>::fenced(CHAT, &failure).into(),
                    failure.fenced(CHAT),
                ),
                (
                    "fenced pin",
                    PinAcquireError::Fenced {
                        chat_id: CHAT.into(),
                        cause: failure.boxed_cause(),
                    }
                    .into(),
                    failure.fenced(CHAT),
                ),
                (
                    "fenced view",
                    CurrentViewError::fenced(CHAT, &failure).into(),
                    CurrentViewError::fenced(CHAT, &failure).into(),
                ),
                (
                    "abandoned",
                    StagingAbandoned {
                        chat_id: CHAT.into(),
                    }
                    .into(),
                    LedgerError::BulkOperationAbandoned {
                        chat_id: CHAT.into(),
                    }
                    .into(),
                ),
                (
                    "not initialized",
                    SeedError::NotInitialized {
                        chat_id: CHAT.into(),
                    },
                    LedgerError::ViewNotInitialized {
                        chat_id: CHAT.into(),
                    }
                    .into(),
                ),
                (
                    "stale view",
                    SeedError::StaleView {
                        chat_id: CHAT.into(),
                        requested_view_id: "requested".into(),
                        current_view_id: "current".into(),
                    },
                    stale().into(),
                ),
                (
                    "probe failed",
                    PinAcquireError::ProbeFailed(probe.clone()).into(),
                    PinAcquireError::ProbeFailed(probe).into(),
                ),
                (
                    "invalid chat id",
                    PinAcquireError::InvalidChatId.into(),
                    PinAcquireError::InvalidChatId.into(),
                ),
                (
                    "invalid directory name",
                    directory().into(),
                    directory().into(),
                ),
                (
                    "content start",
                    validate_content_start_ordinal(3, 0).unwrap_err().into(),
                    crate::store::type_error(
                        "Content-start ordinal must address the view or its append boundary",
                    ),
                ),
                ("clock", InvalidTimeValue.into(), InvalidTimeValue.into()),
                ("legacy upgrade", legacy().into(), legacy().into()),
                (
                    "staged work",
                    StoreAccessError::Work(LedgerError::Schema("synthetic staged refusal".into()))
                        .into(),
                    schema("synthetic staged refusal"),
                ),
                (
                    "work",
                    SeedError::Work(LedgerError::Schema("synthetic encode refusal".into()).into()),
                    schema("synthetic encode refusal"),
                ),
            ];
            let mut changed: Vec<String> = cases
                .into_iter()
                .filter_map(|(label, typed, built)| {
                    let (typed, built) = (erased(typed), projection(built.as_ref()));
                    (typed != built).then(|| format!("{label}: {typed} != {built}"))
                })
                .collect();
            let lost_typed = erased(SeedError::Lost(lost));
            if lost_typed != lost_built {
                changed.push(format!("lost: {lost_typed} != {lost_built}"));
            }
            assert_eq!(changed, Vec::<String>::new());
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "current_thread")]
async fn managed_seed_batches_stay_off_the_loop_with_a_loop_local_caller_error() {
    use std::{
        cell::RefCell,
        sync::mpsc::{Receiver, sync_channel},
        thread::ThreadId,
        time::Instant,
    };

    use super::seed_error::SeedError;
    use crate::storage_gate::{IoKind, Recorder};

    #[derive(Debug)]
    struct LoopLocalRefusal<'a> {
        threads: Rc<RefCell<Vec<ThreadId>>>,
        chat: &'a str,
    }

    tokio::task::LocalSet::new()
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
            let chat = String::from("ledger");
            let key = store.register_chat_key(&chat).unwrap();
            let rows: Vec<_> = (0..1000).map(managed_row).collect();
            let threads = Rc::new(RefCell::new(Vec::new()));
            let path = root.path().join("ledger/ledger-v4.sqlite");
            let observed: RefCell<Vec<Receiver<Instant>>> = RefCell::default();
            let observe_next_stage = || {
                let (entered, reached) = sync_channel(1);
                recorder.observe_next_io(path.clone(), IoKind::BulkStage, entered);
                observed.borrow_mut().push(reached);
            };
            observe_next_stage();
            let refusal = store
                .seed_managed_with(
                    &key,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &rows,
                    },
                    None,
                    || {
                        threads.borrow_mut().push(std::thread::current().id());
                        let staged =
                            observed.borrow().len() == 1 && observed.borrow()[0].try_recv().is_ok();
                        if staged {
                            observe_next_stage();
                        }
                        Ok(())
                    },
                    |_, view, promoted| {
                        threads.borrow_mut().push(std::thread::current().id());
                        assert!(promoted);
                        assert_eq!(view.status, TranscriptViewStatus::Current);
                        Err(LoopLocalRefusal {
                            threads: threads.clone(),
                            chat: &chat,
                        })
                    },
                )
                .await
                .unwrap_err();
            let SeedError::Caller(returned) = refusal else {
                panic!("the settled refusal must come back as the caller's own error: {refusal:?}");
            };
            assert!(Rc::ptr_eq(&returned.threads, &threads));
            assert!(std::ptr::eq(returned.chat, chat.as_str()));
            let loop_thread = std::thread::current().id();
            let callbacks = threads.borrow().clone();
            assert!(callbacks.len() > 2, "{callbacks:?}");
            assert!(
                callbacks.iter().all(|thread| *thread == loop_thread),
                "{callbacks:?}"
            );
            let stages: Vec<(bool, bool)> = recorder
                .take_io()
                .into_iter()
                .filter(|receipt| receipt.kind == IoKind::BulkStage)
                .map(|receipt| (receipt.entered_on_loop, receipt.success))
                .collect();
            assert_eq!(stages, [(false, true), (false, true)]);
            assert_eq!(
                store
                    .existing_current_view(&chat)
                    .unwrap()
                    .map(|view| view.status),
                Some(TranscriptViewStatus::Current)
            );
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}
