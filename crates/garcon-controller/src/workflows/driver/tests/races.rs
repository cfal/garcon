use super::*;

#[test]
fn stop_after_the_claim_and_before_dispatch_issues_no_effect() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let fence = harness.driver.fence(RUN);
        harness.driver.wake(RUN);
        harness
            .until_attempts("the claim", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Claimed)
            })
            .await;
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        let claimed = harness.stop().await;
        assert_eq!(claimed.len(), 1);
        harness.driver.cancel_claimed(claimed).await;
        drop(fence);
        let attempts = harness
            .until_attempts("the pre-dispatch failure", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some("The run stopped before this attempt was dispatched.")
        );
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert!(harness.managed.stops().is_empty());
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        harness.close().await;
    });
}

#[test]
fn a_failed_stop_releases_the_fence_without_cancelling_the_attempt() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let fence = harness.driver.fence(RUN);
        harness.driver.wake(RUN);
        harness
            .until_attempts("the claim", |attempts| !attempts.is_empty())
            .await;
        drop(fence);
        harness.until_dispatched(1).await;
        assert!(harness.managed.dispatched(0).claimed);
        harness.close().await;
    });
}

#[test]
fn stop_after_acceptance_closes_the_fence_and_interrupts_only_the_exact_turn() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let release = harness.managed.hold_after_acceptance();
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        harness.driver.cancel_claimed(claimed).await;
        drop(fence);
        assert_eq!(harness.managed.stops(), vec![turn.clone()]);
        release.send(()).expect("the dispatch is held");
        until("the post-acceptance stop", || {
            harness.managed.stops().len() == 2
        })
        .await;
        assert_eq!(harness.managed.stops(), vec![turn.clone(), turn.clone()]);
        assert_eq!(*harness.managed.fenced_stops.borrow(), vec![true, true]);
        assert_eq!(harness.managed.accepted.get(), 1);
        harness.managed.emit(
            &turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Interrupted,
            },
        );
        harness
            .until_attempts("the interrupted attempt", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        harness.close().await;
    });
}

#[test]
fn a_refused_dispatch_waits_for_an_explicit_retry() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 3).await;
        harness.managed.reply(Reply::Refuse);
        harness.driver.wake(RUN);
        harness
            .until_attempts("the refused attempt", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        for _ in 0..3 {
            harness.driver.wake(RUN);
        }
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 1);
        let operation = harness.operations().await.remove(0);
        harness
            .journal
            .retry(RetryRequest {
                receipt: receipt("retry"),
                run_id: RUN.into(),
                operation_id: operation.id,
                attempt: 1,
            })
            .await
            .expect("an explicit retry is admitted");
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        let second = harness.managed.dispatched(1);
        assert_ne!(second.turn, harness.managed.dispatched(0).turn);
        harness.managed.succeed(&second.turn, "Retried draft");
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(run.summary.budget.launches_used, 2);
        harness.close().await;
    });
}

#[test]
fn an_uncertain_dispatch_stays_unknown_and_reconciles_late_evidence_once() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 3).await;
        harness.managed.reply(Reply::Uncertain);
        harness.driver.wake(RUN);
        harness
            .until_attempts("the unknown attempt", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Unknown)
            })
            .await;
        for _ in 0..3 {
            harness.driver.wake(RUN);
        }
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 1);
        let turn = harness.managed.dispatched(0).turn;
        harness.managed.succeed(&turn, "Late draft");
        let run = harness
            .until_run("reconciled completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("Late draft")
            })
        );
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert!(attempts[0].chat_confirmed);
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(run.summary.budget.launches_used, 1);
        harness.close().await;
    });
}

#[test]
fn unknown_turn_evidence_is_recorded_without_a_new_attempt() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 3).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        harness.managed.emit(
            &turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Unknown {
                    reason: ManagedUnknownReason::PublicationGap,
                },
            },
        );
        harness
            .until_attempts("the unknown attempt", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Unknown)
            })
            .await;
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(harness.run().await.summary.status, RunStatus::Active);
        harness.close().await;
    });
}

#[test]
fn stop_during_the_final_admission_await_issues_no_managed_start() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let release = harness.admission.hold_call(2);
        harness.driver.wake(RUN);
        until("the final admission await", || {
            harness.admission.calls.get() == 2
        })
        .await;
        harness
            .until_attempts("the claim", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Claimed)
            })
            .await;
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        harness.driver.cancel_claimed(claimed).await;
        drop(fence);
        release.send(()).expect("the admission await is held");
        let attempts = harness
            .until_attempts("the stopped attempt", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some("The run stopped before this attempt was dispatched.")
        );
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.confirmed.get(), 0);
        assert!(harness.managed.stops().is_empty());
        harness.close().await;
    });
}

