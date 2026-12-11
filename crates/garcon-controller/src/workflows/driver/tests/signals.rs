use super::*;

fn intake_closed(events: &[garcon_stores::workflows::records::JournalEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event.event, JournalEventKind::IntakeClosed { .. }))
}

async fn events(harness: &Harness) -> Vec<garcon_stores::workflows::records::JournalEvent> {
    harness
        .journal
        .events(RUN.into(), None)
        .await
        .expect("events read")
        .events
}

#[test]
fn live_signals_feed_both_subscribers_before_the_producer_settles() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(FAN_OUT, 1).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let producer = harness.managed.dispatched(0).turn;
        harness
            .managed
            .signal(&producer, "F-7", r#"{"claim":"first"}"#);
        harness
            .managed
            .signal(&producer, "F-7", r#"{"claim":"first"}"#);
        harness
            .managed
            .signal(&producer, "F-9", r#"{"claim":"second"}"#);
        let operations = harness
            .until_operations("four subscriber decisions", |ops| {
                pending_decisions(ops).len() == 4
            })
            .await;
        assert_eq!(
            operations
                .iter()
                .find(|op| op.action_id == "research")
                .map(|op| op.status),
            Some(WorkflowOperationStatus::Running)
        );
        assert!(!intake_closed(&events(&harness).await));
        harness.managed.succeed(&producer, "Research done.");
        for _ in 0..WAIT_STEPS {
            if intake_closed(&events(&harness).await) {
                break;
            }
            tokio::time::sleep(WAIT_STEP).await;
        }
        assert!(intake_closed(&events(&harness).await));
        let decisions: Vec<String> = pending_decisions(&harness.operations().await)
            .into_iter()
            .map(|op| op.id.clone())
            .collect();
        for decision in decisions.iter().rev() {
            harness.decide(decision, "ok", WorkflowData::new()).await;
        }
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        let items = json!([{ "key": "F-7", "value": "ok" }, { "key": "F-9", "value": "ok" }]);
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!({ "verify": items, "audit": items })
            })
        );
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(run.summary.budget.launches_used, 1);
        harness.close().await;
    });
}

#[test]
fn a_malformed_signal_fences_intake_and_fails_only_after_the_turn_ends() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(FAN_OUT, 2).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let producer = harness.managed.dispatched(0).turn;
        harness
            .managed
            .signal(&producer, "F-1", r#"{"unexpected":true}"#);
        harness
            .managed
            .signal(&producer, "F-2", r#"{"claim":"valid but fenced"}"#);
        settle_quietly().await;
        let attempts = harness.attempts().await;
        assert_eq!(attempts[0].status, AttemptStatus::Claimed);
        assert!(pending_decisions(&harness.operations().await).is_empty());
        harness.managed.succeed(&producer, "Research done.");
        let attempts = harness
            .until_attempts("the failed producer", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some("The producer emitted a workflow signal that does not match its declaration.")
        );
        assert!(!intake_closed(&events(&harness).await));
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 1);
        assert!(harness.managed.stops().is_empty());
        harness.close().await;
    });
}

#[test]
fn signals_lost_while_unknown_keep_a_late_success_unresolved() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(FAN_OUT, 2).await;
        harness.managed.reply(Reply::Uncertain);
        harness.driver.wake(RUN);
        harness
            .until_attempts("the unknown producer", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Unknown)
            })
            .await;
        let producer = harness.managed.dispatched(0).turn;
        harness
            .managed
            .signal(&producer, "F-7", r#"{"claim":"first"}"#);
        harness.managed.succeed(&producer, "Research done.");
        settle_quietly().await;
        let attempts = harness.attempts().await;
        assert_eq!(attempts[0].status, AttemptStatus::Unknown);
        assert!(pending_decisions(&harness.operations().await).is_empty());
        assert!(!intake_closed(&events(&harness).await));
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}
