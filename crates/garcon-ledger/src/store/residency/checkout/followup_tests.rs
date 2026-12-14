use super::*;
use crate::{
    errors::safe_fence_diagnostic,
    sqlite_operations::SqliteError,
    store::{LedgerKeyError, residency::tests::managed},
};

async fn close_ticket(store: &TranscriptLedgerStore, ticket: &CheckoutTicket) -> LedgerResult<()> {
    store.wait_checkout(ticket).await.unwrap();
    let entry = store.take_entry(ticket).unwrap().unwrap();
    let outcome = store
        .opener()
        .close_off_loop(ticket.key.clone(), entry)
        .outcome()
        .await;
    store.finish_close(ticket, Some(outcome))
}

async fn fail_reset_close(
    store: &Rc<TranscriptLedgerStore>,
    key: &LedgerKey,
    drain: &DrainTicket,
) -> Box<dyn std::error::Error> {
    let ticket = store.begin_drain_checkout(drain, key).unwrap();
    let failure = close_ticket(store, &ticket).await.unwrap_err();
    assert!(failure.is::<SqliteError>());
    failure
}

fn assert_reset_failed_closed(store: &TranscriptLedgerStore, drain: DrainTicket, why: &str) {
    let message = "close loop failed";
    let failure = store
        .finish_ledger_reset_after_close_failures(drain, message.into())
        .unwrap_err();
    assert_eq!(failure.to_string(), message);
    assert!(
        matches!(
            store.capture_chat_key("a"),
            Err(LedgerKeyError::Admission(Admission::CheckoutBusy))
        ),
        "{why}"
    );
}

#[tokio::test]
async fn partial_reset_does_not_admit_with_a_serving_writer() {
    managed(async |_, store| {
        let a = store.register_chat_key("a").unwrap();
        let b = store.register_chat_key("b").unwrap();
        let pin = store.ensure_open_pinned(&a).await.unwrap();
        let statement = store.hold_writer_statement_for_test("a").unwrap();
        drop(pin);
        drop(store.ensure_open_pinned(&b).await.unwrap());
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        fail_reset_close(&store, &a, &reset).await;
        assert_reset_failed_closed(&store, reset, "a surviving cache entry must block reset");
        drop(statement);
    })
    .await;
}

#[tokio::test]
async fn partial_reset_does_not_admit_with_a_pending_transfer() {
    managed(async |_, store| {
        let a = store.register_chat_key("a").unwrap();
        let b = store.register_chat_key("b").unwrap();
        let pin = store.ensure_open_pinned(&a).await.unwrap();
        let statement = store.hold_writer_statement_for_test("a").unwrap();
        drop(pin);
        let pending = store.begin_checkout(&b, CheckoutReason::Close).unwrap();
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        fail_reset_close(&store, &a, &reset).await;
        assert_reset_failed_closed(&store, reset, "a pending transfer must block reset");
        store.cancel_checkout(pending).unwrap();
        drop(statement);
    })
    .await;
}

#[tokio::test]
async fn partial_reset_does_not_admit_without_a_localized_failure() {
    managed(async |_, store| {
        store.register_chat_key("a").unwrap();
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        assert_reset_failed_closed(&store, reset, "empty retained custody must block reset");
    })
    .await;
}

#[tokio::test]
async fn localized_close_failure_does_not_reopen_shutdown_admission() {
    managed(async |_, store| {
        let a = store.register_chat_key("a").unwrap();
        let pin = store.ensure_open_pinned(&a).await.unwrap();
        let statement = store.hold_writer_statement_for_test("a").unwrap();
        drop(pin);
        let shutdown = store.begin_ledger_drain(DrainMode::Shutdown).unwrap();
        let failure = fail_reset_close(&store, &a, &shutdown).await;
        assert!(
            store
                .finish_ledger_reset_after_close_failures(shutdown, failure)
                .unwrap_err()
                .is::<SqliteError>()
        );
        assert!(
            matches!(
                store.capture_chat_key("a"),
                Err(LedgerKeyError::Admission(Admission::Sealed))
            ),
            "a failed shutdown must keep store admission sealed"
        );
        drop(statement);
    })
    .await;
}

#[tokio::test]
async fn localized_reset_reopens_healthy_slots_without_reusing_an_unknown_close() {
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
            let a = store.register_chat_key("a").unwrap();
            let b = store.register_chat_key("b").unwrap();
            drop(store.ensure_open_pinned(&a).await.unwrap());
            drop(store.ensure_open_pinned(&b).await.unwrap());
            let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
            let b_ticket = store.begin_drain_checkout(&reset, &b).unwrap();
            close_ticket(&store, &b_ticket).await.unwrap();
            let a_ticket = store.begin_drain_checkout(&reset, &a).unwrap();
            let _close_panic = store.opener().panic_in_next_close();
            let failure = close_ticket(&store, &a_ticket).await.unwrap_err();
            let cause = failure.to_string();
            let result = store.finish_ledger_reset_after_close_failures(reset, failure);
            assert_eq!(result.unwrap_err().to_string(), cause);

            let current_b = store
                .capture_chat_key("b")
                .expect("healthy slot must readmit");
            assert_ne!(current_b, b);
            drop(store.ensure_open_pinned(&current_b).await.unwrap());
            let b_ticket = store
                .begin_checkout(&current_b, CheckoutReason::Close)
                .unwrap();
            close_ticket(&store, &b_ticket).await.unwrap();
            assert_eq!(store.capture_chat_key("a").unwrap(), a);
            assert!(
                store
                    .ensure_open_pinned(&a)
                    .await
                    .map_err(Box::<dyn std::error::Error>::from)
                    .err()
                    .unwrap()
                    .is::<LedgerError>()
            );
            let retry = store.begin_checkout(&a, CheckoutReason::Close).unwrap();
            assert!(matches!(store.take_entry(&retry), Err(error) if error.is::<LedgerError>()));
            store.cancel_checkout(retry).unwrap();
            let shutdown = store.begin_ledger_drain(DrainMode::Shutdown).unwrap();
            assert_eq!(store.ledger_drain_keys(&shutdown).unwrap(), [a]);
            assert!(store.finish_ledger_drain(shutdown, Ok(())).is_err());
        })
        .await;
}

