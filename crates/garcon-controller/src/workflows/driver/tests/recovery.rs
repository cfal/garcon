use super::*;

#[test]
fn a_restart_after_dispatch_leaves_the_attempt_unknown_and_never_redispatches() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 3).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        harness
            .until_attempts("the confirmed chat", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.chat_confirmed)
            })
            .await;
        let (harness, opened) = harness.restart().await;
        assert_eq!(opened.recovered.len(), 1);
        harness.driver.recover(&opened).await;
        settle_quietly().await;
        until("recovery passes", || {
            harness.driver.passes.borrow().is_empty()
        })
        .await;
        assert_eq!(harness.managed.count(), 0);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].status, AttemptStatus::Unknown);
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert_eq!(run.summary.attention.unknown, 1);
        assert_eq!(run.summary.budget.launches_used, 1);
        harness.close().await;
    });
}

#[test]
fn recovery_commits_a_never_evaluated_decision_and_finishes_after_the_answer() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(DECISION_ONLY, 1).await;
        let (harness, opened) = harness.restart().await;
        assert!(opened.recovered.is_empty());
        harness.driver.recover(&opened).await;
        let operations = harness
            .until_operations("the pending decision", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        let choice = pending_decisions(&operations)[0].id.clone();
        harness.decide(&choice, "yes", WorkflowData::new()).await;
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("yes")
            })
        );
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn recovery_dispatches_a_committed_intent_that_was_never_claimed() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        harness.allocation_fails.set(true);
        harness.driver.wake(RUN);
        harness
            .until_operations("the committed intent", |ops| ops.len() == 1)
            .await;
        until("the idle driver", || {
            harness.driver.passes.borrow().is_empty()
        })
        .await;
        settle_quietly().await;
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.managed.count(), 0);
        let (harness, opened) = harness.restart().await;
        assert!(opened.recovered.is_empty());
        harness.driver.recover(&opened).await;
        harness.until_dispatched(1).await;
        let dispatched = harness.managed.dispatched(0);
        assert!(dispatched.watched && dispatched.claimed);
        harness.close().await;
    });
}

#[test]
fn drain_joins_observers_and_leaves_the_claim_for_restart_recovery() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        harness
            .until_attempts("the confirmed chat", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.chat_confirmed)
            })
            .await;
        tokio::time::timeout(Duration::from_secs(5), harness.driver.drain())
            .await
            .expect("drain joins the observer promptly");
        assert!(harness.driver.attempts.borrow().is_empty());
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert!(harness.driver.passes.borrow().is_empty());
        assert_eq!(harness.attempts().await[0].status, AttemptStatus::Claimed);
        harness.journal.close().await;
    });
}

async fn restart_with_watch(harness: Harness, turn: &ManagedTurnKey) -> Harness {
    let (harness, opened) = harness.restart().await;
    harness.driver.recover(&opened).await;
    until("the recovered exact-turn watch", || {
        harness
            .managed
            .watches
            .borrow()
            .contains_key(turn.chat_id.as_str())
    })
    .await;
    harness
}

async fn dispatched_unknown(harness: &Harness) -> ManagedTurnKey {
    harness.start(ONE_AGENT, 3).await;
    harness.driver.wake(RUN);
    harness.until_dispatched(1).await;
    harness
        .until_attempts("the confirmed chat", |attempts| {
            attempts
                .first()
                .is_some_and(|attempt| attempt.chat_confirmed)
        })
        .await;
    harness.managed.dispatched(0).turn
}

async fn abandon(harness: &Harness, version: u64) -> Result<(), WorkflowStoreErrorKind> {
    let operation = harness.operations().await.remove(0);
    harness
        .journal
        .abandon(AbandonRequest {
            receipt: receipt(&format!("abandon-{version}")),
            run_id: RUN.into(),
            operation_id: operation.id,
            attempt: 1,
            expected_version: version,
        })
        .await
        .map(|_| ())
        .map_err(|error| error.kind)
}

#[test]
fn trusted_exact_turn_evidence_after_two_restarts_reconciles_once_and_wins_over_a_stale_abandon() {
    on_local(async {
        let harness = Harness::open().await;
        let turn = dispatched_unknown(&harness).await;
        let harness = restart_with_watch(harness, &turn).await;
        let stale = harness.run().await.summary.journal_version;
        let (harness, opened) = harness.restart().await;
        assert!(opened.recovered.is_empty());
        harness.driver.recover(&opened).await;
        until("the second recovered watch", || {
            harness
                .managed
                .watches
                .borrow()
                .contains_key(turn.chat_id.as_str())
        })
        .await;
        harness.managed.succeed(&turn, "Late draft");
        let run = harness
            .until_run("reconciled completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("Late draft")
            })
        );
        assert_eq!(
            abandon(&harness, stale).await,
            Err(WorkflowStoreErrorKind::Conflict)
        );
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].status, AttemptStatus::Succeeded);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn an_abandon_before_late_evidence_keeps_the_run_abandoned_and_records_it_late() {
    on_local(async {
        let harness = Harness::open().await;
        let turn = dispatched_unknown(&harness).await;
        let harness = restart_with_watch(harness, &turn).await;
        let version = harness.run().await.summary.journal_version;
        assert_eq!(abandon(&harness, version).await, Ok(()));
        harness.managed.succeed(&turn, "Late draft");
        let attempts = harness
            .until_attempts("the late outcome", |attempts| {
                attempts[0].late_outcome.is_some()
            })
            .await;
        assert_eq!(attempts[0].status, AttemptStatus::Unknown);
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Abandoned);
        assert_eq!(run.terminal, None);
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn incomplete_post_restart_evidence_stays_unknown_and_abandonable() {
    on_local(async {
        let harness = Harness::open().await;
        let turn = dispatched_unknown(&harness).await;
        let harness = restart_with_watch(harness, &turn).await;
        harness.managed.emit(
            &turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::MissingResponse,
            },
        );
        settle_quietly().await;
        let attempts = harness.attempts().await;
        assert_eq!(attempts[0].status, AttemptStatus::Unknown);
        assert!(attempts[0].late_outcome.is_none());
        let version = harness.run().await.summary.journal_version;
        assert_eq!(abandon(&harness, version).await, Ok(()));
        assert_eq!(harness.run().await.summary.status, RunStatus::Abandoned);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}