#[test]
fn a_fence_raised_during_the_admission_await_forces_a_fresh_recheck() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let release = harness.admission.hold_call(2);
        harness.driver.wake(RUN);
        until("the final admission await", || {
            harness.admission.calls.get() == 2
        })
        .await;
        let fence = harness.driver.fence(RUN);
        release.send(()).expect("the admission await is held");
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.calls.get(), 2);
        drop(fence);
        harness.until_dispatched(1).await;
        assert_eq!(harness.admission.calls.get(), 3);
        assert_eq!(harness.admission.confirmed.get(), 1);
        assert!(harness.managed.dispatched(0).claimed);
        harness.close().await;
    });
}

#[test]
fn a_stale_admission_generation_is_a_definite_failure_without_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        harness.admission.refuse_confirmation.set(true);
        harness.driver.wake(RUN);
        harness
            .until_attempts("the refused attempt", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.confirmed.get(), 1);
        harness.close().await;
    });
}

#[test]
fn stop_inside_managed_admission_leaves_no_effect() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let release = harness.managed.hold_before_fence();
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        harness.driver.cancel_claimed(claimed).await;
        drop(fence);
        assert_eq!(harness.managed.stops(), vec![turn]);
        assert_eq!(*harness.managed.fenced_stops.borrow(), vec![true]);
        release.send(()).expect("the admission is held");
        let attempts = harness
            .until_attempts("the refused attempt", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        assert!(
            attempts[0]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("The dispatch was refused"))
        );
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.managed.accepted.get(), 0);
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        harness.close().await;
    });
}

#[test]
fn nonfinal_uncertainty_records_unknown_and_an_exact_terminal_reconciles_it() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        harness.managed.emit(
            &turn,
            ManagedTurnEvent::Uncertain {
                reason: ManagedUnknownReason::CoreTerminal,
            },
        );
        harness
            .until_attempts("the unknown attempt", |attempts| {
                attempts[0].status == AttemptStatus::Unknown
            })
            .await;
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 1);
        harness.managed.succeed(&turn, "Exact draft");
        let run = harness
            .until_run("reconciled completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("Exact draft")
            })
        );
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn stop_fences_every_claimed_attempt_before_waiting_on_any_interrupt() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(&super::bounds::parallel_writers(2), 2).await;
        let admission = harness.managed.hold(false, 1);
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        until("the first acceptance", || {
            harness.managed.accepted.get() == 1
        })
        .await;
        harness
            .until_attempts("two claims", |attempts| {
                attempts.len() == 2
                    && attempts
                        .iter()
                        .all(|attempt| attempt.status == AttemptStatus::Claimed)
            })
            .await;
        let interrupt = harness.managed.hold_first_stop();
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        assert_eq!(claimed.len(), 2);
        let driver = harness.driver.clone();
        let cancelling = tokio::task::spawn_local(async move {
            driver.cancel_claimed(claimed).await;
        });
        until("both exact interrupts", || {
            harness.managed.stops().len() == 2
        })
        .await;
        assert_eq!(*harness.managed.fenced_stops.borrow(), vec![true, true]);
        assert!(
            harness
                .managed
                .dispatched
                .borrow()
                .iter()
                .all(|dispatched| dispatched.fence.is_closed())
        );
        drop(fence);
        admission.send(()).expect("the second admission is held");
        harness
            .until_attempts("the fenced admission", |attempts| {
                attempts
                    .iter()
                    .any(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert_eq!(harness.managed.accepted.get(), 1);
        interrupt.send(()).expect("the first interrupt is held");
        cancelling.await.expect("cancellation finishes");
        let first = harness.managed.dispatched(0).turn;
        harness.managed.emit(
            &first,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Interrupted,
            },
        );
        harness
            .until_attempts("both settled", |attempts| {
                attempts
                    .iter()
                    .all(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        settle_quietly().await;
        assert_eq!(harness.managed.accepted.get(), 1);
        assert_eq!(harness.managed.count(), 2);
        harness.close().await;
    });
}

const COPIES: &str = r#"
local write = agent { id = "write", prompt = "Draft." }
local fix = agent { id = "fix", fork_sources = { "write" }, prompt = "Revise." }
local other = agent { id = "other", prompt = "Other." }
local gate = user_decision { id = "gate", prompt = "Go?", choices = { { id = "go" } } }
return workflow { name = "Copies", inputs = {}, run = function(wf)
  local draft = write:run({})
  return wf:parallel {
    a = function() return fix:fork(draft.checkpoint, { n = "a" }).text end,
    b = function() return fix:fork(draft.checkpoint, { n = "b" }).text end,
    c = function() gate:ask({}); return other:run({}).text end,
  }
end }"#;

#[test]
fn checkpoint_lookup_restarts_a_stale_pass_without_a_new_wake() {
    use garcon_stores::workflows::records::ExtendBudgetRequest;

    on_local(async {
        let harness = Harness::open().await;
        harness.start(COPIES, 4).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0).turn;
        let held_call = harness.admission.calls.get() + 1;
        let release = harness.admission.hold_call(held_call);
        harness.managed.succeed(&write, "First draft");
        until("first fork is preparing", || {
            harness.admission.calls.get() == held_call
        })
        .await;
        let run = harness.run().await;
        harness
            .journal
            .extend_budget(ExtendBudgetRequest {
                receipt: receipt("extend-during-fork-lookup"),
                run_id: RUN.into(),
                expected_version: run.summary.journal_version,
                budget: RunBudget {
                    launches: 5,
                    per_action: BTreeMap::new(),
                },
                consent: run.snapshot.consent,
            })
            .await
            .unwrap();
        release.send(()).unwrap();
        harness.until_dispatched(3).await;
        assert_eq!(
            harness
                .admission
                .checks
                .borrow()
                .iter()
                .filter(|check| check.action_id == "fix")
                .count(),
            5
        );
        assert_eq!(harness.run().await.summary.status, RunStatus::Active);
        for index in 1..=2 {
            let fork = harness.managed.dispatched(index);
            assert_eq!(fork.checkpoint, Some(checkpoint(&write)));
            harness.managed.succeed(&fork.turn, "Revised draft");
        }
        harness.close().await;
    });
}

#[test]
fn a_fork_refuses_a_checkpoint_that_does_not_match_its_successful_attempt() {
    use garcon_stores::workflows::records::{
        AttemptOutcome, CheckpointCapture, SettleRequest, Settlement,
    };

    on_local(async {
        let harness = Harness::open().await;
        harness.start(COPIES, 4).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0).turn;
        let attempt = harness
            .until_attempts("confirmed source", |attempts| attempts[0].chat_confirmed)
            .await
            .remove(0);
        let point = checkpoint(&write);
        harness
            .journal
            .settle(SettleRequest {
                run_id: RUN.into(),
                operation_id: attempt.operation_id,
                attempt: attempt.number,
                outcome: AttemptOutcome::Settled {
                    settlement: Settlement::Succeeded {
                        result: json!({"text":"First draft"}),
                        checkpoint: Some(CheckpointCapture {
                            executor_id: EXECUTOR.into(),
                            chat_id: point.source.chat_id.to_string(),
                            source_turn_id: "different-turn".into(),
                            view_id: point.transcript_view_id,
                            ordinal: point.ordinal,
                            anchor_ordinal: point.anchor_ordinal,
                            agent_ownership_epoch: point.agent_ownership_epoch,
                        }),
                    },
                },
            })
            .await
            .unwrap();
        harness.driver.wake(RUN);
        let run = harness
            .until_run("mismatched checkpoint blocks the fork", |run| {
                run.summary.status == RunStatus::Blocked
            })
            .await;
        assert!(
            matches!(run.terminal, Some(RunTerminal::Blocked { diagnostic })
            if diagnostic.message == "The fork checkpoint is not linked to a confirmed successful turn of this run.")
        );
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(harness.attempts().await.len(), 1);
        harness.close().await;
    });
}

