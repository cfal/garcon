use super::*;
use crate::workflows::driver::{
    PassEnd,
    evaluation::{LiveJob, LiveReply, evaluate_live},
    pass::{MAX_PREPARED_PER_PASS, live_domain},
    recovery::Retry,
};
use garcon_contract::workflows::WorkflowSeverity;
use garcon_stores::workflows::{limits::MAX_BRANCH_DEPTH, records::ExtendBudgetRequest};
use garcon_workflows::{Domain, Limits};

const _: () = assert!(
    garcon_stores::workflows::limits::MAX_COMMIT_ENTRIES == Limits::MAX_EVALUATION_COMMIT_ENTRIES
);

pub(super) fn parallel_writers(count: usize) -> String {
    let members = (0..count)
        .map(|index| format!(r#""m{index}": member"#))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"
async def run(wf, inputs):
    async def member(branch):
        return (await branch.start_chat_blocking("Draft.", name="write"))["text"]
    return await wf.parallel({{{members}}})

workflow(name="Wide", run=run)
"#
    )
}

fn nested_parallel(depth: usize) -> String {
    let members = (0..depth)
        .rev()
        .map(|index| {
            let body = if index + 1 == depth {
                r#"return (await branch.start_chat_blocking("Draft.", name="write"))["text"]"#
                    .to_owned()
            } else {
                let inner = index + 1;
                format!(r#"return await branch.parallel({{"m{inner}": member{inner}}})"#)
            };
            format!("    async def member{index}(branch):\n        {body}\n")
        })
        .collect::<String>();
    format!(
        r#"
async def run(wf, inputs):
{members}    return await wf.parallel({{"m0": member0}})

workflow(name="Deep", run=run)
"#
    )
}

const ENDLESS: &str = r#"

async def run(wf, inputs):
    while True:
        pass

workflow(name="Endless", run=run)
"#;

#[test]
fn changing_pinned_source_blocks_live_evaluation() {
    let mut bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), ONE_AGENT.into())]),
    };
    let approved_program = validated_program(&bundle);
    let pinned_digest = bundle.digest();
    bundle
        .files
        .insert("main.py".into(), ONE_AGENT.replace("Draft.", "Changed."));
    let changed_digest = bundle.digest();
    for bundle_digest in [&pinned_digest, &changed_digest] {
        let reply = evaluate_live(
            LiveJob {
                target: None,
                domain: Domain::Live {
                    run_id: RUN.into(),
                    launch_digest: "synthetic-launch".into(),
                },
                approved_program: approved_program.clone(),
                evaluator_version: bundle.semantics_version.as_str().into(),
                version: 0,
                bundle_digest: bundle_digest.clone(),
                pinned_digest: pinned_digest.clone(),
                bundle: bundle.clone(),
                inputs: WorkflowData::new(),
                operations: Vec::new(),
                events: Vec::new(),
            },
            &Interrupt::new(),
        );
        let LiveReply::Blocked(diagnostic) = reply else {
            panic!("expected a blocked evaluation, got {reply:?}");
        };
        assert_eq!(diagnostic.severity, WorkflowSeverity::Error);
        assert_eq!(diagnostic.code, "workflow-run-blocked");
        assert_eq!(
            diagnostic.message,
            "The stored workflow source does not match the run's pinned digest."
        );
        assert!(diagnostic.source.is_none());
    }
}

#[test]
fn an_unknown_snapshot_tag_blocks_before_replay() {
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "workflow.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("workflow.py".into(), ONE_AGENT.into())]),
    };
    let reply = evaluate_live(
        LiveJob {
            target: None,
            domain: Domain::Live {
                run_id: RUN.into(),
                launch_digest: "synthetic-launch".into(),
            },
            approved_program: validated_program(&bundle),
            evaluator_version: "unknown".into(),
            version: 0,
            bundle_digest: bundle.digest(),
            pinned_digest: bundle.digest(),
            bundle,
            inputs: WorkflowData::new(),
            operations: Vec::new(),
            events: Vec::new(),
        },
        &Interrupt::new(),
    );
    let LiveReply::Blocked(diagnostic) = reply else {
        panic!("expected a blocked evaluation, got {reply:?}");
    };
    assert_eq!(diagnostic.code, "workflow-run-blocked");
    assert!(diagnostic.message.contains("evaluator"));
}

#[test]
fn a_frontier_beyond_the_branch_limit_blocks_without_partial_admission() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(&parallel_writers(1_001), 300).await;
        harness.driver.wake(RUN);
        let run = harness
            .until_run("the block", |run| run.summary.status == RunStatus::Blocked)
            .await;
        let Some(RunTerminal::Blocked { diagnostic }) = run.terminal else {
            panic!("expected a blocked terminal");
        };
        assert_eq!(diagnostic.code, "branch-limit");
        assert!(harness.operations().await.is_empty());
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.calls.get(), 0);
        harness.close().await;
    });
}

