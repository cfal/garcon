use super::*;

const RESUME_EXECUTOR: &str = "00000000-0000-4000-8000-000000000001";

async fn local_only_harness() -> Harness {
    retained_harness(|_| {
        Err(DomainError::new(
            ErrorCode::EXECUTOR_NOT_FOUND,
            "Executor not found",
            404,
            false,
        ))
    })
    .await
}

async fn retained_harness(check: impl Fn(&str) -> Result<(), DomainError> + 'static) -> Harness {
    let writes = Rc::new(
        garcon_remote_client::reference_writes::ExecutorReferenceWrites::new(move |id| {
            check(id).map_err(Into::into)
        }),
    );
    let dir = tempfile::tempdir().unwrap();
    let (journal, _) = WorkflowJournal::open(
        dir.path(),
        WorkflowJournalOptions {
            clock: Rc::new(ManualClock::new(START_MS)),
            retain_executor_references: Some(writes.retention_callback()),
            retain_provider_references: None,
            store: WorkflowStoreOptions::default(),
        },
    )
    .await
    .unwrap();
    Harness::composed(dir, Rc::new(journal), None).await
}

#[test]
fn missing_resume_fails_without_retaining_an_executor_or_retargeting_after_restart() {
    on_local(async {
        for method in ["resume_chat_blocking", "resume_chat"] {
            for (executor, reason) in [
                (None, "The requested chat no longer exists."),
                (
                    Some(RESUME_EXECUTOR),
                    "The selected executor no longer exists.",
                ),
            ] {
                let harness = local_only_harness().await;
                harness.workspace.missing_chat.set(executor.is_none());
                harness.workspace.resume_executor.set(executor);
                let source = format!(
                    r#"
async def run(wf, inputs):
    await wf.{method}("1700000000000001", "Review.")
    return await wf.start_chat("Next.")

workflow(name="Missing resume", run=run)
"#
                );
                harness.start(&source, 2).await;
                harness.driver.wake(RUN);
                let attempts = harness
                    .until_attempts("missing resume target refusal", |attempts| {
                        attempts
                            .first()
                            .is_some_and(|a| a.status == AttemptStatus::Failed)
                    })
                    .await;
                assert_eq!(attempts.len(), 1);
                let refused = &attempts[0];
                assert_eq!(refused.reason.as_deref(), Some(reason));
                assert!(refused.reservation.is_none());
                assert!(refused.receipt.is_none());
                assert!(!refused.can_retry);
                assert!(!refused.outstanding_unknown);
                assert_eq!(harness.run().await.summary.budget.launches_used, 1);
                assert_eq!(harness.managed.count(), 0);
                assert!(harness.workspace.resume_inputs.borrow().is_empty());

                let (harness, opened) = harness.restart().await;
                assert!(opened.recovered.is_empty());
                harness.driver.recover(&opened).await;
                assert_eq!(
                    harness.operations().await[0].status,
                    WorkflowOperationStatus::Failed
                );
                let retry = harness
                    .journal
                    .retry(RetryRequest {
                        receipt: receipt("retry"),
                        run_id: RUN.into(),
                        operation_id: refused.operation_id.clone(),
                        attempt: 1,
                    })
                    .await;
                assert!(
                    matches!(retry, Err(error) if error.kind == WorkflowStoreErrorKind::Conflict)
                );
                let run = harness.run().await;
                assert_eq!(run.summary.status, RunStatus::Active);
                assert_eq!(run.summary.budget.launches_used, 1);
                assert_eq!(harness.attempts().await.len(), 1);
                assert_eq!(harness.managed.count(), 0);
                assert!(harness.workspace.resume_inputs.borrow().is_empty());
                harness.close().await;
            }
        }
    });
}

