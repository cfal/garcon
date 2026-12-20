use garcon_contract::workflows::WorkflowRunOrigin;
use garcon_stores::workflows::records::PublishRequest;

use super::*;

#[test]
fn resume_charges_once_and_stop_revokes_the_admitted_late_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
decision = user_decision(name="decide", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    accepted = await wf.resume_chat("1700000000000001", "Continue the sample.")
    await wf.ask(decision, { "turn": accepted["turn_id"]})
    return accepted["turn_id"]

workflow(name="Resume", run=run)
"#,
                1,
            )
            .await;
        harness.driver.wake(RUN);
        harness
            .until_operations("decision", |ops| pending_decisions(ops).len() == 1)
            .await;
        assert_eq!(harness.run().await.summary.budget.launches_used, 1);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert!(attempts[0].reservation.is_none());
        assert_eq!(attempts[0].status, AttemptStatus::Succeeded);
        let dispatch = harness.workspace.resume_fence.borrow().clone().unwrap();
        assert!(
            dispatch(),
            "a recorded receipt is not a closed dispatch fence"
        );
        let fence = harness.driver.fence(RUN);
        assert!(harness.stop().await.is_empty());
        harness.driver.cancel_workspace_call(RUN);
        drop(fence);
        assert!(
            !dispatch(),
            "a durable Stop revokes the pending provider dispatch"
        );
        assert_eq!(harness.workspace.calls.borrow().len(), 1);
        harness.close().await;
    });
}

#[test]
fn exhausted_resume_blocks_without_claim_or_admission() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"

async def run(wf, inputs):
    return await wf.resume_chat("1700000000000001", "Continue the sample.")

workflow(name="Resume", run=run)
"#,
                0,
            )
            .await;
        harness.driver.wake(RUN);
        harness
            .until_operations("budget limited", |ops| {
                ops.iter()
                    .any(|op| op.status == WorkflowOperationStatus::BudgetLimited)
            })
            .await;
        until("driver idle after the limit", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert!(harness.attempts().await.is_empty());
        assert!(harness.workspace.calls.borrow().is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        harness.close().await;
    });
}

const SCHEDULE: &str = r#"

async def run(wf, inputs):
    return await wf.schedule("1700000000000001", { "at": "2027-01-01T00:00:00Z", "busy": "skip", "body": "Check the sample."})

workflow(name="Schedule", run=run)
"#;

#[test]
fn a_snapshot_without_controller_consent_cannot_claim_a_scheduled_prompt() {
    on_local(async {
        let harness = Harness::open().await;
        let mut request = harness.start_request(SCHEDULE, 1);
        request.snapshot.snapshot_version = 1;
        harness.journal.start_run(request).await.unwrap();
        harness.driver.wake(RUN);
        let run = harness
            .until_run("missing controller approval", |run| {
                run.summary.status == RunStatus::Blocked
            })
            .await;
        let Some(RunTerminal::Blocked { diagnostic }) = run.terminal else {
            panic!("expected a blocked run");
        };
        assert_eq!(diagnostic.code, "workflow-controller-authorization");
        assert!(harness.workspace.calls.borrow().is_empty());
        assert!(harness.attempts().await.is_empty());
        assert_eq!(run.summary.budget.launches_used, 0);
        harness.close().await;
    });
}

#[test]
fn exhausted_schedule_does_not_claim_or_submit_a_prompt() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SCHEDULE, 0).await;
        harness.driver.wake(RUN);
        harness
            .until_operations("schedule is budget limited", |ops| {
                ops.iter()
                    .any(|op| op.status == WorkflowOperationStatus::BudgetLimited)
            })
            .await;
        until("driver idle", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert!(harness.attempts().await.is_empty());
        assert!(harness.workspace.calls.borrow().is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        harness.close().await;
    });
}

