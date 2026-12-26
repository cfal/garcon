use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::Ordering,
};

use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowBundle, WorkflowCause, WorkflowFieldType,
    WorkflowOperationKind, WorkflowProgram, WorkflowRunOrigin, WorkflowSemanticsVersion,
    WorkflowSourceRef, WorkflowTarget, workflow_data_digest, workflow_json_digest,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::support::Harness;
use crate::private_sqlite::worker::Class;
use crate::workflows::store::SidebarChange;
use crate::workflows::{
    errors::WorkflowStoreErrorKind,
    identity::operation_id,
    records::{
        ArchiveRequest, AttemptOutcome, AttemptReservation, BudgetProbe, CheckpointCapture,
        ClaimOutcome, ClaimRequest, CloseIntakeRequest, ConfirmLinkRequest,
        DeleteDefinitionRequest, JournalCommit, NewDelivery, NewOperation, NewSubscription,
        PinnedBundle, PublishRequest, Receipt, ReconcileRequest, RunAttention, RunBudget,
        RunConsent, RunSnapshot, RunSource, RunStatus, RunTargets, SettleRequest, Settlement,
        SidebarLink, SidebarRun, SidebarSnapshot, SignalBatchItem, SignalBatchRequest,
        SignalRequest, StartRunRequest, StopRequest,
    },
};

const RUN_A: &str = "run-a";
const RUN_B: &str = "run-b";

fn receipt(operation: &str) -> Receipt {
    Receipt {
        actor: "user-a".into(),
        operation_id: operation.into(),
        intent_digest: workflow_json_digest(json!({ "operation": operation })),
    }
}

fn pinned_bundle() -> PinnedBundle {
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), "x = 1".into())]),
    };
    PinnedBundle {
        digest: bundle.digest(),
        bundle,
    }
}

fn agent_action(id: &str) -> WorkflowAction {
    WorkflowAction {
        id: id.into(),
        kind: WorkflowActionKind::Agent,
        prompt: Some("Synthetic instruction.".into()),
        script: None,
        settings: Default::default(),
        choices: Vec::new(),
        signals: BTreeMap::new(),
        source: None,
    }
}

fn snapshot(launches: u32) -> RunSnapshot {
    RunSnapshot {
        snapshot_version: 1,
        chat_rights: None,
        ticket_store_id: None,
        evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
        bundle_digest: pinned_bundle().digest,
        target: WorkflowTarget {
            executor_id: "remote-a".into(),
            project_path: "/synthetic/project".into(),
            agent_id: "agent-a".into(),
            ..Default::default()
        },
        name: "Example".into(),
        inputs: BTreeMap::from([("topic".into(), json!("synthetic"))]),
        inputs_digest: "inputs-digest-1".into(),
        program: WorkflowProgram {
            name: "Example".into(),
            inputs: BTreeMap::new(),
            actions: vec![agent_action("research")],
        },
        consent: RunConsent {
            preview_digest: "preview-digest-1".into(),
            bypass_confirmed: false,
            confirmed_by: "user-a".into(),
            confirmed_username: None,
            confirmed_at: "2025-01-02T00:00:00.000Z".into(),
        },
        targets: RunTargets {
            selections: Vec::new(),
            executors: BTreeSet::from(["remote-a".into()]),
            api_providers: BTreeSet::new(),
        },
        budget: RunBudget {
            launches,
            per_action: BTreeMap::new(),
        },
    }
}

fn operation(
    run_id: &str,
    sequence: u32,
    action_id: &str,
    kind: WorkflowOperationKind,
) -> NewOperation {
    let branch_path: Vec<String> = Vec::new();
    NewOperation {
        id: operation_id(run_id, &branch_path, sequence),
        branch_path,
        sequence,
        action_id: action_id.into(),
        occurrence: 1,
        kind,
        intent_digest: format!("intent-{action_id}-{sequence}"),
        data: BTreeMap::from([("text".into(), json!("synthetic"))]),
        fork_source: None,
        causes: vec![WorkflowCause::Entry],
        source: Some(WorkflowSourceRef {
            bundle_digest: pinned_bundle().digest,
            relative_file: "main.py".into(),
            line: sequence + 1,
            range: None,
        }),
    }
}

fn reservation(chat: &str) -> AttemptReservation {
    AttemptReservation {
        executor_id: "remote-a".into(),
        chat_id: Some(chat.into()),
        request_id: format!("request-{chat}"),
        turn_id: format!("turn-{chat}"),
        client_message_id: format!("message-{chat}"),
    }
}

async fn start(harness: &Harness, run_id: &str, launches: u32) {
    harness
        .journal
        .start_run(StartRunRequest {
            receipt: receipt(&format!("start-{run_id}")),
            run_id: run_id.into(),
            source: RunSource::Unsaved {
                bundle: Box::new(pinned_bundle()),
            },
            snapshot: snapshot(launches),
        })
        .await
        .unwrap();
}

async fn version(harness: &Harness, run_id: &str) -> u64 {
    harness
        .journal
        .run(run_id.into())
        .await
        .unwrap()
        .unwrap()
        .summary
        .journal_version
}

