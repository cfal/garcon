use super::*;

pub(super) const V2_FAN_OUT: &str = r#"
local producer = agent { name = "producer", prompt = "Find.", signals = { finding = { claim = "text" } } }
local check = user_decision { name = "check", prompt = "Check.", choices = {{id="ok"}} }
return workflow { name = "Signal script", run = function()
  return producer:each_signal("finding", {}, function(item) return check:ask(item.data).choice end)
end }"#;

pub(super) fn queue_signal_script(harness: &Harness, turn: &ManagedTurnKey) {
    harness.managed.emit(
        turn,
        ManagedTurnEvent::SignalScript {
            occurrence: ManagedSignalScript {
                turn: turn.clone(),
                transcript_view_id: "view-a".into(),
                request_ordinal: 4,
                executor_id: EXECUTOR.into(),
                agent_ownership_epoch: "epoch-a".into(),
                source: Ok("emit_signal('finding', 'A', {claim='one'})".into()),
            },
        },
    );
}

async fn v2_producer(harness: &Harness) -> ManagedTurnKey {
    harness.managed.signal_scripts.enabled.set(true);
    harness
        .start_version(V2_FAN_OUT, 1, WorkflowSemanticsVersion::V2)
        .await;
    harness.driver.wake(RUN);
    harness.until_dispatched(1).await;
    harness.managed.dispatched(0).turn
}

