use super::*;
use garcon_contract::workflows::{
    WorkflowDelivery as Delivery, WorkflowSettings, WorkflowTurnKind,
    WorkflowTurnReceipt as TurnReceipt, WorkflowTurnResult as Turn, WorkflowTurnStatus as Status,
};

fn accepted(h: &Harness, op: &NewOperation, id: &str, delivery: Delivery) -> TurnReceipt {
    let mut reserved = reservation(id);
    reserved.chat_id = Some("chat-a".into());
    let ClaimOutcome::Claimed { attempt } = h
        .block(h.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: op.id.clone(),
            reservation: reserved.clone(),
        }))
        .unwrap()
    else {
        panic!("expected launch")
    };
    h.block(h.journal.reserve_turn(attempt.clone())).unwrap();
    let r = TurnReceipt {
        receipt_id: reserved.request_id,
        chat_id: "chat-a".into(),
        turn_id: "turn-a".into(),
        delivery,
        kind: WorkflowTurnKind::Chat,
    };
    assert!(h.block(h.journal.turn(RUN.into(), r.clone())).is_err());
    let before = h.journal.revision();
    h.block(h.journal.confirm_turn(attempt, r.clone())).unwrap();
    assert_eq!(h.journal.revision(), before + 1);
    r
}

fn success(value: &impl serde::Serialize) -> AttemptOutcome {
    AttemptOutcome::Settled {
        settlement: Settlement::Succeeded {
            result: serde_json::to_value(value).unwrap(),
            checkpoint: None,
        },
    }
}

fn result(r: &TurnReceipt, status: Status) -> Turn {
    Turn::Chat {
        chat_id: r.chat_id.clone(),
        turn_id: r.turn_id.clone(),
        delivery: r.delivery,
        status,
        error: matches!(
            status,
            Status::Failed | Status::Interrupted | Status::Unknown
        )
        .then(|| "failure".into()),
        text: (status == Status::Completed).then(String::new),
        checkpoint: None,
    }
}

#[test]
fn atomic_turn_read_never_retains_an_executor_or_reserves_a_launch() {
    let workspace = tempfile::tempdir().unwrap();
    let retain_calls = Rc::new(Cell::new(0));
    let retain: RetainReferences = Rc::new({
        let calls = retain_calls.clone();
        move |_, _| {
            calls.set(calls.get() + 1);
            Ok(ReferenceLease::new(|| {}))
        }
    });
    let h = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions::default(),
        Some(retain),
    )
    .unwrap();
    h.start(1);
    let start = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
    h.commit(vec![start.clone()]);
    assert!(
        h.block(h.journal.record_get_turn(RUN.into(), start.id.clone()))
            .is_err()
    );
    let receipt = accepted(&h, &start, "a", Delivery::Started);
    let mut read = operation(&[], 1, "read", WorkflowOperationKind::GetTurn);
    read.data = BTreeMap::from([
        ("receipt".into(), json!(receipt)),
        ("wait".into(), json!(false)),
    ]);
    h.commit(vec![read.clone()]);
    assert!(
        h.block(h.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: read.id.clone(),
            reservation: reservation("read")
        }))
        .is_err()
    );
    assert!(retain_calls.replace(0) > 0);
    let before = h.journal.revision();
    assert!(
        h.block(h.journal.record_get_turn(RUN.into(), read.id.clone()))
            .unwrap()
    );
    assert_eq!(h.journal.revision(), before + 1);
    assert!(
        h.block(h.journal.record_get_turn(RUN.into(), read.id.clone()))
            .is_err()
    );
    assert_eq!(h.status(&read.id), WorkflowOperationStatus::Completed);
    assert_eq!(retain_calls.get(), 0);
    let operation = h
        .block(h.journal.operation(RUN.into(), read.id))
        .unwrap()
        .unwrap();
    assert_eq!(operation.attempts.len(), 1);
    assert!(operation.attempts[0].reservation.is_none());
    h.close();
}

#[test]
fn steers_share_exact_evidence_and_replay_keeps_running_snapshot() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(2);
    let a = operation(&[], 0, "write", WorkflowOperationKind::ResumeAgent);
    let b = operation(&[], 1, "write", WorkflowOperationKind::ResumeAgent);
    h.commit(vec![a.clone(), b.clone()]);
    let first = accepted(&h, &a, "first", Delivery::Steered);
    let second = accepted(&h, &b, "second", Delivery::Steered);
    let mut altered = second.clone();
    altered.delivery = Delivery::Started;
    assert!(h.block(h.journal.turn(RUN.into(), altered)).is_err());
    let mut read = operation(&[], 2, "read", WorkflowOperationKind::GetTurn);
    read.data = BTreeMap::from([
        ("receipt".into(), json!(first)),
        ("wait".into(), json!(false)),
    ]);
    h.commit(vec![read.clone()]);
    assert!(
        h.block(h.journal.record_get_turn(RUN.into(), read.id.clone()))
            .unwrap()
    );
    let running = result(&first, Status::Running);
    let saved = h
        .block(h.journal.save_turn(
            RUN.into(),
            second.clone(),
            result(&second, Status::Completed),
            Some(capture("chat-a")),
        ))
        .unwrap();
    assert!(matches!(&saved,Turn::Chat{checkpoint:Some(_),text:Some(t),..} if t.is_empty()));
    h.close();
    let h = Harness::open(workspace.path());
    assert_eq!(
        h.block(h.journal.turn(RUN.into(), first)).unwrap(),
        Some(saved)
    );
    assert!(
        h.block(h.journal.pending_turns(RUN.into()))
            .unwrap()
            .is_empty()
    );
    let event = h
        .block(h.journal.operation(RUN.into(), read.id))
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    assert!(matches!(event.event,JournalEventKind::Succeeded{result,..} if result==json!(running)));
    h.close();
}

#[test]
fn restart_marks_unobserved_receipt_unknown_until_exact_evidence_arrives() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(1);
    let a = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
    h.commit(vec![a.clone()]);
    let r = accepted(&h, &a, "a", Delivery::Started);
    h.close();
    let h = Harness::open(workspace.path());
    assert_eq!(
        h.block(h.journal.turn(RUN.into(), r.clone()))
            .unwrap()
            .unwrap()
            .status(),
        Status::Unknown
    );
    let version = h.version();
    let failed = result(&r, Status::Failed);
    assert_eq!(
        h.block(
            h.journal
                .save_turn(RUN.into(), r.clone(), failed.clone(), None)
        )
        .unwrap(),
        failed
    );
    assert_eq!(h.version(), version + 1);
    assert_eq!(
        h.block(
            h.journal
                .save_turn(RUN.into(), r.clone(), result(&r, Status::Completed), None)
        )
        .unwrap(),
        failed
    );
    assert_eq!(h.version(), version + 1);
    h.close();
}

#[test]
fn late_approval_is_bound_to_the_displayed_settings() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(1);
    let a = operation(&[], 0, "write", WorkflowOperationKind::Agent);
    h.commit(vec![a.clone()]);
    let settings = WorkflowSettings {
        executor_id: Some("remote-a".into()),
        ..Default::default()
    };
    h.block(
        h.journal
            .request_bypass(RUN.into(), a.id.clone(), settings.clone()),
    )
    .unwrap();
    let decide = |s| {
        h.block(h.journal.decide(DecideRequest {
            selections: Vec::new(),
            receipt: receipt("approve"),
            operation_id: a.id.clone(),
            run_id: RUN.into(),
            approve_bypass: true,
            bypass_settings: Some(s),
            choice_id: String::new(),
            fields: BTreeMap::new(),
        }))
    };
    assert!(decide(WorkflowSettings::default()).is_err());
    decide(settings.clone()).unwrap();
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert_eq!(detail.approved_scopes, vec![settings]);
    assert!(detail.pending_bypass.is_empty());
    h.close();
}

#[test]
fn dynamic_targets_do_not_retain_an_empty_executor() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    let mut launch = snapshot(1);
    launch.target = WorkflowTarget::default();
    h.start_with(launch);
    assert!(!h.journal.references_executor(""));
    h.close();
}