#[test]
fn temporary_executor_contention_rechecks_before_claim_and_resumes_once() {
    on_local(async {
        for (method, code) in [
            ("resume_chat", ErrorCode::EXECUTOR_IN_USE),
            ("resume_chat_blocking", ErrorCode::EXECUTOR_UNAVAILABLE),
        ] {
            let changing = Rc::new(Cell::new(true));
            let denials = Rc::new(Cell::new(0));
            let harness = retained_harness({
                let changing = changing.clone();
                let denials = denials.clone();
                move |id| {
                    assert_eq!(id, RESUME_EXECUTOR);
                    if changing.get() {
                        denials.set(denials.get() + 1);
                        return Err(DomainError::new(code, "Executor changing", 409, true));
                    }
                    Ok(())
                }
            })
            .await;
            harness.workspace.resume_executor.set(Some(RESUME_EXECUTOR));
            let source = format!(
                r#"
async def run(wf, inputs):
    async def review(branch):
        await branch.{method}("1700000000000099", "Review.")
        return "reviewed"
    async def prepare(branch):
        return (await branch.start_chat_blocking("Prepare."))["text"]
    return await wf.parallel({{"a": review, "b": prepare}})

workflow(name="Temporary contention", run=run)
"#
            );
            harness.start(&source, 2).await;
            harness.driver.wake(RUN);
            harness.until_dispatched(1).await;
            until("executor contention", || denials.get() > 0).await;
            assert!(harness.workspace.resume_inputs.borrow().is_empty());
            assert_eq!(harness.attempts().await.len(), 1);
            assert_eq!(harness.run().await.summary.budget.launches_used, 1);

            changing.set(false);
            until("resume after configuration change", || {
                !harness.workspace.resume_inputs.borrow().is_empty()
            })
            .await;
            let turn = harness.workspace.resume_inputs.borrow()[0].0.clone();
            harness.managed.succeed(&turn, "Reviewed.");
            harness
                .managed
                .succeed(&harness.managed.dispatched(0).turn, "Prepared.");
            let run = harness
                .until_run("parallel completion", |run| {
                    run.summary.status == RunStatus::Completed
                })
                .await;
            assert_eq!(run.summary.budget.launches_used, 2);
            assert_eq!(harness.attempts().await.len(), 2);
            assert_eq!(harness.managed.count(), 1);
            assert_eq!(harness.workspace.resume_inputs.borrow().len(), 1);
            harness.close().await;
        }
    });
}

#[test]
fn uncertain_executor_retention_does_not_record_a_missing_resume() {
    on_local(async {
        for (code, retryable) in [
            (ErrorCode::EXECUTOR_UNAVAILABLE, false),
            (ErrorCode::INTERNAL_ERROR, true),
        ] {
            let checked = Rc::new(Cell::new(0));
            let observed = checked.clone();
            let harness = retained_harness(move |id| {
                assert_eq!(id, RESUME_EXECUTOR);
                observed.set(observed.get() + 1);
                Err(DomainError::new(code, "Executor not found", 503, retryable))
            })
            .await;
            harness.workspace.resume_executor.set(Some(RESUME_EXECUTOR));
            harness
                .start(
                    r#"
async def run(wf, inputs):
    return await wf.resume_chat("1700000000000001", "Review.")

workflow(name="Uncertain executor", run=run)
"#,
                    1,
                )
                .await;
            harness.driver.wake(RUN);
            until("retention completed", || {
                checked.get() > 0 && harness.driver.state.borrow().attempts.is_empty()
            })
            .await;
            assert_eq!(checked.get(), 1);
            assert!(harness.attempts().await.is_empty());
            assert_eq!(
                harness.operations().await[0].status,
                WorkflowOperationStatus::Pending
            );
            assert_eq!(harness.run().await.summary.budget.launches_used, 0);
            assert!(harness.workspace.resume_inputs.borrow().is_empty());
            assert_eq!(harness.managed.count(), 0);
            harness.close().await;
        }
    });
}