#[test]
fn schedule_spends_one_credit_at_claim_and_stop_revokes_a_waiting_write() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SCHEDULE, 1).await;
        let (release, held) = oneshot::channel();
        harness.workspace.hold.replace(Some(held));
        harness.driver.wake(RUN);
        until("claimed schedule waiting for custody", || {
            harness.workspace.calls.borrow().len() == 1
        })
        .await;
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert!(attempts[0].reservation.is_none());
        assert_eq!(harness.run().await.summary.budget.launches_used, 1);
        let fence = harness.driver.fence(RUN);
        assert!(harness.stop().await.is_empty());
        harness.driver.cancel_workspace_call(RUN);
        drop(fence);
        release.send(()).unwrap();
        until("driver idle after Stop", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert_eq!(harness.workspace.scheduled.get(), 0);
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        assert_eq!(harness.run().await.summary.budget.launches_used, 1);
        harness.close().await;
    });
}

const SEND: &str = r#"
next_step = user_decision(name="continue", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    delivery = await wf.send_message(["1700000000000001", "1700000000000002"], "Synthetic message.")
    await wf.ask(next_step, {})
    return { "first": delivery["recipients"][0]["status"], "second": delivery["recipients"][1]["status"]}

workflow(name="Send", run=run)
"#;

#[test]
fn rejected_abandon_releases_queued_send_but_committed_abandon_revokes_it() {
    on_local(async {
        let harness = Harness::open().await;
        harness.workspace.uncertain_send.set(true);
        harness.start(SEND, 0).await;
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("unknown delivery beside queued recipient", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Unknown)
            })
            .await;
        let queued = harness.workspace.queued_send.take().unwrap();
        let admission = harness.workspace.send_fence.take().unwrap();
        let version = harness.run().await.summary.journal_version;
        assert!((queued.is_current)());
        assert!((queued.fence_wait)().is_none());

        let abandon = |id, expected_version| AbandonRequest {
            receipt: receipt(id),
            run_id: RUN.into(),
            operation_id: attempts[0].operation_id.clone(),
            attempt: attempts[0].number,
            expected_version,
        };
        let fence = harness.driver.fence(RUN);
        let mut waiting = (queued.fence_wait)().unwrap();
        assert!(futures::poll!(&mut waiting).is_pending());
        assert!(!admission());
        assert!((queued.is_current)());
        let rejected = harness
            .journal
            .abandon(abandon("stale-abandon", version - 1))
            .await
            .unwrap_err();
        assert_eq!(rejected.kind, WorkflowStoreErrorKind::StaleVersion);
        assert!(futures::poll!(&mut waiting).is_pending());
        drop(fence);
        tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap();
        assert!((queued.is_current)());
        assert!(admission());
        assert!((queued.fence_wait)().is_none());

        let fence = harness.driver.fence(RUN);
        let mut waiting = (queued.fence_wait)().unwrap();
        assert!(futures::poll!(&mut waiting).is_pending());
        let abandoned = harness
            .journal
            .abandon(abandon("current-abandon", version))
            .await
            .unwrap();
        harness.driver.cancel_workspace_call(RUN);
        harness
            .driver
            .cancel_claimed(abandoned.result.claimed)
            .await;
        tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap();
        assert!(!(queued.is_current)());
        drop(fence);
        assert!(!admission());
        assert_eq!(harness.run().await.summary.status, RunStatus::Abandoned);
        harness.close().await;
    });
}