#[test]
fn blocking_evidence_and_settlement_share_one_commit_across_restart() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(1);
    let a = operation(&[], 0, "write", WorkflowOperationKind::Agent);
    h.commit(vec![a.clone()]);
    let r = accepted(&h, &a, "a", Delivery::Started);
    let before = h.journal.revision();
    let saved = h
        .block(
            h.journal
                .save_turn(RUN.into(), r.clone(), result(&r, Status::Completed), None),
        )
        .unwrap();
    assert_eq!(h.journal.revision(), before + 1);
    assert_eq!(h.status(&a.id), WorkflowOperationStatus::Completed);
    h.close();
    let h = Harness::open(workspace.path());
    assert!(h.opened.recovered.is_empty());
    let op = h
        .block(h.journal.operation(RUN.into(), a.id))
        .unwrap()
        .unwrap();
    assert_eq!(op.record.status, WorkflowOperationStatus::Completed);
    assert!(
        matches!(op.result.unwrap().event,JournalEventKind::Succeeded{result,..} if result==json!(saved))
    );
    h.close();
}

#[test]
fn retry_requires_a_failed_new_turn_and_keeps_the_previous_receipt() {
    for delivery in [Delivery::Started, Delivery::Steered] {
        let workspace = tempfile::tempdir().unwrap();
        let h = Harness::open(workspace.path());
        h.start(2);
        let mut a = operation(&[], 0, "write", WorkflowOperationKind::ResumeAgent);
        a.data.insert("blocking".into(), json!(true));
        h.commit(vec![a.clone()]);
        let r = accepted(&h, &a, "a", delivery);
        h.block(
            h.journal
                .save_turn(RUN.into(), r.clone(), result(&r, Status::Failed), None),
        )
        .unwrap();
        let attempt = linked(&h, &a).attempts.remove(0);
        assert_eq!(attempt.can_retry, delivery == Delivery::Started);
        let retry = h.block(h.journal.retry(RetryRequest {
            receipt: receipt("retry"),
            run_id: RUN.into(),
            operation_id: a.id.clone(),
            attempt: 1,
        }));
        if delivery == Delivery::Steered {
            assert_eq!(kind(retry), WorkflowStoreErrorKind::Conflict);
        } else {
            assert_eq!(retry.unwrap().result.next_attempt, 2);
            assert!(
                matches!(h.claim(&a.id,"new"),ClaimOutcome::Claimed{attempt} if attempt.number==2)
            );
            assert_eq!(
                h.block(h.journal.turn(RUN.into(), r.clone())).unwrap(),
                Some(result(&r, Status::Failed))
            );
        }
        h.close();
    }
}

#[test]
fn shared_steers_hold_each_subscriber_slot_until_one_definitive_outcome() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(129);
    let ops: Vec<_> = (0..129)
        .map(|n| operation(&[], n, "guide", WorkflowOperationKind::ResumeAgent))
        .collect();
    h.commit(ops.clone());
    for (index, op) in ops[..128].iter().enumerate() {
        accepted(&h, op, &format!("guide-{index}"), Delivery::Steered);
    }
    let pending = h.block(h.journal.pending_turns(RUN.into())).unwrap();
    assert_eq!(pending.len(), 128);
    let ClaimOutcome::Claimed { attempt } = h.claim(&ops[128].id, "extra") else {
        panic!("claim")
    };
    for status in [Status::Unknown, Status::Completed] {
        assert_eq!(
            kind(h.block(h.journal.reserve_turn(attempt.clone()))),
            WorkflowStoreErrorKind::LimitReached
        );
        let r = &pending[0];
        h.block(
            h.journal
                .save_turn(RUN.into(), r.clone(), result(r, status), None),
        )
        .unwrap();
    }
    h.block(h.journal.reserve_turn(attempt)).unwrap();
    assert!(
        h.block(h.journal.pending_turns(RUN.into()))
            .unwrap()
            .is_empty()
    );
    let last = &pending[127];
    assert_eq!(
        h.block(h.journal.turn(RUN.into(), last.clone())).unwrap(),
        Some(result(last, Status::Completed))
    );
    h.close();
}

#[test]
fn abandon_detaches_recovery_but_retains_only_the_started_cancellation_target() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(3);
    let start = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
    let steer = operation(&[], 1, "guide", WorkflowOperationKind::ResumeAgent);
    let other = agent(2, "other");
    h.commit(vec![start.clone(), steer.clone(), other.clone()]);
    let a = accepted(&h, &start, "a", Delivery::Started);
    accepted(&h, &steer, "b", Delivery::Steered);
    assert!(matches!(
        h.claim(&other.id, "other"),
        ClaimOutcome::Claimed { .. }
    ));
    h.settle(
        &other.id,
        1,
        AttemptOutcome::Unknown {
            reason: "unconfirmed".into(),
        },
    );
    let targets = || h.block(h.journal.cancellation_targets(RUN.into())).unwrap();
    assert!(targets().is_empty());
    h.abandon(&other.id, 1);
    assert!(
        h.block(h.journal.pending_turns(RUN.into()))
            .unwrap()
            .is_empty()
    );
    assert_eq!(targets(), vec![a.clone()]);
    assert!(
        h.block(h.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .outstanding
            .can_archive
    );
    h.block(
        h.journal
            .save_turn(RUN.into(), a.clone(), result(&a, Status::Interrupted), None),
    )
    .unwrap();
    assert!(targets().is_empty());
    h.close();
}

fn capture_resume(
    h: &Harness,
    attempt: &garcon_stores::workflows::records::AttemptRef,
) -> WorkflowSettings {
    let captured = WorkflowSettings {
        executor_id: Some(attempt.reservation.executor_id.clone()),
        model: Some("original".into()),
        api_provider_id: Some("provider-a".into()),
        ..Default::default()
    };
    h.block(h.journal.save_settings(attempt.clone(), captured.clone()))
        .unwrap();
    WorkflowSettings {
        provider_revision: Some(7),
        ..captured
    }
}

#[test]
fn preparing_a_turn_saves_settings_and_reserves_delivery_in_one_commit() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(2);
    let op = agent(0, "write");
    let resume = operation(&[], 1, "resume", WorkflowOperationKind::ResumeAgent);
    h.commit(vec![op.clone(), resume.clone()]);
    let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, "a") else {
        panic!("claim")
    };
    let settings = WorkflowSettings {
        executor_id: Some("remote-a".into()),
        project_path: Some("/real/new".into()),
        api_provider_id: Some("provider-b".into()),
        ..Default::default()
    };
    let before = h.journal.revision();
    h.block(
        h.journal
            .prepare_turn(attempt.clone(), settings.clone(), "/new".into()),
    )
    .unwrap();
    assert_eq!(h.journal.revision(), before + 1);
    assert_eq!(
        linked(&h, &op).attempts[0].resolved_settings.as_ref(),
        Some(&settings)
    );
    assert!(h.journal.references_api_provider("provider-b"));
    h.block(h.journal.confirm_turn(
        attempt,
        TurnReceipt {
            receipt_id: "request-a".into(),
            chat_id: "chat-a".into(),
            turn_id: "turn-a".into(),
            delivery: Delivery::Started,
            kind: WorkflowTurnKind::Chat,
        },
    ))
    .unwrap();

    let ClaimOutcome::Claimed { attempt } = h.claim(&resume.id, "b") else {
        panic!("claim")
    };
    let resolved = capture_resume(&h, &attempt);
    let before = h.journal.revision();
    h.block(h.journal.prepare_resume(attempt.clone(), resolved.clone()))
        .unwrap();
    assert_eq!(h.journal.revision(), before + 1);
    assert_eq!(
        linked(&h, &resume).attempts[0].resolved_settings.as_ref(),
        Some(&resolved)
    );
    assert_eq!(
        kind(h.block(h.journal.reserve_turn(attempt))),
        WorkflowStoreErrorKind::Conflict
    );
    h.close();
}