async fn commit(harness: &Harness, run_id: &str, operations: Vec<NewOperation>) {
    let expected_version = version(harness, run_id).await;
    harness
        .journal
        .commit(
            run_id.into(),
            JournalCommit {
                expected_version,
                operations,
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        )
        .await
        .unwrap();
}

async fn claim(harness: &Harness, run_id: &str, operation: &str, chat: &str) -> u32 {
    let outcome = harness
        .journal
        .claim(ClaimRequest {
            run_id: run_id.into(),
            operation_id: operation.into(),
            reservation: reservation(chat),
        })
        .await
        .unwrap();
    let ClaimOutcome::Claimed { attempt } = outcome else {
        panic!("Expected a claimed attempt.");
    };
    attempt.number
}

async fn confirm(harness: &Harness, run_id: &str, operation: &str, attempt: u32, chat: &str) {
    harness
        .journal
        .confirm_link(ConfirmLinkRequest {
            run_id: run_id.into(),
            operation_id: operation.into(),
            attempt,
            chat_id: chat.into(),
        })
        .await
        .unwrap();
}

async fn sidebar(harness: &Harness) -> SidebarSnapshot {
    harness
        .journal
        .sidebar_summaries(&CancellationToken::new())
        .await
        .unwrap()
}

fn find<'a>(snapshot: &'a SidebarSnapshot, run_id: &str) -> &'a SidebarRun {
    snapshot
        .runs
        .iter()
        .find(|run| run.run_id == run_id)
        .unwrap()
}

#[test]
fn repeated_launch_preparation_reuses_references_and_preserves_confirmed_links() {
    use garcon_contract::workflows::WorkflowSettings;
    use std::sync::{Arc, atomic::AtomicUsize};

    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 2).await;
        let first = operation(RUN_A, 0, "research", WorkflowOperationKind::Agent);
        let mut second = operation(RUN_A, 1, "research", WorkflowOperationKind::Agent);
        second.occurrence = 2;
        commit(&harness, RUN_A, vec![first.clone(), second.clone()]).await;
        let links = Arc::new(AtomicUsize::new(0));
        let references = Arc::new(AtomicUsize::new(0));
        let link_count = links.clone();
        let reference_count = references.clone();
        harness
            .journal
            .trace_statements(move |sql| {
                if sql.contains("SELECT a.sequence, a.operation_id, a.number") {
                    link_count.fetch_add(1, Ordering::Relaxed);
                }
                if sql.contains("SELECT kind, target_id FROM workflow_run_targets") {
                    reference_count.fetch_add(1, Ordering::Relaxed);
                }
            })
            .await;
        for (index, (op, chat)) in [(first, "chat-a"), (second, "chat-b")]
            .into_iter()
            .enumerate()
        {
            let ClaimOutcome::Claimed { attempt } = harness
                .journal
                .claim(ClaimRequest {
                    run_id: RUN_A.into(),
                    operation_id: op.id.clone(),
                    reservation: reservation(chat),
                })
                .await
                .unwrap()
            else {
                panic!("Expected a claimed attempt.")
            };
            assert_eq!(references.swap(0, Ordering::Relaxed), 1);
            let number = attempt.number;
            harness
                .journal
                .prepare_turn(
                    attempt,
                    WorkflowSettings {
                        executor_id: Some("remote-a".into()),
                        api_provider_id: Some("provider-b".into()),
                        ..Default::default()
                    },
                    "/synthetic/project".into(),
                )
                .await
                .unwrap();
            assert_eq!(
                references.swap(0, Ordering::Relaxed),
                usize::from(index == 0)
            );
            assert_eq!(links.load(Ordering::Relaxed), index);
            confirm(&harness, RUN_A, &op.id, number, chat).await;
            assert_eq!(links.load(Ordering::Relaxed), index + 1);
            assert_eq!(references.load(Ordering::Relaxed), 0);
        }
        assert_eq!(find(&sidebar(&harness).await, RUN_A).links.len(), 2);
        harness.journal.close().await;
    });
}

#[test]
fn sidebar_cache_tracks_claim_confirmation_and_budget_without_version_bumps() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let empty = sidebar(&harness).await;
        assert_eq!(empty.revision, 0);
        assert!(empty.runs.is_empty());

        start(&harness, RUN_A, 1).await;
        let after_start = sidebar(&harness).await;
        assert_eq!(after_start.revision, 1);
        assert_eq!(after_start.runs.len(), 1);
        let run = &after_start.runs[0];
        assert_eq!(run.run_id, RUN_A);
        assert_eq!(run.status, RunStatus::Active);
        assert_eq!(run.attention, RunAttention::default());
        assert!(!run.has_unresolved_attempts);
        assert!(run.links.is_empty());

        let decision = operation(RUN_A, 0, "review", WorkflowOperationKind::UserDecision);
        let agent = operation(RUN_A, 1, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_A, vec![decision, agent.clone()]).await;
        let after_commit = sidebar(&harness).await;
        let run = find(&after_commit, RUN_A);
        assert_eq!(run.attention.awaiting_decision, 1);
        assert_eq!(run.attention.running, 0);
        assert!(!run.has_unresolved_attempts);
        let committed_version = run.journal_version;
        assert_eq!(committed_version, 1);

        let attempt = claim(&harness, RUN_A, &agent.id, "chat-a").await;
        assert_eq!(attempt, 1);
        let after_claim = sidebar(&harness).await;
        let run = find(&after_claim, RUN_A);
        assert_eq!(run.journal_version, committed_version);
        assert_eq!(run.attention.running, 1);
        assert_eq!(run.attention.awaiting_decision, 1);
        assert!(run.has_unresolved_attempts);
        assert!(run.links.is_empty());

        confirm(&harness, RUN_A, &agent.id, attempt, "chat-a").await;
        let after_confirm = sidebar(&harness).await;
        let run = find(&after_confirm, RUN_A);
        assert_eq!(run.journal_version, committed_version);
        assert_eq!(
            run.links,
            vec![SidebarLink {
                active: true,
                operation_id: agent.id.clone(),
                attempt: 1,
                chat_id: "chat-a".into(),
                attempt_count: 1,
            }]
        );

        let limited = operation(RUN_A, 2, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_A, vec![limited.clone()]).await;
        let before_limit = sidebar(&harness).await;
        assert_eq!(find(&before_limit, RUN_A).attention.budget_limited, 0);
        let limited_version = find(&before_limit, RUN_A).journal_version;
        let probe = harness
            .journal
            .limit_if_exhausted(RUN_A.into(), limited.id.clone())
            .await
            .unwrap();
        assert!(matches!(probe, BudgetProbe::Limited { .. }));
        let after_limit = sidebar(&harness).await;
        let run = find(&after_limit, RUN_A);
        assert_eq!(run.journal_version, limited_version);
        assert_eq!(run.attention.budget_limited, 1);
        assert_eq!(run.attention.running, 1);
        assert_eq!(run.attention.awaiting_decision, 1);
        assert_eq!(run.links.len(), 1);
    });
}

