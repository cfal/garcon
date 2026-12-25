use garcon_contract::{script_permissions::ScriptPermissions, workflows::WorkflowRunOrigin};
use garcon_stores::workflows::records::PublishRequest;

use super::*;

#[test]
fn resume_charges_once_and_stop_revokes_the_admitted_late_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    accepted = await wf.resume_chat("1700000000000001", "Continue the sample.")
    await wf.ask("Continue?", name="decide", choices=[{"id": "yes"}], data={ "turn": accepted["turn_id"]})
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
        let receipt = attempts[0].receipt.as_ref().unwrap();
        assert_eq!(receipt.chat_id, "1700000000000001");
        assert_eq!(
            receipt.turn_id,
            attempts[0].reservation.as_ref().unwrap().turn_id
        );
        assert_eq!(attempts[0].status, AttemptStatus::Succeeded);
        let dispatch = harness.workspace.resume_fence.borrow().clone().unwrap();
        assert!(
            dispatch(),
            "a recorded receipt is not a closed dispatch fence"
        );
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        assert!(claimed.is_empty());
        harness.driver.cancel_run(RUN, claimed).await;
        drop(fence);
        assert!(
            !dispatch(),
            "a durable Stop revokes the pending provider dispatch"
        );
        let stops = harness.managed.stops();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].chat_id.as_str(), receipt.chat_id);
        assert_eq!(stops[0].turn_id, receipt.turn_id);
        harness.close().await;
    });
}