fn with_commit_failure(path: &std::path::Path) -> (Harness, Arc<AtomicBool>) {
    let fail = Arc::new(AtomicBool::new(false));
    let h = Harness::try_open(
        path,
        WorkflowStoreOptions {
            before_commit: Some(Box::new({
                let fail = fail.clone();
                move || {
                    if fail.load(Ordering::SeqCst) {
                        Err("synthetic disk failure".into())
                    } else {
                        Ok(())
                    }
                }
            })),
            ..WorkflowStoreOptions::default()
        },
        None,
    )
    .unwrap();
    (h, fail)
}

#[test]
fn failed_confirmation_rolls_back_link_receipt_and_admission() {
    let workspace = tempfile::tempdir().unwrap();
    let (h, fail) = with_commit_failure(workspace.path());
    h.start(1);
    let op = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
    h.commit(vec![op.clone()]);
    let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, "a") else {
        panic!("claim")
    };
    h.block(h.journal.reserve_turn(attempt.clone())).unwrap();
    let r = TurnReceipt {
        receipt_id: attempt.reservation.request_id.clone(),
        chat_id: "chat-a".into(),
        turn_id: "turn-a".into(),
        delivery: Delivery::Started,
        kind: WorkflowTurnKind::Chat,
    };
    fail.store(true, Ordering::SeqCst);
    assert_eq!(
        kind(h.block(h.journal.confirm_turn(attempt, r))),
        WorkflowStoreErrorKind::Unavailable
    );
    h.close();
    let h = Harness::open(workspace.path());
    let attempt = linked(&h, &op).attempts.remove(0);
    assert!(!attempt.chat_confirmed);
    assert!(attempt.receipt.is_none());
    assert_eq!(attempt.status, AttemptStatus::Unknown);
    h.close();
}

#[test]
fn failed_read_commit_leaves_no_attempt_after_restart() {
    let workspace = tempfile::tempdir().unwrap();
    let (h, fail) = with_commit_failure(workspace.path());
    h.start(1);
    let op = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
    h.commit(vec![op.clone()]);
    let r = accepted(&h, &op, "a", Delivery::Started);
    h.block(
        h.journal
            .save_turn(RUN.into(), r.clone(), result(&r, Status::Completed), None),
    )
    .unwrap();
    let read = read_operation(1, &r, true);
    h.commit(vec![read.clone()]);
    fail.store(true, Ordering::SeqCst);
    assert_eq!(
        kind(h.block(h.journal.record_get_turn(RUN.into(), read.id.clone()))),
        WorkflowStoreErrorKind::Unavailable
    );
    h.close();
    let h = Harness::open(workspace.path());
    assert!(linked(&h, &read).attempts.is_empty());
    assert_eq!(h.status(&read.id), WorkflowOperationStatus::Pending);
    assert!(
        h.block(h.journal.record_get_turn(RUN.into(), read.id.clone()))
            .unwrap()
    );
    assert_eq!(h.status(&read.id), WorkflowOperationStatus::Completed);
    h.close();
}

#[test]
fn failed_turn_preparation_commit_rolls_back_settings_and_references() {
    let workspace = tempfile::tempdir().unwrap();
    let (h, fail) = with_commit_failure(workspace.path());
    h.start(1);
    let op = agent(0, "write");
    h.commit(vec![op.clone()]);
    let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, "a") else {
        panic!("claim")
    };
    fail.store(true, Ordering::SeqCst);
    let prepared = h.block(h.journal.prepare_turn(
        attempt,
        WorkflowSettings {
            executor_id: Some("remote-a".into()),
            api_provider_id: Some("provider-b".into()),
            ..Default::default()
        },
        "/new".into(),
    ));
    assert_eq!(kind(prepared), WorkflowStoreErrorKind::Unavailable);
    assert!(!h.journal.is_available());
    h.close();
    let h = Harness::open(workspace.path());
    assert!(linked(&h, &op).attempts[0].resolved_settings.is_none());
    assert!(!h.journal.references_api_provider("provider-b"));
    h.close();
}

#[test]
fn observation_capacity_is_reserved_before_delivery() {
    use garcon_contract::workflows::WorkflowProjectSpec;
    use garcon_stores::workflows::{limits::MAX_RUN_TURN_OBSERVATIONS, records::SelectionBinding};
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    let count = MAX_RUN_TURN_OBSERVATIONS as u32;
    let spec = WorkflowProjectSpec {
        executor_id: "remote-a".into(),
        project_path: "/link/new".into(),
    };
    let mut launch = snapshot(count + 2);
    launch.targets.selections = vec![SelectionBinding::Project {
        spec: spec.clone(),
        canonical_path: None,
    }];
    h.start_with(launch);
    let mut operations: Vec<_> = (0..=count)
        .map(|n| operation(&[], n, "write", WorkflowOperationKind::StartAgent))
        .collect();
    let resume = operation(&[], count + 1, "resume", WorkflowOperationKind::ResumeAgent);
    operations.push(resume.clone());
    h.commit(operations.clone());
    for (index, op) in operations[..MAX_RUN_TURN_OBSERVATIONS].iter().enumerate() {
        let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, &format!("submission-{index}"))
        else {
            panic!("claim")
        };
        h.block(h.journal.reserve_turn(attempt)).unwrap();
    }
    let op = &operations[MAX_RUN_TURN_OBSERVATIONS];
    let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, "extra") else {
        panic!("claim")
    };
    assert_eq!(
        kind(h.block(h.journal.reserve_turn(attempt.clone()))),
        WorkflowStoreErrorKind::LimitReached
    );
    let settings = WorkflowSettings {
        executor_id: Some(spec.executor_id.clone()),
        project_path: Some("/real/new".into()),
        api_provider_id: Some("provider-b".into()),
        ..Default::default()
    };
    let before = h.journal.revision();
    let prepared = h.block(h.journal.prepare_turn(
        attempt,
        settings.clone(),
        spec.project_path.clone(),
    ));
    assert_eq!(kind(prepared), WorkflowStoreErrorKind::LimitReached);
    assert_eq!(h.journal.revision(), before + 1);
    assert!(h.journal.references_api_provider("provider-b"));

    let ClaimOutcome::Claimed { attempt } = h.claim(&resume.id, "resume") else {
        panic!("claim")
    };
    let resolved = capture_resume(&h, &attempt);
    let before = h.journal.revision();
    assert_eq!(
        kind(h.block(h.journal.prepare_resume(attempt, resolved.clone()))),
        WorkflowStoreErrorKind::LimitReached
    );
    assert_eq!(h.journal.revision(), before + 1);
    h.close();
    let h = Harness::open(workspace.path());
    assert_eq!(
        linked(&h, &resume).attempts[0].resolved_settings.as_ref(),
        Some(&resolved)
    );
    assert_eq!(
        linked(&h, op).attempts[0].resolved_settings.as_ref(),
        Some(&settings)
    );
    assert!(h.journal.references_api_provider("provider-b"));
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert!(
        detail
            .snapshot
            .targets
            .selections
            .contains(&SelectionBinding::Project {
                spec,
                canonical_path: settings.project_path,
            })
    );
    h.close();
}