#[test]
fn sidebar_cache_tracks_unknown_resolution_stop_and_archive_across_runs() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 2).await;
        let first = sidebar(&harness).await;
        assert_eq!(first.runs.len(), 1);
        start(&harness, RUN_B, 1).await;
        let both = sidebar(&harness).await;
        assert_eq!(both.runs.len(), 2);
        assert_eq!(find(&both, RUN_A).status, RunStatus::Active);
        assert_eq!(find(&both, RUN_B).status, RunStatus::Active);
        assert_eq!(find(&both, RUN_A).attention, RunAttention::default());

        let op_a = operation(RUN_A, 0, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_A, vec![op_a.clone()]).await;
        let attempt_a = claim(&harness, RUN_A, &op_a.id, "chat-a").await;
        confirm(&harness, RUN_A, &op_a.id, attempt_a, "chat-a").await;
        let after_a = sidebar(&harness).await;
        assert_eq!(find(&after_a, RUN_A).attention.running, 1);
        assert!(find(&after_a, RUN_A).has_unresolved_attempts);
        assert_eq!(find(&after_a, RUN_A).links.len(), 1);
        assert_eq!(find(&after_a, RUN_B).attention, RunAttention::default());
        assert!(!find(&after_a, RUN_B).has_unresolved_attempts);
        assert!(find(&after_a, RUN_B).links.is_empty());

        harness
            .journal
            .settle(SettleRequest {
                run_id: RUN_A.into(),
                operation_id: op_a.id.clone(),
                attempt: attempt_a,
                outcome: AttemptOutcome::Settled {
                    settlement: Settlement::Failed {
                        reason: "Synthetic failure.".into(),
                    },
                },
            })
            .await
            .unwrap();
        let after_failed = sidebar(&harness).await;
        let run_a = find(&after_failed, RUN_A);
        assert_eq!(run_a.attention.running, 0);
        assert_eq!(run_a.attention.failed, 1);
        assert!(!run_a.has_unresolved_attempts);
        assert_eq!(run_a.links.len(), 1);

        let op_b = operation(RUN_B, 0, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_B, vec![op_b.clone()]).await;
        let attempt_b = claim(&harness, RUN_B, &op_b.id, "chat-b").await;
        confirm(&harness, RUN_B, &op_b.id, attempt_b, "chat-b").await;
        let version_b = version(&harness, RUN_B).await;
        harness
            .journal
            .settle(SettleRequest {
                run_id: RUN_B.into(),
                operation_id: op_b.id.clone(),
                attempt: attempt_b,
                outcome: AttemptOutcome::Unknown {
                    reason: "Synthetic disconnect.".into(),
                },
            })
            .await
            .unwrap();
        let after_unknown = sidebar(&harness).await;
        let run_b = find(&after_unknown, RUN_B);
        assert_eq!(run_b.attention.unknown, 1);
        assert_eq!(run_b.attention.running, 0);
        assert!(run_b.has_unresolved_attempts);
        assert_eq!(run_b.journal_version, version_b + 1);
        assert_eq!(run_b.links.len(), 1);
        assert_eq!(find(&after_unknown, RUN_A).attention.failed, 1);

        harness
            .journal
            .reconcile(ReconcileRequest {
                run_id: RUN_B.into(),
                operation_id: op_b.id.clone(),
                attempt: attempt_b,
                settlement: Settlement::Failed {
                    reason: "Reconciled failure.".into(),
                },
            })
            .await
            .unwrap();
        let after_reconcile = sidebar(&harness).await;
        let run_b = find(&after_reconcile, RUN_B);
        assert_eq!(run_b.attention.unknown, 0);
        assert_eq!(run_b.attention.failed, 1);
        assert!(!run_b.has_unresolved_attempts);
        assert_eq!(run_b.links.len(), 1);

        harness
            .journal
            .stop(StopRequest {
                receipt: receipt("stop-a"),
                run_id: RUN_A.into(),
            })
            .await
            .unwrap();
        let after_stop = sidebar(&harness).await;
        assert_eq!(find(&after_stop, RUN_A).status, RunStatus::Stopped);
        assert_eq!(find(&after_stop, RUN_B).status, RunStatus::Active);

        harness
            .journal
            .archive(ArchiveRequest {
                receipt: receipt("archive-a"),
                run_id: RUN_A.into(),
            })
            .await
            .unwrap();
        let after_archive = sidebar(&harness).await;
        assert!(find(&after_archive, RUN_A).is_archived);
        assert_eq!(find(&after_archive, RUN_B).attention.failed, 1);
    });
}