#[test]
fn a_frontier_refused_by_the_store_blocks_without_partial_admission() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start(&nested_parallel(MAX_BRANCH_DEPTH + 1), 1)
            .await;
        harness.driver.wake(RUN);
        let run = harness
            .until_run("the refused frontier", |run| {
                run.summary.status == RunStatus::Blocked
            })
            .await;
        let Some(RunTerminal::Blocked { diagnostic }) = run.terminal else {
            panic!("expected a blocked terminal");
        };
        assert_eq!(diagnostic.code, "workflow-commit-refused");
        assert_eq!(
            diagnostic.message,
            format!("A branch path is limited to {MAX_BRANCH_DEPTH} segments.")
        );
        assert!(harness.operations().await.is_empty());
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.calls.get(), 0);
        harness.close().await;
    });
}

#[test]
fn an_evaluation_past_its_deadline_pauses_replay_without_terminal_evidence() {
    on_local(async {
        let harness = Harness::open_with(Some(EvaluationBudget {
            queue_wait: Duration::from_secs(2),
            deadline: Duration::from_millis(50),
            grace: Duration::from_secs(2),
            queued: 2,
        }))
        .await;
        harness.start(ENDLESS, 1).await;
        let version = harness.run().await.summary.journal_version;
        assert!(matches!(harness.driver.pass(RUN).await, PassEnd::Deferred));
        let diagnostic = harness.driver.deferred_diagnostic(RUN, version).unwrap();
        assert_eq!(diagnostic.code, "workflow-evaluation-deadline");
        assert!(
            harness
                .driver
                .deferred_diagnostic(RUN, version + 1)
                .is_none()
        );
        assert!(matches!(harness.driver.pass(RUN).await, PassEnd::Deferred));
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert_eq!(run.summary.journal_version, version);
        assert!(run.terminal.is_none());
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn evaluator_unavailability_defers_without_dispatch_and_pauses_after_a_failed_probe() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 1).await;
        let version = harness.run().await.summary.journal_version;
        let driver = &harness.driver;
        assert!(matches!(
            driver.defer(RUN, version, Retry::Evaluator),
            PassEnd::Deferred
        ));
        assert_eq!(
            driver.deferred_diagnostic(RUN, version).unwrap().code,
            "evaluator-unavailable"
        );
        driver
            .state
            .borrow_mut()
            .deferred
            .get_mut(RUN)
            .unwrap()
            .retry = Retry::Ready;
        assert!(matches!(
            driver.defer(RUN, version, Retry::Evaluator),
            PassEnd::Deferred
        ));
        assert!(matches!(driver.pass(RUN).await, PassEnd::Deferred));
        assert!(matches!(
            driver.state.borrow().deferred[RUN].retry,
            Retry::FailedAfterRecovery
        ));
        assert_eq!(harness.run().await.summary.journal_version, version);
        assert!(harness.operations().await.is_empty());
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn a_low_budget_bounds_preparation_and_marks_the_rest_budget_limited() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(&parallel_writers(6), 2).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 2);
        assert_eq!(harness.admission.calls.get(), 4);
        for index in 0..2 {
            let turn = harness.managed.dispatched(index).turn;
            harness.managed.succeed(&turn, "Draft");
        }
        let run = harness
            .until_run("budget exhaustion", |run| {
                run.summary.attention.budget_limited == 4
            })
            .await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert_eq!(run.summary.budget.launches_used, 2);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 2);
        assert_eq!(harness.admission.calls.get(), 4);
        assert_eq!(harness.attempts().await.len(), 2);
        harness.close().await;
    });
}

#[test]
fn an_admission_change_discards_the_entire_batch_before_claiming() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(&parallel_writers(2), 2).await;
        let release = harness.admission.hold_call(2);
        let (end, ()) = tokio::join!(harness.driver.pass(RUN), async {
            until("second sibling in preparation", || {
                harness.admission.calls.get() == 2
            })
            .await;
            harness.admission.generation.set(AdmissionGeneration(1));
            release.send(()).unwrap();
        });
        assert!(matches!(end, PassEnd::Again));
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);

        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        assert_eq!(harness.run().await.summary.budget.launches_used, 2);
        harness.close().await;
    });
}

