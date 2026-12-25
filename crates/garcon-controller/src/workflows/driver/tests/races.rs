use super::*;

async fn fence_before_dispatch(harness: &Harness) -> super::super::RunFence {
    let release = harness.admission.hold_call(2);
    harness.driver.wake(RUN);
    until("the final admission await", || {
        harness.admission.calls.get() == 2
    })
    .await;
    let fence = harness.driver.fence(RUN);
    release.send(()).expect("the admission await is held");
    fence
}

#[test]
fn stop_after_the_claim_and_before_dispatch_issues_no_effect() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let fence = fence_before_dispatch(&harness).await;
        harness
            .until_attempts("the claim", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Claimed)
            })
            .await;
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        let registry = &harness.driver.deps.registry;
        let child = FIRST_CHILD.to_string();
        assert!(registry.id_in_use(&child));
        let claimed = harness.stop().await;
        assert_eq!(claimed.len(), 1);
        harness.driver.cancel_run(RUN, claimed).await;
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
        assert!(!registry.id_in_use(&child));
        harness.close().await;
    });
}

#[test]
fn a_reserved_child_id_prevents_claim_and_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let _reservation = harness
            .driver
            .deps
            .registry
            .reserve_workflow_child(chat_id_from_epoch_microseconds(FIRST_CHILD).unwrap(), RUN)
            .unwrap();
        harness.driver.wake(RUN);
        harness
            .until_operations("the committed intent", |ops| ops.len() == 1)
            .await;
        until("the idle driver", || {
            let driver = harness.driver.state.borrow();
            driver.passes.is_empty() && driver.attempts.is_empty()
        })
        .await;
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn a_failed_stop_releases_the_fence_without_cancelling_the_attempt() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let fence = fence_before_dispatch(&harness).await;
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
        harness.driver.cancel_run(RUN, claimed).await;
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
        harness.driver.cancel_run(RUN, claimed).await;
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
        let fence = fence_before_dispatch(&harness).await;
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
        harness.driver.cancel_run(RUN, claimed).await;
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
            driver.cancel_run(RUN, claimed).await;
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

#[test]
fn run_service_stop_fences_claimed_and_unknown_siblings_before_either_can_advance() {
    use std::sync::Arc;

    use garcon_contract::workflows::{WorkflowRunCommand, WorkflowRunStatus, workflow_json_digest};
    use garcon_http::routes::workflows::{
        WorkflowIntent, WorkflowPrincipal, WorkflowRequest, WorkflowRuns,
    };

    use crate::workflows::{
        program::ProgramValidator,
        runs::WorkflowRunService,
        test_support::{FakeLaunchContext, FixedProgramEvaluator},
    };

    const SIBLINGS: &str = r#"
async def run(wf, inputs):
    async def a(branch):
        return (await branch.start_chat_blocking("Draft.", name="work"))["text"]
    await wf.parallel({"a": a, "b": a})
    return (await wf.start_chat_blocking("Summarize.", name="next"))["text"]

workflow(name="Siblings", run=run)
"#;

    on_local(async {
        let harness = Harness::open().await;
        harness.start(SIBLINGS, 3).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        harness
            .until_attempts("two confirmed live turns", |attempts| {
                attempts.len() == 2
                    && attempts.iter().all(|attempt| {
                        attempt.chat_confirmed && attempt.status == AttemptStatus::Claimed
                    })
            })
            .await;
        let unknown = harness.managed.dispatched(0);
        let claimed = harness.managed.dispatched(1);
        harness.managed.emit(
            &unknown.turn,
            ManagedTurnEvent::Uncertain {
                reason: ManagedUnknownReason::CoreTerminal,
            },
        );
        harness
            .until_attempts("the uncertainty is durable", |attempts| {
                attempts.iter().any(|attempt| {
                    attempt.status == AttemptStatus::Unknown
                        && attempt
                            .reservation
                            .as_ref()
                            .is_some_and(|reservation| reservation.turn_id == unknown.turn.turn_id)
                }) && attempts.iter().any(|attempt| {
                    attempt.status == AttemptStatus::Claimed
                        && attempt
                            .reservation
                            .as_ref()
                            .is_some_and(|reservation| reservation.turn_id == claimed.turn.turn_id)
                })
            })
            .await;
        assert_eq!(harness.managed.watches.borrow().len(), 2);
        let budget = harness.run().await.summary.budget;
        assert_eq!(budget.launches_used, 2);

        let interrupt = harness.managed.hold_first_stop();
        let programs = Rc::new(ProgramValidator::new(Arc::new(FixedProgramEvaluator)));
        let service = WorkflowRunService {
            registry: harness.driver.deps.registry.clone(),
            settings: garcon_stores::settings::SettingsStore::open(
                harness.dir.path(),
                Default::default(),
            )
            .await
            .unwrap(),
            metadata: None,
            lifecycle: Default::default(),
            journal: harness.journal.clone(),
            driver: harness.driver.clone(),
            programs: programs.clone(),
            launch: Rc::new(FakeLaunchContext::new()),
            clock: harness.clock.clone(),
            tickets: Rc::default(),
        };
        let stopping = tokio::task::spawn_local(async move {
            let request =
                WorkflowRequest::new(CancellationToken::new(), WorkflowPrincipal::LocalBrowser);
            let body = WorkflowRunCommand {
                request_id: "stop-siblings".into(),
                run_id: RUN.into(),
            };
            service
                .stop(
                    &request,
                    WorkflowIntent {
                        digest: workflow_json_digest(serde_json::to_value(&body).unwrap()),
                        data_digest: None,
                        body,
                    },
                )
                .await
                .unwrap()
        });
        until("two exact interrupts while the first is held", || {
            harness.managed.stops().len() == 2
        })
        .await;
        assert!(!stopping.is_finished());
        let stops = harness.managed.stops();
        assert!(stops.contains(&unknown.turn) && stops.contains(&claimed.turn));
        assert_eq!(*harness.managed.fenced_stops.borrow(), [true, true]);
        assert!(unknown.fence.is_closed() && claimed.fence.is_closed());
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);

        for sibling in [&unknown, &claimed] {
            harness.managed.succeed(&sibling.turn, "Late draft.");
        }
        interrupt.send(()).unwrap();
        assert_eq!(stopping.await.unwrap().status, WorkflowRunStatus::Stopped);
        harness
            .until_attempts("both exact terminal outcomes", |attempts| {
                attempts.len() == 2
                    && attempts
                        .iter()
                        .all(|attempt| attempt.status == AttemptStatus::Succeeded)
            })
            .await;
        until("the stopped driver is idle", || {
            harness.driver.state.borrow().attempts.is_empty()
                && harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Stopped);
        assert_eq!(run.summary.budget, budget);
        let operations = harness.operations().await;
        assert_eq!(operations.len(), 2);
        assert!(
            operations
                .iter()
                .all(|operation| operation.action_id == "work")
        );
        assert_eq!(harness.managed.count(), 2);
        assert_eq!(harness.managed.stops(), stops);
        programs.close().await;
        harness.close().await;
    });
}