#[test]
fn approval_clears_identical_pending_scopes_and_covers_late_requests_only_in_that_scope() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(4);
    let ops: Vec<_> = (0..4)
        .map(|n| operation(&[], n, "write", WorkflowOperationKind::Agent))
        .collect();
    h.commit(ops.clone());
    let scope = WorkflowSettings {
        executor_id: Some("remote-a".into()),
        agent_id: Some("agent-a".into()),
        project_path: Some("/project".into()),
        provider_revision: Some(1),
        ..Default::default()
    };
    let changed = WorkflowSettings {
        provider_revision: Some(2),
        ..scope.clone()
    };
    let request = |index: usize, settings: &WorkflowSettings| {
        h.block(
            h.journal
                .request_bypass(RUN.into(), ops[index].id.clone(), settings.clone()),
        )
        .unwrap()
    };
    let detail = || h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    request(0, &scope);
    request(1, &scope);
    request(1, &scope);
    request(2, &changed);
    assert_eq!(detail().pending_bypass.len(), 3);
    let approve = |index: usize| {
        h.block(h.journal.decide(DecideRequest {
            selections: Vec::new(),
            receipt: receipt(&format!("approve-{index}")),
            operation_id: ops[index].id.clone(),
            run_id: RUN.into(),
            approve_bypass: true,
            bypass_settings: Some(scope.clone()),
            choice_id: String::new(),
            fields: BTreeMap::new(),
        }))
    };
    approve(1).unwrap();
    assert_eq!(kind(approve(0)), WorkflowStoreErrorKind::Conflict);
    request(3, &scope);
    let after = detail();
    assert_eq!(after.approved_scopes, vec![scope]);
    assert_eq!(
        after.pending_bypass,
        BTreeMap::from([(ops[2].id.clone(), changed)])
    );
    assert_eq!(after.summary.attention.awaiting_decision, 1);
    assert!(matches!(
        h.claim(&ops[0].id, "a"),
        ClaimOutcome::Claimed { .. }
    ));
    assert!(matches!(
        h.claim(&ops[3].id, "b"),
        ClaimOutcome::Claimed { .. }
    ));
    h.close();
}

#[test]
fn bypass_approval_covers_narrower_requests_before_and_after_the_grant() {
    use garcon_contract::{chat_modes::PermissionMode, script_permissions::ScriptLimit};

    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(5);
    let ops: Vec<_> = (0..5)
        .map(|n| operation(&[], n, "write", WorkflowOperationKind::Agent))
        .collect();
    h.commit(ops.clone());
    let scope = WorkflowSettings {
        executor_id: Some("remote-a".into()),
        agent_id: Some("agent-a".into()),
        project_path: Some("/project".into()),
        model: Some("model-a".into()),
        permission_mode: Some(PermissionMode::BypassPermissions),
        script_permissions: Some(
            serde_json::from_value(json!({"rules":{"write_tickets":"deny"}})).unwrap(),
        ),
        ..Default::default()
    };
    let narrower = WorkflowSettings {
        script_permissions: Some(ScriptLimit::Preset(
            garcon_contract::script_permissions::ScriptPreset::Off,
        )),
        ..scope.clone()
    };
    let broader = WorkflowSettings {
        script_permissions: Some(ScriptLimit::Preset(
            garcon_contract::script_permissions::ScriptPreset::Privileged,
        )),
        ..scope.clone()
    };
    let elsewhere = WorkflowSettings {
        project_path: Some("/other".into()),
        ..narrower.clone()
    };
    let request = |index: usize, settings: &WorkflowSettings| {
        h.block(
            h.journal
                .request_bypass(RUN.into(), ops[index].id.clone(), settings.clone()),
        )
        .unwrap()
    };
    let approve = |index: usize, settings: &WorkflowSettings| {
        h.block(h.journal.decide(DecideRequest {
            selections: Vec::new(),
            receipt: receipt(&format!("approve-{index}")),
            operation_id: ops[index].id.clone(),
            run_id: RUN.into(),
            approve_bypass: true,
            bypass_settings: Some(settings.clone()),
            choice_id: String::new(),
            fields: BTreeMap::new(),
        }))
    };
    let detail = || h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    request(0, &scope);
    request(1, &narrower);
    request(2, &broader);
    request(3, &elsewhere);
    assert_eq!(
        kind(approve(0, &narrower)),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(detail().summary.attention.awaiting_decision, 4);
    approve(0, &scope).unwrap();
    assert_eq!(detail().summary.attention.awaiting_decision, 2);
    request(4, &narrower);
    for index in [1, 4] {
        assert_eq!(
            kind(approve(index, &narrower)),
            WorkflowStoreErrorKind::Conflict
        );
    }
    let after = detail();
    assert_eq!(after.approved_scopes, vec![scope]);
    assert_eq!(
        after.pending_bypass,
        BTreeMap::from([(ops[2].id.clone(), broader), (ops[3].id.clone(), elsewhere)])
    );
    assert_eq!(after.summary.attention.awaiting_decision, 2);
    assert!(matches!(
        h.claim(&ops[1].id, "earlier"),
        ClaimOutcome::Claimed { .. }
    ));
    assert!(matches!(
        h.claim(&ops[4].id, "later"),
        ClaimOutcome::Claimed { .. }
    ));
    h.close();
}

#[test]
fn decision_pins_selection_references_once_and_conflicts_roll_back() {
    use garcon_contract::workflows::{WorkflowModelSpec, WorkflowProjectSpec};
    use garcon_stores::workflows::records::SelectionBinding;
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    let mut launch = snapshot(1);
    let project = WorkflowProjectSpec {
        executor_id: "project-host".into(),
        project_path: "/selected".into(),
    };
    let model = WorkflowModelSpec {
        executor_id: "model-host".into(),
        agent_id: "example".into(),
        model: "model".into(),
        api_provider_id: Some("provider-b".into()),
        model_endpoint_id: None,
        thinking_mode: None,
    };
    let path = SelectionBinding::Project {
        spec: project.clone(),
        canonical_path: Some("/pinned".into()),
    };
    launch.targets.selections = vec![path.clone()];
    launch.program.actions[0].choices.push(WorkflowChoice {
        id: "target".into(),
        fields: BTreeMap::from([
            ("model".into(), WorkflowFieldType::Model),
            ("project".into(), WorkflowFieldType::Project),
        ]),
    });
    h.start_with(launch);
    let op = operation(&[], 0, "review", WorkflowOperationKind::UserDecision);
    h.commit(vec![op.clone()]);
    let selected = SelectionBinding::Model {
        spec: model.clone(),
        provider_revision: Some(7),
    };
    let decide = |binding| {
        h.block(h.journal.decide(DecideRequest {
            receipt: receipt("destination"),
            run_id: RUN.into(),
            operation_id: op.id.clone(),
            choice_id: "target".into(),
            fields: BTreeMap::from([
                ("model".into(), json!(model)),
                ("project".into(), json!(project)),
            ]),
            approve_bypass: false,
            bypass_settings: None,
            selections: vec![selected.clone(), binding],
        }))
    };
    assert_eq!(
        kind(decide(SelectionBinding::Project {
            spec: project.clone(),
            canonical_path: Some("/moved".into())
        })),
        WorkflowStoreErrorKind::Conflict
    );
    assert!(!h.journal.references_api_provider("provider-b"));
    assert_eq!(h.status(&op.id), WorkflowOperationStatus::Pending);
    decide(path.clone()).unwrap();
    decide(path.clone()).unwrap();
    h.close();
    let h = Harness::open(workspace.path());
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert_eq!(detail.snapshot.targets.selections, vec![path, selected]);
    assert!(h.journal.references_executor("project-host"));
    assert!(h.journal.references_executor("model-host"));
    assert!(h.journal.references_api_provider("provider-b"));
    h.close();
}

#[test]
fn prospective_project_is_pinned_when_first_selected_for_dispatch() {
    use garcon_contract::workflows::WorkflowProjectSpec;
    use garcon_stores::workflows::records::SelectionBinding;
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    let mut launch = snapshot(2);
    let spec = WorkflowProjectSpec {
        executor_id: "remote-a".into(),
        project_path: "/link/new/".into(),
    };
    let original = SelectionBinding::Project {
        spec: spec.clone(),
        canonical_path: None,
    };
    launch.targets.selections = vec![original.clone()];
    h.start_with(launch);
    let first = operation(&[], 0, "write", WorkflowOperationKind::Agent);
    let second = operation(&[], 1, "write", WorkflowOperationKind::Agent);
    h.commit(vec![first.clone(), second.clone()]);
    let ClaimOutcome::Claimed { attempt: first } = h.claim(&first.id, "a") else {
        panic!("claim")
    };
    let ClaimOutcome::Claimed { attempt: second } = h.claim(&second.id, "b") else {
        panic!("claim")
    };
    let bind = |attempt, path: &str| {
        h.block(h.journal.save_launch_settings(
            attempt,
            WorkflowSettings {
                executor_id: Some(spec.executor_id.clone()),
                project_path: Some(path.into()),
                ..Default::default()
            },
            spec.project_path.clone(),
        ))
    };
    bind(first, "/real/new").unwrap();
    assert_eq!(
        kind(bind(second.clone(), "/redirected/new")),
        WorkflowStoreErrorKind::Conflict
    );
    bind(second, "/real/new").unwrap();
    h.close();
    let h = Harness::open(workspace.path());
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert_eq!(
        detail.snapshot.targets.selections,
        vec![
            original,
            SelectionBinding::Project {
                spec,
                canonical_path: Some("/real/new".into())
            }
        ]
    );
    h.close();
}

#[test]
fn old_script_settings_keep_their_level_in_attempt_settings() {
    use garcon_contract::script_permissions::ScriptLimit;

    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(2);
    let op = agent(0, "write");
    h.commit(vec![op.clone()]);
    let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, "a") else {
        panic!("claim")
    };
    h.block(h.journal.confirm_link(ConfirmLinkRequest {
        run_id: RUN.into(),
        operation_id: op.id.clone(),
        attempt: attempt.number,
        chat_id: "chat-a".into(),
    }))
    .unwrap();
    let restriction: ScriptLimit =
        serde_json::from_value(json!({"rules":{"read_chats":"deny"}})).unwrap();
    let settings = WorkflowSettings {
        executor_id: Some("remote-a".into()),
        script_permissions: Some(restriction.clone()),
        ..Default::default()
    };
    h.block(
        h.journal
            .save_launch_settings(attempt, settings.clone(), "/project".into()),
    )
    .unwrap();
    h.close();
    let journal = workspace
        .path()
        .join("workflow-runs")
        .join(RUN)
        .join("journal.sqlite");
    let db = rusqlite::Connection::open(journal).unwrap();
    db.execute(
        "UPDATE workflow_attempts
         SET settings_json = json_set(settings_json, '$.scriptPermissions',
         json('{\"mode\":\"custom\",\"rules\":{\"read_chat\":\"deny\"}}'))",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE execution_state SET snapshot_json = json_set(snapshot_json,
         '$.program.actions[0].settings.scriptPermissions', json('{\"mode\":\"off\"}'),
         '$.inputs.scriptPermissions', json('{\"mode\":\"custom\"}'))",
        [],
    )
    .unwrap();
    drop(db);
    let reopened = Harness::open(workspace.path());
    let attempts = reopened
        .block(reopened.journal.attempts(RUN.into(), None))
        .unwrap();
    let saved = attempts.items[0].resolved_settings.as_ref().unwrap();
    assert_eq!(saved.script_permissions, None);
    assert_eq!(saved.executor_id, settings.executor_id);
    let run = reopened
        .block(reopened.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert!(
        run.snapshot.program.actions[0]
            .settings
            .script_permissions
            .as_ref()
            .unwrap()
            .is_off()
    );
    assert_eq!(
        run.snapshot.inputs["scriptPermissions"],
        json!({"mode":"custom"})
    );
    reopened.close();
}

