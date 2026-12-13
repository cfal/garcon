use super::*;

fn open_flight(store: &TranscriptLedgerStore, key: &LedgerKey) -> OpenFlight {
    store
        .state
        .borrow()
        .connections
        .residency
        .slot(key)
        .unwrap()
        .opening
        .as_ref()
        .unwrap()
        .flight
        .clone()
}

#[tokio::test]
async fn a_matching_duplicate_open_closes_stale_writer_without_stranding_the_slot() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        drop(store.ensure_open_pinned(&key).await.unwrap());
        let (writer, pins) = {
            let mut state = store.state.borrow_mut();
            let writer = state.connections.entries.shift_remove("target").unwrap();
            let pins = state
                .connections
                .residency
                .slot_mut(&key)
                .unwrap()
                .pins
                .take()
                .unwrap();
            (writer, pins)
        };
        let mut acquire = Box::pin(store.ensure_open_pinned(&key));
        assert!(poll!(acquire.as_mut()).is_pending());
        let rejected = open_flight(&store, &key);
        {
            let mut state = store.state.borrow_mut();
            state.connections.entries.insert("target".into(), writer);
            state.connections.residency.slot_mut(&key).unwrap().pins = Some(pins);
        }
        assert!(matches!(rejected.settled().await, FlightResult::Stale));
        {
            let state = store.state.borrow();
            let slot = state.connections.residency.slot(&key).unwrap();
            assert!(
                slot.opening.is_none(),
                "a settled duplicate must not leave a logical open"
            );
            assert!(slot.pending_rejected_open().is_none());
        }
        drop(acquire.await.unwrap());
        store.close_managed_chat(&key).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_probe_whose_stale_duplicate_open_loses_its_close_is_fenced() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("target").unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            store
                .initialize_current_view(
                    "target",
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            drop(pin);
            let (writer, pins) = {
                let mut state = store.state.borrow_mut();
                let writer = state.connections.entries.shift_remove("target").unwrap();
                let pins = state
                    .connections
                    .residency
                    .slot_mut(&key)
                    .unwrap()
                    .pins
                    .take()
                    .unwrap();
                (writer, pins)
            };
            let _lost_close = garcon_base::panic_containment::test_fault::panic(
                crate::fault_points::CLOSE,
                &root.path().join("target"),
            );
            let mut probe = Box::pin(store.probe_existing_pinned(&key));
            assert!(poll!(probe.as_mut()).is_pending());
            let stale = open_flight(&store, &key);
            {
                let mut state = store.state.borrow_mut();
                state.connections.entries.insert("target".into(), writer);
                state.connections.residency.slot_mut(&key).unwrap().pins = Some(pins);
            }
            assert!(matches!(
                stale.settled().await,
                FlightResult::StaleCloseFailed(_)
            ));
            let Err(PinAcquireError::Fenced { chat_id, .. }) = probe.await else {
                panic!("a probe whose stale open lost its close must be fenced");
            };
            assert_eq!(chat_id, "target");
        })
        .await;
}

#[tokio::test]
async fn an_abandoned_open_waits_for_close_and_reopens_the_same_incarnation() {
    managed(async |root, store| {
        let key = store.register_chat_key("target").unwrap();
        let mut acquire = std::pin::pin!(store.ensure_open_pinned(&key));
        assert!(poll!(acquire.as_mut()).is_pending());
        let open = open_flight(&store, &key);
        let ticket = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
        assert!(matches!(open.settled().await, FlightResult::Abandoned));
        assert!(!root.join("target").exists());
        assert!(
            poll!(acquire.as_mut()).is_pending(),
            "live open must wait for Close instead of reporting Retired"
        );
        take_and_close(&store, &key, &ticket).await;
        drop(acquire.await.unwrap());
        assert_eq!(store.capture_chat_key("target").unwrap(), key);
        assert!(root.join("target/ledger-v4.sqlite").exists());
    })
    .await;
}