#[test]
fn missing_resume_without_launch_budget_cannot_create_an_attempt() {
    on_local(async {
        let harness = local_only_harness().await;
        harness.workspace.missing_chat.set(true);
        harness
            .start(
                r#"
async def run(wf, inputs):
    return await wf.resume_chat("1700000000000001", "Review.")

workflow(name="Limited resume", run=run)
"#,
                0,
            )
            .await;
        harness.driver.wake(RUN);
        harness
            .until_operations("limited resume", |ops| {
                ops.first()
                    .is_some_and(|op| op.status == WorkflowOperationStatus::BudgetLimited)
            })
            .await;
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        assert!(harness.workspace.resume_inputs.borrow().is_empty());
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn waiting_and_instant_reads_replay_their_own_snapshots_on_one_launch() {
    on_local(async {
        let harness = local_only_harness().await;
        harness.start(r#"
async def run(wf, inputs):
    receipt = await wf.start_chat("Review.")
    early = await wf.get_turn(receipt, wait=False)
    answer = await wf.get_turn(receipt)
    late = await wf.get_turn(receipt, wait=False)
    return [early["status"], early["text"], answer["text"], late["text"], answer["turn_id"], late["turn_id"]]

workflow(name="Read snapshots", run=run)
"#,1).await;
        harness.driver.wake(RUN);
        harness
            .until_operations("a waiting read", |ops| {
                ops.iter()
                    .filter(|op| op.kind == WorkflowOperationKind::GetTurn)
                    .count()
                    == 2
            })
            .await;
        let turn = harness.managed.dispatched(0).turn;
        harness.managed.succeed(&turn, "");
        let run = harness
            .until_run("the repeated read", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!(["running", null, "", "", turn.turn_id, turn.turn_id])
            })
        );
        assert_eq!(run.summary.budget.launches_used, 1);
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn interrupted_turn_survives_a_later_success_without_resubmission() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    first = await wf.start_chat("First.")
    second = await wf.start_chat("Second.")
    answer = await wf.get_turn(second)
    failure = await wf.get_turn(first, check=False)
    return [answer["text"], failure["status"], failure["text"]]

workflow(name="Independent replies", run=run)
"#,
                2,
            )
            .await;
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        let first = harness.managed.dispatched(0).turn;
        harness.managed.emit(
            &first,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Interrupted,
            },
        );
        harness
            .managed
            .succeed(&harness.managed.dispatched(1).turn, "second");
        let run = harness
            .until_run("unchecked interruption", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!(["second", "interrupted", null])
            })
        );
        assert_eq!(harness.managed.count(), 2);
        harness.close().await;
    });
}

struct LateApproval;

#[async_trait(?Send)]
impl LaunchAdmission for LateApproval {
    fn generation(&self) -> AdmissionGeneration {
        AdmissionGeneration::default()
    }
    fn executor_ready(&self, _: &str) -> bool {
        true
    }
    async fn refresh_script_ready(&self, _: &str) -> bool {
        true
    }
    async fn recheck(
        &self,
        batch: &mut LaunchBatch<'_>,
        check: &LaunchCheck<'_>,
    ) -> Result<ApprovedLaunch, DomainError> {
        let mut target = launch(EXECUTOR, "synthetic-model");
        if check.action.id == "restricted" {
            target.selection.permission_mode = PermissionMode::ManualBypass;
            let scope = crate::workflows::launch::approved_settings(&target);
            if !check.approved_scopes.contains(&scope) {
                batch.pending_bypass = Some(scope);
                return Err(revoked());
            }
        }
        Ok(target)
    }
    fn confirm(&self, _: &LaunchCheck<'_>, _: &ApprovedLaunch) -> Result<(), DomainError> {
        Ok(())
    }
}

