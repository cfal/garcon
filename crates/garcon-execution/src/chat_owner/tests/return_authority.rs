use garcon_interface::producer::{AgentProducerEvent, AgentRunOutcome};
use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Authority {
    Current,
    Retired,
    ReusedTurn,
    Recreated,
    Fenced,
    Sealed,
}

#[tokio::test]
async fn terminal_return_authority_does_not_change_the_registered_fact() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for authority in [
                Authority::Current,
                Authority::Retired,
                Authority::ReusedTurn,
                Authority::Recreated,
                Authority::Fenced,
                Authority::Sealed,
            ] {
                let f = OwnerFixture::open().await;
                let owners = &f.supervisor;
                let chat = input().chat_id;
                let lease = owners.open_producer(CHAT, "shell").unwrap();
                owners.begin_producer_run(CHAT, "same-run").unwrap();
                assert!(owners.take_terminal_return(CHAT, "same-run").is_none());
                let old = owners.state.slots.borrow()[&chat].clone();
                let terminals = Rc::new(Cell::new(0));
                let _subscription = f.ledger.subscribe(Rc::new({
                    let terminals = terminals.clone();
                    move |event| {
                        if matches!(event.as_ref(), TranscriptCommitEvent::RunEnded { .. }) {
                            terminals.set(terminals.get() + 1);
                        }
                        TranscriptCommitWork::Complete(Ok(()))
                    }
                }));
                lease
                    .sink()
                    .publish(AgentProducerEvent::RunEnded {
                        run_id: "same-run".into(),
                        outcome: AgentRunOutcome::Finished {
                            final_response: None,
                        },
                        working_directory: None,
                    })
                    .unwrap();
                f.ledger.drain_commit_notifications().await;
                let terminal = owners.take_terminal_return(CHAT, "same-run").unwrap();
                assert!(owners.take_terminal_return(CHAT, "same-run").is_none());
                assert_eq!(owners.waiting_returns_for_test(&chat), 1);
                let durable = f.store.current_rows(CHAT).unwrap();
                assert_eq!(durable.len(), 1);
                assert!(matches!(durable[0].data, LedgerRowData::RunEnded { .. }));
                assert_eq!(terminals.get(), 1);

                match authority {
                    Authority::Current => {}
                    Authority::Retired => lease.close().unwrap(),
                    Authority::ReusedTurn => {
                        owners.retire_producer_attempt(CHAT, "same-run");
                        owners.begin_producer_run(CHAT, "same-run").unwrap();
                    }
                    Authority::Recreated => {
                        owners
                            .state
                            .registry
                            .remove_chat(&chat, ChatRemovalReason::UserDeletion)
                            .unwrap();
                        f.add_chat(&chat);
                        owners.open_producer(CHAT, "shell").unwrap();
                        owners.begin_producer_run(CHAT, "same-run").unwrap();
                    }
                    Authority::Fenced => {
                        old.order.borrow_mut().fence(old.identity);
                    }
                    Authority::Sealed => {
                        lease.close().unwrap();
                        old.order
                            .borrow_mut()
                            .seal(old.identity.incarnation)
                            .unwrap();
                    }
                }
                let current = owners.state.slots.borrow().get(&chat).cloned();
                let disposed = old.order.borrow().disposed().0;
                let fresh_disposed = current.as_ref().map(|slot| slot.order.borrow().disposed());
                terminal
                    .complete()
                    .unwrap_or_else(|error| panic!("{authority:?}: {error}"));
                let retained = matches!(authority, Authority::ReusedTurn | Authority::Recreated);
                assert_eq!(
                    f.ledger.active_run_id(CHAT).as_deref(),
                    retained.then_some("same-run"),
                    "{authority:?}: stale terminal return discarded the live successor once the chat ID was reused"
                );
                assert_eq!(owners.waiting_returns_for_test(&chat), 0);
                assert_eq!(
                    old.order.borrow().disposed().0,
                    disposed + u64::from(authority == Authority::Current)
                );
                if retained {
                    let current = current.as_ref().unwrap();
                    assert_eq!(
                        Some(current.order.borrow().disposed()),
                        fresh_disposed,
                        "stale token spent a successor ticket"
                    );
                    assert!(
                        current.attempt.borrow().is_some(),
                        "stale token retired the successor"
                    );
                }
                if authority == Authority::Current {
                    assert!(old.attempt.borrow().is_none(), "current return did not retire its attempt");
                }
                f.ledger.drain_commit_notifications().await;
                assert_eq!(
                    terminals.get(),
                    1,
                    "{authority:?} registered another terminal"
                );
                assert_eq!(f.store.current_rows(CHAT).unwrap(), durable);
                drop(current);
                owners.seal_and_drain().await;
                assert_eq!(owners.tracked_owner_tasks_for_test(), 0);
            }
        })
        .await;
}

