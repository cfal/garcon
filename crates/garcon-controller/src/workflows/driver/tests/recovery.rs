use super::*;

const MIGRATION_REVIEW: &str = r#"
local write = agent { id="write", prompt="Write the sample." }
local unrelated = agent { id="unrelated", prompt="Unused example." }
local fix = agent { id="fix", fork_sources={"unrelated"}, prompt="Fix the sample." }
local review = user_decision { id="review", prompt="Approve?", choices={{id="approve"}, {id="fork"}} }
return workflow { name="V1 migration sample", run=function()
  local draft = write:run {}
  if review:ask({text=draft.text}).choice == "fork" then
    return fix:fork(draft.checkpoint, {}).text
  end
  return draft.text
end }"#;

fn write_v1_fixture(source: &Path, target: &Path) {
    use garcon_stores::workflows::store::{WORKFLOW_DATABASE_FILE, workflow_schema_v1_for_test};

    let fixture = rusqlite::Connection::open(target.join(WORKFLOW_DATABASE_FILE)).unwrap();
    fixture
        .execute_batch(&workflow_schema_v1_for_test().join(";\n"))
        .unwrap();
    fixture.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    fixture
        .execute(
            "ATTACH DATABASE ? AS typed_fixture",
            [source.join(WORKFLOW_DATABASE_FILE).to_str().unwrap()],
        )
        .unwrap();
    let v1_tables: Vec<String> = fixture.prepare(
        "SELECT name FROM main.sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
    ).unwrap().query_map([], |row| row.get(0)).unwrap()
        .collect::<rusqlite::Result<_>>().unwrap();
    for table in v1_tables {
        let columns: Vec<String> = fixture
            .prepare("SELECT name FROM pragma_table_info(?, 'main') ORDER BY cid")
            .unwrap()
            .query_map([&table], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let columns = columns.join(", ");
        fixture
            .execute_batch(&format!(
                "INSERT INTO main.{table} ({columns}) SELECT {columns} FROM typed_fixture.{table}"
            ))
            .unwrap();
    }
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
    use garcon_stores::workflows::records::StartedRun;

    on_local(async {
        let original = Harness::open().await;
        original.start(MIGRATION_REVIEW, 2).await;
        original.driver.wake(RUN);
        original.until_dispatched(1).await;
        let source = original.managed.dispatched(0).turn;
        original
            .managed
            .succeed(&source, "Synthetic completed draft");
        let old_ops = original
            .until_operations("recorded V1 review", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        let old_version = original.run().await.summary.journal_version;
        let draft_checkpoint = garcon_stores::workflows::identity::checkpoint_id(&old_ops[0].id, 1);
        let old_capture = original
            .journal
            .checkpoint(RUN.into(), draft_checkpoint.clone())
            .await
            .unwrap()
            .unwrap();
        let decision = pending_decisions(&old_ops)[0].id.clone();
        original.driver.drain().await;
        original.journal.close().await;

        for choice in ["approve", "fork"] {
            let dir = tempfile::tempdir().unwrap();
            let src = original.dir.path().to_owned();
            let dst = dir.path().to_owned();
            tokio::task::spawn_blocking(move || write_v1_fixture(&src, &dst))
                .await
                .unwrap();
            let (journal, opened) = open_journal(dir.path()).await;
            assert!(opened.recovered.is_empty());
            let migrated = Harness::composed(dir, journal, None);
            let receipt = migrated
                .journal
                .recorded::<StartedRun>(receipt("start"))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(receipt.run_id, RUN);
            migrated.start(MIGRATION_REVIEW, 2).await;
            assert_eq!(migrated.run().await.summary.journal_version, old_version);
            assert_eq!(
                migrated.run().await.summary.origin,
                garcon_contract::workflows::WorkflowRunOrigin::Manual
            );
            assert_eq!(migrated.operations().await, old_ops);
            assert_eq!(
                migrated
                    .journal
                    .checkpoint(RUN.into(), draft_checkpoint.clone())
                    .await
                    .unwrap()
                    .unwrap()
                    .capture,
                old_capture.capture
            );
            migrated.driver.recover(&opened).await;
            migrated
                .decide(&decision, choice, WorkflowData::new())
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
            assert_eq!(migrated.operations().await.len(), 2);
            assert_eq!(migrated.attempts().await.len(), 1);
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