#[test]
fn one_scope_approval_releases_both_calls_while_an_ordinary_sibling_runs() {
    on_local(async {
        let mut harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    async def review(branch):
        return (await branch.start_chat_blocking("Review.", name="restricted"))["text"]
    async def prepare(branch):
        return (await branch.start_chat_blocking("Prepare.", name="ordinary"))["text"]
    return await wf.parallel({"a": review, "b": review, "c": prepare})

workflow(name="Scope reuse", run=run)
"#,
                3,
            )
            .await;
        let deps = &harness.driver.deps;
        let driver = WorkflowDriver::new(DriverDeps {
            sessions: Default::default(),
            journal: deps.journal.clone(),
            clock: deps.clock.clone(),
            workspace: deps.workspace.clone(),
            managed: deps.managed.clone(),
            admission: Rc::new(LateApproval),
            registry: deps.registry.clone(),
            allocate_chat_id: deps.allocate_chat_id.clone(),
            new_id: deps.new_id.clone(),
        });
        harness.driver.drain().await;
        harness.driver = driver;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let run = harness.run().await;
        assert_eq!(run.pending_bypass.len(), 1);
        assert_eq!(run.summary.budget.launches_used, 1);
        let (operation_id, scope) = run.pending_bypass.into_iter().next().unwrap();
        harness
            .managed
            .succeed(&harness.managed.dispatched(0).turn, "prepared");
        harness
            .journal
            .decide(DecideRequest {
                selections: Vec::new(),
                receipt: receipt("approve"),
                run_id: RUN.into(),
                operation_id,
                choice_id: String::new(),
                fields: WorkflowData::new(),
                approve_bypass: true,
                bypass_settings: Some(scope),
            })
            .await
            .unwrap();
        harness.driver.wake(RUN);
        harness.until_dispatched(3).await;
        for index in 1..3 {
            harness
                .managed
                .succeed(&harness.managed.dispatched(index).turn, "reviewed");
        }
        let run = harness
            .until_run("parallel join", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert!(run.pending_bypass.is_empty());
        assert_eq!(run.summary.budget.launches_used, 3);
        assert_eq!(run.approved_scopes.len(), 1);
        harness.close().await;
    });
}

#[test]
fn checked_failure_holds_the_join_while_a_sibling_answers_and_launches() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    async def review(branch):
        return (await branch.start_chat_blocking("Review.", name="review"))["text"]
    async def prepare(branch):
        await branch.ask("Proceed?", name="choose", choices=[{"id":"yes"}])
        return (await branch.start_chat_blocking("Prepare.", name="prepare"))["text"]
    await wf.parallel({"a": review, "b": prepare})
    return await wf.start_chat("Join.", name="join")

workflow(name="Failed sibling", run=run)
"#,
                3,
            )
            .await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        harness.managed.emit(
            &turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Interrupted,
            },
        );
        let ops = harness
            .until_operations("the failure and the sibling question", |ops| {
                ops.iter()
                    .any(|op| op.status == WorkflowOperationStatus::Failed)
                    && pending_decisions(ops).len() == 1
            })
            .await;
        harness
            .decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
            .await;
        harness.until_dispatched(2).await;
        let next = harness.managed.dispatched(1);
        assert_eq!(next.command, "Prepare.");
        harness.managed.succeed(&next.turn, "prepared");
        harness
            .until_operations("completed sibling", |ops| {
                ops.iter().any(|op| {
                    op.action_id == "prepare" && op.status == WorkflowOperationStatus::Completed
                })
            })
            .await;
        until("the join is waiting", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        assert_eq!(harness.managed.count(), 2);
        assert_eq!(harness.run().await.summary.status, RunStatus::Active);
        harness.close().await;
    });
}

#[test]
fn late_exact_evidence_resumes_a_checked_read_without_rewriting_the_unchecked_snapshot() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    receipt = await wf.start_chat("Review.")
    early = await wf.get_turn(receipt, check=False)
    final = await wf.get_turn(receipt)
    return [early["status"], early["text"], final["status"], final["text"]]