#[test]
fn sidebar_cache_survives_noop_rollback_and_cancelled_reads() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 1).await;
        let decision = operation(RUN_A, 0, "review", WorkflowOperationKind::UserDecision);
        let agent = operation(RUN_A, 1, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_A, vec![decision, agent.clone()]).await;
        let attempt = claim(&harness, RUN_A, &agent.id, "chat-a").await;
        confirm(&harness, RUN_A, &agent.id, attempt, "chat-a").await;
        let warm = sidebar(&harness).await;
        assert_eq!(find(&warm, RUN_A).attention.awaiting_decision, 1);
        assert_eq!(find(&warm, RUN_A).attention.running, 1);

        let batch = harness
            .journal
            .record_signal_batch(SignalBatchRequest {
                run_id: RUN_A.into(),
                producer_operation_id: agent.id.clone(),
                attempt,
                items: Vec::new(),
            })
            .await
            .unwrap();
        assert!(batch.is_empty());
        assert_eq!(sidebar(&harness).await, warm);

        let rolled_back = harness
            .journal
            .commit(
                RUN_A.into(),
                JournalCommit {
                    expected_version: version(&harness, RUN_A).await,
                    operations: vec![operation(
                        RUN_A,
                        4,
                        "review",
                        WorkflowOperationKind::UserDecision,
                    )],
                    subscriptions: Vec::new(),
                    deliveries: vec![NewDelivery {
                        producer_operation_id: "missing-producer".into(),
                        signal_id: "finding".into(),
                        item_key: "item".into(),
                        subscription_id: "missing-subscription".into(),
                        operation_id: "missing-operation".into(),
                    }],
                    terminal: None,
                },
            )
            .await;
        assert_eq!(
            rolled_back.unwrap_err().kind,
            WorkflowStoreErrorKind::Invalid
        );
        assert_eq!(sidebar(&harness).await, warm);

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(
            harness
                .journal
                .sidebar_summaries(&cancelled)
                .await
                .unwrap_err()
                .kind,
            WorkflowStoreErrorKind::Cancelled
        );
        assert!(harness.journal.is_available());
        assert_eq!(sidebar(&harness).await, warm);

        harness
            .journal
            .settle(SettleRequest {
                run_id: RUN_A.into(),
                operation_id: agent.id.clone(),
                attempt,
                outcome: AttemptOutcome::Settled {
                    settlement: Settlement::Failed {
                        reason: "Synthetic failure.".into(),
                    },
                },
            })
            .await
            .unwrap();
        let after_failed = sidebar(&harness).await;
        let run = find(&after_failed, RUN_A);
        assert_eq!(run.attention.running, 0);
        assert_eq!(run.attention.failed, 1);
        assert!(!run.has_unresolved_attempts);
        assert_eq!(run.links.len(), 1);

        let stop = StopRequest {
            receipt: receipt("stop-a"),
            run_id: RUN_A.into(),
        };
        harness.journal.stop(stop.clone()).await.unwrap();
        let stopped = sidebar(&harness).await;
        assert_eq!(find(&stopped, RUN_A).status, RunStatus::Stopped);
        harness.journal.stop(stop).await.unwrap();
        assert_eq!(sidebar(&harness).await, stopped);
    });
}

async fn assert_sidebar_misses(harness: &Harness, expected: usize) -> SidebarSnapshot {
    let cached = harness.journal.cached_sidebar_run_count().await;
    let snapshot = sidebar(harness).await;
    assert_eq!(snapshot.revision, harness.journal.revision());
    assert_eq!(snapshot.runs.len(), 2);
    assert_eq!(cached + expected, snapshot.runs.len());
    assert_eq!(
        harness.journal.cached_sidebar_run_count().await,
        snapshot.runs.len()
    );
    snapshot
}

#[test]
fn definition_and_receipt_commits_advance_revision_without_rescanning_runs() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 1).await;
        start(&harness, RUN_B, 1).await;
        assert_sidebar_misses(&harness, 2).await;
        let journal = &harness.journal;
        let warm = journal.revision();
        journal
            .publish(PublishRequest {
                receipt: receipt("publish"),
                definition_id: "review".into(),
                name: "Review".into(),
                expected_head: None,
                bundle: pinned_bundle(),
            })
            .await
            .unwrap();
        assert_eq!(journal.revision(), warm + 1);
        assert_sidebar_misses(&harness, 0).await;
        journal
            .delete_definition(DeleteDefinitionRequest {
                receipt: receipt("delete"),
                definition_id: "review".into(),
                expected_head: 1,
            })
            .await
            .unwrap();
        assert_eq!(journal.revision(), warm + 2);
        assert_sidebar_misses(&harness, 0).await;
        let closed = journal
            .close_triggered_start(
                receipt("close"),
                "review".into(),
                1,
                WorkflowRunOrigin::Schedule {
                    schedule_id: "schedule-1".into(),
                    slot_utc: "2025-01-02T00:00:00.000Z".into(),
                },
            )
            .await
            .unwrap();
        assert!(closed.is_none());
        assert_eq!(journal.revision(), warm + 3);
        assert_sidebar_misses(&harness, 0).await;

        let agent = operation(RUN_A, 0, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_A, vec![agent.clone()]).await;
        assert_sidebar_misses(&harness, 1).await;
        claim(&harness, RUN_A, &agent.id, "chat-a").await;
        assert_sidebar_misses(&harness, 1).await;
    });
}