#[test]
fn selection_limit_rejects_new_binding_without_accepting_the_decision() {
    use garcon_contract::workflows::WorkflowProjectSpec;
    use garcon_stores::workflows::{limits::MAX_SELECTIONS, records::SelectionBinding};
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    let mut launch = snapshot(1);
    let project = |i| WorkflowProjectSpec {
        executor_id: "remote-a".into(),
        project_path: format!("/project/{i}"),
    };
    let binding = |i| SelectionBinding::Project {
        spec: project(i),
        canonical_path: Some(project(i).project_path),
    };
    launch.targets.selections = (0..MAX_SELECTIONS).map(binding).collect();
    launch.program.actions[0].choices.push(WorkflowChoice {
        id: "target".into(),
        fields: BTreeMap::from([("project".into(), WorkflowFieldType::Project)]),
    });
    h.start_with(launch);
    let op = operation(&[], 0, "review", WorkflowOperationKind::UserDecision);
    h.commit(vec![op.clone()]);
    let decide = |i| {
        h.block(h.journal.decide(DecideRequest {
            receipt: receipt("bound"),
            run_id: RUN.into(),
            operation_id: op.id.clone(),
            choice_id: "target".into(),
            fields: BTreeMap::from([("project".into(), json!(project(i)))]),
            approve_bypass: false,
            bypass_settings: None,
            selections: vec![binding(i)],
        }))
    };
    assert_eq!(
        kind(decide(MAX_SELECTIONS)),
        WorkflowStoreErrorKind::LimitReached
    );
    assert_eq!(h.status(&op.id), WorkflowOperationStatus::Pending);
    decide(0).unwrap();
    h.close();
}

fn linked(h: &Harness, op: &NewOperation) -> garcon_stores::workflows::records::LinkedOperation {
    h.block(h.journal.operation(RUN.into(), op.id.clone()))
        .unwrap()
        .unwrap()
}

fn read_operation(sequence: u32, r: &TurnReceipt, check: bool) -> NewOperation {
    let mut op = operation(&[], sequence, "read", WorkflowOperationKind::GetTurn);
    op.data = BTreeMap::from([
        ("receipt".into(), json!(r)),
        ("wait".into(), json!(true)),
        ("check".into(), json!(check)),
    ]);
    op
}