workflow(name="Reconcile read", run=run)
"#,
                1,
            )
            .await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let turn = harness.managed.dispatched(0).turn;
        harness.managed.emit(
            &turn,
            ManagedTurnEvent::Uncertain {
                reason: ManagedUnknownReason::CoreTerminal,
            },
        );
        let pending = harness
            .until_operations("checked read needs attention", |ops| {
                ops.len() == 3 && ops[2].status == WorkflowOperationStatus::Unknown
            })
            .await;
        assert_eq!(pending[1].status, WorkflowOperationStatus::Completed);
        harness.managed.succeed(&turn, "Recorded answer");
        let run = harness
            .until_run("checked read reconciled", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!(["unknown", null, "completed", "Recorded answer"])
            })
        );
        let after = harness.operations().await;
        assert_eq!(pending[1].result_sequence, after[1].result_sequence);
        assert_eq!(after[2].attempts, 1);
        assert_eq!(after[2].status, WorkflowOperationStatus::Completed);
        assert_eq!(run.summary.budget.launches_used, 1);
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn stop_detaches_a_confirmed_steer_without_interrupting_the_active_turn() {
    on_local(async {
        for method in ["resume_chat_blocking", "resume_chat"] {
            let harness = Harness::open().await;
            let source = format!(
                r#"
async def run(wf, inputs):
    await wf.{method}("1700000000000001", "Review.", allow_steer=True)
    return await wf.ask("Continue?", name="decision", choices=[{{"id":"yes"}}])

workflow(name="Steer", run=run)
"#
            );
            harness.start(&source, 1).await;
            harness.driver.wake(RUN);
            let attempts = harness
                .until_attempts("confirmed steer", |attempts| {
                    attempts.first().is_some_and(|a| a.receipt.is_some())
                })
                .await;
            let accepted = attempts[0].receipt.as_ref().unwrap();
            assert_eq!(
                accepted.delivery,
                garcon_contract::workflows::WorkflowDelivery::Steered
            );
            assert_eq!(accepted.turn_id, "active");
            if method == "resume_chat" {
                harness
                    .until_operations("decision", |ops| pending_decisions(ops).len() == 1)
                    .await;
            }
            let fence = harness.driver.fence(RUN);
            let claimed = harness.stop().await;
            harness.driver.cancel_run(RUN, claimed).await;
            drop(fence);
            until("passive observer released", || {
                harness.managed.watches.borrow().is_empty()
            })
            .await;
            assert!(harness.managed.stops().is_empty());
            let run = harness.run().await;
            assert_eq!(run.outstanding.unknown_attempts, 0);
            assert!(run.outstanding.can_archive);
            harness.close().await;
        }
    });
}

#[test]
fn uncertain_resume_stops_only_the_exact_start_proven_after_stop() {
    on_local(async {
        let changing = Cell::new(true);
        let harness = retained_harness(move |_| {
            if changing.replace(false) {
                return Err(DomainError::new(
                    ErrorCode::EXECUTOR_IN_USE,
                    "Executor changing",
                    409,
                    true,
                ));
            }
            Ok(())
        })
        .await;
        harness.workspace.resume_executor.set(Some(RESUME_EXECUTOR));
        harness.workspace.uncertain_start.set(true);
        harness
            .start(
                r#"
async def run(wf, inputs):
    return await wf.resume_chat("1700000000000001", "Continue.")

workflow(name="Late start", run=run)
"#,
                1,
            )
            .await;
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("uncertain resume", |attempts| {
                attempts
                    .first()
                    .is_some_and(|a| a.status == AttemptStatus::Unknown)
            })
            .await;
        harness.driver.wake(RUN);
        until("unknown resume remains idle", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert_eq!(harness.workspace.resume_inputs.borrow().len(), 1);
        assert!(attempts[0].receipt.is_none());
        let turn = ManagedTurnKey {
            chat_id: ChatId::parse_str("1700000000000001").unwrap(),
            turn_id: attempts[0].reservation.as_ref().unwrap().turn_id.clone(),
        };
        let fence = harness.driver.fence(RUN);
        let stopped = harness
            .journal
            .stop(StopRequest {
                run_id: RUN.into(),
                receipt: receipt("stop"),
            })
            .await
            .unwrap()
            .result;
        harness
            .driver
            .cancel_run(
                RUN,
                stopped.claimed.into_iter().chain(stopped.unknown).collect(),
            )
            .await;
        drop(fence);
        assert!(harness.managed.stops().is_empty());
        harness.managed.succeed(&turn, "Late answer");
        until("late exact observer released", || {
            harness.managed.watches.borrow().is_empty()
        })
        .await;
        let stops = harness.managed.stops();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].chat_id, turn.chat_id);
        assert_eq!(stops[0].turn_id, turn.turn_id);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].receipt.as_ref().unwrap().turn_id, turn.turn_id);
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        harness.close().await;
    });
}