const COPIES: &str = r#"
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="write")
    async def a(branch):
        return (await branch.fork(draft["checkpoint"], "Revise.", name="fix", data={ "n": "a" }))["text"]
    async def b(branch):
        return (await branch.fork(draft["checkpoint"], "Revise.", name="fix_b", data={ "n": "b" }))["text"]
    async def c(branch):
        await branch.ask("Go?", name="gate", choices=[{"id": "go"}])
        return (await branch.start_chat_blocking("Other.", name="other"))["text"]
    return await wf.parallel({"a": a, "b": b, "c": c})

workflow(name="Copies", run=run)
"#;

#[test]
fn managed_start_and_point_forks_carry_the_approved_provider_reference() {
    use garcon_contract::{
        agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind},
        api_providers::ApiProtocol,
    };

    on_local(async {
        let harness = Harness::open().await;
        harness.start(COPIES, 4).await;
        let expected = AgentCredentialReference {
            kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
            api_provider_id: "draft-provider".into(),
            endpoint_id: "draft-endpoint".into(),
            revision: 37,
        };
        let mut approved = launch(EXECUTOR, "synthetic-model");
        approved.provider_revision = Some(expected.revision);
        let model = &mut approved.selection.model_selection;
        model.api_provider_id = Some(expected.api_provider_id.clone());
        model.model_endpoint_id = Some(expected.endpoint_id.clone());
        model.model_protocol = Some(ApiProtocol::OpenAiCompatible);
        for action in ["write", "fix", "fix_b"] {
            harness.admission.for_action(action, approved.clone());
        }
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0);
        assert_eq!(write.fence.approved_endpoint(), Some(&expected));
        let mut point = checkpoint(&write.turn);
        point.route.selection = approved.selection.model_selection;
        harness.managed.emit(
            &write.turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::AgentSucceeded {
                    text: "First draft".into(),
                    checkpoint: point.clone(),
                },
            },
        );
        harness.until_dispatched(3).await;
        for index in 1..=2 {
            let fork = harness.managed.dispatched(index);
            assert_eq!(fork.checkpoint.as_ref(), Some(&point));
            assert_eq!(fork.fence.approved_endpoint(), Some(&expected));
            harness.managed.succeed(&fork.turn, "Revised draft");
        }
        harness.close().await;
    });
}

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
                .filter(|check| matches!(check.action_id.as_str(), "fix" | "fix_b"))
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
fn settlement_refuses_a_mismatched_checkpoint_before_a_fork_can_use_it() {
    use garcon_contract::workflows::{WorkflowTurnResult, WorkflowTurnStatus};
    use garcon_stores::workflows::records::CheckpointCapture;

    on_local(async {
        let harness = Harness::open().await;
        harness.start(COPIES, 4).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0).turn;
        let attempt = harness
            .until_attempts("confirmed source", |attempts| attempts[0].receipt.is_some())
            .await
            .remove(0);
        let point = checkpoint(&write);
        let version = harness.run().await.summary.journal_version;
        let receipt = attempt.receipt.clone().unwrap();
        let error = harness
            .journal
            .save_turn(
                RUN.into(),
                receipt.clone(),
                WorkflowTurnResult::Chat {
                    chat_id: receipt.chat_id,
                    turn_id: receipt.turn_id,
                    delivery: receipt.delivery,
                    status: WorkflowTurnStatus::Completed,
                    text: Some("First draft".into()),
                    error: None,
                    checkpoint: None,
                },
                Some(CheckpointCapture {
                    route: point.route,
                    executor_id: EXECUTOR.into(),
                    chat_id: point.source.chat_id.to_string(),
                    source_turn_id: "different-turn".into(),
                    view_id: point.transcript_view_id,
                    ordinal: point.ordinal,
                    anchor_ordinal: point.anchor_ordinal,
                    agent_ownership_epoch: point.agent_ownership_epoch,
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind, WorkflowStoreErrorKind::Invalid);
        assert_eq!(
            error.message,
            "Checkpoint does not match the observed turn."
        );
        harness.driver.wake(RUN);
        until("replay after rejected settlement", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        let run = harness.run().await;
        assert_eq!(run.summary.journal_version, version);
        assert_eq!(run.summary.status, RunStatus::Active);
        assert!(run.terminal.is_none());
        assert_eq!(harness.attempts().await, [attempt]);
        assert_eq!(harness.operations().await.len(), 1);
        assert_eq!(harness.managed.count(), 1);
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
            harness.driver.state.borrow().attempts.is_empty()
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

#[test]
fn a_dynamic_project_retry_cannot_switch_the_inherited_model() {
    on_local(async {
        let harness = Harness::open().await;
        let mut request = harness.start_request(
            r#"
async def run(wf, inputs):
    return await wf.start_chat_blocking("Draft.", name="write", project=inputs["folder"])

workflow(name="One", inputs={"folder":"project"}, run=run)
"#,
            3,
        );
        let project = garcon_contract::workflows::WorkflowProjectSpec {
            executor_id: EXECUTOR.into(),
            project_path: "/synthetic/project".into(),
        };
        request
            .snapshot
            .inputs
            .insert("folder".into(), json!(project));
        request.snapshot.inputs_digest =
            garcon_contract::workflows::workflow_data_digest(&request.snapshot.inputs);
        request.snapshot.targets.selections.push(
            garcon_stores::workflows::records::SelectionBinding::Project {
                canonical_path: Some(project.project_path.clone()),
                spec: project,
            },
        );
        harness
            .journal
            .start_run(
                garcon_contract::workflows::WorkflowRunOrigin::Manual,
                request,
            )
            .await
            .unwrap();
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        harness.managed.emit(
            &harness.managed.dispatched(0).turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Failed {
                    code: "SYNTHETIC_FAILURE".into(),
                    message: Some("The first attempt failed.".into()),
                },
            },
        );
        let attempts = harness
            .until_attempts("first failed launch", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        until("idle after failure", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        let original = attempts[0].resolved_settings.as_ref().unwrap();
        assert_eq!(original.model.as_deref(), Some("synthetic-model"));
        harness
            .admission
            .for_action("write", launch(EXECUTOR, "changed-default"));
        harness
            .journal
            .retry(RetryRequest {
                receipt: receipt("retry"),
                run_id: RUN.into(),
                operation_id: attempts[0].operation_id.clone(),
                attempt: 1,
            })
            .await
            .unwrap();
        harness
            .journal
            .refuse_operation(
                RUN.into(),
                attempts[0].operation_id.clone(),
                "Project temporarily missing".into(),
            )
            .await
            .unwrap();
        harness
            .journal
            .retry(RetryRequest {
                receipt: receipt("retry-after-refusal"),
                run_id: RUN.into(),
                operation_id: attempts[0].operation_id.clone(),
                attempt: 2,
            })
            .await
            .unwrap();
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("retry refusal before dispatch", |attempts| {
                attempts
                    .iter()
                    .any(|attempt| attempt.number == 3 && attempt.status == AttemptStatus::Failed)
            })
            .await;
        let refused = attempts.iter().find(|attempt| attempt.number == 3).unwrap();
        assert_eq!(
            refused.reason.as_deref(),
            Some("The retry destination or permissions differ from the original launch.")
        );
        assert!(refused.resolved_settings.is_none());
        assert!(refused.receipt.is_none());
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}
