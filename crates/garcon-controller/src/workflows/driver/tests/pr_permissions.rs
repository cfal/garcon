use garcon_contract::{chat_types::ToolUseChatMessage, workflows::WorkflowRunOrigin};
use garcon_ledger::contracts::{LedgerPermissionLifecycle, LedgerPermissionTool};
use garcon_stores::workflows::records::PublishRequest;

use super::*;

async fn start_pr(
    harness: &Harness,
    source: &str,
    semantics: WorkflowSemanticsVersion,
    head: &str,
) {
    let mut request = harness.start_request(source, 1, semantics);
    if head != "a" {
        request.run_id = "next-review".into();
        request.receipt = receipt("start-next-review");
    }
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
        .start_triggered_run(
            request,
            WorkflowRunOrigin::PullRequest {
                trigger_id: "trigger".into(),
                claim_id: format!("claim-{head}"),
                repo_id: "repo".into(),
                pr_number: 7,
                observed_head: head.repeat(40),
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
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
fn timed_out_pr_turn_retries_only_exact_stop_and_fences_late_valid_review() {
    on_local(async {
        let harness = Harness::open().await;
        let release_ack = harness.managed.hold_after_acceptance();
        start_pr(&harness, ONE_AGENT, WorkflowSemanticsVersion::V1, "a").await;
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
        start_pr(&reopened, ONE_AGENT, WorkflowSemanticsVersion::V1, "b").await;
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
            start_pr(&harness, ONE_AGENT, WorkflowSemanticsVersion::V1, "a").await;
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
local worker = agent { name = "worker", prompt = "Inspect the sample." }
return workflow { name = "Detached review", run = function()
  return start_agent(worker, {}).chat_id
end }"#;
        start_pr(&harness, detached, WorkflowSemanticsVersion::V2, "a").await;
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
        harness.close().await;
    });
}
