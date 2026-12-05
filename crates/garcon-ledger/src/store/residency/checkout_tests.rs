use super::*;
use crate::store::residency::tests::managed;
use crate::{errors::safe_fence_diagnostic, sqlite_operations::SqliteError};

#[tokio::test]
async fn passive_checkpoint_failure_does_not_leave_a_close_fence() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        store
            .read(key.chat_id(), |entry| {
                use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
                entry
                    .db
                    .authorizer(Some(|context: AuthContext<'_>| match context.action {
                        AuthAction::Pragma {
                            pragma_name: "wal_checkpoint",
                            pragma_value: Some("PASSIVE"),
                        } => Authorization::Deny,
                        _ => Authorization::Allow,
                    }))?;
                Ok(())
            })
            .unwrap();
        drop(pin);
        let ticket = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
        let entry = store.take_entry(&ticket).unwrap().unwrap();
        let outcome = store
            .opener()
            .unwrap()
            .close_off_loop(key.clone(), entry)
            .outcome()
            .await;
        assert!(matches!(outcome, CloseOutcome::ClosedCheckpointFailed(_)));
        store.finish_close(&ticket, Some(outcome)).unwrap();
        drop(store.ensure_open_pinned(&key).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn explicit_retry_clears_only_its_failed_physical_close_fence() {
    managed(async |_, store| {
        for (chat, read_fenced, write_fenced) in [
            ("healthy", false, false),
            ("write-fenced", false, true),
            ("read-fenced", true, false),
        ] {
            let key = store.register_chat_key(chat).unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            let statement = store.hold_writer_statement_for_test(chat).unwrap();
            if read_fenced {
                store
                    .read::<()>(chat, |_| Err("independent read fault".into()))
                    .unwrap_err();
            }
            if write_fenced {
                store
                    .write::<()>(chat, |_| Err("independent write fault".into()))
                    .unwrap_err();
            }
            drop(pin);
            let opener = store.opener().unwrap();
            let eviction = store.try_begin_idle_checkout(&key).unwrap().unwrap();
            let entry = store.take_entry(&eviction).unwrap().unwrap();
            let outcome = opener.close_off_loop(key.clone(), entry).outcome().await;
            assert!(matches!(outcome, CloseOutcome::CloseFailed { .. }));
            let busy = store.finish_close(&eviction, Some(outcome)).unwrap_err();
            assert!(busy.is::<SqliteError>());
            assert_eq!(
                safe_fence_diagnostic(
                    store
                        .state
                        .borrow()
                        .connections
                        .open_failure(chat)
                        .unwrap()
                        .as_ref()
                )
                .cause_code,
                "SQLITE_BUSY"
            );
            assert!(store.try_begin_idle_checkout(&key).unwrap().is_none());

            drop(statement);
            let retry = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
            let entry = store.take_entry(&retry).unwrap().unwrap();
            let outcome = opener.close_off_loop(key.clone(), entry).outcome().await;
            assert!(matches!(outcome, CloseOutcome::Closed));
            store.finish_close(&retry, Some(outcome)).unwrap();
            assert!(
                store
                    .state
                    .borrow()
                    .connections
                    .open_failure(chat)
                    .is_none()
            );
            if read_fenced {
                assert!(
                    store
                        .ensure_open_pinned(&key)
                        .await
                        .err()
                        .unwrap()
                        .is::<LedgerError>()
                );
            } else {
                let pin = store.ensure_open_pinned(&key).await.unwrap();
                assert_eq!(store.current_view_for_pin(&key, &pin).unwrap(), None);
                assert_eq!(store.write(chat, |_| Ok(())).is_err(), write_fenced);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_taken_checkout_cannot_be_cancelled_or_finished_twice() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        drop(store.ensure_open_pinned(&key).await.unwrap());
        let ticket = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
        let entry = store.take_entry(&ticket).unwrap().unwrap();
        let duplicate = CheckoutTicket {
            key: key.clone(),
            serial: ticket.serial,
            _loop_local: PhantomData,
        };
        let error = store.cancel_checkout(duplicate).unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&Admission::Retired));
        let outcome = store
            .opener()
            .unwrap()
            .close_off_loop(key.clone(), entry)
            .outcome()
            .await;
        assert!(matches!(outcome, CloseOutcome::Closed));
        store.finish_close(&ticket, Some(outcome)).unwrap();
        drop(store.ensure_open_pinned(&key).await.unwrap());
        let error = store
            .finish_close(&ticket, Some(CloseOutcome::Closed))
            .unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&Admission::Retired));
        drop(store.pin_installed(&key).unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_lost_physical_close_neither_reopens_nor_allows_a_clean_store_drain() {
    let root = tempfile::tempdir().unwrap();
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("target").unwrap();
            drop(store.ensure_open_pinned(&key).await.unwrap());
            let ticket = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
            let entry = store.take_entry(&ticket).unwrap().unwrap();
            let opener = store.opener().unwrap();
            opener.panic_in_next_close();
            let lost = opener.close_off_loop(key.clone(), entry).outcome().await;
            assert!(matches!(lost, CloseOutcome::Lost(_)));
            assert!(store.finish_close(&ticket, Some(lost)).is_err());
            assert!(
                store
                    .ensure_open_pinned(&key)
                    .await
                    .err()
                    .unwrap()
                    .is::<LedgerError>()
            );
            let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
            store.wait_for_ledger_transfers(&reset).await.unwrap();
            assert_eq!(store.ledger_drain_keys(&reset).unwrap(), [key]);
            assert!(store.finish_ledger_drain(reset, Ok(())).is_err());
            let crate::blocking_store::DrainOutcome::Retained(retained) = opener.drain().await
            else {
                panic!("the opener must independently retain the unknown-release diagnostic");
            };
            assert_eq!(
                retained[0].handle,
                crate::blocking_store::RetainedHandle::Unknown
            );
        })
        .await;
}