#[test]
fn a_final_signal_script_commits_one_batch_before_producer_close() {
    on_local(async {
        let harness = Harness::open().await;
        let producer = v2_producer(&harness).await;
        let (release, held) = oneshot::channel();
        let steps = &harness.managed.signal_scripts;
        steps.hold.replace(Some(held));
        steps.replies.borrow_mut().push_back(
            serde_json::from_value(json!({
                "kind": "emitted",
                "items": [
                    {"name":"finding","key":"A","data":{"claim":"one"}},
                    {"name":"finding","key":"B","data":{"claim":"two"}},
                ]
            }))
            .unwrap(),
        );
        queue_signal_script(&harness, &producer);
        until("one evaluation", || steps.calls.borrow().len() == 1).await;
        harness.managed.succeed(&producer, "Final answer");
        assert!(events(&harness).await.is_empty());
        release.send(()).unwrap();
        let operations = harness
            .until_operations("both decisions", |ops| pending_decisions(ops).len() == 2)
            .await;
        for operation in pending_decisions(&operations) {
            harness
                .decide(&operation.id, "ok", WorkflowData::new())
                .await;
        }
        harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        let evidence = events(&harness).await;
        assert!(
            matches!(&evidence[0].event, JournalEventKind::Signal { item_key, .. } if item_key == "A")
        );
        assert!(
            matches!(&evidence[1].event, JournalEventKind::Signal { item_key, .. } if item_key == "B")
        );
        let JournalEventKind::Succeeded {
            operation_id,
            result,
            ..
        } = &evidence[2].event
        else {
            panic!("expected the producer's successful settlement");
        };
        assert_eq!(result["chat_id"], producer.chat_id.as_str());
        let mut closures = evidence.iter().filter_map(|entry| match &entry.event {
            JournalEventKind::IntakeClosed {
                producer_operation_id,
                attempt,
                signal_id,
                items,
            } => Some((producer_operation_id, *attempt, signal_id.as_str(), *items)),
            _ => None,
        });
        assert_eq!(closures.next(), Some((operation_id, 1, "finding", 2)));
        assert_eq!(closures.next(), None);
        assert_eq!(steps.calls.borrow().len(), 1);
        assert_eq!(
            steps.calls.borrow()[0].profile,
            garcon_contract::script::ScriptProfile::EmitOnly
        );
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn signal_script_uses_the_message_limit_not_the_interactive_call_limit() {
    on_local(async {
        for (count, valid) in [(17, true), (64, true), (65, false)] {
            let harness = Harness::open().await;
            let producer = v2_producer(&harness).await;
            let items: Vec<_> = (0..count)
                .map(|index| {
                    json!({
                        "name":"finding", "key": format!("F-{index}"), "data":{"claim":"sample"},
                    })
                })
                .collect();
            harness
                .managed
                .signal_scripts
                .replies
                .borrow_mut()
                .push_back(
                    serde_json::from_value(json!({"kind":"emitted", "items":items})).unwrap(),
                );
            queue_signal_script(&harness, &producer);
            harness.managed.succeed(&producer, "Finished.");
            let status = if valid {
                AttemptStatus::Succeeded
            } else {
                AttemptStatus::Failed
            };
            harness
                .until_attempts("producer settlement", |attempts| {
                    attempts
                        .first()
                        .is_some_and(|attempt| attempt.status == status)
                })
                .await;
            let evidence = events(&harness).await;
            assert_eq!(
                evidence
                    .iter()
                    .filter(|entry| matches!(entry.event, JournalEventKind::Signal { .. }))
                    .count(),
                if valid { count } else { 0 }
            );
            if valid {
                assert!(matches!(
                    evidence[count].event,
                    JournalEventKind::Succeeded { .. }
                ));
            }
            assert_eq!(harness.managed.signal_scripts.calls.borrow().len(), 1);
            harness.close().await;
        }
    });
}

#[test]
fn an_oversized_emission_cannot_commit_an_earlier_valid_item_in_its_block() {
    on_local(async {
        let harness = Harness::open().await;
        let producer = v2_producer(&harness).await;
        let oversized =
            "x".repeat(garcon_contract::garcon_workflow_signal::WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES);
        harness
            .managed
            .signal_scripts
            .replies
            .borrow_mut()
            .push_back(
                serde_json::from_value(json!({"kind":"emitted", "items":[
                    {"name":"finding","key":"A","data":{"claim":"valid"}},
                    {"name":"finding","key":"B","data":{"claim":oversized}},
                ]}))
                .unwrap(),
            );
        queue_signal_script(&harness, &producer);
        harness.managed.succeed(&producer, "Finished.");
        harness
            .until_attempts("oversized emission failure", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert!(!events(&harness).await.iter().any(|entry| matches!(
            entry.event,
            JournalEventKind::Signal { .. } | JournalEventKind::IntakeClosed { .. }
        )));
        harness.close().await;
    });
}

#[test]
fn stop_cancels_a_held_signal_script_without_waiting_for_the_executor() {
    on_local(async {
        let harness = Harness::open().await;
        let producer = v2_producer(&harness).await;
        let (_release, held) = oneshot::channel();
        let steps = &harness.managed.signal_scripts;
        steps.hold.replace(Some(held));
        queue_signal_script(&harness, &producer);
        until("the held script", || steps.calls.borrow().len() == 1).await;
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        harness.driver.cancel_claimed(claimed).await;
        drop(fence);
        harness.managed.succeed(&producer, "Late answer");
        until("the exact turn watch to drop", || {
            harness.managed.watches.borrow().is_empty()
        })
        .await;
        assert!(!events(&harness).await.iter().any(|entry| matches!(
            entry.event,
            JournalEventKind::Signal { .. } | JournalEventKind::IntakeClosed { .. }
        )));
        assert_eq!(harness.run().await.summary.status, RunStatus::Stopped);
        harness.close().await;
    });
}

#[test]
fn stale_abandon_does_not_drop_a_signal_script_arriving_or_returning_under_its_fence() {
    for during_evaluation in [false, true] {
        on_local(async {
            let harness = Harness::open().await;
            let producer = v2_producer(&harness).await;
            let run = harness.run().await;
            let steps = &harness.managed.signal_scripts;
            steps.replies.borrow_mut().push_back(
                serde_json::from_value(json!({
                    "kind":"emitted", "items":[
                        {"name":"finding","key":"A","data":{"claim":"one"}},
                        {"name":"finding","key":"B","data":{"claim":"two"}},
                    ],
                }))
                .unwrap(),
            );
            let release = if during_evaluation {
                let (release, held) = oneshot::channel();
                steps.hold.replace(Some(held));
                queue_signal_script(&harness, &producer);
                until("the held script", || steps.calls.borrow().len() == 1).await;
                Some(release)
            } else {
                None
            };
            let fence = harness.driver.fence(RUN);
            if let Some(release) = release {
                release.send(()).unwrap();
                until("the reply is returned", || {
                    steps.replies.borrow().is_empty()
                })
                .await;
            } else {
                queue_signal_script(&harness, &producer);
                until("the script was received while fenced", || {
                    steps.received.get() == 1
                })
                .await;
                assert!(steps.calls.borrow().is_empty());
            }
            assert!(events(&harness).await.is_empty());
            harness
                .managed
                .succeed(&producer, "Final answer after the script");
            let rejected = harness
                .journal
                .abandon(AbandonRequest {
                    receipt: receipt("stale-abandon"),
                    run_id: RUN.into(),
                    operation_id: harness.operations().await[0].id.clone(),
                    attempt: 1,
                    expected_version: run.summary.journal_version - 1,
                })
                .await
                .unwrap_err();
            assert_eq!(rejected.kind, WorkflowStoreErrorKind::StaleVersion);
            assert!(events(&harness).await.is_empty());
            drop(fence);

            let operations = harness
                .until_operations("both signal decisions after rejected Abandon", |ops| {
                    pending_decisions(ops).len() == 2
                })
                .await;
            for operation in pending_decisions(&operations) {
                harness
                    .decide(&operation.id, "ok", WorkflowData::new())
                    .await;
            }
            harness
                .until_run("completion", |run| {
                    run.summary.status == RunStatus::Completed
                })
                .await;
            let evidence = events(&harness).await;
            let signals: Vec<_> = evidence
                .iter()
                .filter_map(|entry| match &entry.event {
                    JournalEventKind::Signal { item_key, .. } => Some(item_key.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(signals, ["A", "B"]);
            assert!(matches!(
                evidence[2].event,
                JournalEventKind::Succeeded { .. }
            ));
            assert!(intake_closed(&evidence));
            assert_eq!(steps.calls.borrow().len(), 1);
            assert_eq!(harness.managed.count(), 1);
            assert!(harness.managed.stops().is_empty());
            harness.close().await;
        });
    }
}

#[test]
fn draining_does_not_wait_for_a_transient_signal_fence_to_release() {
    on_local(async {
        let harness = Harness::open().await;
        let producer = v2_producer(&harness).await;
        let fence = harness.driver.fence(RUN);
        queue_signal_script(&harness, &producer);
        until("the fenced script is received", || {
            harness.managed.signal_scripts.received.get() == 1
        })
        .await;
        tokio::time::timeout(Duration::from_secs(1), harness.driver.drain())
            .await
            .unwrap();
        assert!(harness.managed.signal_scripts.calls.borrow().is_empty());
        assert!(events(&harness).await.is_empty());
        drop(fence);
        harness.journal.close().await;
    });
}

#[test]
fn seal_before_drain_keeps_a_queued_success_unknown_when_its_script_cannot_be_recorded() {
    on_local(async {
        let harness = Harness::open().await;
        let producer = v2_producer(&harness).await;
        let (release, held) = oneshot::channel();
        let steps = &harness.managed.signal_scripts;
        steps.hold.replace(Some(held));
        steps.replies.borrow_mut().push_back(
            serde_json::from_value(json!({
                "kind": "emitted",
                "items": [{"name":"finding","key":"A","data":{"claim":"one"}}],
            }))
            .unwrap(),
        );
        queue_signal_script(&harness, &producer);
        until("the held script", || steps.calls.borrow().len() == 1).await;
        harness
            .managed
            .succeed(&producer, "Final answer queued before shutdown");
        harness.driver.seal();
        release.send(()).unwrap();
        until(
            "the observer handles the queued terminal before drain",
            || harness.managed.watches.borrow().is_empty(),
        )
        .await;
        assert!(steps.replies.borrow().is_empty());
        assert_eq!(harness.attempts().await[0].status, AttemptStatus::Unknown);
        assert_only_signal_gap(&harness).await;

        let (reopened, opened) = harness.restart().await;
        reopened.driver.recover(&opened).await;
        until("the recovery pass finishes", || {
            reopened.driver.passes.borrow().is_empty()
        })
        .await;
        assert_eq!(reopened.attempts().await[0].status, AttemptStatus::Unknown);
        assert_only_signal_gap(&reopened).await;
        assert_eq!(reopened.managed.count(), 0);
        assert!(pending_decisions(&reopened.operations().await).is_empty());
        reopened.close().await;
    });
}

#[test]
fn sealed_legacy_intake_cannot_certify_a_success_after_discarding_a_signal() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(FAN_OUT, 1).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let producer = harness.managed.dispatched(0).turn;
        harness.driver.seal();
        harness.managed.signal(&producer, "A", r#"{"claim":"one"}"#);
        harness
            .managed
            .succeed(&producer, "Final answer during shutdown");
        until(
            "the legacy observer handles its terminal before drain",
            || harness.managed.watches.borrow().is_empty(),
        )
        .await;
        assert_eq!(harness.attempts().await[0].status, AttemptStatus::Unknown);
        assert_only_signal_gap(&harness).await;
        harness.close().await;
    });
}

async fn assert_only_signal_gap(harness: &Harness) {
    let evidence = events(harness).await;
    assert!(matches!(evidence.as_slice(), [entry]
        if matches!(&entry.event, JournalEventKind::Unknown { reason, .. }
            if reason == "Some workflow signals from this turn could not be recorded.")));
}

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