#[test]
fn ambiguous_writes_and_discontinuous_neutral_commits_reset_warm_entries() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 1).await;
        start(&harness, RUN_B, 1).await;
        assert_sidebar_misses(&harness, 2).await;
        let journal = &harness.journal;
        for (ids, expected) in [
            (vec![RUN_A, RUN_A], 1),
            (vec![RUN_A, RUN_B, RUN_A], 2),
            (vec![], 2),
        ] {
            journal
                .write(Class::Normal, move |db, changes, _| {
                    db.execute(
                        "UPDATE workflow_runs SET summary_json=summary_json WHERE id=?",
                        [RUN_A],
                    )?;
                    for id in ids {
                        changes.mark_run(id);
                    }
                    Ok(())
                })
                .await
                .unwrap();
            assert_sidebar_misses(&harness, expected).await;
        }
        let revision = journal.revision();
        for previous in [revision - 2, revision, revision + 1] {
            journal
                .read_cancellable(&CancellationToken::new(), move |_, cache| {
                    cache.commit(previous, SidebarChange::Unchanged);
                    cache.commit(revision, SidebarChange::Unchanged);
                    Ok(())
                })
                .await
                .unwrap();
            assert_sidebar_misses(&harness, 2).await;
        }
    });
}

async fn assert_signal_refresh(harness: &Harness, before: &SidebarSnapshot) -> SidebarSnapshot {
    let after = assert_sidebar_misses(harness, 0).await;
    assert_eq!(after.revision, before.revision + 1);
    let mut expected = find(before, RUN_A).clone();
    let current = find(&after, RUN_A);
    assert!(current.updated_at > expected.updated_at);
    expected.updated_at.clone_from(&current.updated_at);
    expected.journal_version += 1;
    assert_eq!(current, &expected);
    after
}

#[test]
fn signals_and_intake_refresh_run_metadata_without_rescanning_details() {
    use garcon_js::clock::ManualClock;
    use std::rc::Rc;

    let workspace = tempfile::tempdir().unwrap();
    let mut harness = Harness::open(workspace.path());
    let clock = Rc::new(ManualClock::new(1_735_776_000_000));
    harness.journal.clock = clock.clone();
    harness.block(async {
        let journal = &harness.journal;
        let mut producer = snapshot(1);
        producer.program.actions[0].signals.insert(
            "finding".into(),
            BTreeMap::from([("text".into(), WorkflowFieldType::Text)]),
        );
        journal
            .start_run(StartRunRequest {
                receipt: receipt("start-producer"),
                run_id: RUN_A.into(),
                source: RunSource::Unsaved {
                    bundle: Box::new(pinned_bundle()),
                },
                snapshot: producer,
            })
            .await
            .unwrap();
        start(&harness, RUN_B, 1).await;
        let agent = operation(RUN_A, 0, "research", WorkflowOperationKind::Agent);
        journal
            .commit(
                RUN_A.into(),
                JournalCommit {
                    expected_version: 0,
                    operations: vec![agent.clone()],
                    subscriptions: vec![NewSubscription {
                        producer_operation_id: agent.id.clone(),
                        signal_id: "finding".into(),
                        subscription_id: "verify".into(),
                    }],
                    deliveries: Vec::new(),
                    terminal: None,
                },
            )
            .await
            .unwrap();
        let attempt = claim(&harness, RUN_A, &agent.id, "chat-a").await;
        confirm(&harness, RUN_A, &agent.id, attempt, "chat-a").await;
        let warm = assert_sidebar_misses(&harness, 2).await;
        assert_eq!(find(&warm, RUN_A).attention.running, 1);
        assert_eq!(find(&warm, RUN_A).links.len(), 1);

        clock.advance(1000);
        let data = BTreeMap::from([("text".into(), json!("first"))]);
        journal
            .record_signal(SignalRequest {
                run_id: RUN_A.into(),
                producer_operation_id: agent.id.clone(),
                attempt,
                signal_id: "finding".into(),
                item_key: "first".into(),
                digest: workflow_data_digest(&data),
                data,
            })
            .await
            .unwrap();
        let single = assert_signal_refresh(&harness, &warm).await;

        clock.advance(1000);
        journal
            .record_signal_batch(SignalBatchRequest {
                run_id: RUN_A.into(),
                producer_operation_id: agent.id.clone(),
                attempt,
                items: vec![SignalBatchItem {
                    signal_id: "finding".into(),
                    item_key: "second".into(),
                    data: BTreeMap::from([("text".into(), json!("second"))]),
                }],
            })
            .await
            .unwrap();
        let batch = assert_signal_refresh(&harness, &single).await;
        journal
            .settle(SettleRequest {
                run_id: RUN_A.into(),
                operation_id: agent.id.clone(),
                attempt,
                outcome: AttemptOutcome::Settled {
                    settlement: Settlement::Succeeded {
                        result: json!({"text": "done"}),
                        checkpoint: Some(CheckpointCapture {
                            route: Box::new(crate::workflows::records::CheckpointRoute {
                                agent_id: "claude".into(),
                                selection:
                                    garcon_contract::start_selection::ResolvedModelSelection {
                                        model: "synthetic-model".into(),
                                        api_provider_id: None,
                                        model_endpoint_id: None,
                                        model_protocol: None,
                                    },
                            }),
                            executor_id: "remote-a".into(),
                            chat_id: "chat-a".into(),
                            view_id: "view-1".into(),
                            ordinal: 7,
                            source_turn_id: reservation("chat-a").turn_id,
                            anchor_ordinal: 6,
                            agent_ownership_epoch: "00000000-0000-4000-8000-000000000003".into(),
                        }),
                    },
                },
            })
            .await
            .unwrap();
        let settled = assert_sidebar_misses(&harness, 1).await;
        assert_eq!(settled.revision, batch.revision + 1);
        assert_eq!(find(&settled, RUN_A).attention.running, 0);

        clock.advance(1000);
        let closed = journal
            .close_intake(CloseIntakeRequest {
                run_id: RUN_A.into(),
                producer_operation_id: agent.id,
                attempt,
                signal_id: "finding".into(),
            })
            .await
            .unwrap();
        assert_eq!(closed.items, 2);
        assert_signal_refresh(&harness, &settled).await;
    });
}

