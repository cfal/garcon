use garcon_contract::{chat_types::ToolUseChatMessage, workflows::WorkflowRunOrigin};
use garcon_ledger::contracts::{LedgerPermissionLifecycle, LedgerPermissionTool};
use garcon_stores::workflows::records::{PublishRequest, ReconcileRequest, Settlement};

use crate::workflows::projection::run_page_view;

use super::super::pr_permissions::PERMISSION_TIMEOUT;
use super::*;

async fn start_pr(harness: &Harness, source: &str, launches: u32, head: &str) {
    let mut request = harness.start_request(source, launches);
    if head != "a" {
        request.run_id = "next-review".into();
        request.receipt = receipt("start-next-review");
    }
    start_automatic(harness, request, head, pull_request_origin(head)).await;
}

fn pull_request_origin(head: &str) -> WorkflowRunOrigin {
    WorkflowRunOrigin::PullRequest {
        trigger_id: "trigger".into(),
        claim_id: format!("claim-{head}"),
        repo_id: "repo".into(),
        pr_number: 7,
        observed_head: head.repeat(40),
    }
}

async fn start_automatic(
    harness: &Harness,
    mut request: StartRunRequest,
    head: &str,
    origin: WorkflowRunOrigin,
) {
    let RunSource::Draft { bundle } = request.source else {
        unreachable!()
    };
    let published = harness
        .journal
        .publish(PublishRequest {
            receipt: receipt(&format!("publish-{head}")),
            definition_id: format!("review-{head}"),
            name: request.snapshot.name.clone(),
            expected_head: None,
            bundle,
        })
        .await
        .unwrap();
    request.source = RunSource::Published {
        definition_id: published.definition_id,
        revision: published.revision,
    };
    harness
        .journal
        .start_triggered_run(request, origin, &CancellationToken::new())
        .await
        .unwrap();
}

#[test]
fn only_manual_runs_dispatch_forks_with_approved_destination_permissions() {
    const FORK: &str = r#"
writer = agent(name="writer", prompt="Draft.")
editor = agent(name="editor", prompt="Edit.")
async def run(wf, inputs):
    draft = await wf.run(writer, {})
    return await wf.fork(editor, draft["checkpoint"], {})
workflow(name="Fork", run=run)
"#;
    on_local(async {
        let schedule = WorkflowRunOrigin::Schedule {
            schedule_id: "synthetic".into(),
            slot_utc: "2026-12-12T00:00:00.000Z".into(),
        };
        for (origin, expected) in [
            (
                WorkflowRunOrigin::Manual,
                ManagedForkPermissionPolicy::ApprovedDestination,
            ),
            (schedule, ManagedForkPermissionPolicy::SourceCeiling),
            (
                pull_request_origin("a"),
                ManagedForkPermissionPolicy::SourceCeiling,
            ),
        ] {
            let harness = Harness::open().await;
            if origin == WorkflowRunOrigin::Manual {
                harness.start(FORK, 2).await;
            } else {
                start_automatic(&harness, harness.start_request(FORK, 2), "a", origin).await;
            }
            harness.driver.wake(RUN);
            harness.until_dispatched(1).await;
            harness
                .managed
                .succeed(&harness.managed.dispatched(0).turn, "Draft");
            harness.until_dispatched(2).await;
            let fork = harness.managed.dispatched(1);
            assert_eq!(fork.fork_policy, Some(expected));
            harness.managed.succeed(&fork.turn, "Edited");
            harness.close().await;
        }
    });
}

fn request_permission(managed: &FakeManaged, turn: &ManagedTurnKey) {
    managed.permissions.borrow().get(turn).unwrap().observe(
        "view-a",
        &LedgerPermissionLifecycle::Requested {
            permission_occurrence_id: "permission-1".into(),
            requested_tool: LedgerPermissionTool::ToolUse(Box::new(ToolUseChatMessage::Bash {
                timestamp: "2025-01-02T00:00:00.000Z".into(),
                tool_id: "tool".into(),
                command: "true".into(),
                description: None,
            })),
            options: vec![],
            reason: None,
        },
    );
}

async fn advance(duration: Duration) {
    tokio::time::pause();
    tokio::time::advance(duration).await;
    tokio::time::resume();
}

