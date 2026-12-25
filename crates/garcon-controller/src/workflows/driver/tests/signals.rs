use super::*;
use garcon_contract::garcon_workflow_signal::WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES;

pub(super) const SIGNAL_FAN_OUT: &str = r#"
async def run(wf, inputs):
    async def verify(branch, item):
        return (await branch.ask("Check.", name="check", choices=[{"id": "ok"}], data=item["data"]))["choice"]
    return await wf.each_signal("Find.", name="producer", signal="finding", schema={"claim": "text"}, callback=verify)

workflow(name="Signal script", run=run)
"#;

const SIGNAL_COUNT: &str = r#"
async def run(wf, inputs):
    async def count(branch, item):
        return item["key"]
    return await wf.each_signal("Find.", name="producer", signal="finding", schema={"claim": "text"}, callback=count)

workflow(name="Signal count", run=run)
"#;

fn largest_claim_text() -> String {
    "x".repeat(WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES - r#"{"claim":""}"#.len())
}

fn largest_claim() -> String {
    let claim = format!(r#"{{"claim":"{}"}}"#, largest_claim_text());
    assert_eq!(claim.len(), WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES);
    claim
}

fn largest_claim_item_bytes() -> usize {
    WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES + "finding".len() + "K000".len()
}

pub(super) fn queue_signal_script(harness: &Harness, turn: &ManagedTurnKey) {
    harness.managed.emit(
        turn,
        ManagedTurnEvent::SignalScript {
            occurrence: ManagedSignalScript {
                turn: turn.clone(),
                invocation_id: "00000000-0000-4000-8000-000000000004".into(),
                transcript_view_id: "view-a".into(),
                request_ordinal: 4,
                executor_id: EXECUTOR.into(),
                agent_ownership_epoch: "epoch-a".into(),
                source: Ok("emit_signal('finding', 'A', {'claim':'one'})".into()),
            },
        },
    );
}

async fn script_producer(harness: &Harness) -> ManagedTurnKey {
    running_producer(harness, SIGNAL_FAN_OUT).await
}

async fn running_producer(harness: &Harness, source: &str) -> ManagedTurnKey {
    harness.managed.signal_scripts.enabled.set(true);
    harness.start(source, 1).await;
    harness.driver.wake(RUN);
    harness.until_dispatched(1).await;
    let dispatched = harness.managed.dispatched(0);
    assert_eq!(
        dispatched.script_profile,
        garcon_contract::script_permissions::ScriptTurnProfile::EmitOnly
    );
    dispatched.turn
}

#[test]
fn losing_the_signal_executor_cannot_publish_or_certify_a_successful_producer() {
    on_local(async {
        for revoke_while_stepping in [false, true] {
            let harness = Harness::open().await;
            let producer = script_producer(&harness).await;
            harness
                .until_attempts("the confirmed producer", |attempts| {
                    attempts
                        .first()
                        .is_some_and(|attempt| attempt.chat_confirmed)
                })
                .await;
            let steps = &harness.managed.signal_scripts;
            steps.replies.borrow_mut().push_back(
                serde_json::from_value(json!({
                    "kind": "emitted",
                    "items": [{"name":"finding","key":"A","data":{"claim":"one"}}]
                }))
                .unwrap(),
            );
            if revoke_while_stepping {
                let (release, held) = oneshot::channel();
                steps.hold.replace(Some(held));
                queue_signal_script(&harness, &producer);
                until("the emit-only step has entered", || {
                    steps.calls.borrow().len() == 1
                })
                .await;
                assert_eq!(
                    steps.calls.borrow()[0].profile,
                    garcon_contract::script::ScriptProfile::EmitOnly
                );
                steps.enabled.set(false);
                harness.managed.succeed(&producer, "Final answer");
                release.send(()).unwrap();
            } else {
                steps.enabled.set(false);
                queue_signal_script(&harness, &producer);
                harness.managed.succeed(&producer, "Final answer");
            }
            harness
                .until_attempts("unknown producer after terminal evidence", |attempts| {
                    attempts.len() == 1 && attempts[0].status == AttemptStatus::Unknown
                })
                .await;
            harness.driver.wake(RUN);
            until("replay without a successor", || {
                harness.driver.state.borrow().attempts.is_empty()
                    && harness.driver.state.borrow().passes.is_empty()
            })
            .await;
            assert_eq!(steps.received.get(), 1);
            assert_eq!(
                steps.calls.borrow().len(),
                usize::from(revoke_while_stepping)
            );
            assert_eq!(steps.replies.borrow().is_empty(), revoke_while_stepping);
            assert_only_signal_gap(&harness).await;
            let operations = harness.operations().await;
            assert_eq!(operations.len(), 1);
            assert_eq!(operations[0].action_id, "producer");
            assert_eq!(operations[0].status, WorkflowOperationStatus::Unknown);
            let run = harness.run().await;
            assert_eq!(run.summary.status, RunStatus::Active);
            assert_eq!(run.summary.budget.launches_used, 1);
            assert_eq!(harness.managed.count(), 1);
            harness.close().await;
        }
    });
}

#[test]
fn signal_source_errors_fail_intake_while_an_interrupted_step_leaves_a_gap() {
    use garcon_contract::script::ScriptErrorCode;
    on_local(async {
        for code in [
            ScriptErrorCode::Syntax,
            ScriptErrorCode::Runtime,
            ScriptErrorCode::DeadlineExceeded,
        ] {
            let harness = Harness::open().await;
            let turn = script_producer(&harness).await;
            let interrupted = code == ScriptErrorCode::DeadlineExceeded;
            harness
                .managed
                .signal_scripts
                .replies
                .borrow_mut()
                .push_back(ScriptStepReply::Failed {
                    library_id: None,
                    code,
                    line: Some(1),
                    message: "Synthetic failure".into(),
                    detail: None,
                });
            queue_signal_script(&harness, &turn);
            harness.managed.succeed(&turn, "Complete");
            let expected = if interrupted {
                AttemptStatus::Unknown
            } else {
                AttemptStatus::Failed
            };
            let attempts = harness
                .until_attempts("producer settlement", |attempts| {
                    attempts[0].status == expected
                })
                .await;
            if interrupted {
                assert_only_signal_gap(&harness).await;
            } else {
                assert_eq!(
                    attempts[0].reason.as_deref(),
                    Some("The producer's signal script did not evaluate successfully.")
                );
            }
            assert!(!intake_closed(&events(&harness).await));
            assert_eq!(harness.operations().await.len(), 1);
            harness.close().await;
        }
    });
}

#[test]
fn a_block_beyond_the_attempt_signal_budget_fails_the_producer_with_that_limit() {
    use garcon_stores::workflows::{
        limits::MAX_ATTEMPT_SIGNAL_BYTES,
        records::{SignalBatchItem, SignalBatchRequest},
    };

    on_local(async {
        let harness = Harness::open().await;
        let producer = running_producer(&harness, SIGNAL_COUNT).await;
        let operation_id = harness.operations().await[0].id.clone();
        let claim = largest_claim();
        let items = (0..MAX_ATTEMPT_SIGNAL_BYTES / largest_claim_item_bytes())
            .map(|index| SignalBatchItem {
                signal_id: "finding".into(),
                item_key: format!("K{index:03}"),
                data: WorkflowData::from([("claim".into(), json!(largest_claim_text()))]),
            })
            .collect();
        harness
            .journal
            .record_signal_batch(SignalBatchRequest {
                run_id: RUN.into(),
                producer_operation_id: operation_id,
                attempt: 1,
                items,
            })
            .await
            .expect("the items within the budget are recorded");
        harness.managed.signal(&producer, "K-last", &claim);
        harness.managed.succeed(&producer, "Final answer");
        let attempts = harness
            .until_attempts("the refused producer", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some(
                format!("This producer attempt exhausted its signal budget of {MAX_ATTEMPT_SIGNAL_BYTES} bytes.")
                    .as_str()
            )
        );
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn a_block_beyond_the_turn_signal_budget_leaves_the_producer_unknown_with_that_limit() {
    use garcon_execution::managed_operation::observer::MAX_SIGNAL_BYTES_PER_TURN;

    on_local(async {
        let harness = Harness::open().await;
        let producer = running_producer(&harness, SIGNAL_COUNT).await;
        let claim = largest_claim();
        let blocks = MAX_SIGNAL_BYTES_PER_TURN / largest_claim_item_bytes() + 1;
        for index in 0..blocks {
            harness
                .managed
                .signal(&producer, &format!("K{index:03}"), &claim);
        }
        harness.managed.succeed(&producer, "Final answer");
        harness
            .until_attempts("the stopped producer", |attempts| {
                attempts[0].status == AttemptStatus::Unknown
            })
            .await;
        let evidence = events(&harness).await;
        assert_eq!(
            evidence
                .iter()
                .filter(|entry| matches!(entry.event, JournalEventKind::Signal { .. }))
                .count(),
            blocks - 1
        );
        assert!(matches!(
            evidence.last().map(|entry| &entry.event),
            Some(JournalEventKind::Unknown { reason, .. })
                if reason == &format!(
                    "The producer's turn is limited to {MAX_SIGNAL_BYTES_PER_TURN} bytes of signal data, so a later block was not recorded."
                )
        ));
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn an_oversized_signal_block_fails_the_producer_with_the_block_limits() {
    use garcon_contract::garcon_workflow_signal::WORKFLOW_SIGNALS_PER_MESSAGE_MAX;
    use garcon_contract::script::{SCRIPT_MAX_EMITTED_BYTES, ScriptErrorCode};
    use garcon_contract::script_result::ScriptResultStatus;

    on_local(async {
        let harness = Harness::open().await;
        let turn = script_producer(&harness).await;
        let steps = &harness.managed.signal_scripts;
        steps
            .replies
            .borrow_mut()
            .push_back(ScriptStepReply::Failed {
                library_id: None,
                code: ScriptErrorCode::ResultTooLarge,
                line: Some(1),
                message: "Emitted signals exceed the size or count limits.".into(),
                detail: None,
            });
        queue_signal_script(&harness, &turn);
        harness.managed.succeed(&turn, "Complete");
        let attempts = harness
            .until_attempts("the refused block", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some(
                format!("A signal block is limited to {WORKFLOW_SIGNALS_PER_MESSAGE_MAX} signals of at most {WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES} bytes each, within {SCRIPT_MAX_EMITTED_BYTES} bytes.")
                    .as_str()
            )
        );
        assert_eq!(
            *steps.recorded.borrow(),
            [(
                "00000000-0000-4000-8000-000000000004".into(),
                ScriptResultStatus::Error,
                Some("SIGNAL_LIMIT_EXCEEDED".to_owned()),
            )]
        );
        assert!(!intake_closed(&events(&harness).await));
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn a_final_signal_script_commits_one_batch_before_producer_close() {
    on_local(async {
        let harness = Harness::open().await;
        let producer = script_producer(&harness).await;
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
fn live_signal_keys_at_the_raw_byte_limit_keep_their_exact_consumer_ids() {
    use garcon_contract::garcon_workflow_signal::WORKFLOW_SIGNAL_KEY_MAX_BYTES;

    on_local(async {
        let harness = Harness::open().await;
        let turn = script_producer(&harness).await;
        let ascii = "a".repeat(WORKFLOW_SIGNAL_KEY_MAX_BYTES);
        let escaped = "%C3%A9".repeat(WORKFLOW_SIGNAL_KEY_MAX_BYTES / 2);
        let multibyte = "\u{e9}".repeat(WORKFLOW_SIGNAL_KEY_MAX_BYTES / 2);
        assert_eq!(multibyte.len(), WORKFLOW_SIGNAL_KEY_MAX_BYTES);
        harness
            .managed
            .signal_scripts
            .replies
            .borrow_mut()
            .push_back(
                serde_json::from_value(json!({"kind":"emitted", "items":[
                    {"name":"finding", "key":ascii, "data":{"claim":"ASCII"}},
                    {"name":"finding", "key":multibyte, "data":{"claim":"Unicode"}}
                ]}))
                .unwrap(),
            );
        queue_signal_script(&harness, &turn);
        let operations = harness
            .until_operations("both exact subscribers", |ops| {
                pending_decisions(ops).len() == 2
            })
            .await;
        let source = &operations[0];
        let decisions = [(&ascii, &ascii), (&multibyte, &escaped)].map(|(key, segment)| {
            let branch = vec![format!("{}:item:{segment}", source.sequence)];
            let id = operation_id(RUN, &branch, 1);
            let child = operations.iter().find(|op| op.id == id).expect("the canonical subscriber ID");
            assert_eq!(child.branch_path, branch);
            assert!(matches!(child.causes.as_slice(), [WorkflowCause::Signal { operation_id, item_key, .. }]
                if operation_id == &source.id && item_key == key));
            id
        });
        for (index, id) in decisions.into_iter().rev().enumerate() {
            harness
                .journal
                .decide(DecideRequest {
                    approve_bypass: false,
                    selections: Vec::new(),
                    bypass_settings: None,
                    receipt: receipt(&format!("decide-long-key-{index}")),
                    run_id: RUN.into(),
                    operation_id: id,
                    choice_id: "ok".into(),
                    fields: WorkflowData::new(),
                })
                .await
                .unwrap();
        }
        harness.driver.wake(RUN);
        harness.managed.succeed(&turn, "Finished.");
        let run = harness
            .until_run("the subscribers join in emission order", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!([
                    {"key":ascii, "value":"ok"}, {"key":multibyte, "value":"ok"}
                ])
            })
        );
        assert_eq!(harness.operations().await.len(), 3);
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn an_emit_only_key_over_the_raw_byte_limit_is_refused() {
    use garcon_contract::garcon_workflow_signal::WORKFLOW_SIGNAL_KEY_MAX_BYTES;

    on_local(async {
        let harness = Harness::open().await;
        let turn = script_producer(&harness).await;
        let overlong = "a".repeat(WORKFLOW_SIGNAL_KEY_MAX_BYTES + 1);
        harness
            .managed
            .signal_scripts
            .replies
            .borrow_mut()
            .push_back(
                serde_json::from_value(json!({"kind":"emitted", "items":[
                    {"name":"finding", "key":overlong, "data":{"claim":"Too long"}}
                ]}))
                .unwrap(),
            );
        queue_signal_script(&harness, &turn);
        harness.managed.succeed(&turn, "Finished.");
        let attempts = harness
            .until_attempts("overlong signal key refusal", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some("The producer emitted a workflow signal that does not match its declaration.")
        );
        assert_eq!(harness.operations().await.len(), 1);
        assert!(
            matches!(events(&harness).await.as_slice(), [entry] if matches!(&entry.event, JournalEventKind::Failed { .. }))
        );
        harness.close().await;
    });
}

#[test]
fn signal_script_uses_the_message_limit_not_the_interactive_call_limit() {
    on_local(async {
        for (count, valid) in [(17, true), (64, true), (65, false)] {
            let harness = Harness::open().await;
            let producer = script_producer(&harness).await;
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

const SIGNAL_BURST: &str = r#"
async def run(wf, inputs):
    async def verify(branch, item):
        return (await branch.ask("Check.", name="check", choices=[{"id": "ok"}], data=item["data"]))["choice"]
    return await wf.each("Find.", name="research", signal="finding", schema={"claim": "text"}, subscribers={"alpha": verify, "beta": verify, "delta": verify, "gamma": verify})

workflow(name="Signal burst", run=run)
"#;

async fn all_operations(harness: &Harness) -> Vec<OperationRecord> {
    let mut operations = Vec::new();
    let mut cursor = None;
    loop {
        let page = harness
            .journal
            .operations(RUN.into(), cursor)
            .await
            .expect("operations page");
        cursor = page.next_cursor;
        operations.extend(page.items);
        if cursor.is_none() {
            return operations;
        }
    }
}

#[test]
fn a_full_signal_reply_reaches_four_subscribers_exactly_once() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SIGNAL_BURST, 1).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let producer = harness.managed.dispatched(0).turn;
        let items: Vec<_> = (0..64)
            .map(|index| {
                json!({
                    "name":"finding", "key":format!("F-{index}"), "data":{"claim":format!("sample-{index}")},
                })
            })
            .collect();
        harness
            .managed
            .signal_scripts
            .replies
            .borrow_mut()
            .push_back(serde_json::from_value(json!({"kind":"emitted", "items":items})).unwrap());
        queue_signal_script(&harness, &producer);
        harness.managed.succeed(&producer, "Finished.");
        let burst = harness
            .until_run("the complete signal burst or a refusal", |run| {
                run.summary.attention.awaiting_decision == 256
                    || run.summary.status == RunStatus::Blocked
            })
            .await;
        assert_eq!(burst.summary.status, RunStatus::Active);
        let operations = all_operations(&harness).await;
        assert_eq!(operations.len(), 257);
        let children: Vec<_> = operations
            .iter()
            .filter(|operation| operation.action_id == "check")
            .collect();
        assert_eq!(children.len(), 256);
        assert_eq!(
            children
                .iter()
                .map(|operation| operation.id.as_str())
                .collect::<BTreeSet<_>>()
                .len(),
            256
        );
        for index in 0..64 {
            let key = format!("F-{index}");
            let deliveries: Vec<_> = children
                .iter()
                .filter(|operation| {
                    matches!(operation.causes.as_slice(), [WorkflowCause::Signal { item_key, .. }] if item_key == &key)
                })
                .collect();
            assert_eq!(deliveries.len(), 4, "signal {key}");
        }
        for operation in children.into_iter().rev() {
            harness
                .journal
                .decide(DecideRequest {
                    approve_bypass: false,
                    selections: Vec::new(),
                    bypass_settings: None,
                    receipt: receipt(&format!("decide-{}", operation.id)),
                    run_id: RUN.into(),
                    operation_id: operation.id.clone(),
                    choice_id: "ok".into(),
                    fields: WorkflowData::new(),
                })
                .await
                .expect("the burst decision is recorded");
        }
        harness.driver.wake(RUN);
        let run = harness
            .until_run("all burst callbacks complete", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        let Some(RunTerminal::Completed { result }) = run.terminal else {
            panic!("expected the burst result");
        };
        assert_eq!(result.as_object().unwrap().len(), 4);
        for subscriber in ["alpha", "beta", "delta", "gamma"] {
            let values = result[subscriber].as_array().unwrap();
            assert_eq!(values.len(), 64, "subscriber {subscriber}");
            for (index, item) in values.iter().enumerate() {
                assert_eq!(item, &json!({"key":format!("F-{index}"), "value":"ok"}));
            }
        }
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn an_oversized_emission_cannot_commit_an_earlier_valid_item_in_its_block() {
    on_local(async {
        let harness = Harness::open().await;
        let producer = script_producer(&harness).await;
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
        let attempts = harness
            .until_attempts("oversized emission failure", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert!(attempts[0].reason.as_deref().unwrap().contains("16384"));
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
        let producer = script_producer(&harness).await;
        let (_release, held) = oneshot::channel();
        let steps = &harness.managed.signal_scripts;
        steps.hold.replace(Some(held));
        queue_signal_script(&harness, &producer);
        until("the held script", || steps.calls.borrow().len() == 1).await;
        let fence = harness.driver.fence(RUN);
        let claimed = harness.stop().await;
        harness.driver.cancel_run(RUN, claimed).await;
        drop(fence);
        harness.managed.succeed(&producer, "Late answer");
        until("the exact turn watch to drop", || {
            harness.managed.watches.borrow().is_empty()
        })
        .await;
        until("the cancelled signal terminal outcome", || {
            !steps.recorded.borrow().is_empty()
        })
        .await;
        assert_eq!(
            *steps.recorded.borrow(),
            [(
                "00000000-0000-4000-8000-000000000004".into(),
                garcon_contract::script_result::ScriptResultStatus::Unknown,
                None,
            )]
        );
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
            let producer = script_producer(&harness).await;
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
        let producer = script_producer(&harness).await;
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
        let producer = script_producer(&harness).await;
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
            reopened.driver.state.borrow().passes.is_empty()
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
fn sealed_multi_subscriber_intake_cannot_certify_a_success_after_discarding_a_signal() {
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
            "the producer observer handles its terminal before drain",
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
fn recovery_closes_a_durable_producer_once_and_dispatches_each_subscriber_once() {
    const SOURCE: &str = r#"
async def run(wf, inputs):
    async def verify(branch, item):
        return (await branch.start_chat_blocking("Check.", name="check", data={"key": item["key"]}))["text"]
    return await wf.each("Find.", name="research", signal="finding", schema={"claim": "text"}, subscribers={"verify": verify, "audit": verify})

workflow(name="Recover fan out", run=run)
"#;

    on_local(async {
        let harness = Harness::open().await;
        harness.start(SOURCE, 5).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let producer = harness.managed.dispatched(0).turn;
        let driver = harness.driver.clone();
        let permits = super::super::LIVE_EVALUATION_BUDGET
            .queued
            .try_into()
            .unwrap();
        let gate = driver.gate.acquire_many(permits).await.unwrap();
        assert_eq!(driver.gate.available_permits(), 0);
        harness
            .managed
            .signal(&producer, "Z", r#"{"claim":"first"}"#);
        harness
            .managed
            .signal(&producer, "A", r#"{"claim":"second"}"#);
        harness.managed.succeed(&producer, "Research done.");
        harness
            .until_attempts("the durable producer success", |attempts| {
                attempts.len() == 1 && attempts[0].status == AttemptStatus::Succeeded
            })
            .await;
        let operations = harness.operations().await;
        let [source] = operations.as_slice() else {
            panic!("only the producer should be committed");
        };
        let before = events(&harness).await;
        assert!(matches!(before.as_slice(), [z, a, success]
            if matches!(&z.event, JournalEventKind::Signal { item_key, .. } if item_key == "Z")
                && matches!(&a.event, JournalEventKind::Signal { item_key, .. } if item_key == "A")
                && matches!(&success.event, JournalEventKind::Succeeded { operation_id, .. } if operation_id == &source.id)));
        assert_eq!(harness.managed.count(), 1);
        let (harness, opened) = harness.restart().await;
        drop(gate);
        drop(driver);
        assert!(opened.recovered.is_empty());
        assert_eq!(events(&harness).await, before);
        assert_eq!(
            harness.operations().await.as_slice(),
            std::slice::from_ref(source)
        );
        harness.driver.recover(&opened).await;
        harness.until_dispatched(4).await;
        harness
            .until_attempts(
                "four live subscribers and their original producer",
                |attempts| {
                    attempts.len() == 5
                        && attempts.iter().all(|attempt| {
                            attempt.operation_id == source.id || attempt.receipt.is_some()
                        })
                },
            )
            .await;
        until("the first recovery pass is idle", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        let recovered = harness.operations().await;
        let expected_ids: BTreeSet<_> = ["Z", "A"]
            .into_iter()
            .flat_map(|key| {
                ["audit", "verify"].into_iter().map(move |subscriber| {
                    operation_id(
                        RUN,
                        &[garcon_workflows::each_segment(
                            source.sequence,
                            subscriber,
                            key,
                        )],
                        1,
                    )
                })
            })
            .collect();
        assert_eq!(recovered.len(), 5);
        assert_eq!(recovered[0].id, source.id);
        assert_eq!(
            recovered[1..]
                .iter()
                .map(|op| op.id.clone())
                .collect::<BTreeSet<_>>(),
            expected_ids
        );
        assert!(recovered[1..].iter().all(|op| op.action_id == "check"));
        let after = events(&harness).await;
        let [closed, confirmations @ ..] = after.strip_prefix(before.as_slice()).unwrap() else {
            panic!("expected intake closure before the subscriber confirmations");
        };
        assert!(matches!(&closed.event, JournalEventKind::IntakeClosed {
            producer_operation_id, attempt: 1, signal_id, items: 2
        } if producer_operation_id == &source.id && signal_id == "finding"));
        let confirmed_ids: BTreeSet<_> = confirmations
            .iter()
            .map(|event| {
                let JournalEventKind::TurnConfirmed {
                    operation_id,
                    attempt: 1,
                    ..
                } = &event.event
                else {
                    panic!("expected the subscriber's first turn confirmation");
                };
                operation_id.clone()
            })
            .collect();
        assert_eq!(confirmations.len(), expected_ids.len());
        assert_eq!(confirmed_ids, expected_ids);

        harness.driver.recover(&opened).await;
        until("the second recovery pass is idle", || {
            harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        assert_eq!(harness.operations().await, recovered);
        assert_eq!(events(&harness).await, after);
        assert_eq!(harness.managed.count(), 4);
        let attempts = harness.attempts().await;
        for index in (0..4).rev() {
            let dispatched = harness.managed.dispatched(index);
            let attempt = attempts
                .iter()
                .find(|attempt| {
                    expected_ids.contains(&attempt.operation_id)
                        && attempt.reservation.as_ref().is_some_and(|r| {
                            r.turn_id == dispatched.turn.turn_id
                                && r.chat_id.as_deref() == Some(dispatched.turn.chat_id.as_str())
                        })
                })
                .unwrap();
            let operation = recovered
                .iter()
                .find(|op| op.id == attempt.operation_id)
                .unwrap();
            harness.managed.succeed(
                &dispatched.turn,
                operation.data["data"]["key"].as_str().unwrap(),
            );
        }
        let run = harness
            .until_run("completion in accepted signal order", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        let ordered = json!([{ "key": "Z", "value": "Z" }, { "key": "A", "value": "A" }]);
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!({ "audit": ordered, "verify": ordered })
            })
        );
        assert_eq!(run.summary.budget.launches_used, 5);
        assert_eq!(harness.managed.count(), 4);
        assert_eq!(harness.attempts().await.len(), 5);
        assert_eq!(
            events(&harness)
                .await
                .iter()
                .filter(|entry| matches!(&entry.event, JournalEventKind::IntakeClosed { .. }))
                .count(),
            1
        );
        harness.close().await;
    });
}

const RETRY_FAN_OUT: &str = r#"
async def run(wf, inputs):
    async def verify(branch, item):
        return (await branch.start_chat_blocking("Check.", name="check", data={"key": item["key"]}))["text"]
    return await wf.each_signal("Find.", name="producer", signal="finding", schema={"claim": "text"}, callback=verify)

workflow(name="Retry fan out", run=run)
"#;

async fn record_producer_failure(harness: &Harness, first: &ManagedTurnKey) {
    harness.managed.emit(
        first,
        ManagedTurnEvent::Settled {
            evidence: ManagedTurnEvidence::Failed {
                code: "SYNTHETIC_FAILURE".into(),
                message: Some("First producer failed.".into()),
            },
        },
    );
    harness
        .until_attempts("definitive failure of attempt one", |attempts| {
            attempts[0].status == AttemptStatus::Failed
        })
        .await;
}

async fn fail_producer(harness: &Harness, first: &ManagedTurnKey) {
    record_producer_failure(harness, first).await;
    until("the failed producer is no longer observed", || {
        harness.driver.state.borrow().attempts.is_empty()
            && harness.driver.state.borrow().passes.is_empty()
    })
    .await;
    assert_eq!(harness.run().await.summary.status, RunStatus::Active);
    assert!(!intake_closed(&events(harness).await));
}

fn producer_retry(producer: &OperationRecord) -> RetryRequest {
    RetryRequest {
        receipt: receipt("retry-producer"),
        run_id: RUN.into(),
        operation_id: producer.id.clone(),
        attempt: 1,
    }
}

#[test]
fn a_durable_signal_prevents_retry_even_before_the_subscriber_starts() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(RETRY_FAN_OUT, 5).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let first = harness.managed.dispatched(0).turn;
        let permits = super::super::LIVE_EVALUATION_BUDGET
            .queued
            .try_into()
            .unwrap();
        let gate = harness.driver.gate.acquire_many(permits).await.unwrap();
        harness.managed.signal(&first, "A", r#"{"claim":"one"}"#);
        record_producer_failure(&harness, &first).await;
        let operations = harness.operations().await;
        assert_eq!(operations.len(), 1);
        let error = harness
            .journal
            .retry(producer_retry(&operations[0]))
            .await
            .unwrap_err();
        assert_eq!(error.kind, WorkflowStoreErrorKind::Conflict);
        assert_eq!(harness.managed.count(), 1);
        assert!(events(&harness).await.iter().any(
            |event| matches!(&event.event,JournalEventKind::Signal{item_key,..} if item_key=="A")
        ));
        drop(gate);
        harness.close().await;
    });
}

#[test]
fn an_accepted_signal_prevents_retry_and_preserves_the_completed_subscriber() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(RETRY_FAN_OUT, 5).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let first = harness.managed.dispatched(0).turn;
        harness.managed.signal(&first, "A", r#"{"claim":"one"}"#);
        harness.until_dispatched(2).await;
        harness
            .managed
            .succeed(&harness.managed.dispatched(1).turn, "Checked A");
        let prior = harness
            .until_operations("subscriber A is completed", |operations| {
                operations.len() == 2 && operations[1].status == WorkflowOperationStatus::Completed
            })
            .await;
        let (producer, child_a) = (&prior[0], &prior[1]);
        assert_eq!(child_a.data["data"]["key"], "A");
        fail_producer(&harness, &first).await;
        let error = harness
            .journal
            .retry(producer_retry(producer))
            .await
            .unwrap_err();
        assert_eq!(error.kind, WorkflowStoreErrorKind::Conflict);
        harness.driver.wake(RUN);
        settle_quietly().await;
        assert_eq!(harness.operations().await[1], *child_a);
        assert_eq!(harness.managed.count(), 2);
        assert!(!intake_closed(&events(&harness).await));
        harness.close().await;
    });
}

#[test]
fn a_producer_failure_before_signals_can_retry_and_close_only_the_successful_attempt() {
    use garcon_stores::workflows::records::SignalSource;
    on_local(async {
        let harness = Harness::open().await;
        let steps = &harness.managed.signal_scripts;
        steps.enabled.set(true);
        harness.start(RETRY_FAN_OUT, 5).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let first = harness.managed.dispatched(0).turn;
        let item = |key, claim| json!({"name":"finding", "key":key, "data":{"claim":claim}});
        let emit = |turn: &ManagedTurnKey, items| {
            steps.replies.borrow_mut().push_back(
                serde_json::from_value(json!({
                    "kind": "emitted", "items": items
                }))
                .unwrap(),
            );
            queue_signal_script(&harness, turn);
        };
        let operations = harness.operations().await;
        let producer = &operations[0];
        fail_producer(&harness, &first).await;
        assert_eq!(harness.managed.count(), 1);
        harness
            .journal
            .retry(producer_retry(producer))
            .await
            .unwrap();
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        let retry = harness.managed.dispatched(1).turn;
        assert_ne!(retry, first);
        emit(&retry, vec![item("A", "one")]);
        harness.until_dispatched(3).await;
        harness
            .managed
            .succeed(&harness.managed.dispatched(2).turn, "Checked A");
        let prior = harness
            .until_operations("subscriber A is completed", |operations| {
                operations.len() == 2 && operations[1].status == WorkflowOperationStatus::Completed
            })
            .await;
        let (producer, child_a) = (&prior[0], &prior[1]);
        assert_eq!(child_a.data["data"]["key"], "A");
        emit(&retry, vec![item("A", "one"), item("B", "two")]);
        harness.until_dispatched(4).await;
        harness
            .managed
            .succeed(&harness.managed.dispatched(3).turn, "Checked B");
        let operations = harness
            .until_operations("subscriber B is completed", |operations| {
                operations.len() == 3 && operations[2].status == WorkflowOperationStatus::Completed
            })
            .await;
        assert_eq!(operations[0].id, producer.id);
        assert_eq!(operations[0].attempts, 2);
        assert_eq!(&operations[1], child_a);
        assert_eq!(operations[2].data["data"]["key"], "B");
        assert_eq!(operations[2].attempts, 1);
        let child_b = (RUN.to_owned(), operations[2].id.clone());
        until("both children settled without joining", || {
            !harness
                .driver
                .state
                .borrow()
                .attempts
                .contains_key(&child_b)
                && harness.driver.state.borrow().passes.is_empty()
        })
        .await;
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert!(run.terminal.is_none());
        assert!(!intake_closed(&events(&harness).await));

        harness.managed.succeed(&retry, "Research done.");
        let run = harness
            .until_run("completion after producer retry", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!([
                    {"key":"A", "value":"Checked A"}, {"key":"B", "value":"Checked B"}
                ])
            })
        );
        let evidence = events(&harness).await;
        let items: Vec<_> = evidence
            .iter()
            .filter_map(|entry| match &entry.event {
                JournalEventKind::Signal {
                    item_key,
                    source: SignalSource::Attempt { number },
                    ..
                } => Some((item_key.as_str(), *number)),
                _ => None,
            })
            .collect();
        assert_eq!(items, [("A", 2), ("B", 2)]);
        let closures: Vec<_> = evidence
            .iter()
            .filter_map(|entry| match &entry.event {
                JournalEventKind::IntakeClosed {
                    producer_operation_id,
                    attempt,
                    items,
                    ..
                } => Some((producer_operation_id.as_str(), *attempt, *items)),
                _ => None,
            })
            .collect();
        assert_eq!(closures, [(producer.id.as_str(), 2, 2)]);
        assert_eq!(run.summary.budget.launches_used, 4);
        assert_eq!(harness.managed.count(), 4);
        assert_eq!(harness.attempts().await.len(), 4);
        assert_eq!(steps.calls.borrow().len(), 2);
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
            .signal(&producer, "F-1", r#"{"unexpected":1}"#);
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