#[test]
fn delayed_read_keeps_the_first_turn_and_checkpoint_after_same_chat_resume() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    first = await wf.start_chat("First.")
    await wf.ask("Resume?", name="gate", choices=[{"id":"yes"}])
    second = await wf.resume_chat(first["chat_id"], "Second.")
    latest = await wf.get_turn(second)
    original = await wf.get_turn(first)
    return [latest["text"], original["text"], original["chat_id"], original["turn_id"]]

workflow(name="Delayed read", run=run)
"#,
                2,
            )
            .await;
        let release = harness.managed.hold_after_acceptance();
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let first = harness.managed.dispatched(0).turn;
        harness.managed.succeed(&first, "Original");
        release.send(()).unwrap();
        let ops = harness
            .until_operations("resume gate", |ops| pending_decisions(ops).len() == 1)
            .await;
        until("first watch released", || {
            harness.managed.watches.borrow().is_empty()
        })
        .await;
        let original = harness.attempts().await[0].turn.clone().unwrap();
        harness
            .decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
            .await;
        let attempts = harness
            .until_attempts("same chat resume", |attempts| {
                attempts.iter().filter(|a| a.receipt.is_some()).count() == 2
            })
            .await;
        let second = attempts
            .iter()
            .filter_map(|a| a.receipt.as_ref())
            .find(|r| r.turn_id != first.turn_id)
            .unwrap();
        assert_eq!(second.chat_id, first.chat_id.as_str());
        harness.managed.succeed(
            &ManagedTurnKey {
                chat_id: first.chat_id.clone(),
                turn_id: second.turn_id.clone(),
            },
            "Latest",
        );
        let run = harness
            .until_run("delayed first read", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!(["Latest", "Original", first.chat_id, first.turn_id]),
            })
        );
        let ops = harness.operations().await;
        let read = ops.last().unwrap();
        assert_eq!(read.kind, WorkflowOperationKind::GetTurn);
        let events = harness.journal.events(RUN.into(), None).await.unwrap();
        let result = events
            .events
            .iter()
            .find_map(|event| match &event.event {
                JournalEventKind::Succeeded {
                    operation_id,
                    result,
                    ..
                } if operation_id == &read.id => Some(result),
                _ => None,
            })
            .unwrap();
        assert_eq!(result, &json!(original));
        let point = harness
            .journal
            .checkpoint(RUN.into(), result["checkpoint"].as_str().unwrap().into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(point.capture.chat_id, first.chat_id.as_str());
        assert_eq!(point.capture.source_turn_id, first.turn_id);
        assert_eq!(run.summary.budget.launches_used, 2);
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn abandonment_keeps_a_blocking_sibling_until_its_claim_settles() {
    use garcon_contract::workflows::WorkflowTurnStatus;

    on_local(async {
        for (event, status, attempt_status) in [
            (
                ManagedTurnEvent::Settled {
                    evidence: ManagedTurnEvidence::Interrupted,
                },
                WorkflowTurnStatus::Interrupted,
                AttemptStatus::Failed,
            ),
            (
                ManagedTurnEvent::Uncertain {
                    reason: ManagedUnknownReason::DispatchUncertain,
                },
                WorkflowTurnStatus::Unknown,
                AttemptStatus::Unknown,
            ),
        ] {
            let harness = Harness::open().await;
            harness
                .start(
                    r#"
async def run(wf, inputs):
    async def read(branch):
        receipt = await branch.start_chat("Read.", name="submit")
        return (await branch.get_turn(receipt))["text"]
    async def sibling(branch):
        return (await branch.start_chat_blocking("Sibling.", name="sibling"))["text"]
    return await wf.parallel({"a": read, "b": sibling})

workflow(name="Abandon parallel", run=run)
"#,
                    2,
                )
                .await;
            harness.driver.wake(RUN);
            harness.until_dispatched(2).await;
            let [first, sibling] = if harness.managed.dispatched(0).command == "Read." {
                [0, 1]
            } else {
                [1, 0]
            };
            let sibling = harness.managed.dispatched(sibling).turn;
            harness
                .until_operations("pending read", |ops| {
                    ops.iter()
                        .any(|op| op.kind == WorkflowOperationKind::GetTurn)
                })
                .await;
            harness.managed.emit(
                &harness.managed.dispatched(first).turn,
                ManagedTurnEvent::Settled {
                    evidence: ManagedTurnEvidence::Interrupted,
                },
            );
            let attempts = harness
                .until_attempts("abandonable read and accepted sibling", |attempts| {
                    attempts
                        .iter()
                        .any(|a| a.can_abandon && a.status == AttemptStatus::Failed)
                        && attempts
                            .iter()
                            .any(|a| a.receipt.is_some() && a.status == AttemptStatus::Claimed)
                })
                .await;
            let failed = attempts.iter().find(|a| a.can_abandon).unwrap();
            let continuation = harness.managed.link_continuation(&sibling);
            let fence = harness.driver.fence(RUN);
            let abandoned = harness
                .journal
                .abandon(AbandonRequest {
                    receipt: receipt("abandon"),
                    run_id: RUN.into(),
                    operation_id: failed.operation_id.clone(),
                    attempt: failed.number,
                    expected_version: harness.run().await.summary.journal_version,
                })
                .await
                .unwrap();
            harness
                .driver
                .abandon_run(RUN, abandoned.result.claimed)
                .await;
            drop(fence);
            assert_eq!(harness.managed.stops(), vec![continuation]);
            assert_eq!(harness.run().await.outstanding.claimed_attempts, 1);
            harness.managed.emit(&sibling, event);
            until("abandoned sibling released", || {
                harness.managed.watches.borrow().is_empty()
                    && harness.driver.state.borrow().attempts.is_empty()
            })
            .await;
            let run = harness.run().await;
            assert_eq!(run.summary.status, RunStatus::Abandoned);
            assert_eq!(run.outstanding.claimed_attempts, 0);
            assert!(run.outstanding.can_archive);
            let attempts = harness.attempts().await;
            let settled = attempts
                .iter()
                .find(|a| {
                    a.receipt
                        .as_ref()
                        .is_some_and(|r| r.turn_id == sibling.turn_id)
                })
                .unwrap();
            assert_eq!(settled.status, attempt_status);
            assert_eq!(settled.turn.as_ref().unwrap().status(), status);
            harness.close().await;
        }
    });
}

#[test]
fn unchecked_blocking_chat_failures_are_fixed_after_python_observes_them() {
    on_local(async {
        for call in [
            r#"start_chat_blocking("Review.", check=False)"#,
            r#"resume_chat_blocking("1700000000000001", "Review.", check=False)"#,
        ] {
            let harness = Harness::open().await;
            let source = format!(
                r#"
async def run(wf, inputs):
    result = await wf.{call}
    await wf.ask("Continue?", choices=[{{"id":"yes"}}])
    return result

workflow(name="Inspect failure", run=run)
"#
            );
            harness.start(&source, 2).await;
            harness.driver.wake(RUN);
            let attempts = harness
                .until_attempts("accepted chat", |attempts| {
                    attempts
                        .first()
                        .is_some_and(|attempt| attempt.receipt.is_some())
                })
                .await;
            let accepted = attempts[0].receipt.as_ref().unwrap();
            let turn = ManagedTurnKey {
                chat_id: ChatId::parse_str(&accepted.chat_id).unwrap(),
                turn_id: accepted.turn_id.clone(),
            };
            harness.managed.emit(
                &turn,
                ManagedTurnEvent::Settled {
                    evidence: ManagedTurnEvidence::Failed {
                        code: "SYNTHETIC_FAILURE".into(),
                        message: Some("Review failed.".into()),
                    },
                },
            );
            let ops = harness
                .until_operations("decision after failure", |ops| {
                    pending_decisions(ops).len() == 1
                })
                .await;
            let decision = &pending_decisions(&ops)[0].id;
            assert_eq!(ops[0].status, WorkflowOperationStatus::Completed);
            assert!(!harness.attempts().await[0].can_retry);
            assert!(
                harness
                    .journal
                    .retry(RetryRequest {
                        receipt: receipt("retry"),
                        run_id: RUN.into(),
                        operation_id: attempts[0].operation_id.clone(),
                        attempt: 1,
                    })
                    .await
                    .is_err()
            );
            harness.decide(decision, "yes", WorkflowData::new()).await;
            let run = harness
                .until_run("observed failure", |run| {
                    run.summary.status == RunStatus::Completed
                })
                .await;
            assert_eq!(
                run.terminal,
                Some(RunTerminal::Completed {
                    result: json!({
                        "kind": "chat", "delivery": "started", "chat_id": turn.chat_id,
                        "turn_id": turn.turn_id, "status": "failed", "text": null,
                        "checkpoint": null, "error": "SYNTHETIC_FAILURE: Review failed."
                    })
                })
            );
            assert_eq!(run.summary.budget.launches_used, 1);
            harness.close().await;
        }
    });
}

#[test]
fn unchecked_blocking_start_keeps_dispatch_refusal_retryable_without_a_turn() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    return await wf.start_chat_blocking("Review.", check=False)

workflow(name="Refused start", run=run)
"#,
                2,
            )
            .await;
        harness.managed.reply(Reply::Refuse);
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("refused start", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert!(attempts[0].receipt.is_none());
        assert!(attempts[0].turn.is_none());
        assert!(attempts[0].can_retry);
        assert_eq!(
            harness.operations().await[0].status,
            WorkflowOperationStatus::Failed
        );
        assert_eq!(harness.run().await.summary.status, RunStatus::Active);
        harness.close().await;
    });
}

