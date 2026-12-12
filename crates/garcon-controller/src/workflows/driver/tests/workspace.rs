use super::*;

#[test]
fn admission_only_records_one_charged_launch_without_waiting_for_the_terminal() {
    on_local(async {
        let harness = Harness::open().await;
        harness
            .start_version(
                r#"
local worker = agent { name = "worker", prompt = "Inspect the sample." }
return workflow { name = "Admit", run = function()
  local child = start_agent(worker, {})
  return {chat_id = child.chat_id, turn_id = child.turn_id}
end }"#,
                1,
                WorkflowSemanticsVersion::V2,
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
            .start_version(
                r#"
local review = user_decision { name = "review", prompt = "Continue?", choices = {{id="yes"}} }
return workflow { name = "Read", run = function()
  local chats = list_chats { limit = 1 }
  return { count = chats.page.total, approved = review:ask({}).choice }
end }"#,
                0,
                WorkflowSemanticsVersion::V2,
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
            .start_version(
                r#"
local worker = agent { name = "worker", prompt = "Inspect the sample." }
return workflow { name = "Read then work", run = function()
  list_chats { limit = 1 }
  return worker:run {}.text
end }"#,
                1,
                WorkflowSemanticsVersion::V2,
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
