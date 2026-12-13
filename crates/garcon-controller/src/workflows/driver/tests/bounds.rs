use super::*;
use crate::workflows::driver::{
    PassEnd,
    evaluation::{LiveJob, LiveReply, evaluate_live},
    pass::{MAX_PREPARED_PER_PASS, live_domain},
};
use garcon_contract::workflows::WorkflowSeverity;
use garcon_stores::workflows::records::ExtendBudgetRequest;
use garcon_workflows::Domain;

pub(super) fn parallel_writers(count: usize) -> String {
    format!(
        r#"
local write = agent {{ id = "write", prompt = "Draft." }}
return workflow {{ name = "Wide", inputs = {{}}, run = function(wf)
  local members = {{}}
  for i = 1, {count} do members["m" .. i] = function() return write:run({{}}).text end end
  return wf:parallel(members)
end }}"#
    )
}

const ENDLESS: &str = r#"
return workflow { name = "Endless", inputs = {}, run = function()
  while true do end
end }"#;

#[test]
fn changing_pinned_source_blocks_live_evaluation() {
    let mut bundle = WorkflowBundle {
        entry: "main.lua".into(),
        semantics_version: WorkflowSemanticsVersion::V1,
        files: BTreeMap::from([("main.lua".into(), ONE_AGENT.into())]),
    };
    let pinned_digest = bundle.digest();
    bundle
        .files
        .insert("main.lua".into(), ONE_AGENT.replace("Draft.", "Changed."));
    let changed_digest = bundle.digest();
    for bundle_digest in [&pinned_digest, &changed_digest] {
        let reply = evaluate_live(
            LiveJob {
                domain: Domain::Live {
                    run_id: RUN.into(),
                    launch_digest: "synthetic-launch".into(),
                },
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
fn a_frontier_wider_than_one_atomic_commit_blocks_without_partial_admission() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(&parallel_writers(257), 300).await;
        harness.driver.wake(RUN);
        let run = harness
            .until_run("the block", |run| run.summary.status == RunStatus::Blocked)
            .await;
        let Some(RunTerminal::Blocked { diagnostic }) = run.terminal else {
            panic!("expected a blocked terminal");
        };
        assert_eq!(diagnostic.code, "workflow-commit-refused");
        assert!(harness.operations().await.is_empty());
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.calls.get(), 0);
        harness.close().await;
    });
}

#[test]
fn an_evaluation_past_its_deadline_blocks_an_active_run() {
    on_local(async {
        let harness = Harness::open_with(Some(EvaluationBudget {
            queue_wait: Duration::from_secs(2),
            deadline: Duration::from_millis(50),
            grace: Duration::from_secs(2),
            queued: 2,
        }))
        .await;
        harness.start(ENDLESS, 1).await;
        harness.driver.wake(RUN);
        let run = harness
            .until_run("the block", |run| run.summary.status == RunStatus::Blocked)
            .await;
        let Some(RunTerminal::Blocked { diagnostic }) = run.terminal else {
            panic!("expected a blocked terminal");
        };
        assert_eq!(diagnostic.code, "workflow-evaluation-deadline");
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
                domain: live_domain(RUN, &snapshot),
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
            !harness.driver.passes.borrow().contains_key(RUN)
        })
        .await;
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        assert_eq!(harness.admission.calls.get(), 0);
        harness.close().await;
    });
}
