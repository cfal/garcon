use super::*;

const TIMER: &str = r#"
return workflow { name = "Wait", run = function(wf)
  wf:sleep_until("2025-01-02T00:00:00.050Z")
  return "awake"
end }"#;

async fn start_wait(harness: &Harness) {
    harness
        .start_version(TIMER, 0, WorkflowSemanticsVersion::V2)
        .await;
    harness.driver.wake(RUN);
    harness
        .until_operations("the timer", |ops| {
            ops.len() == 1 && ops[0].kind == WorkflowOperationKind::Timer
        })
        .await;
}

#[test]
fn an_overdue_timer_replays_once_after_restart_without_a_launch() {
    on_local(async {
        let harness = Harness::open().await;
        start_wait(&harness).await;
        let (harness, opened) = harness.restart().await;
        harness.clock.set(START_MS + 50);
        harness.driver.recover(&opened).await;
        for _ in 0..5 {
            harness.driver.wake(RUN);
        }
        let run = harness
            .until_run("overdue timer completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("awake")
            })
        );
        let page = harness.journal.events(RUN.into(), None).await.unwrap();
        assert_eq!(
            page.events
                .iter()
                .filter(|event| matches!(event.event, JournalEventKind::TimerFired { .. }))
                .count(),
            1
        );
        assert!(harness.attempts().await.is_empty());
        assert_eq!(run.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn stop_fences_a_timer_at_its_deadline() {
    on_local(async {
        let harness = Harness::open().await;
        start_wait(&harness).await;
        harness.driver.start_timers();
        let fence = harness.driver.fence(RUN);
        harness.clock.set(START_MS + 50);
        harness.driver.timer_changed.notify_one();
        settle_quietly().await;
        assert!(harness.stop().await.is_empty());
        drop(fence);
        settle_quietly().await;
        let page = harness.journal.events(RUN.into(), None).await.unwrap();
        assert!(
            !page
                .events
                .iter()
                .any(|event| matches!(event.event, JournalEventKind::TimerFired { .. }))
        );
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        assert!(harness.attempts().await.is_empty());
        harness.close().await;
    });
}