#[test]
fn checked_reads_reconcile_shared_late_evidence_without_rewriting_unchecked_snapshots() {
    for terminal in [Status::Completed, Status::Failed] {
        let workspace = tempfile::tempdir().unwrap();
        let h = Harness::open(workspace.path());
        h.start(2);
        let start = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
        let steer = operation(&[], 1, "guide", WorkflowOperationKind::ResumeAgent);
        h.commit(vec![start.clone(), steer.clone()]);
        let a = accepted(&h, &start, "a", Delivery::Started);
        let b = accepted(&h, &steer, "b", Delivery::Steered);
        let unknown = result(&a, Status::Unknown);
        h.block(
            h.journal
                .save_turn(RUN.into(), a.clone(), unknown.clone(), None),
        )
        .unwrap();
        let admission = linked(&h, &start).attempts.remove(0);
        assert!(admission.outstanding_unknown && admission.can_abandon && !admission.can_retry);
        let unchecked = read_operation(2, &a, false);
        let checked = read_operation(3, &b, true);
        h.commit(vec![unchecked.clone(), checked.clone()]);
        for op in [&unchecked, &checked] {
            assert!(
                h.block(h.journal.record_get_turn(RUN.into(), op.id.clone()))
                    .unwrap()
            );
        }
        let before = linked(&h, &unchecked).result;
        assert!(linked(&h, &checked).attempts[0].can_abandon);
        h.block(
            h.journal
                .save_turn(RUN.into(), a.clone(), result(&a, terminal), None),
        )
        .unwrap();
        h.close();
        let h = Harness::open(workspace.path());
        assert_eq!(linked(&h, &unchecked).result, before);
        let record = linked(&h, &checked);
        let attempt = &record.attempts[0];
        assert!(!attempt.can_retry && !attempt.outstanding_unknown);
        assert!(!linked(&h, &start).attempts[0].can_abandon);
        let outstanding = h
            .block(h.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .outstanding;
        assert_eq!(outstanding.unknown_attempts, 0);
        assert_eq!(outstanding.can_abandon, attempt.can_abandon);
        let observed = record.result.unwrap().event;
        if terminal == Status::Completed {
            assert!(!attempt.can_abandon);
            assert!(
                matches!(observed,JournalEventKind::Succeeded{result:ref saved,reconciled:true,..} if saved==&json!(result(&b,terminal)))
            );
        } else {
            assert!(
                matches!(observed,JournalEventKind::Failed{turn:Some(ref turn),reconciled:true,..} if turn==&result(&b,terminal))
            );
            assert!(attempt.can_abandon);
            assert_eq!(
                kind(h.block(h.journal.retry(RetryRequest {
                    run_id: RUN.into(),
                    operation_id: checked.id.clone(),
                    attempt: 1,
                    receipt: receipt("retry-read")
                }))),
                WorkflowStoreErrorKind::Conflict
            );
            h.abandon(&checked.id, 1);
            assert!(!linked(&h, &checked).attempts[0].can_abandon);
        }
        h.close();
    }
}

#[test]
fn stop_waits_for_started_receipt_evidence_before_allowing_archive() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(1);
    let op = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
    h.commit(vec![op.clone()]);
    let r = accepted(&h, &op, "a", Delivery::Started);
    h.block(h.journal.stop(StopRequest {
        receipt: receipt("stop"),
        run_id: RUN.into(),
    }))
    .unwrap();
    assert_eq!(
        h.block(h.journal.cancellation_targets(RUN.into())).unwrap(),
        vec![r.clone()]
    );
    let outstanding = || {
        h.block(h.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .outstanding
    };
    assert!(!outstanding().can_archive);
    let unresolved = || {
        h.block(h.journal.sidebar_summaries(&CancellationToken::new()))
            .unwrap()
            .runs
            .into_iter()
            .find(|run| run.run_id == RUN)
            .unwrap()
            .has_unresolved_attempts
    };
    let delete = || {
        h.block(
            h.journal
                .begin_deletion(receipt("delete"), RUN.into(), None),
        )
    };
    let revision = h.journal.revision();
    assert_eq!(kind(delete()), WorkflowStoreErrorKind::Conflict);
    assert_eq!(h.journal.revision(), revision);
    assert!(h.block(h.journal.pending_deletions()).unwrap().is_empty());
    assert!(unresolved());
    assert_eq!(linked(&h, &op).attempts[0].receipt.as_ref(), Some(&r));
    assert_eq!(
        h.block(h.journal.cancellation_targets(RUN.into())).unwrap(),
        vec![r.clone()]
    );
    let interrupted = result(&r, Status::Interrupted);
    h.block(
        h.journal
            .save_turn(RUN.into(), r, interrupted.clone(), None),
    )
    .unwrap();
    assert_eq!(linked(&h, &op).attempts[0].turn, Some(interrupted));
    assert_eq!(outstanding().unknown_attempts, 0);
    assert!(outstanding().can_archive);
    assert!(!unresolved());
    h.block(h.journal.archive(ArchiveRequest {
        receipt: receipt("archive"),
        run_id: RUN.into(),
    }))
    .unwrap();
    delete().unwrap();
    h.block(h.journal.finish_deletion(receipt("delete")))
        .unwrap();
    assert!(h.block(h.journal.run(RUN.into())).unwrap().is_none());
    h.close();
}

#[test]
fn terminal_unread_turns_do_not_become_unknown_on_restart() {
    for uncertain in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        let h = Harness::open(workspace.path());
        h.start(1);
        let op = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
        h.commit(vec![op.clone()]);
        let r = accepted(&h, &op, "a", Delivery::Started);
        if uncertain {
            h.block(
                h.journal
                    .save_turn(RUN.into(), r.clone(), result(&r, Status::Unknown), None),
            )
            .unwrap();
        }
        h.commit_with(JournalCommit {
            expected_version: h.version(),
            operations: vec![],
            subscriptions: vec![],
            deliveries: vec![],
            terminal: Some(RunTerminal::Completed { result: json!({}) }),
        });
        assert!(
            h.block(h.journal.pending_turns(RUN.into()))
                .unwrap()
                .is_empty()
        );
        h.close();
        let h = Harness::open(workspace.path());
        assert!(h.opened.recovered.is_empty());
        let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
        assert_eq!(detail.outstanding.can_archive, !uncertain);
        assert_eq!(detail.outstanding.unknown_attempts, u32::from(uncertain));
        assert_eq!(detail.outstanding.can_abandon, uncertain);
        assert_eq!(
            h.block(h.journal.turn(RUN.into(), r.clone())).unwrap(),
            uncertain.then(|| result(&r, Status::Unknown))
        );
        h.close();
    }
}

#[test]
fn stopped_passive_wait_detaches_on_either_side_of_acknowledgment() {
    for late in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        let h = Harness::open(workspace.path());
        h.start(1);
        let mut op = operation(&[], 0, "guide", WorkflowOperationKind::ResumeAgent);
        op.data.insert("blocking".into(), json!(true));
        h.commit(vec![op.clone()]);
        let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, "a") else {
            panic!("claim")
        };
        h.block(h.journal.reserve_turn(attempt.clone())).unwrap();
        let r = TurnReceipt {
            receipt_id: attempt.reservation.request_id.clone(),
            chat_id: "chat-a".into(),
            turn_id: "active".into(),
            kind: WorkflowTurnKind::Chat,
            delivery: Delivery::Steered,
        };
        let stop = || {
            h.block(h.journal.stop(StopRequest {
                receipt: receipt("stop"),
                run_id: RUN.into(),
            }))
            .unwrap()
        };
        if late {
            stop();
        }
        h.block(h.journal.confirm_turn(attempt, r.clone())).unwrap();
        if !late {
            assert!(stop().result.claimed.is_empty());
        }
        assert!(
            h.block(h.journal.pending_turns(RUN.into()))
                .unwrap()
                .is_empty()
        );
        h.close();
        let h = Harness::open(workspace.path());
        let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
        assert_eq!(detail.outstanding.claimed_attempts, 0);
        assert_eq!(detail.outstanding.unknown_attempts, 0);
        assert!(detail.outstanding.can_archive);
        assert_eq!(h.status(&op.id), WorkflowOperationStatus::Stopped);
        assert_eq!(h.block(h.journal.turn(RUN.into(), r)).unwrap(), None);
        h.close();
    }
}

#[test]
fn restart_keeps_unanswered_stop_unresolved_until_exact_interruption_or_abandonment() {
    for abandon in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        let h = Harness::open(workspace.path());
        h.start(1);
        let op = operation(&[], 0, "write", WorkflowOperationKind::StartAgent);
        h.commit(vec![op.clone()]);
        let r = accepted(&h, &op, "a", Delivery::Started);
        h.block(h.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
        assert_eq!(
            h.block(h.journal.pending_turns(RUN.into())).unwrap(),
            vec![r.clone()]
        );
        h.close();

        let h = Harness::open(workspace.path());
        let outstanding = || {
            h.block(h.journal.run(RUN.into()))
                .unwrap()
                .unwrap()
                .outstanding
        };
        assert_eq!(outstanding().unknown_attempts, 1);
        assert!(!outstanding().can_archive);
        assert!(outstanding().can_abandon);
        let attempt = linked(&h, &op).attempts.remove(0);
        assert_eq!(attempt.status, AttemptStatus::Succeeded);
        assert!(attempt.can_abandon && attempt.outstanding_unknown && !attempt.can_retry);
        assert_eq!(attempt.turn.unwrap().status(), Status::Unknown);
        let archive = || {
            h.block(h.journal.archive(ArchiveRequest {
                receipt: receipt("archive"),
                run_id: RUN.into(),
            }))
        };
        assert_eq!(kind(archive()), WorkflowStoreErrorKind::Conflict);
        if abandon {
            h.abandon(&op.id, 1);
            assert_eq!(outstanding().unknown_attempts, 1);
        } else {
            let mut wrong = result(&r, Status::Interrupted);
            if let Turn::Chat { turn_id, .. } = &mut wrong {
                *turn_id = "replacement".into();
            }
            assert!(
                h.block(h.journal.save_turn(RUN.into(), r.clone(), wrong, None))
                    .is_err()
            );
            assert!(!outstanding().can_archive);
            let interrupted = result(&r, Status::Interrupted);
            h.block(
                h.journal
                    .save_turn(RUN.into(), r, interrupted.clone(), None),
            )
            .unwrap();
            assert_eq!(linked(&h, &op).attempts[0].turn, Some(interrupted));
            assert_eq!(outstanding().unknown_attempts, 0);
        }
        assert!(outstanding().can_archive);
        archive().unwrap();
        if abandon {
            let deletion = h.block(
                h.journal
                    .begin_deletion(receipt("delete"), RUN.into(), None),
            );
            assert_eq!(kind(deletion), WorkflowStoreErrorKind::Conflict);
            assert_eq!(outstanding().unknown_attempts, 1);
        }
        h.close();
    }
}