#[test]
fn copy_only_fork_uncertainty_releases_its_watch_and_stays_unknown() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(COPIES, 6).await;
        harness.managed.watch_limit.set(Some(2));
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0).turn;
        harness.managed.reply(Reply::ForkCopyUncertain);
        harness.managed.reply(Reply::ForkCopyUncertain);
        harness.managed.succeed(&write, "First draft");
        harness.until_dispatched(3).await;
        let attempts = harness
            .until_attempts("two copy-only unknowns", |attempts| {
                attempts.len() == 3
                    && attempts
                        .iter()
                        .filter(|attempt| attempt.status == AttemptStatus::Unknown)
                        .count()
                        == 2
            })
            .await;
        assert!(
            attempts
                .iter()
                .filter(|attempt| attempt.status == AttemptStatus::Unknown)
                .all(|attempt| !attempt.chat_confirmed)
        );
        until("released copy watches", || {
            harness.managed.watches.borrow().is_empty()
        })
        .await;
        until("no live copy attempts", || {
            harness.driver.attempts.borrow().is_empty()
        })
        .await;
        for _ in 0..3 {
            harness.driver.wake(RUN);
        }
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 3);
        let operations = harness.operations().await;
        let gate = pending_decisions(&operations)[0].id.clone();
        harness.decide(&gate, "go", WorkflowData::new()).await;
        harness.until_dispatched(4).await;
        let other = harness.managed.dispatched(3);
        assert!(other.watched && other.claimed);
        assert_eq!(other.command, "Other.");
        harness.managed.succeed(&other.turn, "Other done");
        harness
            .until_operations("the unrelated completion", |ops| {
                ops.iter().any(|op| {
                    op.action_id == "other" && op.status == WorkflowOperationStatus::Completed
                })
            })
            .await;
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 4);
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert_eq!(run.summary.attention.unknown, 2);
        harness.close().await;
    });
}