#[test]
fn chat_script_permission_widening_during_resume_fences_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .workspace
            .chat_script_permissions
            .replace(ScriptPermissions::OFF);
        let (release, held) = oneshot::channel();
        harness.workspace.resume_hold.replace(Some(held));
        harness
            .start(
                r#"
async def run(wf, inputs):
    return await wf.resume_chat("1700000000000001", "Continue the sample.")

workflow(name="Resume", run=run)
"#,
                1,
            )
            .await;
        harness.driver.wake(RUN);
        until("the held resume dispatch", || {
            harness.workspace.resume_calls.get() == 1
        })
        .await;
        let captured = harness.attempts().await;
        assert_eq!(
            captured[0]
                .resolved_settings
                .as_ref()
                .and_then(|settings| settings.script_permissions.as_ref()),
            Some(&garcon_contract::script_permissions::ScriptLimit::Preset(
                garcon_contract::script_permissions::ScriptPreset::Off
            ))
        );
        harness
            .workspace
            .chat_script_permissions
            .replace(ScriptPermissions::default());
        release.send(()).expect("the resume dispatch is held");
        let attempts = harness
            .until_attempts("the widened policy refusal", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert_eq!(
            attempts[0]
                .resolved_settings
                .as_ref()
                .and_then(|settings| settings.script_permissions.as_ref()),
            Some(&garcon_contract::script_permissions::ScriptLimit::Preset(
                garcon_contract::script_permissions::ScriptPreset::Off
            ))
        );
        assert!(harness.workspace.resume_inputs.borrow().is_empty());
        assert!(harness.workspace.resume_fence.borrow().is_none());
        assert_eq!(harness.managed.count(), 0);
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
        assert!(harness.workspace.resume_fence.borrow().is_none());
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
        harness
            .journal
            .start_run(WorkflowRunOrigin::Manual, request)
            .await
            .unwrap();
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

const SUBMISSIONS: &str = r#"
async def run(wf, inputs):
    first = await wf.start_chat("First message.")
    second = await wf.start_chat("Second message.")
    await wf.ask("Continue?", name="continue", choices=[{"id": "yes"}])
    return [first["receipt_id"], second["receipt_id"]]

workflow(name="Submissions", run=run)
"#;

async fn partial_delivery(harness: &Harness) -> Vec<AttemptRecord> {
    harness.managed.reply(Reply::Accept);
    harness.managed.reply(Reply::Uncertain);
    harness.start(SUBMISSIONS, 2).await;
    harness.driver.wake(RUN);
    let attempts = harness
        .until_attempts("unknown second delivery", |attempts| {
            attempts.len() == 2
                && attempts
                    .iter()
                    .any(|attempt| attempt.status == AttemptStatus::Unknown)
        })
        .await;
    let mut ordered = attempts;
    ordered.sort_by_key(|attempt| attempt.status == AttemptStatus::Unknown);
    assert_eq!(ordered[0].status, AttemptStatus::Succeeded);
    assert!(ordered[0].receipt.is_some());
    assert!(ordered[1].receipt.is_none());
    ordered
}

#[test]
fn only_committed_abandon_cancels_the_admitted_script_continuation() {
    on_local(async {
        let harness = Harness::open().await;
        let attempts = partial_delivery(&harness).await;
        let first = harness.managed.dispatched(0).turn;
        let continuation = harness.managed.link_continuation(&first);
        let version = harness.run().await.summary.journal_version;
        let abandon = |id, expected_version| AbandonRequest {
            receipt: receipt(id),
            run_id: RUN.into(),
            operation_id: attempts[1].operation_id.clone(),
            attempt: attempts[1].number,
            expected_version,
        };
        let fence = harness.driver.fence(RUN);
        let mut waiting = Box::pin(harness.driver.wait_unfenced(RUN));
        assert!(futures::poll!(&mut waiting).is_pending());
        let rejected = harness
            .journal
            .abandon(abandon("stale-abandon", version - 1))
            .await
            .unwrap_err();
        assert_eq!(rejected.kind, WorkflowStoreErrorKind::StaleVersion);
        assert!(futures::poll!(&mut waiting).is_pending());
        drop(fence);
        assert!(
            tokio::time::timeout(Duration::from_secs(3), waiting)
                .await
                .unwrap()
        );
        assert!(harness.managed.stops().is_empty());
        let fence = harness.driver.fence(RUN);
        let abandoned = harness
            .journal
            .abandon(abandon("current-abandon", version))
            .await
            .unwrap();
        let release = harness.managed.hold_first_stop();
        tokio::join!(
            harness.driver.abandon_run(RUN, abandoned.result.claimed),
            async {
                until("continuation stop requested", || {
                    harness.managed.stops().contains(&continuation)
                })
                .await;
                assert!(
                    harness
                        .managed
                        .watches
                        .borrow()
                        .contains_key(first.chat_id.as_str())
                );
                release.send(()).unwrap();
            }
        );
        drop(fence);
        let stops = harness.managed.stops();
        assert!(!stops.contains(&first));
        until("all abandoned observers released", || {
            harness.managed.watches.borrow().is_empty()
                && harness.driver.state.borrow().attempts.is_empty()
        })
        .await;
        assert_eq!(harness.attempts().await[1].status, AttemptStatus::Unknown);
        assert_eq!(harness.run().await.summary.status, RunStatus::Abandoned);
        harness.close().await;
    });
}

#[test]
fn abandon_stops_a_detached_started_receipt_without_a_live_attempt() {
    on_local(async {
        let harness = Harness::open().await;
        let attempts = partial_delivery(&harness).await;
        let first = harness.managed.dispatched(0).turn;
        let fence = harness.driver.fence(RUN);
        harness.driver.retire_observers(RUN);
        until("attempt observers retired", || {
            harness.managed.watches.borrow().is_empty()
                && harness.driver.state.borrow().attempts.is_empty()
        })
        .await;
        let abandoned = harness
            .journal
            .abandon(AbandonRequest {
                receipt: receipt("abandon-detached"),
                run_id: RUN.into(),
                operation_id: attempts[1].operation_id.clone(),
                attempt: attempts[1].number,
                expected_version: harness.run().await.summary.journal_version,
            })
            .await
            .unwrap();
        assert!(abandoned.result.claimed.is_empty());
        assert!(
            harness
                .journal
                .pending_turns(RUN.into())
                .await
                .unwrap()
                .is_empty()
        );
        harness
            .driver
            .abandon_run(RUN, abandoned.result.claimed)
            .await;
        drop(fence);
        assert_eq!(harness.managed.stops(), vec![first]);
        assert!(harness.run().await.outstanding.can_archive);
        harness.close().await;
    });
}

#[test]
fn stop_revokes_both_started_turns_after_their_receipts_are_recorded() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SUBMISSIONS, 2).await;
        harness.driver.wake(RUN);
        harness
            .until_operations("decision after submissions", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        assert!(claimed.is_empty());
        harness.driver.cancel_run(RUN, claimed).await;
        drop(fence);
        let stops = harness.managed.stops();
        assert_eq!(stops.len(), 2);
        for index in 0..2 {
            let turn = harness.managed.dispatched(index).turn;
            assert!(stops.contains(&turn));
            harness.managed.emit(
                &turn,
                ManagedTurnEvent::Settled {
                    evidence: ManagedTurnEvidence::Interrupted,
                },
            );
        }
        let attempts = harness
            .until_attempts("both exact interruptions", |attempts| {
                attempts.len() == 2
                    && attempts.iter().all(|attempt| {
                        attempt.turn.as_ref().is_some_and(|turn| {
                            turn.status()
                                == garcon_contract::workflows::WorkflowTurnStatus::Interrupted
                        })
                    })
            })
            .await;
        assert!(
            attempts
                .iter()
                .all(|attempt| attempt.status == AttemptStatus::Succeeded)
        );
        let run = harness.run().await;
        assert_eq!(run.outstanding.unknown_attempts, 0);
        assert!(run.outstanding.can_archive);
        harness.close().await;
    });
}

