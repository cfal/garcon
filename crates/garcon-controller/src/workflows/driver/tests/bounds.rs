use super::*;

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