#[test]
fn a_funded_wide_frontier_launches_the_remainder_only_after_settlement() {
    on_local(async {
        let harness = Harness::open_wide().await;
        let width = MAX_PREPARED_PER_PASS + 1;
        let budget = u32::try_from(width).unwrap();
        harness.start(&parallel_writers(width), budget).await;
        harness.driver.wake(RUN);
        harness.until_wave(MAX_PREPARED_PER_PASS, None).await;
        until("the first admission pass is idle", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        let operations = harness.operations().await;
        assert_eq!(operations.len(), width);
        let mut pending = operations
            .iter()
            .filter(|op| op.status == WorkflowOperationStatus::Pending);
        let last_operation = pending.next().expect("one operation awaits the next pass");
        assert!(pending.next().is_none());
        assert_eq!(harness.managed.count(), MAX_PREPARED_PER_PASS);
        assert_eq!(harness.admission.calls.get(), 2 * MAX_PREPARED_PER_PASS);
        assert_eq!(harness.run().await.summary.budget.launches_used, budget - 1);

        let first = harness.managed.dispatched(0).turn;
        harness.managed.succeed(&first, "Draft");
        let attempts = harness.until_wave(width, Some(&first)).await;
        let last = harness.managed.dispatched(MAX_PREPARED_PER_PASS).turn;
        assert!(attempts.iter().any(|attempt| {
            attempt.operation_id == last_operation.id
                && attempt.chat_confirmed
                && attempt
                    .reservation
                    .as_ref()
                    .is_some_and(|reservation| reservation.turn_id == last.turn_id)
        }));
        for index in 1..width {
            harness
                .managed
                .succeed(&harness.managed.dispatched(index).turn, "Draft");
        }
        let run = harness
            .until_run("the wide frontier completes", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(run.summary.budget.launches_used, budget);
        assert_eq!(harness.managed.count(), width);
        assert_eq!(harness.admission.calls.get(), 2 * width);
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), width);
        assert!(
            attempts
                .iter()
                .all(|attempt| attempt.number == 1 && attempt.status == AttemptStatus::Succeeded)
        );
        harness.close().await;
    });
}

#[test]
fn an_extension_before_an_exhausted_probe_only_charges_the_real_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 0).await;
        let snapshot = harness.run().await.snapshot;
        let bundle = harness
            .journal
            .bundle(snapshot.bundle_digest.clone())
            .await
            .expect("the bundle reads")
            .expect("the bundle is pinned")
            .bundle;
        let LiveReply::Frontier(frontier) = evaluate_live(
            LiveJob {
                target: None,
                domain: live_domain(RUN, &snapshot),
                approved_program: snapshot.program,
                evaluator_version: snapshot.evaluator_version,
                version: 0,
                bundle_digest: snapshot.bundle_digest.clone(),
                pinned_digest: snapshot.bundle_digest,
                bundle,
                inputs: snapshot.inputs,
                operations: Vec::new(),
                events: Vec::new(),
            },
            &Interrupt::new(),
        ) else {
            panic!("expected the initial frontier");
        };
        let CommitOutcome::Committed { version, admitted } = harness
            .journal
            .commit(RUN.into(), frontier.commit.expect("a pending operation"))
            .await
            .expect("the frontier commits")
        else {
            panic!("expected the committed frontier");
        };
        assert_eq!(admitted.len(), 1);
        let exhausted = harness.run().await.summary.budget;
        assert_eq!(exhausted.launch_limit, exhausted.launches_used);
        let extended = harness
            .journal
            .extend_budget(ExtendBudgetRequest {
                receipt: receipt("extend"),
                run_id: RUN.into(),
                expected_version: version,
                budget: RunBudget {
                    launches: 1,
                    per_action: BTreeMap::new(),
                },
                consent: snapshot.consent,
            })
            .await
            .expect("the budget extension commits before the probe");
        assert_eq!(extended.result.budget.launches_used, 0);
        let next = harness
            .driver
            .limit_exhausted(RUN, admitted.into_iter())
            .await;
        assert_eq!(
            harness.attempts().await.len(),
            0,
            "the exhausted-budget probe must not create an attempt"
        );
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        assert!(matches!(next, PassEnd::Again));
        assert_eq!(harness.admission.calls.get(), 0);

        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let dispatched = harness.managed.dispatched(0);
        assert!(dispatched.claimed && dispatched.watched);
        harness.managed.succeed(&dispatched.turn, "Draft");
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        let attempts = harness.attempts().await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].status, AttemptStatus::Succeeded);
        assert_eq!(
            attempts[0].reservation.as_ref().unwrap().turn_id,
            dispatched.turn.turn_id
        );
        assert_eq!(run.summary.budget.launches_used, 1);
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(harness.admission.calls.get(), 2);
        harness.close().await;
    });
}

#[test]
fn exhausted_probes_yield_after_a_bounded_batch_and_finish_the_rest() {
    on_local(async {
        let harness = Harness::open().await;
        let width = MAX_PREPARED_PER_PASS + 1;
        harness.start(&parallel_writers(width), 0).await;
        assert!(matches!(harness.driver.pass(RUN).await, PassEnd::Again));
        let operations = harness.operations().await;
        assert_eq!(operations.len(), width);
        assert_eq!(
            operations
                .iter()
                .filter(|op| op.status == WorkflowOperationStatus::BudgetLimited)
                .count(),
            MAX_PREPARED_PER_PASS
        );

        harness.driver.wake(RUN);
        harness
            .until_operations("all operations are budget-limited", |operations| {
                operations.len() == width
                    && operations
                        .iter()
                        .all(|op| op.status == WorkflowOperationStatus::BudgetLimited)
            })
            .await;
        until("the driver to go idle", || {
            !harness.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.calls.get(), 0);
        harness.close().await;
    });
}
