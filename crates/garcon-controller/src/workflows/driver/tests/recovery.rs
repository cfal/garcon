use super::*;

const V1_MIGRATION_FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/workflow-journal-v1.sql"
));
const V1_BUNDLE_DIGEST: &str =
    "sha256:5290eb4f705f27050c1a3e01cfd909b7cda9bb2748fabdceea62e7f256c4612f";

fn install_v1_fixture(target: &Path) {
    use garcon_stores::workflows::store::WORKFLOW_DATABASE_FILE;

    let fixture = rusqlite::Connection::open(target.join(WORKFLOW_DATABASE_FILE)).unwrap();
    fixture.execute_batch(V1_MIGRATION_FIXTURE).unwrap();
    assert_eq!(
        fixture
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert!(
        !fixture
            .prepare("PRAGMA main.foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn v1_schema_migration_preserves_receipt_and_replays_completed_work_with_old_fork_rules() {
    use garcon_stores::workflows::records::{CheckpointCapture, RunFilter, StartedRun};

    on_local(async {
        for choice in ["approve", "fork"] {
            let dir = tempfile::tempdir().unwrap();
            let dst = dir.path().to_owned();
            tokio::task::spawn_blocking(move || install_v1_fixture(&dst))
                .await
                .unwrap();
            let (journal, opened) = open_journal(dir.path()).await;
            assert!(opened.recovered.is_empty());
            let migrated = Harness::composed(dir, journal, None);
            let before = migrated.run().await;
            let started = migrated
                .journal
                .recorded::<StartedRun>(receipt("start"))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(started.run_id, RUN);
            assert_eq!(started.journal_version, 0);
            assert_eq!(started.created_at, "2025-01-02T00:00:00.000Z");
            assert_eq!(started.bundle_digest, V1_BUNDLE_DIGEST);
            assert_eq!(started.bundle_digest, before.snapshot.bundle_digest);
            assert_eq!(before.summary.journal_version, 3);
            assert_eq!(before.summary.budget.launches_used, 1);
            let bundle = migrated
                .journal
                .bundle(started.bundle_digest.clone())
                .await
                .unwrap()
                .unwrap();
            let replayed = migrated
                .journal
                .start_run(StartRunRequest {
                    receipt: receipt("start"),
                    run_id: "unexpected-duplicate".into(),
                    source: RunSource::Draft {
                        bundle: PinnedBundle {
                            digest: bundle.digest,
                            bundle: bundle.bundle,
                        },
                    },
                    snapshot: before.snapshot.clone(),
                })
                .await
                .unwrap();
            assert_eq!(replayed.result, started);
            assert_eq!(migrated.run().await, before);
            assert_eq!(
                migrated
                    .journal
                    .runs(RunFilter::Unarchived, None)
                    .await
                    .unwrap()
                    .items
                    .len(),
                1
            );
            assert_eq!(
                before.summary.origin,
                garcon_contract::workflows::WorkflowRunOrigin::Manual
            );
            let old_ops = migrated.operations().await;
            let [draft, decision] = old_ops.as_slice() else {
                panic!("expected an agent and a decision");
            };
            assert_eq!(draft.id, "run/run-1/1");
            assert_eq!(draft.action_id, "write");
            assert_eq!(draft.status, WorkflowOperationStatus::Completed);
            assert_eq!(
                draft.intent_digest,
                "sha256:ceb280d80e803dd4ae4059462b6cef0666ac145b2c0e66868bd72f6a5302ceec"
            );
            assert_eq!(decision.id, "run/run-1/2");
            assert_eq!(decision.action_id, "review");
            assert_eq!(decision.status, WorkflowOperationStatus::Pending);
            assert_eq!(
                decision.intent_digest,
                "sha256:5ea9942c2c308191c2ea5df8c1ed4c455a7173c930be5914111f190dab7e9327"
            );
            assert_eq!(
                decision.data.get("text"),
                Some(&json!("Synthetic completed draft"))
            );
            let attempts = migrated.attempts().await;
            let [attempt] = attempts.as_slice() else {
                panic!("expected the completed old attempt");
            };
            assert_eq!(attempt.status, AttemptStatus::Succeeded);
            assert!(attempt.chat_confirmed);
            let reservation = attempt.reservation.as_ref().unwrap();
            assert_eq!(reservation.chat_id.as_deref(), Some("1700000000000001"));
            assert_eq!(reservation.turn_id, "id-2");
            assert_eq!(
                migrated
                    .journal
                    .checkpoint(RUN.into(), "run/run-1/1/checkpoint/1".into())
                    .await
                    .unwrap()
                    .unwrap()
                    .capture,
                CheckpointCapture {
                    executor_id: EXECUTOR.into(),
                    chat_id: reservation.chat_id.clone().unwrap(),
                    view_id: "view-a".into(),
                    ordinal: 7,
                    source_turn_id: reservation.turn_id.clone(),
                    anchor_ordinal: 6,
                    agent_ownership_epoch: "epoch-a".into(),
                }
            );
            migrated.driver.recover(&opened).await;
            migrated
                .decide(&decision.id, choice, WorkflowData::new())
                .await;
            let run = migrated
                .until_run("migrated replay", |run| run.terminal.is_some())
                .await;
            if choice == "approve" {
                assert_eq!(
                    run.terminal,
                    Some(RunTerminal::Completed {
                        result: json!("Synthetic completed draft")
                    })
                );
            } else {
                assert!(
                    matches!(run.terminal, Some(RunTerminal::Blocked { diagnostic }) if diagnostic.message.contains("add it to fork_sources"))
                );
            }
            let after = migrated.operations().await;
            assert_eq!(after.len(), 2);
            assert_eq!(&after[0], draft);
            assert_eq!(after[1].id, decision.id);
            assert_eq!(after[1].intent_digest, decision.intent_digest);
            assert_eq!(migrated.attempts().await, attempts);
            assert_eq!(migrated.managed.count(), 0);
            assert_eq!(run.summary.budget.launches_used, 1);
            migrated.close().await;
        }
    });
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
            harness.driver.passes.borrow().is_empty()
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