#[test]
fn queued_send_keeps_its_fence_after_success_but_stop_revokes_it() {
    on_local(async {
        let active = Harness::open().await;
        active.start(SEND, 0).await;
        active.driver.wake(RUN);
        active
            .until_operations("decision after send", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        let dispatch = active.workspace.send_fence.borrow().clone().unwrap();
        let queued = active.workspace.queued_send.take().unwrap();
        assert!(dispatch());
        let fence = active.driver.fence(RUN);
        let mut waiting = (queued.fence_wait)().unwrap();
        assert!(futures::poll!(&mut waiting).is_pending());
        assert!(active.stop().await.is_empty());
        active.driver.cancel_workspace_call(RUN);
        tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap();
        assert!(!(queued.is_current)());
        drop(fence);
        assert!(!dispatch());
        active.close().await;

        let completed = Harness::open().await;
        completed
            .start(
                r#"

async def run(wf, inputs):
    delivery = await wf.send_message(["1700000000000001"], "Synthetic message.")
    return delivery["recipients"][0]["status"]

workflow(name="Send", run=run)
"#,
                0,
            )
            .await;
        completed.driver.wake(RUN);
        completed
            .until_run("completed send", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        let dispatch = completed.workspace.send_fence.borrow().clone().unwrap();
        let queued = completed.workspace.queued_send.take().unwrap();
        assert!(dispatch());
        let fence = completed.driver.fence(RUN);
        let mut waiting = (queued.fence_wait)().unwrap();
        assert!(futures::poll!(&mut waiting).is_pending());
        completed.driver.seal();
        tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap();
        assert!(!(queued.is_current)());
        assert!(!dispatch());
        drop(fence);
        completed.close().await;
    });
}

#[test]
fn a_partial_send_replays_ordered_receipts_without_sending_again() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SEND, 0).await;
        harness.driver.wake(RUN);
        let operations = harness
            .until_operations("decision after send", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        assert_eq!(harness.workspace.sent.get(), 1);
        let (harness, opened) = harness.restart().await;
        harness.driver.recover(&opened).await;
        harness
            .decide(
                &pending_decisions(&operations)[0].id,
                "yes",
                WorkflowData::new(),
            )
            .await;
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!({"first":"queued", "second":"rejected"})
            })
        );
        assert_eq!(harness.workspace.sent.get(), 0);
        assert_eq!(run.summary.budget.launches_used, 0);
        harness.close().await;
    });
}

#[test]
fn an_unknown_send_keeps_all_receipts_does_not_retry_or_advance() {
    on_local(async {
        let harness = Harness::open().await;
        harness.workspace.uncertain_send.set(true);
        harness.start(SEND, 0).await;
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("unknown delivery", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Unknown)
            })
            .await;
        assert_eq!(attempts.len(), 1);
        let events = harness.journal.events(RUN.into(), None).await.unwrap();
        assert!(events.events.iter().any(|item| matches!(&item.event,
            JournalEventKind::Unknown { workspace_result: Some(WorkflowWorkspaceResult::SendMessage { recipients }), .. }
                if recipients.len() == 2
                    && recipients[0].status == garcon_contract::script_result::ScriptMessageEffectStatus::Queued
                    && recipients[1].status == garcon_contract::script_result::ScriptMessageEffectStatus::Unknown)));
        assert!(pending_decisions(&harness.operations().await).is_empty());
        assert_eq!(harness.workspace.sent.get(), 1);
        let (harness, opened) = harness.restart().await;
        harness.driver.recover(&opened).await;
        harness.driver.wake(RUN);
        until("driver idle after replay", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert!(harness.workspace.calls.borrow().is_empty());
        assert!(pending_decisions(&harness.operations().await).is_empty());
        harness.close().await;
    });
}

#[test]
fn durable_stop_fences_a_send_waiting_for_destination_custody() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SEND, 0).await;
        let (release, held) = oneshot::channel();
        harness.workspace.hold.replace(Some(held));
        harness.driver.wake(RUN);
        until("the held delivery", || {
            harness.workspace.calls.borrow().len() == 1
        })
        .await;
        let fence = harness.driver.fence(RUN);
        harness.stop().await;
        harness.driver.cancel_workspace_call(RUN);
        drop(fence);
        release.send(()).unwrap();
        until("driver idle after Stop", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert_eq!(harness.workspace.sent.get(), 0);
        assert!(pending_decisions(&harness.operations().await).is_empty());
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        harness.close().await;
    });
}

#[test]
fn admission_only_records_one_charged_launch_without_waiting_for_the_terminal() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
worker = agent(name="worker", prompt="Inspect the sample.")
async def run(wf, inputs):
    child = await wf.start_chat(worker, {})
    return { "chat_id": child["chat_id"], "turn_id": child["turn_id"]}