#[test]
fn replay_preserves_receipt_order_without_resubmitting_either_prompt() {
    on_local(async {
        let harness = Harness::open().await;
        harness.managed.reply(Reply::Accept);
        harness.managed.reply(Reply::Refuse);
        harness.start(SUBMISSIONS, 3).await;
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("refused second submission", |attempts| {
                attempts
                    .iter()
                    .any(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        let refused = attempts
            .iter()
            .find(|attempt| attempt.status == AttemptStatus::Failed)
            .unwrap();
        assert!(refused.receipt.is_none());
        assert!(pending_decisions(&harness.operations().await).is_empty());
        harness
            .journal
            .retry(RetryRequest {
                receipt: receipt("retry"),
                run_id: RUN.into(),
                operation_id: refused.operation_id.clone(),
                attempt: refused.number,
            })
            .await
            .unwrap();
        harness.driver.wake(RUN);
        let operations = harness
            .until_operations("decision after submissions", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        let attempts = harness.attempts().await;
        assert_eq!(harness.managed.count(), 3);
        assert_ne!(
            harness.managed.dispatched(1).turn,
            harness.managed.dispatched(2).turn
        );
        let ids = [0, 2].map(|index| {
            let turn = harness.managed.dispatched(index).turn;
            let receipt = attempts
                .iter()
                .filter_map(|attempt| attempt.receipt.as_ref())
                .find(|receipt| receipt.turn_id == turn.turn_id)
                .unwrap();
            receipt.receipt_id.clone()
        });
        assert_ne!(ids[0], ids[1]);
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
            Some(RunTerminal::Completed { result: json!(ids) })
        );
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(run.summary.budget.launches_used, 3);
        harness.close().await;
    });
}

#[test]
fn unknown_delivery_preserves_prior_receipt_without_retry_or_advance() {
    on_local(async {
        let harness = Harness::open().await;
        let attempts = partial_delivery(&harness).await;
        assert!(pending_decisions(&harness.operations().await).is_empty());
        assert_eq!(harness.managed.count(), 2);
        let (harness, opened) = harness.restart().await;
        harness.driver.recover(&opened).await;
        harness.driver.wake(RUN);
        until("driver idle after replay", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert_eq!(harness.managed.count(), 0);
        let replayed = harness.attempts().await;
        assert_eq!(replayed.len(), 2);
        assert!(
            replayed
                .iter()
                .any(|attempt| attempt.receipt == attempts[0].receipt)
        );
        assert!(
            replayed
                .iter()
                .any(|attempt| attempt.status == AttemptStatus::Unknown)
        );
        assert!(pending_decisions(&harness.operations().await).is_empty());
        harness.close().await;
    });
}

#[test]
fn durable_stop_fences_a_nonblocking_submission_waiting_for_admission() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SUBMISSIONS, 2).await;
        let release = harness.managed.hold_before_fence();
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        harness.driver.cancel_run(RUN, claimed).await;
        drop(fence);
        release.send(()).unwrap();
        until("driver idle after Stop", || {
            harness.managed.watches.borrow().is_empty()
        })
        .await;
        assert_eq!(harness.managed.accepted.get(), 0);
        assert_eq!(harness.managed.count(), 1);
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
async def run(wf, inputs):
    child = await wf.start_chat("Inspect the sample.", name="worker")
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
        assert!(dispatch.watched);
        until("completed run releases its observer", || {
            harness.managed.watches.borrow().is_empty()
        })
        .await;
        assert!(harness.managed.stops().is_empty());
        assert_eq!(harness.managed.count(), 1);
        assert!(run.outstanding.can_archive);
        let (harness, opened) = harness.restart().await;
        harness.driver.recover(&opened).await;
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Completed);
        assert_eq!(run.outstanding.unknown_attempts, 0);
        assert!(run.outstanding.can_archive);
        assert!(harness.attempts().await[0].turn.is_none());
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
async def run(wf, inputs):
    chats = await wf.list_chats(limit=1)
    return { "count": chats["total"], "approved": (await wf.ask("Continue?", name="review", choices=[{"id": "yes"}]))["choice"] }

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
async def run(wf, inputs):
    await wf.list_chats(limit=1)
    return (await wf.start_chat_blocking("Inspect the sample.", name="worker"))["text"]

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
    let RunSource::Unsaved { bundle } = request.source else {
        unreachable!()
    };
    let published = harness
        .journal
        .publish(PublishRequest {
            receipt: receipt("publish-scheduled"),
            definition_id: "scheduled".into(),
            name: request.snapshot.name.clone(),
            expected_head: None,
            bundle: *bundle,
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
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="writer")
    return await wf.fork(draft["checkpoint"], "Edit.", name="editor")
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