#[test]
fn only_unreserved_resume_can_complete_the_captured_provider_revision() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(2);
    let resume = operation(&[], 0, "resume", WorkflowOperationKind::ResumeAgent);
    let start = operation(&[], 1, "start", WorkflowOperationKind::StartAgent);
    h.commit(vec![resume.clone(), start.clone()]);
    let captured = WorkflowSettings {
        executor_id: Some("remote-a".into()),
        model: Some("original".into()),
        api_provider_id: Some("provider-a".into()),
        ..Default::default()
    };
    let resolved = WorkflowSettings {
        provider_revision: Some(7),
        ..captured.clone()
    };
    let ClaimOutcome::Claimed { attempt } = h.claim(&resume.id, "a") else {
        panic!("claim")
    };
    let save = |s| h.block(h.journal.save_settings(attempt.clone(), s));
    save(captured.clone()).unwrap();
    assert_eq!(
        kind(save(WorkflowSettings {
            model: Some("different".into()),
            ..resolved.clone()
        })),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        linked(&h, &resume).attempts[0].resolved_settings.as_ref(),
        Some(&captured)
    );
    save(resolved.clone()).unwrap();
    save(resolved.clone()).unwrap();
    assert_eq!(
        kind(save(captured.clone())),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        kind(save(WorkflowSettings {
            provider_revision: Some(8),
            ..resolved.clone()
        })),
        WorkflowStoreErrorKind::Conflict
    );
    h.block(h.journal.reserve_turn(attempt.clone())).unwrap();
    assert_eq!(
        kind(save(resolved.clone())),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        linked(&h, &resume).attempts[0].resolved_settings.as_ref(),
        Some(&resolved)
    );
    let ClaimOutcome::Claimed { attempt } = h.claim(&start.id, "b") else {
        panic!("claim")
    };
    h.block(h.journal.save_settings(attempt.clone(), captured))
        .unwrap();
    assert_eq!(
        kind(h.block(h.journal.save_settings(attempt, resolved))),
        WorkflowStoreErrorKind::Conflict
    );
    h.close();
}

#[test]
fn late_blocking_completion_survives_reopen() {
    reopen_after_late_evidence(Status::Completed);
}

#[test]
fn stopped_blocking_interruption_survives_reopen() {
    reopen_after_late_evidence(Status::Interrupted);
}

fn reopen_after_late_evidence(status: Status) {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(1);
    let op = agent(0, "write");
    h.commit(vec![op.clone()]);
    let r = accepted(&h, &op, "a", Delivery::Started);
    h.block(
        h.journal
            .save_turn(RUN.into(), r.clone(), result(&r, Status::Unknown), None),
    )
    .unwrap();
    assert_eq!(h.status(&op.id), WorkflowOperationStatus::Unknown);
    if status == Status::Interrupted {
        h.block(h.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    }
    let saved = result(&r, status);
    h.block(
        h.journal
            .save_turn(RUN.into(), r.clone(), saved.clone(), None),
    )
    .unwrap();
    h.close();
    let h = Harness::open(workspace.path());
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert_eq!(detail.outstanding.unknown_attempts, 0);
    let linked = linked(&h, &op);
    assert_eq!(linked.attempts.len(), 1);
    assert_eq!(linked.attempts[0].turn.as_ref(), Some(&saved));
    if status == Status::Interrupted {
        assert_eq!(detail.summary.status, RunStatus::Stopped);
        assert!(detail.outstanding.can_archive);
        assert_eq!(linked.record.status, WorkflowOperationStatus::Failed);
    } else {
        assert!(
            matches!(linked.result.unwrap().event,JournalEventKind::Succeeded{result,reconciled:true,..} if result==json!(saved))
        );
    }
    let before = h.journal.revision();
    h.block(h.journal.save_turn(RUN.into(), r, saved, None))
        .unwrap();
    assert_eq!(h.journal.revision(), before);
    h.close();
}

#[test]
fn blocking_steer_waits_for_its_observer_after_provisional_shared_evidence() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(2);
    let start = operation(&[], 0, "start", WorkflowOperationKind::StartAgent);
    let mut steer = operation(&[], 1, "guide", WorkflowOperationKind::ResumeAgent);
    steer.data.insert("blocking".into(), json!(true));
    steer.data.insert("check".into(), json!(false));
    h.commit(vec![start.clone(), steer.clone()]);
    let a = accepted(&h, &start, "a", Delivery::Started);
    h.block(
        h.journal
            .save_turn(RUN.into(), a.clone(), result(&a, Status::Unknown), None),
    )
    .unwrap();
    let b = accepted(&h, &steer, "guide", Delivery::Steered);
    assert_eq!(
        linked(&h, &steer).attempts[0].status,
        AttemptStatus::Claimed
    );
    let completed = result(&b, Status::Completed);
    h.block(h.journal.save_turn(RUN.into(), b, completed.clone(), None))
        .unwrap();
    assert!(
        matches!(linked(&h,&steer).result.unwrap().event, JournalEventKind::Succeeded{result,..} if result == json!(completed))
    );
    h.close();
}

#[test]
fn late_steer_confirmation_uses_shared_outcome() {
    for evidence_first in [true, false] {
        let workspace = tempfile::tempdir().unwrap();
        let h = Harness::open(workspace.path());
        h.start(2);
        let start = operation(&[], 0, "start", WorkflowOperationKind::StartAgent);
        let mut steer = operation(&[], 1, "guide", WorkflowOperationKind::ResumeAgent);
        steer.data.insert("blocking".into(), json!(true));
        steer.data.insert("check".into(), json!(false));
        h.commit(vec![start.clone(), steer.clone()]);
        let a = accepted(&h, &start, "a", Delivery::Started);
        let mut reservation = reservation("guide");
        reservation.chat_id = Some(a.chat_id.clone());
        let ClaimOutcome::Claimed { attempt } = h
            .block(h.journal.claim(ClaimRequest {
                run_id: RUN.into(),
                operation_id: steer.id.clone(),
                reservation,
            }))
            .unwrap()
        else {
            panic!("claim")
        };
        h.block(h.journal.reserve_turn(attempt.clone())).unwrap();
        h.settle(
            &steer.id,
            1,
            AttemptOutcome::Unknown {
                reason: "delivery uncertain".into(),
            },
        );
        let save = || {
            h.block(
                h.journal
                    .save_turn(RUN.into(), a.clone(), result(&a, Status::Failed), None),
            )
            .unwrap()
        };
        if evidence_first {
            save();
        }
        let b = TurnReceipt {
            receipt_id: attempt.reservation.request_id.clone(),
            delivery: Delivery::Steered,
            ..a.clone()
        };
        h.block(h.journal.confirm_turn(attempt, b.clone())).unwrap();
        if !evidence_first {
            save();
        }
        h.close();
        let h = Harness::open(workspace.path());
        let expected = result(&b, Status::Failed);
        assert!(
            matches!(linked(&h,&steer).result.unwrap().event,JournalEventKind::Succeeded{result,reconciled:true,..} if result==json!(expected))
        );
        assert!(
            matches!(linked(&h,&start).result.unwrap().event,JournalEventKind::Succeeded{result,..} if result==json!(a))
        );
        h.close();
    }
}

#[test]
fn waiting_read_remains_unclaimed_until_checked_failure() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(1);
    let op = operation(&[], 0, "start", WorkflowOperationKind::StartAgent);
    h.commit(vec![op.clone()]);
    let r = accepted(&h, &op, "a", Delivery::Started);
    let read = read_operation(1, &r, true);
    h.commit(vec![read.clone()]);
    let before = h.journal.revision();
    assert!(
        !h.block(h.journal.record_get_turn(RUN.into(), read.id.clone()))
            .unwrap()
    );
    assert_eq!(h.journal.revision(), before);
    assert!(linked(&h, &read).attempts.is_empty());
    h.block(
        h.journal
            .save_turn(RUN.into(), r.clone(), result(&r, Status::Failed), None),
    )
    .unwrap();
    assert!(
        h.block(h.journal.record_get_turn(RUN.into(), read.id.clone()))
            .unwrap()
    );
    assert_eq!(h.status(&read.id), WorkflowOperationStatus::Failed);
    h.close();
}