#[test]
fn per_run_storage_survives_restart_and_retains_receipts_after_deletion() {
    let workspace = tempfile::tempdir().unwrap();
    let id = "1796947943196000";
    let dir = workspace.path().join("workflow-runs").join(id);
    let harness = Harness::open(workspace.path());
    harness.block(async {
        assert_eq!(harness.highest_run_id, 0);
        start(&harness, id, u32::MAX).await;
        assert!(dir.join("artifacts").is_dir());
        assert_eq!(
            harness
                .journal
                .begin_deletion(receipt("delete"), id.into(), None)
                .await
                .unwrap_err()
                .kind,
            WorkflowStoreErrorKind::Conflict
        );
        harness
            .journal
            .stop(StopRequest {
                receipt: receipt("stop"),
                run_id: id.into(),
            })
            .await
            .unwrap();
        harness
            .journal
            .archive(ArchiveRequest {
                receipt: receipt("archive"),
                run_id: id.into(),
            })
            .await
            .unwrap();
        harness.journal.close().await;
    });
    let central = rusqlite::Connection::open(workspace.path().join("workflows.sqlite")).unwrap();
    assert!(!central.prepare("SELECT 1 FROM sqlite_schema WHERE name IN ('workflow_events','workflow_attempts','execution_state')").unwrap().exists([]).unwrap());
    let journal = rusqlite::Connection::open(dir.join("journal.sqlite")).unwrap();
    assert!(
        journal
            .prepare("SELECT 1 FROM workflow_events WHERE run_id=?")
            .unwrap()
            .exists([id])
            .unwrap()
    );
    assert!(
        journal
            .prepare("SELECT 1 FROM frozen_source")
            .unwrap()
            .exists([])
            .unwrap()
    );
    drop(journal);
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let journal = &harness.journal;
        assert_eq!(harness.highest_run_id, 1_796_947_943_196_000);
        let retry = StartRunRequest {
            receipt: receipt(&format!("start-{id}")),
            run_id: "1796947943196001".into(),
            source: RunSource::Unsaved {
                bundle: Box::new(pinned_bundle()),
            },
            snapshot: snapshot(1),
        };
        assert_eq!(
            journal
                .start_run(retry.clone())
                .await
                .unwrap()
                .result
                .run_id,
            id
        );
        let archived = journal
            .sidebar_summaries(&CancellationToken::new())
            .await
            .unwrap();
        assert!(find(&archived, id).is_archived);
        journal
            .begin_deletion(receipt("delete"), id.into(), None)
            .await
            .unwrap();
        journal.finish_deletion(receipt("delete")).await.unwrap();
        journal.finish_deletion(receipt("delete")).await.unwrap();
        assert!(sidebar(&harness).await.runs.is_empty());
        assert!(!dir.exists());
        assert!(journal.run(id.into()).await.unwrap().is_none());
        assert_eq!(
            journal.start_run(retry).await.unwrap_err().kind,
            WorkflowStoreErrorKind::NotFound
        );
        assert!(
            !workspace
                .path()
                .join("workflow-runs/1796947943196001")
                .exists()
        );
        start(&harness, "1796947943195999", 1).await;
        journal.close().await;
    });
    let reopened = Harness::open(workspace.path());
    assert_eq!(reopened.highest_run_id, 1_796_947_943_196_000);
}

