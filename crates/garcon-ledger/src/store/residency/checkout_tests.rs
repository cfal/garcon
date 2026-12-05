use super::*;
use crate::store::residency::tests::managed;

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