workflow(name="Admit", run=run)
"#,
                1,
            )
            .await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let dispatch = harness.managed.dispatched(0);
        let run = harness
            .until_run("admitted without a terminal", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!({"chat_id": dispatch.turn.chat_id, "turn_id": dispatch.turn.turn_id}),
            })
        );
        assert_eq!(run.summary.budget.launches_used, 1);
        assert!(harness.managed.watches.borrow().is_empty());
        assert!(harness.managed.stops().is_empty());
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn workspace_read_is_recorded_without_a_launch_and_is_not_repeated_at_restart() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
review = user_decision(name="review", prompt="Continue?", choices=[{"id": "yes"}])
async def run(wf, inputs):
    chats = await wf.list_chats({ "limit": 1 })
    return { "count": chats["page"]["total"], "approved": (await wf.ask(review, {}))["choice"] }

workflow(name="Read", run=run)
"#,
                0,
            )
            .await;
        harness.driver.wake(RUN);
        let operations = harness
            .until_operations("review after the read", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        assert_eq!(harness.workspace.calls.borrow().len(), 1);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert!(attempts[0].reservation.is_none());
        assert_eq!(attempts[0].status, AttemptStatus::Succeeded);
        let (harness, opened) = harness.restart().await;
        harness.driver.recover(&opened).await;
        harness
            .decide(
                &pending_decisions(&operations)[0].id,
                "yes",
                WorkflowData::new(),
            )
            .await;
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!({"count":0,"approved":"yes"})
            })
        );
        assert!(harness.workspace.calls.borrow().is_empty());
        assert_eq!(run.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn workspace_read_that_returns_after_stop_cannot_settle_successfully() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
worker = agent(name="worker", prompt="Inspect the sample.")
async def run(wf, inputs):
    await wf.list_chats({ "limit": 1 })
    return (await wf.run(worker, {}))["text"]

workflow(name="Read then work", run=run)
"#,
                1,
            )
            .await;
        let (release, held) = oneshot::channel();
        harness.workspace.hold.replace(Some(held));
        harness.driver.wake(RUN);
        until("the active workspace read", || {
            harness.workspace.calls.borrow().len() == 1
        })
        .await;
        let fence = harness.driver.fence(RUN);
        assert!(harness.stop().await.is_empty());
        harness.driver.cancel_workspace_call(RUN);
        drop(fence);
        release.send(()).unwrap();
        let attempts = harness
            .until_attempts("the read cancellation", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

async fn start_scheduled(
    harness: &Harness,
    mut request: StartRunRequest,
    origin: WorkflowRunOrigin,
) {
    let RunSource::Draft { bundle } = request.source else {
        unreachable!()
    };
    let published = harness
        .journal
        .publish(PublishRequest {
            receipt: receipt("publish-scheduled"),
            definition_id: "scheduled".into(),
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
        ] {
            let harness = Harness::open().await;
            let profile = if origin == WorkflowRunOrigin::Manual {
                garcon_contract::script_permissions::ScriptTurnProfile::Interactive
            } else {
                garcon_contract::script_permissions::ScriptTurnProfile::Unattended
            };
            if origin == WorkflowRunOrigin::Manual {
                harness.start(FORK, 2).await;
            } else {
                start_scheduled(&harness, harness.start_request(FORK, 2), origin).await;
            }
            harness.driver.wake(RUN);
            harness.until_dispatched(1).await;
            harness
                .managed
                .succeed(&harness.managed.dispatched(0).turn, "Draft");
            harness.until_dispatched(2).await;
            let fork = harness.managed.dispatched(1);
            assert_eq!(harness.managed.dispatched(0).script_profile, profile);
            assert_eq!(fork.script_profile, profile);
            assert_eq!(fork.fork_policy, Some(expected));
            harness.managed.succeed(&fork.turn, "Edited");
            harness.close().await;
        }
    });
}
