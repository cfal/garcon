use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowBundle, WorkflowCause, WorkflowOperationKind,
    WorkflowProgram, WorkflowSemanticsVersion, WorkflowSourceRef, WorkflowTarget,
    workflow_json_digest,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::support::Harness;
use crate::workflows::{
    errors::WorkflowStoreErrorKind,
    identity::operation_id,
    records::{
        ArchiveRequest, AttemptOutcome, AttemptReservation, BudgetProbe, ClaimOutcome,
        ClaimRequest, ConfirmLinkRequest, JournalCommit, NewDelivery, NewOperation, PinnedBundle,
        Receipt, ReconcileRequest, RunAttention, RunBudget, RunConsent, RunSnapshot, RunSource,
        RunStatus, RunTargets, SettleRequest, Settlement, SidebarLink, SidebarRun, SidebarSnapshot,
        SignalBatchRequest, StartRunRequest, StopRequest,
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
        ticket_store_id: None,
        evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
        bundle_digest: pinned_bundle().digest,
        target: WorkflowTarget {
            executor_id: "remote-a".into(),
            project_path: "/synthetic/project".into(),
            agent_id: "agent-a".into(),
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
            source: RunSource::Draft {
                bundle: pinned_bundle(),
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
        .sidebar_runs(&CancellationToken::new())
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
        assert!(after_archive.runs.iter().all(|run| run.run_id != RUN_A));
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
                .sidebar_runs(&cancelled)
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