#[test]
fn warm_access_and_cold_sidebar_do_not_open_journals_or_scan_attempts() {
    use std::sync::{Arc, atomic::AtomicUsize};
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 1).await;
        start(&harness, RUN_B, 1).await;
        harness.journal.close().await;
    });
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        harness
            .journal
            .trace_statements(move |sql| {
                if sql.contains("ATTACH DATABASE") || sql.contains("FROM workflow_attempts") {
                    observed.fetch_add(1, Ordering::Relaxed);
                }
            })
            .await;
        for _ in 0..2 {
            assert_eq!(sidebar(&harness).await.runs.len(), 2);
        }
        assert_eq!(count.load(Ordering::Relaxed), 0);
        let op = operation(RUN_A, 0, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_A, vec![op.clone()]).await;
        count.store(0, Ordering::Relaxed);
        for _ in 0..10 {
            assert_eq!(
                harness
                    .journal
                    .operations(RUN_A.into(), None)
                    .await
                    .unwrap()
                    .items
                    .len(),
                1
            );
        }
        assert_eq!(count.load(Ordering::Relaxed), 0);
        claim(&harness, RUN_A, &op.id, "chat").await;
        harness
            .journal
            .stop(StopRequest {
                receipt: receipt("stop"),
                run_id: RUN_A.into(),
            })
            .await
            .unwrap();
        assert_eq!(
            harness
                .journal
                .begin_deletion(receipt("delete"), RUN_A.into(), None)
                .await
                .unwrap_err()
                .kind,
            WorkflowStoreErrorKind::Conflict
        );
    });
}

#[test]
fn branch_conflict_preserves_archive_and_references_before_any_deletion() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 1).await;
        start(&harness, RUN_B, 1).await;
        let op = operation(RUN_B, 0, "research", WorkflowOperationKind::Agent);
        commit(&harness, RUN_B, vec![op.clone()]).await;
        claim(&harness, RUN_B, &op.id, "child").await;
        let journal = &harness.journal;
        journal
            .stop(StopRequest {
                receipt: receipt("stop"),
                run_id: RUN_A.into(),
            })
            .await
            .unwrap();
        let revision = journal.revision();
        let result = journal
            .begin_deletion(receipt("delete"), RUN_A.into(), Some(vec!["child".into()]))
            .await;
        assert_eq!(result.unwrap_err().kind, WorkflowStoreErrorKind::Conflict);
        assert_eq!(journal.revision(), revision);
        assert!(
            journal
                .run_summary(RUN_A.into())
                .await
                .unwrap()
                .archived_at
                .is_none()
        );
        assert!(journal.references_chat("child"));
        assert!(journal.deletion(receipt("delete")).await.unwrap().is_none());
        assert!(journal.pending_deletions().await.unwrap().is_empty());
    });
}

#[test]
fn deletion_replays_the_original_owned_set_and_completed_outcome_after_restart() {
    for children in [None, Some(vec!["parent".to_owned(), "child".to_owned()])] {
        let workspace = tempfile::tempdir().unwrap();
        let harness = Harness::open(workspace.path());
        let intent = harness.block(async {
            start(&harness, RUN_A, 1).await;
            start(&harness, RUN_B, 1).await;
            let journal = &harness.journal;
            journal
                .stop(StopRequest {
                    receipt: receipt("stop"),
                    run_id: RUN_A.into(),
                })
                .await
                .unwrap();
            let intent = journal
                .begin_deletion(receipt("delete"), RUN_A.into(), children.clone())
                .await
                .unwrap();
            assert!(!intent.completed);
            assert_eq!(intent.children, children);
            assert!(
                journal
                    .run_summary(RUN_A.into())
                    .await
                    .unwrap()
                    .archived_at
                    .is_some()
            );
            journal.close().await;
            intent
        });
        let reopened = Harness::open(workspace.path());
        reopened.block(async {
            let journal = &reopened.journal;
            assert_eq!(
                journal.pending_deletions().await.unwrap().as_slice(),
                std::slice::from_ref(&intent)
            );
            if children.is_some() {
                let op = operation(RUN_B, 0, "research", WorkflowOperationKind::Agent);
                commit(&reopened, RUN_B, vec![op.clone()]).await;
                let late = journal
                    .claim(ClaimRequest {
                        run_id: RUN_B.into(),
                        operation_id: op.id,
                        reservation: reservation("child"),
                    })
                    .await;
                assert_eq!(late.unwrap_err().kind, WorkflowStoreErrorKind::Conflict);
                assert!(!journal.references_chat("child"));
            }
            let remaining = children.as_ref().map(|_| vec!["parent".to_owned()]);
            assert_eq!(
                journal
                    .begin_deletion(receipt("delete"), RUN_A.into(), remaining)
                    .await
                    .unwrap(),
                intent
            );
            let fresh = journal
                .begin_deletion(receipt("other"), RUN_A.into(), None)
                .await
                .unwrap();
            assert!(fresh.children.is_none());
            assert_eq!(
                journal.deletion(receipt("delete")).await.unwrap_err().kind,
                WorkflowStoreErrorKind::IdempotencyConflict
            );
            journal.finish_deletion(receipt("other")).await.unwrap();
            journal.close().await;
        });
        let final_open = Harness::open(workspace.path());
        final_open.block(async {
            let journal = &final_open.journal;
            assert!(journal.pending_deletions().await.unwrap().is_empty());
            let revision = journal.revision();
            let completed = journal.deletion(receipt("other")).await.unwrap().unwrap();
            assert!(completed.completed);
            assert!(completed.children.is_none());
            journal.finish_deletion(receipt("other")).await.unwrap();
            let changed = Receipt {
                intent_digest: receipt("different").intent_digest,
                ..receipt("delete")
            };
            assert_eq!(
                journal
                    .begin_deletion(changed, RUN_B.into(), children.clone())
                    .await
                    .unwrap_err()
                    .kind,
                WorkflowStoreErrorKind::IdempotencyConflict
            );
            assert!(journal.run(RUN_B.into()).await.unwrap().is_some());
            assert_eq!(journal.revision(), revision);
        });
    }
}