#[derive(Debug, Clone, Copy)]
enum PermissionResult {
    Delivered,
    NotDispatched,
    Unknown,
}

#[tokio::test]
async fn permission_return_authority_controls_success_and_retry_not_delivery_evidence() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for disposition in [
                PermissionResult::Delivered,
                PermissionResult::NotDispatched,
                PermissionResult::Unknown,
            ] {
                for authority in [
                    Authority::Current,
                    Authority::Retired,
                    Authority::ReusedTurn,
                    Authority::Recreated,
                    Authority::Fenced,
                    Authority::Sealed,
                ] {
                    let f = OwnerFixture::open().await;
                    let owners = &f.supervisor;
                    let chat = input().chat_id;
                    let lease = owners.open_producer(CHAT, "shell").unwrap();
                    owners.begin_producer_run(CHAT, "old").unwrap();
                    let control = request_permission(&lease, "old", "reused-occurrence");
                    let claim = owners.claim_permission(&control).unwrap();
                    let current = authority == Authority::Current;
                    let mut successor = None;
                    if !current {
                        owners.retire_producer_attempt(CHAT, "old");
                        let next_lease = match authority {
                            Authority::ReusedTurn => Some(lease.clone()),
                            Authority::Recreated => {
                                owners
                                    .state
                                    .registry
                                    .remove_chat(&chat, ChatRemovalReason::UserDeletion)
                                    .unwrap();
                                f.add_chat(&chat);
                                Some(owners.open_producer(CHAT, "shell").unwrap())
                            }
                            Authority::Fenced | Authority::Sealed => {
                                let old = owners.state.slots.borrow()[&chat].clone();
                                lease.close().unwrap();
                                let mut order = old.order.borrow_mut();
                                if authority == Authority::Fenced {
                                    order.fence(old.identity);
                                } else {
                                    order.seal(old.identity.incarnation).unwrap();
                                }
                                None
                            }
                            Authority::Current | Authority::Retired => None,
                        };
                        if let Some(next_lease) = next_lease {
                            owners.begin_producer_run(CHAT, "successor").unwrap();
                            let control =
                                request_permission(&next_lease, "successor", "reused-occurrence");
                            successor = Some((owners.claim_permission(&control).unwrap(), control));
                        }
                    }
                    let before = f.store.current_rows(CHAT).unwrap();
                    let after_claims = usize::from(successor.is_some());
                    let slot = owners.state.slots.borrow()[&chat].clone();
                    let disposed = slot.order.borrow().disposed().0;
                    let effect = match disposition {
                        PermissionResult::Delivered => claim.complete(allow_permission()),
                        PermissionResult::NotDispatched => claim.abandon(),
                        PermissionResult::Unknown => claim.retire(),
                    };
                    let expected_insert =
                        current && matches!(disposition, PermissionResult::Delivered);
                    if !current && matches!(disposition, PermissionResult::Delivered) {
                        assert!(matches!(
                            effect.unwrap_err().downcast_ref(),
                            Some(LedgerError::PermissionNotActionable)
                        ));
                    } else {
                        effect.unwrap();
                    }
                    let after = f.store.current_rows(CHAT).unwrap();
                    assert_eq!(&after[..before.len()], &before);
                    assert_eq!(after.len(), before.len() + usize::from(expected_insert));
                    if expected_insert {
                        assert_eq!(after.last().unwrap().data.kind(), "permission-resolved");
                    }
                    assert_eq!(owners.waiting_returns_for_test(&chat), after_claims);
                    assert_eq!(
                        slot.order.borrow().disposed().0,
                        disposed + u64::from(current)
                    );
                    let retry = owners.claim_permission(&control);
                    assert_eq!(
                        retry.is_ok(),
                        current && matches!(disposition, PermissionResult::NotDispatched)
                    );
                    drop(retry);
                    if let Some((claim, control)) = successor {
                        assert!(
                            owners.claim_permission(&control).is_err(),
                            "old cleanup released the fresh claim"
                        );
                        claim.complete(allow_permission()).unwrap();
                        assert_eq!(f.store.current_rows(CHAT).unwrap().len(), before.len() + 1);
                    }
                    assert_eq!(owners.waiting_returns_for_test(&chat), 0);
                    owners.seal_and_drain().await;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn stop_return_authority_carries_only_a_committed_abort_intent() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for committed in [true, false] {
                let f = OwnerFixture::open().await;
                let owners = &f.supervisor;
                let old = owners.open_producer(CHAT, "shell").unwrap();
                owners.begin_producer_run(CHAT, "stopped").unwrap();
                if !committed {
                    let path = f
                        ._directory
                        .path()
                        .join("transcript-ledgers")
                        .join(CHAT)
                        .join("ledger.sqlite");
                    rusqlite::Connection::open(path)
                        .unwrap()
                        .execute_batch(
                            "CREATE TRIGGER fail_stop BEFORE INSERT ON transcript_rows
                         BEGIN SELECT RAISE(ABORT, 'synthetic Stop failure'); END;",
                        )
                        .unwrap();
                }
                let aborts = Rc::new(RefCell::new(Vec::new()));
                let pending = owners.stop_producer_run(
                    CHAT,
                    StopPosition {
                        publish: StopPositioned::publication(Box::new(|| {})),
                        capture_abort: Box::new({
                            let aborts = aborts.clone();
                            move |run| {
                                let run = run.to_owned();
                                Some(Box::new(move || aborts.borrow_mut().push(run)))
                            }
                        }),
                    },
                );
                assert!(aborts.borrow().is_empty());
                if committed {
                    let reply = pending.await.unwrap();
                    let joined = reply.clone();
                    assert!(reply.interrupted);
                    assert_eq!(reply.run_id.as_deref(), Some("stopped"));
                    old.close().unwrap();
                    owners.open_producer(CHAT, "shell").unwrap();
                    owners.begin_producer_run(CHAT, "successor").unwrap();
                    reply.dispatch_abort();
                    joined.dispatch_abort();
                    tokio::task::yield_now().await;
                    assert_eq!(aborts.borrow().as_slice(), ["stopped"]);
                    assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some("successor"));
                    let durable = f.store.current_rows(CHAT).unwrap();
                    assert_eq!(durable.len(), 1);
                    assert!(matches!(
                        durable[0].data,
                        LedgerRowData::RunEnded {
                            outcome: garcon_ledger::contracts::RunOutcome::Interrupted,
                            ..
                        }
                    ));
                } else {
                    let error = pending
                        .await
                        .err()
                        .expect("uncommitted Stop has no abort intent");
                    assert!(
                        error.to_string().starts_with("Transcript ledger is fenced"),
                        "{error}"
                    );
                    assert!(aborts.borrow().is_empty());
                    assert!(old.closed());
                }
                assert_eq!(owners.waiting_returns_for_test(&input().chat_id), 0);
                owners.seal_and_drain().await;
            }
        })
        .await;
}
