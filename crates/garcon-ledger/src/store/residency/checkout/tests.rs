use super::*;
use crate::store::residency::tests::managed;
use crate::{
    connection_setup::CloseStaging,
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft},
    errors::safe_fence_diagnostic,
    sqlite_operations::SqliteError,
    store::InitializeViewInput,
};

#[tokio::test]
async fn dropping_a_prospect_after_admission_seals_does_not_start_a_transfer() {
    for mode in [DrainMode::Reset, DrainMode::Shutdown] {
        managed(async |_, store| {
            let prospect = store.reserve_prospective_chat("prospect").await.unwrap();
            let key = prospect.key().clone();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            let drain = store.begin_ledger_drain(mode).unwrap();
            drop(prospect);
            assert_eq!(
                store.ledger_drain_keys(&drain).unwrap().as_slice(),
                std::slice::from_ref(&key),
            );
            drop(pin);
            let checkout = store.begin_drain_checkout(&drain, &key).unwrap();
            let (checkout, entry) = store.take_reserved_writer(checkout).await.unwrap();
            let opener = store.opener();
            store
                .close_taken_writer(&opener, key, &checkout, entry, CloseStaging::Preserve)
                .await
                .unwrap();
            store.finish_ledger_drain(drain, Ok(())).unwrap();
        })
        .await;
    }
}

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
            .close_off_loop(key.clone(), entry)
            .outcome()
            .await;
        assert!(matches!(outcome, CloseOutcome::ClosedCheckpointFailed(_)));
        store.finish_close(&ticket, Some(outcome)).unwrap();
        drop(
            store
                .ensure_open_pinned(&key)
                .await
                .expect("a PASSIVE-only failure must not fence reopen"),
        );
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
            let opener = store.opener();
            let eviction = store.try_begin_idle_checkout(&key).unwrap().unwrap();
            let entry = store.take_entry(&eviction).unwrap().unwrap();
            let outcome = opener.close_off_loop(key.clone(), entry).outcome().await;
            assert!(matches!(outcome, CloseOutcome::CloseFailed { .. }));
            let busy = store.finish_close(&eviction, Some(outcome)).unwrap_err();
            assert!(busy.is::<SqliteError>());
            assert!(
                !store
                    .state
                    .borrow()
                    .connections
                    .open_failures
                    .contains_key(chat),
                "a close failure must not be recorded as an open failure"
            );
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
                        .map_err(Box::<dyn std::error::Error>::from)
                        .err()
                        .expect("explicit close must preserve the read fence")
                        .is::<LedgerError>()
                );
            } else {
                let pin = store.ensure_open_pinned(&key).await.unwrap();
                assert_eq!(store.current_view_for_pin(&key, &pin).unwrap(), None);
                assert_eq!(
                    store.write(chat, |_| Ok(())).is_err(),
                    write_fenced,
                    "explicit close must preserve the write fence"
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_partial_reset_rekeys_only_the_writers_proven_closed() {
    managed(async |_, store| {
        let a = store.register_chat_key("a").unwrap();
        let b = store.register_chat_key("b").unwrap();
        let a_pin = store.ensure_open_pinned(&a).await.unwrap();
        let b_pin = store.ensure_open_pinned(&b).await.unwrap();
        let view = store
            .initialize_current_view(
                "b",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let statement = store.hold_writer_statement_for_test("a").unwrap();
        drop((a_pin, b_pin));
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        let mut stale_b = std::pin::pin!(store.ensure_open_pinned(&b));
        assert!(futures::poll!(stale_b.as_mut()).is_pending());
        store.wait_for_ledger_transfers(&reset).await.unwrap();
        let opener = store.opener();
        let mut failure = None;
        for key in store.ledger_drain_keys(&reset).unwrap() {
            let ticket = store.begin_drain_checkout(&reset, &key).unwrap();
            let entry = store.take_entry(&ticket).unwrap().unwrap();
            let outcome = opener.close_off_loop(key.clone(), entry).outcome().await;
            let result = store.finish_close(&ticket, Some(outcome));
            if key == a {
                failure = Some(result.unwrap_err());
            } else {
                result.unwrap();
            }
        }
        assert!(futures::poll!(stale_b.as_mut()).is_pending());
        let failure = failure.unwrap();
        let message = failure.to_string();
        let reported = store
            .finish_ledger_reset_after_close_failures(reset, failure)
            .unwrap_err();
        assert!(reported.is::<SqliteError>());
        assert_eq!(reported.to_string(), message);
        assert!(
            matches!(
                stale_b.await,
                Err(WritablePinError::Acquire(PinAcquireError::Admission(
                    Admission::Retired
                )))
            ),
            "the proven-closed healthy key must be retired"
        );
        let fresh_b = store.capture_chat_key("b").unwrap();
        assert_ne!(fresh_b, b);
        let pin = store
            .probe_existing_pinned(&fresh_b)
            .await
            .unwrap()
            .unwrap();
        let result = store
            .append(
                "b",
                &view.view_id,
                &[LedgerRowDraft {
                    at: "2026-01-01T00:00:00.000Z".into(),
                    provider_meta: None,
                    data: LedgerRowData::Notice {
                        message: "fresh work".into(),
                        detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
                    },
                }],
            )
            .unwrap();
        assert_eq!(result[0].ordinal, 1);
        assert_eq!(store.current_rows("b").unwrap(), result);
        drop(pin);
        assert_eq!(store.capture_chat_key("a").unwrap(), a);
        let fenced: Box<dyn std::error::Error> =
            store.ensure_open_pinned(&a).await.err().unwrap().into();
        assert_eq!(
            safe_fence_diagnostic(fenced.as_ref()).cause_code,
            "SQLITE_BUSY"
        );

        drop(statement);
        let retry = store.begin_checkout(&a, CheckoutReason::Close).unwrap();
        let entry = store.take_entry(&retry).unwrap().unwrap();
        let outcome = opener.close_off_loop(a.clone(), entry).outcome().await;
        store.finish_close(&retry, Some(outcome)).unwrap();
        assert!(
            matches!(
                store.ensure_open_pinned(&a).await,
                Err(WritablePinError::Acquire(PinAcquireError::Admission(
                    Admission::Retired
                )))
            ),
            "the failed key must be retired after the physical retry"
        );
        let fresh_a = store.capture_chat_key("a").unwrap();
        assert_ne!(fresh_a, a);
        drop(store.ensure_open_pinned(&fresh_a).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn an_unlocalized_reset_failure_keeps_admission_sealed() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        let error = store
            .finish_ledger_drain(reset, Err("global reset failure".into()))
            .unwrap_err();
        assert_eq!(error.to_string(), "global reset failure");
        assert!(matches!(
            store.ensure_open_pinned(&key).await,
            Err(WritablePinError::Acquire(PinAcquireError::Admission(
                Admission::CheckoutBusy
            )))
        ));
    })
    .await;
}

#[tokio::test]
async fn partial_reset_drops_fences_only_for_pruned_prospective_slots() {
    managed(async |_, store| {
        let retained = store.register_chat_key("retained").unwrap();
        let retained_pin = store.ensure_open_pinned(&retained).await.unwrap();
        let statement = store.hold_writer_statement_for_test("retained").unwrap();
        let old = store.reserve_prospective_chat("prospective").await.unwrap();
        let pin = store.ensure_open_pinned(old.key()).await.unwrap();
        store
            .write::<()>("prospective", |_| Err("old write error".into()))
            .unwrap_err();
        store
            .read::<()>("prospective", |_| Err("old read error".into()))
            .unwrap_err();
        drop(pin);
        store.close_managed_chat(old.key()).await.unwrap();
        {
            let mut state = store.state.borrow_mut();
            state.connections.open_failures.insert(
                "prospective".into(),
                SharedLedgerFailure::new("old open error".into()),
            );
        }
        drop(retained_pin);
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        let ticket = store.begin_drain_checkout(&reset, &retained).unwrap();
        let writer = store.take_entry(&ticket).unwrap().unwrap();
        let opener = store.opener();
        let outcome = opener
            .close_off_loop(retained.clone(), writer)
            .outcome()
            .await;
        let failure = store.finish_close(&ticket, Some(outcome)).unwrap_err();
        assert!(
            store
                .finish_ledger_reset_after_close_failures(reset, failure)
                .is_err()
        );
        let next = store.reserve_prospective_chat("prospective").await.unwrap();
        assert_ne!(old.key(), next.key());
        assert!(
            store
                .state
                .borrow()
                .connections
                .open_failure("prospective")
                .is_none()
        );
        assert!(!store.state.borrow().fences.has_read_failure("prospective"));
        let pin = store.ensure_open_pinned(next.key()).await.unwrap();
        store.write("prospective", |_| Ok(())).unwrap();
        drop((pin, old, next, statement));
        store.close_managed_chat(&retained).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_empty_taken_stage_checkout_can_settle_without_losing_a_pending_delete() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let staging = store
            .begin_checkout(&key, CheckoutReason::StageBatch)
            .unwrap();
        {
            let mut state = store.state.borrow_mut();
            let slot = state.connections.residency.slot_mut(&key).unwrap();
            slot.checkout_mut(&staging).unwrap().phase = CheckoutPhase::Taken { has_entry: false };
        }
        let delete = store.begin_checkout(&key, CheckoutReason::Delete).unwrap();
        store.cancel_checkout(staging).unwrap();
        assert!(store.pin_installed(&key).is_err());
        store.wait_checkout(&delete).await.unwrap();
        assert!(store.take_entry(&delete).unwrap().is_none());
        store.finish_close(&delete, None).unwrap();
        store.finish_delete(delete, Ok(())).unwrap();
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
        assert_eq!(
            store.cancel_checkout(duplicate).unwrap_err(),
            Admission::Retired
        );
        let outcome = store
            .opener()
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
            let opener = store.opener();
            let _close_panic = opener.panic_in_next_close();
            let lost = opener.close_off_loop(key.clone(), entry).outcome().await;
            assert!(matches!(lost, CloseOutcome::Lost(_)));
            assert!(store.finish_close(&ticket, Some(lost)).is_err());
            assert!(
                store
                    .ensure_open_pinned(&key)
                    .await
                    .map_err(Box::<dyn std::error::Error>::from)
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

#[tokio::test]
async fn a_refused_return_reports_the_work_failure_before_the_refusal() {
    managed(async |_, store| {
        for (chat, outcome, expected) in [
            (
                "failed-work",
                Err("synthetic work failure".into()),
                "synthetic work failure".to_string(),
            ),
            ("finished-work", Ok(()), Admission::Retired.to_string()),
        ] {
            let key = store.register_chat_key(chat).unwrap();
            drop(store.ensure_open_pinned(&key).await.unwrap());
            let ticket = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
            let entry = store.take_entry(&ticket).unwrap().unwrap();
            let refused = CheckoutTicket {
                key: key.clone(),
                serial: ticket.serial,
                _loop_local: PhantomData,
            };
            let error = store.finish_return(refused, entry, outcome).unwrap_err();
            assert_eq!(error.to_string(), expected, "{chat}");
            store
                .finish_close(&ticket, Some(CloseOutcome::Closed))
                .unwrap();
        }
    })
    .await;
}

#[test]
fn each_checkout_refusal_erases_to_the_box_the_store_built() {
    const CHAT: &str = "checkout";
    type Erasure = (
        &'static str,
        Box<dyn std::error::Error>,
        Box<dyn std::error::Error>,
    );
    fn erased(error: Box<dyn std::error::Error>) -> String {
        let metadata = crate::errors::transcript_failure_metadata(error.as_ref());
        format!(
            "{error} | {error:?} | {}/{}",
            metadata.name,
            metadata.code.unwrap_or("-")
        )
    }
    let failure = SharedLedgerFailure::new("synthetic close failure".into());
    let unknown = || LedgerError::Fenced {
        chat_id: CHAT.into(),
        cause: "Ledger writer release is unknown".into(),
    };
    let cases: [Erasure; 7] = [
        (
            "custody of an unknown release",
            CheckoutTakeFailure::Custody(StoreAccessError::Fenced {
                chat_id: CHAT.into(),
                cause: "Ledger writer release is unknown".into(),
            })
            .into_error(),
            unknown().into(),
        ),
        (
            "custody of a failed close",
            CheckoutTakeFailure::Custody(StoreAccessError::fenced(CHAT, &failure)).into_error(),
            failure.fenced(CHAT),
        ),
        (
            "refused take",
            CheckoutTakeFailure::from(Admission::CheckoutBusy).into_error(),
            Admission::CheckoutBusy.into(),
        ),
        (
            "fenced take",
            CheckoutTakeFailure::Other(StoreAccessError::fenced(CHAT, &failure)).into_error(),
            failure.fenced(CHAT),
        ),
        (
            "abandoned stage",
            {
                let staging = crate::staging_views::StagingViews::default();
                let generation = staging.generation(CHAT);
                staging.abandon(CHAT);
                staging
                    .assert_generation(CHAT, generation)
                    .unwrap_err()
                    .into()
            },
            LedgerError::BulkOperationAbandoned {
                chat_id: CHAT.into(),
            }
            .into(),
        ),
        (
            "staged schema refusal",
            StoreAccessError::Work(LedgerError::Schema("synthetic staged refusal".into())).into(),
            LedgerError::Schema("synthetic staged refusal".into()).into(),
        ),
        (
            "lost return",
            StoreAccessError::<std::convert::Infallible>::fenced(CHAT, &failure).into(),
            failure.fenced(CHAT),
        ),
    ];
    let changed: Vec<String> = cases
        .into_iter()
        .filter_map(|(label, typed, built)| {
            let (typed, built) = (erased(typed), erased(built));
            (typed != built).then(|| format!("{label}: {typed} != {built}"))
        })
        .collect();
    assert_eq!(changed, Vec::<String>::new());
}

#[tokio::test]
async fn a_sealed_store_refuses_a_pinned_write_as_closed() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        store.seal();
        let refusal = store.write("target", |_| Ok(()));
        assert!(
            matches!(refusal, Err(StoreAccessError::Closed)),
            "{refusal:?}"
        );
        drop(pin);
    })
    .await;
}

#[tokio::test]
async fn an_open_fence_refuses_a_staging_reservation_with_its_shared_cause() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        store.state.borrow_mut().connections.open_failures.insert(
            "target".into(),
            SharedLedgerFailure::new("synthetic open failure".into()),
        );
        let refusal = store.reserve_staging_checkout(&key, &pin).err();
        let Some(StoreAccessError::Fenced { chat_id, cause }) = &refusal else {
            panic!("an open fence must refuse a staging reservation with its cause: {refusal:?}");
        };
        assert_eq!(chat_id, "target");
        assert_eq!(cause.to_string(), "synthetic open failure");
        store
            .state
            .borrow_mut()
            .connections
            .open_failures
            .shift_remove("target");
        drop(pin);
    })
    .await;
}
