use garcon_contract::{
    chat_id::ChatId,
    workflow_workspace::{
        WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID, WORKFLOW_LIST_CHATS_ACTION_ID,
        WORKFLOW_SCHEDULE_ACTION_ID, WORKFLOW_STOP_ACTION_ID, WORKFLOW_TICKET_LIST_ACTION_ID,
        WorkflowPage, WorkflowWorkspaceResult,
    },
};
use garcon_stores::workflows::records::{
    ConfirmLinkRequest, WorkspaceClaimOutcome, WorkspaceSettlementRequest,
};

use super::*;

const CHAT: &str = "1700000000000001";

fn host(sequence: u32, action: &str, data: serde_json::Value) -> NewOperation {
    let mut operation = operation(&[], sequence, action, WorkflowOperationKind::Workspace);
    operation.data = serde_json::from_value(data).unwrap();
    operation
}

#[test]
fn a_failed_stop_cannot_retry_against_a_replacement_turn() {
    let dir = tempfile::tempdir().unwrap();
    let harness = Harness::open(dir.path());
    harness.start(1);
    let stop = host(
        0,
        WORKFLOW_STOP_ACTION_ID,
        json!({"kind":"stopAgent", "chatId":CHAT}),
    );
    harness.commit(vec![stop.clone()]);
    let claim = harness
        .block(harness.journal.claim_workspace(
            RUN.into(),
            stop.id.clone(),
            WORKFLOW_STOP_ACTION_ID,
        ))
        .unwrap();
    assert!(matches!(claim, WorkspaceClaimOutcome::Claimed(attempt) if attempt.number == 1));
    harness.settle(&stop.id, 1, failed());
    assert_eq!(harness.status(&stop.id), WorkflowOperationStatus::Failed);

    let version = harness.version();
    let retry = harness.block(harness.journal.retry(RetryRequest {
        receipt: receipt("retry"),
        run_id: RUN.into(),
        operation_id: stop.id.clone(),
        attempt: 1,
    }));
    assert_eq!(kind(retry), WorkflowStoreErrorKind::Conflict);
    assert_eq!(harness.version(), version);
    assert_eq!(harness.status(&stop.id), WorkflowOperationStatus::Failed);
    assert_eq!(
        harness
            .block(harness.journal.attempts(RUN.into(), None))
            .unwrap()
            .items
            .len(),
        1
    );
    harness.close();
}