#[test]
fn restart_bounds_checked_reasons_and_retains_unchecked_errors() {
    use garcon_stores::workflows::limits::MAX_REASON_BYTES;
    for status in [Status::Failed, Status::Interrupted, Status::Unknown] {
        for check in [true, false] {
            let workspace = tempfile::tempdir().unwrap();
            let h = Harness::open(workspace.path());
            h.start(1);
            let mut op = agent(0, "write");
            op.data.insert("check".into(), json!(check));
            h.commit(vec![op.clone()]);
            let r = accepted(&h, &op, "a", Delivery::Started);
            let mut saved = result(&r, status);
            let Turn::Chat { error, .. } = &mut saved else {
                unreachable!()
            };
            *error = Some("é".repeat(MAX_REASON_BYTES / 2 + 1));
            h.block(h.journal.save_turn(RUN.into(), r, saved.clone(), None))
                .unwrap();
            h.close();
            let h = Harness::open(workspace.path());
            let op = linked(&h, &op);
            assert_eq!(op.attempts[0].turn.as_ref(), Some(&saved));
            if check {
                assert!(op.attempts[0].reason.as_ref().unwrap().len() <= MAX_REASON_BYTES);
                assert_eq!(
                    op.record.status,
                    if status == Status::Unknown {
                        WorkflowOperationStatus::Unknown
                    } else {
                        WorkflowOperationStatus::Failed
                    }
                );
            } else {
                assert!(
                    matches!(op.result.unwrap().event,JournalEventKind::Succeeded{result,..} if result==json!(saved))
                );
            }
            h.close();
        }
    }
}

#[test]
fn late_nonblocking_confirmation_survives_reopen() {
    for (kind, delivery) in [
        (WorkflowOperationKind::StartAgent, Delivery::Started),
        (WorkflowOperationKind::ResumeAgent, Delivery::Started),
        (WorkflowOperationKind::ResumeAgent, Delivery::Steered),
    ] {
        reopen_after_late_admission(kind, delivery, RunStatus::Active);
    }
}

#[test]
fn stopped_late_nonblocking_confirmation_preserves_fences() {
    for kind in [
        WorkflowOperationKind::StartAgent,
        WorkflowOperationKind::ResumeAgent,
    ] {
        reopen_after_late_admission(kind, Delivery::Started, RunStatus::Stopped);
    }
}

fn reopen_after_late_admission(kind: WorkflowOperationKind, delivery: Delivery, status: RunStatus) {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(1);
    let op = operation(&[], 0, "write", kind);
    h.commit(vec![op.clone()]);
    let ClaimOutcome::Claimed { attempt } = h.claim(&op.id, "a") else {
        panic!("claim")
    };
    h.block(h.journal.reserve_turn(attempt.clone())).unwrap();
    h.settle(
        &op.id,
        1,
        AttemptOutcome::Unknown {
            reason: "delivery uncertain".into(),
        },
    );
    if status == RunStatus::Stopped {
        h.block(h.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    }
    let r = TurnReceipt {
        receipt_id: attempt.reservation.request_id.clone(),
        chat_id: "chat-a".into(),
        turn_id: match delivery {
            Delivery::Started => attempt.reservation.turn_id.clone(),
            Delivery::Steered => "existing-turn".into(),
        },
        delivery,
        kind: WorkflowTurnKind::Chat,
    };
    h.block(h.journal.confirm_turn(attempt.clone(), r.clone()))
        .unwrap();
    let delete = |h: &Harness| {
        h.block(h.journal.begin_deletion(
            receipt("delete"),
            RUN.into(),
            Some(vec![r.chat_id.clone()]),
        ))
    };
    let assert_protected = |h: &Harness| {
        let before = h.journal.revision();
        assert_eq!(
            delete(h).unwrap_err().kind,
            WorkflowStoreErrorKind::Conflict
        );
        assert_eq!(h.journal.revision(), before);
        assert!(
            !h.block(h.journal.run(RUN.into()))
                .unwrap()
                .unwrap()
                .outstanding
                .can_archive
        );
        assert!(h.block(h.journal.pending_deletions()).unwrap().is_empty());
    };
    if status == RunStatus::Stopped {
        assert_protected(&h);
    }
    let replay = h.block(h.journal.events(RUN.into(), None)).unwrap();
    h.close();

    let h = Harness::open(workspace.path());
    assert!(h.opened.recovered.is_empty());
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert_eq!(detail.summary.status, status);
    assert_eq!(detail.summary.budget.launches_used, 1);
    if status == RunStatus::Stopped {
        assert_protected(&h);
        assert_eq!(detail.outstanding.unknown_attempts, 1);
    }
    let saved = linked(&h, &op);
    assert_eq!(saved.attempts.len(), 1);
    assert_eq!(saved.attempts[0].receipt.as_ref(), Some(&r));
    if status == RunStatus::Stopped && kind == WorkflowOperationKind::StartAgent {
        assert_eq!(saved.attempts[0].late_outcome, Some(success(&r)));
    } else {
        assert_eq!(saved.record.status, WorkflowOperationStatus::Completed);
        assert!(
            matches!(saved.result.unwrap().event, JournalEventKind::Succeeded { result, reconciled: true, .. } if result == json!(r))
        );
    }
    assert_eq!(replay.events.iter().filter(|event| matches!(&event.event, JournalEventKind::TurnConfirmed {receipt, ..} if receipt == &r)).count(), 1);
    h.block(h.journal.confirm_turn(attempt, r.clone())).unwrap();
    assert_eq!(h.block(h.journal.events(RUN.into(), None)).unwrap(), replay);
    let mut expected = replay;
    expected.version += 1;
    let interrupted = result(&r, Status::Interrupted);
    for _ in 0..2 {
        assert_eq!(
            h.block(
                h.journal
                    .save_turn(RUN.into(), r.clone(), interrupted.clone(), None)
            )
            .unwrap(),
            interrupted
        );
        assert_eq!(
            h.block(h.journal.events(RUN.into(), None)).unwrap(),
            expected
        );
        assert_eq!(h.version(), expected.version);
    }
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert_eq!(detail.summary.status, status);
    assert_eq!(detail.outstanding.unknown_attempts, 0);
    if status == RunStatus::Stopped {
        assert!(detail.outstanding.can_archive);
        delete(&h).unwrap();
        h.block(h.journal.finish_deletion(receipt("delete")))
            .unwrap();
    }
    h.close();
}

#[test]
fn a_damaged_run_file_leaves_the_other_workflows_open_after_a_restart() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(2);
    let op = agent(0, "write");
    h.commit(vec![op.clone()]);
    let ClaimOutcome::Claimed { .. } = h.claim(&op.id, "a") else {
        panic!("claim")
    };
    h.close();
    let journal = workspace
        .path()
        .join("workflow-runs")
        .join(RUN)
        .join("journal.sqlite");
    std::fs::write(journal, [0x5a; 8192]).unwrap();
    let reopened = Harness::open(workspace.path());
    let damaged = reopened
        .block(reopened.journal.run(RUN.into()))
        .unwrap_err();
    assert_eq!(damaged.kind, WorkflowStoreErrorKind::UnreadableRun);
    assert!(reopened.journal.is_available());
    let definitions = reopened.block(reopened.journal.definitions(None));
    assert!(definitions.is_ok());
    reopened.close();
}

#[test]
fn mismatch_detaches_a_nonblocking_steer() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(2);
    let mut op = operation(&[], 0, "guide", WorkflowOperationKind::ResumeAgent);
    op.data.insert("blocking".into(), json!(false));
    h.commit(vec![op.clone()]);
    accepted(&h, &op, "a", Delivery::Steered);
    op.intent_digest = "different".into();
    assert!(matches!(h.commit(vec![op]), CommitOutcome::Mismatch { .. }));
    assert!(
        h.block(h.journal.pending_turns(RUN.into()))
            .unwrap()
            .is_empty()
    );
    h.close();
}