#[test]
fn one_pass_records_three_parallel_settled_turns() {
    use crate::workflows::driver::PassEnd;

    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(
                r#"
async def run(wf, inputs):
    async def read(branch):
        receipt = await branch.start_chat("Review.", name="submit")
        return (await branch.get_turn(receipt, check=False))["status"]
    return await wf.parallel({"a": read, "b": read, "c": read})

workflow(name="Parallel reads", run=run)
"#,
                3,
            )
            .await;
        harness.driver.wake(RUN);
        harness
            .until_operations("three waiting reads", |ops| {
                ops.iter()
                    .filter(|op| {
                        op.kind == WorkflowOperationKind::GetTurn
                            && op.status == WorkflowOperationStatus::Pending
                    })
                    .count()
                    == 3
            })
            .await;
        until("idle driver", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        let receipts: Vec<_> = harness
            .attempts()
            .await
            .into_iter()
            .filter_map(|attempt| attempt.receipt)
            .collect();
        assert_eq!(receipts.len(), 3);
        for receipt in receipts {
            let result = receipt.without_outcome(
                garcon_contract::workflows::WorkflowTurnStatus::Interrupted,
                Some("Stopped".into()),
            );
            harness
                .journal
                .save_turn(RUN.into(), receipt, result, None)
                .await
                .unwrap();
        }
        assert!(matches!(harness.driver.pass(RUN).await, PassEnd::Again));
        let operations = harness.operations().await;
        assert_eq!(
            operations
                .iter()
                .filter(|op| op.kind == WorkflowOperationKind::GetTurn
                    && op.status == WorkflowOperationStatus::Completed)
                .count(),
            3
        );
        harness.close().await;
    });
}