#[tokio::test]
async fn an_abandoned_open_waits_for_reset_before_reporting_its_key_retired() {
    managed(async |root, store| {
        let key = store.register_chat_key("target").unwrap();
        let mut acquire = std::pin::pin!(store.ensure_open_pinned(&key));
        assert!(poll!(acquire.as_mut()).is_pending());
        let open = open_flight(&store, &key);
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        assert!(matches!(open.settled().await, FlightResult::Abandoned));
        assert!(
            poll!(acquire.as_mut()).is_pending(),
            "reset in progress is not a refusal"
        );
        store.finish_ledger_drain(reset, Ok(())).unwrap();
        assert_eq!(
            error(acquire.await).downcast_ref(),
            Some(&Admission::Retired)
        );
        assert!(!root.join("target").exists());
        assert_ne!(store.capture_chat_key("target").unwrap(), key);
    })
    .await;
}

#[tokio::test]
async fn a_settled_probe_failure_waits_for_reset_instead_of_leaking_busy() {
    managed(async |root, store| {
        std::fs::write(root.join("target"), b"not a directory").unwrap();
        let key = store.register_chat_key("target").unwrap();
        let mut probe = std::pin::pin!(store.probe_existing_pinned(&key));
        assert!(poll!(probe.as_mut()).is_pending());
        let open = open_flight(&store, &key);
        assert!(matches!(open.settled().await, FlightResult::ProbeFailed(_)));
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        assert!(
            poll!(probe.as_mut()).is_pending(),
            "settled probe failure does not escape through reset"
        );
        store.finish_ledger_drain(reset, Ok(())).unwrap();
        assert!(matches!(
            probe.await,
            Err(PinAcquireError::Admission(Admission::Retired))
        ));
    })
    .await;
}

#[tokio::test]
async fn reset_reclaims_a_prospect_after_a_failed_release_is_physically_closed() {
    managed(async |root, store| {
        let prospect = store.reserve_prospective_chat("target").await.unwrap();
        let key = prospect.key().clone();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let statement = crate::store::close_tests::hold_statement(&store, "target");
        drop(pin);
        drop(prospect);
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        store.wait_for_ledger_transfers(&reset).await.unwrap();
        let keys = store.ledger_drain_keys(&reset).unwrap();
        assert_eq!(keys, std::slice::from_ref(&key));
        {
            let state = store.state.borrow();
            let cache = &state.connections;
            assert!(cache.failed_close.contains_key("target"));
            assert!(
                cache.residency.slot(&key).unwrap().registration == Registration::ReleaseFailed
            );
        }
        drop(statement);
        let retry = store.begin_drain_checkout(&reset, &key).unwrap();
        take_and_close(&store, &key, &retry).await;
        store.finish_ledger_drain(reset, Ok(())).unwrap();
        let next = store.reserve_prospective_chat("target").await.unwrap();
        assert_ne!(next.key(), &key);
        assert!(
            root.join("target/ledger-v4.sqlite").exists(),
            "retiring a prospect is not deleting it"
        );
    })
    .await;
}

#[tokio::test]
async fn a_prospect_whose_release_close_failed_refuses_reservation_with_its_close_fence() {
    managed(async |_, store| {
        let prospect = store.reserve_prospective_chat("target").await.unwrap();
        let key = prospect.key().clone();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let statement = crate::store::close_tests::hold_statement(&store, "target");
        drop(pin);
        drop(prospect);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::task::yield_now().await;
            while !store.lifecycle_tasks().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the prospect release did not settle");
        let recorded = {
            let state = store.state.borrow();
            let residency = &state.connections.residency;
            assert!(residency.slot(&key).unwrap().registration == Registration::ReleaseFailed);
            residency.close_failure("target").unwrap().to_string()
        };

        let Err(error) = store.reserve_prospective_chat("target").await else {
            panic!("a prospect whose release failed must stay fenced");
        };
        let ProspectReservationError::Fenced { chat_id, cause } = &error else {
            panic!("a failed release must refuse with its close fence: {error}");
        };
        assert_eq!(chat_id, "target");
        assert_eq!(cause.to_string(), recorded);
        assert_eq!(
            error.to_string(),
            "Transcript ledger is fenced for chat target"
        );
        let erased: Box<dyn std::error::Error> = error.into();
        let Some(LedgerError::Fenced { chat_id, cause }) = erased.downcast_ref() else {
            panic!("a reservation fence erased to the wrong type: {erased:?}");
        };
        assert_eq!(chat_id, "target");
        assert_eq!(cause.to_string(), recorded);

        drop(statement);
        let reset = store.begin_ledger_drain(DrainMode::Reset).unwrap();
        store.wait_for_ledger_transfers(&reset).await.unwrap();
        let retry = store.begin_drain_checkout(&reset, &key).unwrap();
        take_and_close(&store, &key, &retry).await;
        store.finish_ledger_drain(reset, Ok(())).unwrap();
    })
    .await;
}

