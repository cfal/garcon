use super::*;

#[test]
fn incompatible_journal_is_refused_without_rewriting_the_workspace() {
    use garcon_stores::workflows::store::WORKFLOW_DATABASE_FILE;
    on_local(async {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().to_owned();
        let before = tokio::task::spawn_blocking(move || {
            let database = rusqlite::Connection::open(dst.join(WORKFLOW_DATABASE_FILE)).unwrap();
            database
                .execute_batch(
                    "CREATE TABLE retained (value TEXT NOT NULL);
                 INSERT INTO retained VALUES ('synthetic record');
                 PRAGMA user_version = 99;",
                )
                .unwrap();
            drop(database);
            std::fs::read(dst.join(WORKFLOW_DATABASE_FILE)).unwrap()
        })
        .await
        .unwrap();
        let error = WorkflowJournal::open(
            dir.path(),
            WorkflowJournalOptions {
                clock: Rc::new(ManualClock::new(1_735_776_000_000)),
                retain_executor_references: None,
                retain_provider_references: None,
                store: WorkflowStoreOptions::default(),
            },
        )
        .await
        .err()
        .expect("unsupported schema rejected");
        assert_eq!(error.kind, WorkflowStoreErrorKind::IncompatibleSchema);
        assert!(error.message.contains("fresh development workspace"));
        assert_eq!(
            before,
            tokio::fs::read(dir.path().join(WORKFLOW_DATABASE_FILE))
                .await
                .unwrap()
        );
    });
}

fn assert_unknown_turn(attempt: &AttemptRecord) {
    assert_eq!(attempt.status, AttemptStatus::Unknown);
    let turn = attempt.turn.as_ref().unwrap();
    assert!(turn.matches_receipt(attempt.receipt.as_ref().unwrap()));
    assert_eq!(
        turn.status(),
        garcon_contract::workflows::WorkflowTurnStatus::Unknown
    );
}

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
                    .is_some_and(|attempt| attempt.receipt.is_some())
            })
            .await;
        let (harness, opened) = harness.restart().await;
        assert!(opened.recovered.is_empty());
        harness.driver.recover(&opened).await;
        settle_quietly().await;
        until("recovery passes", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        assert_eq!(harness.managed.count(), 0);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_unknown_turn(&attempts[0]);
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
fn recovery_does_not_evaluate_a_run_stopped_after_open() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let (harness, opened) = harness.restart().await;
        assert_eq!(opened.active_run_ids, [RUN]);
        assert!(harness.stop().await.is_empty());
        let stopped = harness.run().await.summary;

        harness.driver.recover(&opened).await;
        until("the fenced recovery pass", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        assert_eq!(harness.run().await.summary, stopped);
        assert_eq!(stopped.status, RunStatus::Stopped);
        assert_eq!(harness.managed.count(), 0);
        assert!(harness.operations().await.is_empty());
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
            harness.driver.state.borrow().passes.is_empty()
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
                    .is_some_and(|attempt| attempt.receipt.is_some())
            })
            .await;
        tokio::time::timeout(Duration::from_secs(5), harness.driver.drain())
            .await
            .expect("drain joins the observer promptly");
        assert!(harness.driver.state.borrow().attempts.is_empty());
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert!(harness.driver.state.borrow().passes.is_empty());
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
                .is_some_and(|attempt| attempt.receipt.is_some())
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
        assert!(opened.recovered.is_empty());
        harness.driver.recover(&opened).await;
        until("recovery passes", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        let (harness, opened) = harness.restart().await;
        assert!(opened.recovered.is_empty());
        harness.driver.recover(&opened).await;
        until("recovery passes", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        settle_quietly().await;
        assert!(harness.managed.watches.borrow().is_empty());
        assert_eq!(harness.managed.count(), 0);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_unknown_turn(&attempts[0]);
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
                    data: WorkflowData::from([
                        ("prompt".into(), json!("Draft.")),
                        ("data".into(), json!({"note":"Extra pass."})),
                    ]),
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

#[test]
fn executor_readiness_can_replace_a_deferred_run_during_recovery() {
    use crate::workflows::driver::recovery::Retry;

    on_local(async {
        let harness = Harness::open().await;
        let driver = Rc::downgrade(&harness.driver);
        let observed = Rc::new(Cell::new(None));
        let outcome = observed.clone();
        harness.admission.on_ready.replace(Some(Box::new(move || {
            let driver = driver.upgrade().unwrap();
            let available = driver.state.try_borrow_mut().is_ok();
            outcome.set(Some(available));
            if available {
                driver.defer(RUN, 2, Retry::DeadlineExceeded);
            }
        })));
        harness.driver.defer(
            RUN,
            1,
            Retry::Targets {
                rights: None,
                plan: Some(BTreeSet::from([EXECUTOR.into()])),
                scripts: BTreeSet::new(),
                offline: BTreeSet::new(),
            },
        );
        until("executor readiness callback", || observed.get().is_some()).await;
        assert_eq!(
            observed.get(),
            Some(true),
            "executor readiness retained the driver borrow"
        );
        assert_eq!(
            harness.driver.deferred_diagnostic(RUN, 2).unwrap().code,
            "workflow-evaluation-deadline"
        );
        assert!(!harness.driver.state.borrow().passes.contains_key(RUN));
        harness.close().await;
    });
}

async fn assert_unconfirmed_steer(harness: &Harness, retry_id: &str) {
    let attempts = harness.attempts().await;
    assert_eq!(attempts.len(), 1);
    let attempt = &attempts[0];
    assert_eq!(attempt.status, AttemptStatus::Unknown);
    assert!(attempt.receipt.is_none());
    assert!(attempt.turn.is_none());
    assert!(!attempt.can_retry);
    let Err(error) = harness
        .journal
        .retry(RetryRequest {
            receipt: receipt(retry_id),
            run_id: RUN.into(),
            operation_id: attempt.operation_id.clone(),
            attempt: 1,
        })
        .await
    else {
        panic!("an unconfirmed steer cannot be retried");
    };
    assert_eq!(error.kind, WorkflowStoreErrorKind::Conflict);
}

#[test]
fn lost_steer_acknowledgment_stays_unknown_without_retry_or_redelivery_after_restart() {
    on_local(async {
        for method in ["resume_chat_blocking", "resume_chat"] {
            let harness = Harness::open().await;
            harness.workspace.uncertain_steer.set(true);
            let source = format!(
                r#"
async def run(wf, inputs):
    await wf.{method}("1700000000000001", "Review.", allow_steer=True)
    return await wf.start_chat("Next.")

workflow(name="Steer", run=run)
"#
            );
            harness.start(&source, 2).await;
            harness.driver.wake(RUN);
            harness
                .until_attempts("unconfirmed steer", |attempts| {
                    attempts
                        .first()
                        .is_some_and(|a| a.status == AttemptStatus::Unknown)
                })
                .await;
            assert_unconfirmed_steer(&harness, "retry-before").await;
            let workspace = harness.workspace.clone();
            let (harness, opened) = harness.restart().await;
            let inputs = workspace.resume_inputs.take();
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].0.turn_id, "active");
            assert!(inputs[0].1.starts_with("Review."));

            harness.driver.recover(&opened).await;
            harness.driver.wake(RUN);
            settle_quietly().await;
            until("steer recovery", || {
                harness.driver.state.borrow().passes.is_empty()
            })
            .await;
            assert_unconfirmed_steer(&harness, "retry-after").await;
            assert!(harness.workspace.resume_inputs.borrow().is_empty());
            assert_eq!(harness.managed.count(), 0);
            harness.close().await;
        }
    });
}