#[test]
fn pr_permission_expiry_stops_a_producer_waiting_on_a_transient_signal_fence() {
    on_local(async {
        let harness = Harness::open().await;
        let steps = &harness.managed.signal_scripts;
        steps.enabled.set(true);
        start_pr(&harness, super::signals::SIGNAL_FAN_OUT, 1, "a").await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        request_permission(&harness.managed, &turn);
        let fence = harness.driver.fence(RUN);
        super::signals::queue_signal_script(&harness, &turn);
        until("signal script waiting for admission", || {
            steps.received.get() == 1
        })
        .await;
        advance(PERMISSION_TIMEOUT).await;
        until("exact Stop despite the transient fence", || {
            !harness.managed.stops().is_empty()
        })
        .await;
        assert_eq!(
            harness.managed.stops().as_slice(),
            std::slice::from_ref(&turn)
        );
        assert!(steps.calls.borrow().is_empty());
        assert_eq!(harness.run().await.summary.status, RunStatus::Failed);
        harness.managed.succeed(&turn, "Too late.");
        drop(fence);
        harness
            .until_attempts("failed producer settlement", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        let evidence = harness.journal.events(RUN.into(), None).await.unwrap();
        assert!(!evidence.events.iter().any(|entry| matches!(
            entry.event,
            JournalEventKind::Signal { .. } | JournalEventKind::IntakeClosed { .. }
        )));
        harness.close().await;
    });
}

#[test]
fn timed_out_pr_turn_retries_only_exact_stop_and_fences_late_valid_review() {
    on_local(async {
        let harness = Harness::open().await;
        let release_ack = harness.managed.hold_after_acceptance();
        start_pr(&harness, ONE_AGENT, 1, "a").await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        harness
            .managed
            .stop_outcomes
            .borrow_mut()
            .push_back(ManagedStopOutcome::Failed);
        request_permission(&harness.managed, &turn);
        advance(Duration::from_secs(30 * 60 - 1)).await;
        assert!(harness.managed.stops().is_empty());
        advance(Duration::from_secs(1)).await;
        until("first timed out Stop", || {
            harness.managed.stops().len() == 1
        })
        .await;
        let failed = harness.run().await;
        assert_eq!(failed.summary.status, RunStatus::Failed);
        assert!(
            matches!(failed.terminal, Some(RunTerminal::Failed { diagnostic })
            if diagnostic.code == "pr-review-permission-timeout")
        );
        assert!(
            harness
                .journal
                .has_outstanding_pr_turn(RUN.into())
                .await
                .unwrap()
        );
        advance(Duration::from_secs(30)).await;
        until("retried exact Stop", || harness.managed.stops().len() == 2).await;
        assert_eq!(harness.managed.stops(), [turn.clone(), turn.clone()]);
        assert_eq!(*harness.managed.fenced_stops.borrow(), [true, true]);
        drop(release_ack);
        harness.managed.succeed(
            &turn,
            &format!("Synthetic review.\nReviewed commit: {}", "a".repeat(40)),
        );
        harness
            .until_attempts("failed late settlement", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        assert!(
            !harness
                .journal
                .has_outstanding_pr_turn(RUN.into())
                .await
                .unwrap()
        );
        assert_eq!(harness.run().await.summary.status, RunStatus::Failed);
        assert_eq!(harness.managed.count(), 1);
        let (reopened, opened) = harness.restart().await;
        reopened.driver.recover(&opened).await;
        assert_eq!(reopened.run().await.summary.status, RunStatus::Failed);
        assert!(
            !reopened
                .journal
                .has_outstanding_pr_turn(RUN.into())
                .await
                .unwrap()
        );
        assert_eq!(reopened.managed.count(), 0);
        start_pr(&reopened, ONE_AGENT, 1, "b").await;
        reopened.driver.wake("next-review");
        reopened.until_dispatched(1).await;
        let next_turn = reopened.managed.dispatched(0).turn;
        reopened.managed.succeed(&next_turn, "Synthetic follow-up.");
        for _ in 0..WAIT_STEPS {
            let next = reopened
                .journal
                .run_summary("next-review".into())
                .await
                .unwrap();
            if next.status == RunStatus::Completed {
                break;
            }
            tokio::time::sleep(WAIT_STEP).await;
        }
        assert_eq!(
            reopened
                .journal
                .run_summary("next-review".into())
                .await
                .unwrap()
                .status,
            RunStatus::Completed
        );
        reopened.close().await;
    });
}

#[test]
fn cold_restart_with_a_pending_pr_permission_never_recovers_a_postable_result() {
    for expired in [false, true] {
        on_local(async {
            let harness = Harness::open().await;
            start_pr(&harness, ONE_AGENT, 1, "a").await;
            harness.driver.wake(RUN);
            harness.until_dispatched(1).await;
            let turn = harness.managed.dispatched(0).turn;
            request_permission(&harness.managed, &turn);
            if expired {
                advance(Duration::from_secs(30 * 60)).await;
                until("Stop before restart", || {
                    !harness.managed.stops().is_empty()
                })
                .await;
            }
            let (reopened, opened) = harness.restart().await;
            reopened.driver.recover(&opened).await;
            let run = reopened.run().await;
            let code = if expired {
                "pr-review-permission-timeout"
            } else {
                "pr-review-interrupted"
            };
            assert!(
                matches!(run.terminal, Some(RunTerminal::Failed { diagnostic }) if diagnostic.code == code)
            );
            assert_eq!(reopened.attempts().await[0].status, AttemptStatus::Unknown);
            assert!(run.outstanding.can_abandon);
            assert_eq!(reopened.managed.count(), 0);
            assert!(reopened.managed.stops().is_empty());
            assert!(
                reopened
                    .journal
                    .has_outstanding_pr_turn(RUN.into())
                    .await
                    .unwrap()
            );
            let operation = reopened.operations().await.remove(0);
            let abandoned = reopened
                .journal
                .abandon(AbandonRequest {
                    receipt: receipt("abandon-interrupted-review"),
                    run_id: RUN.into(),
                    operation_id: operation.id,
                    attempt: 1,
                    expected_version: run.summary.journal_version,
                })
                .await
                .unwrap();
            assert_eq!(abandoned.run.status, RunStatus::Abandoned);
            assert!(
                !reopened
                    .journal
                    .has_outstanding_pr_turn(RUN.into())
                    .await
                    .unwrap()
            );
            reopened.close().await;
        });
    }
}

#[test]
fn pr_workflows_refuse_detached_agent_start_without_dispatching() {
    on_local(async {
        let harness = Harness::open().await;
        let detached = r#"
worker = agent(name="worker", prompt="Inspect the sample.")
async def run(wf, inputs):
    await wf.send_message(["1700000000000001"], "Synthetic message.")
    return (await wf.start_agent(worker, {}))["chat_id"]

workflow(name="Detached review", run=run)
"#;
        start_pr(&harness, detached, 1, "a").await;
        harness.driver.wake(RUN);
        let run = harness
            .until_run("detached agent refusal", |run| {
                run.summary.status == RunStatus::Failed
            })
            .await;
        assert!(
            matches!(run.terminal, Some(RunTerminal::Failed { diagnostic }) if diagnostic.code == "pr-review-detached-agent")
        );
        assert_eq!(harness.managed.count(), 0);
        assert!(harness.managed.stops().is_empty());
        assert_eq!(harness.workspace.sent.get(), 1);
        let dispatch = harness.workspace.send_fence.borrow().clone().unwrap();
        assert!(!dispatch());
        harness.close().await;
    });
}

#[test]
fn permission_timeout_revokes_claimed_workspace_write_without_undoing_completed_write() {
    on_local(async {
        let harness = Harness::open().await;
        let source = r#"
agent_review = agent(name="review", prompt="Inspect the sample.")
approval = user_decision(name="approval", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    await wf.schedule("1700000000000001", { "at": "2027-01-01T00:00:00Z", "busy": "skip", "body": "Record the completed schedule."})
    async def review(branch):
        return (await branch.run(agent_review, {}))["text"]
    async def workspace(branch):
        await branch.ask(approval, {})
        return await branch.schedule("1700000000000001", { "at": "2027-01-01T00:00:00Z", "busy": "skip", "body": "Do not dispatch this schedule after failure."})
    return await wf.parallel({"review": review, "workspace": workspace})

workflow(name="Review with schedule", run=run)
"#;
        let other = r#"

async def run(wf, inputs):
    return await wf.schedule("1700000000000002", { "at": "2027-01-01T00:00:00Z", "busy": "skip", "body": "Independent effect."})

workflow(name="Unrelated schedule", run=run)
"#;
        start_pr(&harness, source, 3, "a").await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        assert_eq!(harness.workspace.scheduled.get(), 1);
        let operations = harness
            .until_operations("workspace decision", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        let (release_write, held_write) = oneshot::channel();
        harness.workspace.hold.replace(Some(held_write));
        harness
            .decide(
                &pending_decisions(&operations)[0].id,
                "yes",
                WorkflowData::new(),
            )
            .await;
        until("second schedule after claim and before dispatch", || {
            harness.workspace.calls.borrow().len() == 2
        })
        .await;
        let attempts = harness.attempts().await;
        assert!(attempts.iter().any(
            |attempt| attempt.reservation.is_none() && attempt.status == AttemptStatus::Claimed
        ));

        let remaining = harness.driver.workspace_gate.available_permits();
        assert_eq!(remaining, super::super::WORKSPACE_CONCURRENCY - 1);
        let permits = harness
            .driver
            .workspace_gate
            .try_acquire_many(u32::try_from(remaining).unwrap())
            .unwrap();
        start_pr(&harness, other, 1, "b").await;
        harness.driver.wake("next-review");
        until("unrelated workspace call waiting for admission", || {
            harness
                .driver
                .state
                .borrow()
                .workspace_calls
                .keys()
                .any(|(run, _)| run == "next-review")
        })
        .await;
        let other_fence = harness.driver.fence("next-review");
        drop(permits);
        until("unrelated workspace call waiting for its own fence", || {
            harness.driver.workspace_gate.available_permits() == remaining
        })
        .await;
        assert_eq!(harness.workspace.calls.borrow().len(), 2);
        let _held_interrupt = harness.managed.hold_first_stop();
        request_permission(&harness.managed, &turn);
        advance(Duration::from_secs(30 * 60)).await;
        until("exact interrupt waiting for a reply", || {
            harness.managed.stops() == [turn.clone()]
        })
        .await;
        assert!(!harness.driver.is_fenced(RUN));
        assert_eq!(harness.run().await.summary.status, RunStatus::Failed);
        release_write.send(()).unwrap();
        harness
            .until_attempts("claimed workspace write refused", |attempts| {
                attempts.iter().any(|attempt| {
                    attempt.reservation.is_none() && attempt.status == AttemptStatus::Failed
                })
            })
            .await;
        until(
            "workspace admission released with interrupt and unrelated fence pending",
            || {
                harness.driver.workspace_gate.available_permits()
                    == super::super::WORKSPACE_CONCURRENCY
            },
        )
        .await;
        assert_eq!(harness.workspace.scheduled.get(), 1);
        assert!(
            harness
                .journal
                .has_outstanding_pr_turn(RUN.into())
                .await
                .unwrap()
        );
        drop(other_fence);
        until("unrelated schedule unaffected", || {
            harness.workspace.scheduled.get() == 2
        })
        .await;
        assert_eq!(harness.workspace.calls.borrow().len(), 3);
        harness.managed.succeed(&turn, "Late synthetic review.");
        harness.close().await;
    });
}

#[test]
fn worker_loss_during_timeout_interrupt_stays_unknown_until_abandoned() {
    for stop_result in [
        ManagedStopOutcome::NotCurrent,
        ManagedStopOutcome::AlreadyIdle,
    ] {
        on_local(async {
            let harness = Harness::open().await;
            start_pr(&harness, ONE_AGENT, 1, "a").await;
            let release_stop = harness.managed.hold_first_stop();
            harness
                .managed
                .stop_outcomes
                .borrow_mut()
                .push_back(stop_result);
            harness.driver.wake(RUN);
            harness.until_dispatched(1).await;
            let turn = harness.managed.dispatched(0).turn;
            request_permission(&harness.managed, &turn);
            advance(Duration::from_secs(30 * 60)).await;
            until("interrupt waiting on lost worker", || {
                harness.managed.stops() == [turn.clone()]
            })
            .await;
            harness.managed.emit(
                &turn,
                ManagedTurnEvent::Settled {
                    evidence: ManagedTurnEvidence::Unknown {
                        reason: ManagedUnknownReason::CoreTerminal,
                    },
                },
            );
            harness.managed.succeed(
                &turn,
                &format!(
                    "Late synthetic review.\nReviewed commit: {}",
                    "a".repeat(40)
                ),
            );
            assert!(
                harness
                    .journal
                    .has_outstanding_pr_turn(RUN.into())
                    .await
                    .unwrap()
            );
            release_stop.send(()).unwrap();
            advance(Duration::from_secs(31)).await;
            harness
                .until_attempts("unknown after executor loss", |attempts| {
                    attempts[0].status == AttemptStatus::Unknown
                })
                .await;
            assert!(
                harness
                    .journal
                    .has_outstanding_pr_turn(RUN.into())
                    .await
                    .unwrap()
            );
            let failed = harness.run().await;
            assert_eq!(failed.summary.status, RunStatus::Failed);
            assert!(
                matches!(failed.terminal, Some(RunTerminal::Failed { diagnostic })
                if diagnostic.code == "pr-review-permission-timeout")
            );
            assert!(failed.outstanding.can_abandon);
            let operation = harness.operations().await.remove(0);
            let abandon = AbandonRequest {
                receipt: receipt("abandon-lost-worker-review"),
                run_id: RUN.into(),
                operation_id: operation.id,
                attempt: 1,
                expected_version: failed.summary.journal_version,
            };
            let abandoned = harness.journal.abandon(abandon.clone()).await.unwrap();
            assert_eq!(abandoned.run.status, RunStatus::Abandoned);
            harness
                .journal
                .reconcile(ReconcileRequest {
                    run_id: abandon.run_id.clone(),
                    operation_id: abandon.operation_id.clone(),
                    attempt: abandon.attempt,
                    settlement: Settlement::Failed {
                        reason: "Synthetic late provider terminal.".into(),
                    },
                })
                .await
                .unwrap();
            assert_eq!(
                harness.journal.abandon(abandon).await.unwrap().result,
                abandoned.result
            );
            assert!(
                !harness
                    .journal
                    .has_outstanding_pr_turn(RUN.into())
                    .await
                    .unwrap()
            );
            assert_eq!(harness.managed.count(), 1);
            harness.close().await;
        });
    }
}

#[test]
fn late_settlement_revokes_stale_abandon_for_the_exact_unknown_attempt() {
    on_local(async {
        let harness = Harness::open().await;
        let source = super::bounds::parallel_writers(3);
        start_pr(&harness, &source, 3, "a").await;
        harness.managed.reply(Reply::Uncertain);
        harness.managed.reply(Reply::Uncertain);
        harness.driver.wake(RUN);
        harness.until_dispatched(3).await;
        let attempts = harness
            .until_attempts("two uncertain turns with a claimed sibling", |attempts| {
                attempts
                    .iter()
                    .filter(|attempt| attempt.status == AttemptStatus::Unknown)
                    .count()
                    == 2
                    && attempts
                        .iter()
                        .any(|attempt| attempt.status == AttemptStatus::Claimed)
            })
            .await;
        let unknown = attempts
            .iter()
            .find(|attempt| attempt.status == AttemptStatus::Unknown)
            .unwrap();
        let turn = (0..3)
            .map(|index| harness.managed.dispatched(index).turn)
            .find(|turn| turn.turn_id == unknown.reservation.as_ref().unwrap().turn_id)
            .unwrap();
        request_permission(&harness.managed, &turn);
        advance(Duration::from_secs(30 * 60)).await;
        until("interrupt of the timed-out unknown turn", || {
            harness.managed.stops() == [turn.clone()]
        })
        .await;
        let page = harness
            .journal
            .run_page(RUN.into(), None)
            .await
            .unwrap()
            .unwrap();
        let expected_version = page.detail.summary.journal_version;
        let before = run_page_view(page);
        let trace = before
            .trace
            .iter()
            .find(|op| op.id == unknown.operation_id)
            .unwrap();
        assert_eq!(trace.attempts[0].outstanding_unknown, Some(true));
        assert!(before.outstanding.can_abandon);
        let stale = AbandonRequest {
            receipt: receipt("abandon-stale-dialog"),
            run_id: RUN.into(),
            operation_id: unknown.operation_id.clone(),
            attempt: unknown.number,
            expected_version,
        };

        harness
            .managed
            .succeed(&turn, "Synthetic late provider output.");
        harness
            .until_attempts("definite late evidence", |attempts| {
                attempts.iter().any(|attempt| {
                    attempt.operation_id == unknown.operation_id && attempt.late_outcome.is_some()
                })
            })
            .await;
        let page = harness
            .journal
            .run_page(RUN.into(), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.detail.summary.journal_version, stale.expected_version);
        let view = run_page_view(page);
        let trace = view
            .trace
            .iter()
            .find(|op| op.id == unknown.operation_id)
            .unwrap();
        let attempt = serde_json::to_value(&trace.attempts[0]).unwrap();
        assert_eq!(attempt["status"], "unknown");
        assert_eq!(attempt["outstandingUnknown"], false);
        assert_eq!(view.outstanding.unknown_attempts, 1);
        assert!(view.outstanding.can_abandon);
        assert_eq!(
            view.trace
                .iter()
                .flat_map(|op| &op.attempts)
                .filter(|attempt| attempt.outstanding_unknown == Some(true))
                .count(),
            1
        );
        assert!(view.result.is_none());
        assert_eq!(
            harness.journal.abandon(stale).await.unwrap_err().kind,
            WorkflowStoreErrorKind::Conflict
        );
        assert_eq!(harness.run().await.summary.status, RunStatus::Failed);
        assert!(
            harness
                .attempts()
                .await
                .iter()
                .any(|attempt| attempt.status == AttemptStatus::Claimed)
        );
        assert_eq!(harness.managed.stops(), [turn]);
        harness.close().await;
    });
}