#[test]
fn run_switches_validate_each_attachment_and_reuse_warm_reads() {
    use std::sync::{Arc, atomic::AtomicUsize};

    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        start(&harness, RUN_A, 1).await;
        start(&harness, RUN_B, 1).await;
        let validations = Arc::new(AtomicUsize::new(0));
        let observed = validations.clone();
        harness
            .journal
            .trace_statements(move |sql| {
                if sql.contains("FROM execution.sqlite_schema") {
                    observed.fetch_add(1, Ordering::Relaxed);
                }
            })
            .await;
        for id in [RUN_A, RUN_A, RUN_B, RUN_A] {
            version(&harness, id).await;
        }
        assert_eq!(validations.load(Ordering::Relaxed), 3);
        harness.journal.close().await;
    });
}

#[test]
fn rejected_journal_does_not_block_the_next_run_switch() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let path = workspace
        .path()
        .join("workflow-runs")
        .join(RUN_A)
        .join("journal.sqlite");
    harness.block(async {
        start(&harness, RUN_A, 1).await;
        start(&harness, RUN_B, 1).await;
        for change in [
            "UPDATE execution_state SET evaluator_version='unknown'",
            "CREATE TABLE unexpected (value TEXT)",
        ] {
            let journal = rusqlite::Connection::open(&path).unwrap();
            journal
                .execute(
                    "UPDATE execution_state SET evaluator_version=?",
                    [WorkflowSemanticsVersion::Monty.as_str()],
                )
                .unwrap();
            journal.execute_batch(change).unwrap();
            drop(journal);
            assert_eq!(
                harness.journal.run(RUN_A.into()).await.unwrap_err().kind,
                WorkflowStoreErrorKind::IncompatibleSchema
            );
            version(&harness, RUN_B).await;
        }
        harness.journal.close().await;
    });
}

#[test]
fn stop_cancels_a_queued_workflow_answer_and_retry_before_commit() {
    use super::support::pending;
    use crate::workflows::records::{DecideRequest, RetryRequest};
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.block(async {
        let mut run = snapshot(3);
        let mut review = agent_action("review");
        review.kind = WorkflowActionKind::UserDecision;
        review
            .choices
            .push(garcon_contract::workflows::WorkflowChoice {
                id: "yes".into(),
                fields: Default::default(),
            });
        run.program.actions.push(review);
        h.journal
            .start_run(StartRunRequest {
                receipt: receipt("start"),
                run_id: RUN_A.into(),
                source: RunSource::Unsaved {
                    bundle: Box::new(pinned_bundle()),
                },
                snapshot: run,
            })
            .await
            .unwrap();
        let decision = operation(RUN_A, 0, "review", WorkflowOperationKind::UserDecision);
        let agent = operation(RUN_A, 1, "research", WorkflowOperationKind::Agent);
        commit(&h, RUN_A, vec![decision.clone(), agent.clone()]).await;
        let attempt = claim(&h, RUN_A, &agent.id, "chat-a").await;
        h.journal
            .settle(SettleRequest {
                run_id: RUN_A.into(),
                operation_id: agent.id.clone(),
                attempt,
                outcome: AttemptOutcome::Settled {
                    settlement: Settlement::Failed {
                        reason: "Failed".into(),
                    },
                },
            })
            .await
            .unwrap();
        let before = version(&h, RUN_A).await;
        let (enter, entered) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::sync_channel(1);
        let held = h
            .journal
            .worker
            .reserve(Class::Normal, &CancellationToken::new())
            .await
            .unwrap()
            .submit(
                move |_| {
                    enter.send(()).unwrap();
                    wait.recv().unwrap();
                    ((), None::<crate::workflows::store::WorkflowCommit>)
                },
                None::<()>,
            )
            .unwrap();
        entered.await.unwrap();
        let signal = CancellationToken::new();
        let answer = DecideRequest {
            receipt: receipt("answer"),
            run_id: RUN_A.into(),
            operation_id: decision.id,
            choice_id: "yes".into(),
            fields: Default::default(),
            selections: vec![],
            bypass_settings: None,
            approve_bypass: false,
        };
        let retry = RetryRequest {
            receipt: receipt("retry"),
            run_id: RUN_A.into(),
            operation_id: agent.id,
            attempt,
        };
        let mut deciding = Box::pin(h.journal.decide_with_signal(answer.clone(), &signal));
        let mut retrying = Box::pin(h.journal.retry_with_signal(retry.clone(), false, &signal));
        pending(deciding.as_mut()).await;
        pending(retrying.as_mut()).await;
        signal.cancel();
        release.send(()).unwrap();
        held.await.unwrap();
        assert!(deciding.await.is_err());
        assert!(retrying.await.is_err());
        assert_eq!(version(&h, RUN_A).await, before);
        h.journal.decide(answer).await.unwrap();
        h.journal.retry(retry).await.unwrap();
    });
}