#[test]
fn ticket_settlement_requires_the_store_pinned_at_start() {
    const STORE: &str = "00000000-0000-4000-8000-000000000001";
    let dir = tempfile::tempdir().unwrap();
    let harness = Harness::open(dir.path());
    let mut snap = snapshot(0);
    snap.ticket_store_id = Some(STORE.into());
    harness.start_with(snap);
    let op = host(
        0,
        WORKFLOW_TICKET_LIST_ACTION_ID,
        json!({"kind":"ticketRead","payload":{"action":"list","query":{"limit":1}}}),
    );
    harness.commit(vec![op.clone()]);
    harness
        .block(harness.journal.claim_workspace(
            RUN.into(),
            op.id.clone(),
            WORKFLOW_TICKET_LIST_ACTION_ID,
        ))
        .unwrap();
    let settle = |store| {
        let result =
            serde_json::from_value(json!({"kind":"ticketRead", "reply":{"kind":"list","data":{
                "storeId":store,"collectionRevision":0,"items":[],"nextBeforeNumber":null
            }}}))
            .unwrap();
        harness.block(
            harness
                .journal
                .settle_workspace(WorkspaceSettlementRequest {
                    run_id: RUN.into(),
                    operation_id: op.id.clone(),
                    attempt: 1,
                    result,
                    checkpoint: None,
                }),
        )
    };
    let version = harness.version();
    assert_eq!(
        kind(settle("00000000-0000-4000-8000-000000000002")),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(harness.version(), version);
    assert!(matches!(
        settle(STORE),
        Ok(SettleOutcome::Recorded {
            checkpoint_id: None,
            ..
        })
    ));
    harness.close();
}

#[test]
fn agent_admission_only_requires_an_exact_confirmed_turn() {
    let admission = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
    let dir = tempfile::tempdir().unwrap();
    let harness = Harness::open(dir.path());
    harness.start(1);
    harness.commit(vec![admission.clone()]);
    let mut reserved = reservation("admitted");
    reserved.chat_id = Some(CHAT.into());
    let ClaimOutcome::Claimed { attempt } = harness
        .block(harness.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: admission.id.clone(),
            reservation: reserved.clone(),
        }))
        .unwrap()
    else {
        panic!("claim")
    };
    harness
        .block(harness.journal.reserve_turn(attempt.clone()))
        .unwrap();
    let settle = |turn: &str, checkpoint| {
        harness.block(harness.journal.settle(SettleRequest {
            run_id: RUN.into(),
            operation_id: admission.id.clone(),
            attempt: 1,
            outcome: AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    result: json!({"chatId":CHAT,"turnId":turn,"delivery":"started","kind":"chat","receiptId":reserved.request_id}),
                    checkpoint,
                },
            },
        }))
    };
    assert_eq!(
        kind(settle(&reserved.turn_id, None)),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(
        kind(settle("another-turn", None)),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(
        kind(settle(&reserved.turn_id, Some(capture(CHAT)))),
        WorkflowStoreErrorKind::Invalid
    );
    let before = harness.journal.revision();
    let receipt: garcon_contract::workflows::WorkflowTurnReceipt = serde_json::from_value(json!({
        "chatId": CHAT, "turnId": reserved.turn_id, "delivery": "started",
        "kind": "chat", "receiptId": reserved.request_id
    }))
    .unwrap();
    let mut wrong = receipt.clone();
    wrong.turn_id = "another-turn".into();
    assert_eq!(
        kind(harness.block(harness.journal.confirm_turn(attempt.clone(), wrong))),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(harness.journal.revision(), before);
    harness
        .block(harness.journal.confirm_turn(attempt, receipt))
        .unwrap();
    assert_eq!(harness.journal.revision(), before + 1);
    let events = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap()
        .events;
    assert!(matches!(
        events[events.len() - 2].event,
        JournalEventKind::TurnConfirmed { .. }
    ));
    assert!(matches!(
        events.last().unwrap().event,
        JournalEventKind::Succeeded { .. }
    ));
    assert!(matches!(
        settle(&reserved.turn_id, None).unwrap(),
        SettleOutcome::AlreadySettled {
            status: AttemptStatus::Succeeded
        }
    ));
    let version = harness.version();
    harness.close();

    let reopened = Harness::open(dir.path());
    assert!(reopened.opened.recovered.is_empty());
    assert_eq!(reopened.version(), version);
    assert!(reopened.journal.references_chat(CHAT));
    let result = reopened
        .block(reopened.journal.operation(RUN.into(), admission.id))
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    assert!(
        matches!(result.event, JournalEventKind::Succeeded { result, .. } if result["turnId"] == reserved.turn_id)
    );
    reopened.close();
}

#[test]
fn workspace_read_claims_are_typed_and_do_not_create_native_reservations() {
    let dir = tempfile::tempdir().unwrap();
    let harness = Harness::open(dir.path());
    harness.start(0);
    let list = |sequence| {
        host(
            sequence,
            WORKFLOW_LIST_CHATS_ACTION_ID,
            json!({"kind":"listChats", "limit":1, "offset":0}),
        )
    };
    let (first, last) = (list(0), list(1));
    harness.commit(vec![first.clone(), last.clone()]);
    let claimed = harness
        .block(harness.journal.claim_workspace(
            RUN.into(),
            first.id.clone(),
            WORKFLOW_LIST_CHATS_ACTION_ID,
        ))
        .unwrap();
    assert!(matches!(claimed, WorkspaceClaimOutcome::Claimed(attempt) if attempt.number == 1));
    assert_eq!(
        kind(
            harness.block(harness.journal.confirm_link(ConfirmLinkRequest {
                run_id: RUN.into(),
                operation_id: first.id.clone(),
                attempt: 1,
                chat_id: CHAT.into(),
            }))
        ),
        WorkflowStoreErrorKind::Invalid
    );
    let answer = |offset| WorkspaceSettlementRequest {
        run_id: RUN.into(),
        operation_id: first.id.clone(),
        attempt: 1,
        checkpoint: None,
        result: WorkflowWorkspaceResult::ListChats {
            items: vec![],
            page: WorkflowPage {
                offset,
                limit: 1,
                total: 0,
                has_more: false,
                next_offset: None,
            },
        },
    };
    let version = harness.version();
    let untyped = Settlement::Succeeded {
        result: serde_json::to_value(answer(0).result).unwrap(),
        checkpoint: None,
    };
    assert_eq!(
        kind(harness.block(harness.journal.settle(SettleRequest {
            run_id: RUN.into(),
            operation_id: first.id.clone(),
            attempt: 1,
            outcome: AttemptOutcome::Settled {
                settlement: untyped.clone(),
            },
        }))),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(
        kind(harness.block(harness.journal.settle_workspace(answer(1)))),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(harness.version(), version);
    assert!(matches!(
        harness
            .block(harness.journal.settle_workspace(answer(0)))
            .unwrap(),
        SettleOutcome::Recorded {
            checkpoint_id: None,
            ..
        }
    ));
    assert_eq!(
        harness
            .block(harness.journal.settle_workspace(answer(0)))
            .unwrap(),
        SettleOutcome::AlreadySettled {
            status: AttemptStatus::Succeeded
        }
    );
    harness
        .block(harness.journal.claim_workspace(
            RUN.into(),
            last.id.clone(),
            WORKFLOW_LIST_CHATS_ACTION_ID,
        ))
        .unwrap();
    harness.close();

    let harness = Harness::open(dir.path());
    assert!(harness.opened.recovered.is_empty());
    assert!(
        harness
            .block(harness.journal.outstanding_unknown_attempts(None))
            .unwrap()
            .items
            .is_empty()
    );
    let detail = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(detail.outstanding.unknown_attempts, 1);
    assert_eq!(detail.summary.budget.launches_used, 0);
    let version = harness.version();
    assert_eq!(
        kind(harness.block(harness.journal.reconcile(ReconcileRequest {
            run_id: RUN.into(),
            operation_id: last.id.clone(),
            attempt: 1,
            settlement: untyped,
        }))),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(harness.version(), version);
    let linked = harness
        .block(harness.journal.operation(RUN.into(), last.id.clone()))
        .unwrap()
        .unwrap();
    assert!(linked.attempts[0].reservation.is_none());
    assert_eq!(linked.attempts[0].status, AttemptStatus::Unknown);
    let recovered = WorkspaceSettlementRequest {
        operation_id: last.id,
        ..answer(0)
    };
    assert!(matches!(
        harness
            .block(harness.journal.settle_workspace(recovered))
            .unwrap(),
        SettleOutcome::Recorded {
            checkpoint_id: None,
            ..
        }
    ));
    harness.close();
}

#[test]
fn workspace_claim_checks_the_recorded_action_before_charging() {
    let dir = tempfile::tempdir().unwrap();
    let harness = Harness::open(dir.path());
    harness.start(1);
    let schedule = |sequence| {
        host(
            sequence,
            WORKFLOW_SCHEDULE_ACTION_ID,
            json!({"kind":"schedulePrompt", "chatId":CHAT, "schedule":{
                "first_run":{"type":"after","minutes":5}, "busy":"skip", "body":"Follow up."
            }}),
        )
    };
    let (first, second) = (schedule(0), schedule(1));
    let listing = host(
        2,
        WORKFLOW_LIST_CHATS_ACTION_ID,
        json!({"kind":"listChats", "limit":1, "offset":0}),
    );
    harness.commit(vec![first.clone(), second.clone(), listing.clone()]);
    let claim = |operation: &NewOperation, expected_action_id| {
        harness.block(harness.journal.claim_workspace(
            RUN.into(),
            operation.id.clone(),
            expected_action_id,
        ))
    };
    let page = || {
        harness
            .block(harness.journal.run_page(RUN.into(), None))
            .unwrap()
            .unwrap()
    };
    let before = page();
    for (operation, action) in [
        (&first, WORKFLOW_STOP_ACTION_ID),
        (&first, WORKFLOW_LIST_CHATS_ACTION_ID),
        (&listing, WORKFLOW_STOP_ACTION_ID),
    ] {
        assert_eq!(
            kind(claim(operation, action)),
            WorkflowStoreErrorKind::Invalid
        );
        assert_eq!(page(), before);
    }

    assert!(
        matches!(claim(&first, WORKFLOW_SCHEDULE_ACTION_ID).unwrap(),
        WorkspaceClaimOutcome::Claimed(attempt) if attempt.number == 1)
    );
    assert_eq!(
        kind(claim(&first, WORKFLOW_SCHEDULE_ACTION_ID)),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        claim(&second, WORKFLOW_SCHEDULE_ACTION_ID).unwrap(),
        WorkspaceClaimOutcome::BudgetLimited
    );
    assert_eq!(
        harness.status(&second.id),
        WorkflowOperationStatus::BudgetLimited
    );
    assert!(
        matches!(claim(&listing, WORKFLOW_LIST_CHATS_ACTION_ID).unwrap(),
        WorkspaceClaimOutcome::Claimed(attempt) if attempt.number == 1)
    );
    let final_page = page();
    assert_eq!(final_page.detail.summary.budget.launches_used, 1);
    let attempts: Vec<_> = final_page
        .operations
        .iter()
        .flat_map(|operation| &operation.attempts)
        .collect();
    assert_eq!(attempts.len(), 2);
    assert!(attempts.iter().all(|attempt| attempt.reservation.is_none()));
    harness.close();
}

#[test]
fn external_point_capture_is_exact_and_stop_fences_new_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let harness = Harness::open(dir.path());
    harness.start(1);
    let host_checkpoint = |sequence| {
        host(
            sequence,
            WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID,
            json!({"kind":"captureCheckpoint", "chatId":CHAT}),
        )
    };
    let (first, second) = (host_checkpoint(0), host_checkpoint(1));
    harness.commit(vec![first.clone(), second.clone()]);
    let mut captured = capture(CHAT);
    captured.executor_id = "captured-executor".into();
    let settle = |harness: &Harness, operation_id: &str, checkpoint| {
        harness.block(
            harness
                .journal
                .settle_workspace(WorkspaceSettlementRequest {
                    run_id: RUN.into(),
                    operation_id: operation_id.into(),
                    attempt: 1,
                    checkpoint,
                    result: WorkflowWorkspaceResult::CaptureCheckpoint {
                        chat_id: ChatId::parse_str(CHAT).unwrap(),
                        checkpoint_id: checkpoint_id(operation_id, 1),
                    },
                }),
        )
    };
    harness
        .block(harness.journal.claim_workspace(
            RUN.into(),
            first.id.clone(),
            WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID,
        ))
        .unwrap();
    assert_eq!(
        kind(settle(&harness, &first.id, None)),
        WorkflowStoreErrorKind::Invalid
    );
    let id = checkpoint_id(&first.id, 1);
    assert_eq!(
        settle(&harness, &first.id, Some(captured.clone())).unwrap(),
        SettleOutcome::Recorded {
            version: harness.version(),
            checkpoint_id: Some(id.clone())
        }
    );
    assert_eq!(
        harness
            .block(harness.journal.checkpoint(RUN.into(), id.clone()))
            .unwrap()
            .unwrap()
            .capture,
        captured
    );
    assert!(harness.journal.references_executor("captured-executor"));
    assert!(harness.journal.references_chat(CHAT));
    harness.close();
    let harness = Harness::open(dir.path());
    assert!(harness.journal.references_executor("captured-executor"));
    assert!(harness.journal.references_chat(CHAT));
    let mut fork = operation(&[], 2, "review", WorkflowOperationKind::Fork);
    fork.fork_source = Some(id);
    harness.commit(vec![fork]);
    harness
        .block(harness.journal.claim_workspace(
            RUN.into(),
            second.id.clone(),
            WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID,
        ))
        .unwrap();
    let stopped = harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    assert!(stopped.result.claimed.is_empty());
    assert_eq!(
        settle(&harness, &second.id, Some(captured)).unwrap(),
        SettleOutcome::RecordedLate
    );
    let late_id = checkpoint_id(&second.id, 1);
    assert!(
        harness
            .block(harness.journal.checkpoint(RUN.into(), late_id))
            .unwrap()
            .is_none()
    );
    assert!(
        harness
            .block(harness.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .outstanding
            .can_archive
    );
    harness.close();
}

#[test]
fn agent_success_records_the_confirmed_chat_and_exact_attempt_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let harness = Harness::open(dir.path());
    harness.start(1);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    let mut launch = reservation("confirmed");
    launch.chat_id = Some(CHAT.into());
    harness
        .block(harness.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            reservation: launch.clone(),
        }))
        .unwrap();
    let mut point = capture(CHAT);
    let settle = |capture| {
        harness.block(harness.journal.settle(SettleRequest {
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
            outcome: AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    result: json!({"text": "Synthetic", "chat_id": "untrusted"}),
                    checkpoint: Some(capture),
                },
            },
        }))
    };
    assert_eq!(kind(settle(point.clone())), WorkflowStoreErrorKind::Invalid);
    harness
        .block(harness.journal.confirm_link(ConfirmLinkRequest {
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
            chat_id: CHAT.into(),
        }))
        .unwrap();
    assert_eq!(kind(settle(point.clone())), WorkflowStoreErrorKind::Invalid);
    point.source_turn_id = launch.turn_id;
    assert!(matches!(
        settle(point).unwrap(),
        SettleOutcome::Recorded {
            checkpoint_id: Some(_),
            ..
        }
    ));
    let linked = harness
        .block(harness.journal.operation(RUN.into(), write.id))
        .unwrap()
        .unwrap();
    assert!(
        matches!(linked.result.unwrap().event, JournalEventKind::Succeeded { result, .. } if result["chat_id"] == CHAT)
    );
    harness.close();
}
