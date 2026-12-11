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
fn two_restarts_keep_the_branch_fenced_without_waiting_subscribers_or_redispatch() {
    on_local(async {
        let harness = Harness::open().await;
        dispatched_unknown(&harness).await;
        let (harness, opened) = harness.restart().await;
        assert_eq!(opened.recovered.len(), 1);
        harness.driver.recover(&opened).await;
        until("recovery passes", || {
            harness.driver.passes.borrow().is_empty()
        })
        .await;
        let (harness, opened) = harness.restart().await;
        assert!(opened.recovered.is_empty());
        harness.driver.recover(&opened).await;
        until("recovery passes", || {
            harness.driver.passes.borrow().is_empty()
        })
        .await;
        settle_quietly().await;
        assert!(harness.managed.watches.borrow().is_empty());
        assert_eq!(harness.managed.count(), 0);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].status, AttemptStatus::Unknown);
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert_eq!(run.summary.attention.unknown, 1);
        assert_eq!(
            abandon(&harness, run.summary.journal_version - 1).await,
            Err(WorkflowStoreErrorKind::StaleVersion)
        );
        assert_eq!(abandon(&harness, run.summary.journal_version).await, Ok(()));
        assert_eq!(harness.run().await.summary.status, RunStatus::Abandoned);
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn a_run_only_operation_dispatches_like_a_declared_call_and_holds_completion_until_it_settles() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(REVIEW, 4).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0);
        harness.managed.succeed(&write.turn, "First draft");
        let operations = harness
            .until_operations("the review", |ops| pending_decisions(ops).len() == 1)
            .await;
        let cause = operations
            .iter()
            .find(|op| op.action_id == "write")
            .map(|op| op.id.clone())
            .expect("the write operation is recorded");
        let review = pending_decisions(&operations)[0].id.clone();
        let branch = vec!["manual".to_owned()];
        harness
            .journal
            .add_operation(AddOperationRequest {
                receipt: receipt("add-operation"),
                run_id: RUN.into(),
                cause_operation_id: cause.clone(),
                operation: NewOperation {
                    id: operation_id(RUN, &branch, 1),
                    branch_path: branch,
                    sequence: 1,
                    action_id: "write".into(),
                    occurrence: 1,
                    kind: WorkflowOperationKind::Agent,
                    intent_digest: "intent-manual".into(),
                    data: WorkflowData::from([("note".into(), json!("Extra pass."))]),
                    fork_source: None,
                    causes: vec![WorkflowCause::Completion {
                        operation_id: cause,
                    }],
                    source: None,
                },
            })
            .await
            .expect("the run-only operation is added");
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        let manual = harness.managed.dispatched(1);
        assert!(manual.watched && manual.claimed);
        assert!(manual.command.contains(r#"{"note":"Extra pass."}"#));
        harness
            .decide(&review, "approve", WorkflowData::new())
            .await;
        settle_quietly().await;
        assert_eq!(harness.run().await.summary.status, RunStatus::Active);
        harness.managed.succeed(&manual.turn, "Manual draft");
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("First draft")
            })
        );
        assert_eq!(harness.managed.count(), 2);
        harness.close().await;
    });
}