#[tokio::test]
async fn cancelling_a_delete_does_not_orphan_a_dropped_prospect() {
    managed(async |root, store| {
        let prospect = store.reserve_prospective_chat("target").await.unwrap();
        let key = prospect.key().clone();
        let ticket = store.begin_checkout(&key, CheckoutReason::Delete).unwrap();
        assert!(matches!(
            store.reserve_prospective_chat("target").await,
            Err(ProspectReservationError::Admission(Admission::Retired))
        ));
        drop(prospect);
        store.cancel_checkout(ticket).unwrap();
        let next = store.reserve_prospective_chat("target").await.unwrap();
        assert_ne!(next.key(), &key);
        assert!(!root.join("target").exists());
    })
    .await;
}

#[tokio::test]
async fn a_late_pin_is_not_a_credential_for_a_reinstalled_writer() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let prior = pin.0.clone();
        drop(pin);
        let ticket = store
            .begin_checkout(&key, CheckoutReason::HandoffFull)
            .unwrap();
        let entry = store.take_entry(&ticket).unwrap().unwrap();

        prior.count.set(1);
        let late = LedgerPin(prior);
        store.finish_return(ticket, entry, Ok(())).unwrap();
        let fresh = store.pin_installed(&key).unwrap();
        assert_eq!(
            error(store.current_view_for_pin(&key, &late)).downcast_ref(),
            Some(&Admission::Retired)
        );
        drop(late);
        assert_eq!(fresh.0.count.get(), 1);
        assert!(store.try_begin_idle_checkout(&key).unwrap().is_none());
    })
    .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn managed_cold_reads_do_not_open_and_prospects_join_physical_close_before_reuse() {
    managed(async |root, store| {
        let recorder = crate::storage_gate::Recorder::install(root);
        let _controller = recorder.mark_controller_loop();
        let before = recorder.loop_io();
        let key = store.register_chat_key("cold").unwrap();
        assert_eq!(
            error(store.current_view(key.chat_id())).downcast_ref(),
            Some(&Admission::NotInstalled)
        );
        assert_eq!(
            error(store.existing_current_view(key.chat_id())).downcast_ref(),
            Some(&Admission::Unprobed)
        );
        assert!(!root.join("cold").exists());
        let prospect = store.reserve_prospective_chat("collision").await.unwrap();
        let key = prospect.key().clone();
        drop(store.ensure_open_pinned(&key).await.unwrap());
        let mut hold = store
            .hold_next_physical_close_for_test(key.chat_id())
            .unwrap();
        drop(prospect);
        let mut next = std::pin::pin!(store.reserve_prospective_chat("collision"));
        assert!(poll!(next.as_mut()).is_pending());
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .expect("prospect release must actually close SQLite")
            .unwrap();
        assert!(poll!(next.as_mut()).is_pending());
        hold.release();
        let next = next.await.unwrap();
        assert_ne!(next.key(), &key);
        assert!(root.join("collision/ledger-v4.sqlite").exists());
        assert_eq!(
            recorder.loop_io().lifecycle_sqlite_on_loop,
            before.lifecycle_sqlite_on_loop
        );
        assert_eq!(
            recorder.loop_io().handle_drops_on_loop,
            before.handle_drops_on_loop
        );
    })
    .await;
}