#[tokio::test]
async fn only_an_explicit_physical_close_clears_a_close_failure() {
    managed(async |_, store| {
        let key = store.register_chat_key("a").unwrap();
        drop(store.ensure_open_pinned(&key).await.unwrap());
        let close_failure = SharedLedgerFailure::new("synthetic close refusal".into());
        {
            let mut state = store.state.borrow_mut();
            state
                .connections
                .residency
                .slot_mut(&key)
                .unwrap()
                .close_failure = Some(close_failure.clone());
            state.connections.open_failures.insert(
                "a".into(),
                SharedLedgerFailure::new("synthetic open failure".into()),
            );
        }
        let eviction = store.try_begin_idle_checkout(&key).unwrap().unwrap();
        close_ticket(&store, &eviction).await.unwrap();
        let assert_close_fence = || {
            let error = store.pin_installed(&key).err().unwrap();
            assert!(matches!(&error, PinInstalledError::Fenced { chat_id, .. } if chat_id == "a"));
            let message = error.to_string();
            let erased: Box<dyn std::error::Error> = error.into();
            let Some(LedgerError::Fenced { chat_id, cause }) = erased.downcast_ref() else {
                panic!("pin failure erased to the wrong type: {erased:?}");
            };
            assert_eq!(chat_id, "a");
            assert_eq!(erased.to_string(), message);
            let shared = cause.downcast_ref::<SharedLedgerFailure>().unwrap();
            assert!(std::ptr::addr_eq(
                std::error::Error::source(shared).unwrap(),
                std::error::Error::source(&close_failure).unwrap(),
            ));
        };
        assert_close_fence();
        let retry = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
        assert!(store.take_entry(&retry).unwrap().is_none());
        store.finish_close(&retry, None).unwrap();
        assert_close_fence();
    })
    .await;
}

#[tokio::test]
async fn explicit_close_after_partial_reset_reclaims_the_live_prospect() {
    managed(async |_, store| {
        let prospect = store.reserve_prospective_chat("a").await.unwrap();
        let old = prospect.key();
        let pin = store.ensure_open_pinned(old).await.unwrap();
        let statement = store.hold_writer_statement_for_test("a").unwrap();
        drop(pin);
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        let failure = fail_reset_close(&store, old, &reset).await;
        assert!(
            store
                .finish_ledger_reset_after_close_failures(reset, failure)
                .unwrap_err()
                .is::<SqliteError>()
        );
        let fenced: Box<dyn std::error::Error> =
            store.ensure_open_pinned(old).await.err().unwrap().into();
        assert_eq!(
            safe_fence_diagnostic(fenced.as_ref()).cause_code,
            "SQLITE_BUSY"
        );

        drop(statement);
        let retry = store.begin_checkout(old, CheckoutReason::Close).unwrap();
        close_ticket(&store, &retry).await.unwrap();
        let fresh = store
            .reserve_prospective_chat("a")
            .await
            .expect("explicit retry must reclaim the reset-invalidated prospect");
        assert_ne!(fresh.key(), old);
        drop(prospect);
        drop(store.ensure_open_pinned(fresh.key()).await.unwrap());
        drop(fresh);
    })
    .await;
}

#[tokio::test]
async fn shutdown_joins_a_prospect_releasing_after_partial_reset() {
    managed(async |_, store| {
        let prospect = store.reserve_prospective_chat("a").await.unwrap();
        let key = prospect.key();
        let pin = store.ensure_open_pinned(key).await.unwrap();
        let statement = store.hold_writer_statement_for_test("a").unwrap();
        drop(pin);
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        let failure = fail_reset_close(&store, key, &reset).await;
        assert!(
            store
                .finish_ledger_reset_after_close_failures(reset, failure)
                .unwrap_err()
                .is::<SqliteError>()
        );

        drop(statement);
        drop(prospect);
        let shutdown = store.begin_ledger_drain(DrainMode::Shutdown).unwrap();
        {
            let mut join = std::pin::pin!(store.wait_for_ledger_transfers(&shutdown));
            assert!(futures::poll!(join.as_mut()).is_pending());
            tokio::time::timeout(std::time::Duration::from_secs(5), join)
                .await
                .expect("shutdown must not hang on a Releasing prospect")
                .unwrap();
        }
        assert!(store.ledger_drain_keys(&shutdown).unwrap().is_empty());
        assert!(
            !store
                .state
                .borrow()
                .connections
                .residency
                .slots
                .contains_key("a")
        );
        store.finish_ledger_drain(shutdown, Ok(())).unwrap();
    })
    .await;
}
