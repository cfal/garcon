use indexmap::IndexMap;

use super::*;

const RESULT: &str = r#"{"type":"result","is_error":false,"result":"done"}"#;
const IDLE: &str = r#"{"type":"system","subtype":"session_state_changed","state":"idle"}"#;

fn compact_boundary(tokens: u32) -> serde_json::Value {
    json!({
        "type": "system", "subtype": "compact_boundary",
        "compact_metadata": {"trigger": "auto", "pre_tokens": tokens}
    })
}

fn compaction_row(tokens: u32) -> serde_json::Value {
    json!({"type":"compaction","trigger":"auto","summary":"","preTokens":tokens})
}

#[tokio::test(start_paused = true)]
async fn publishes_each_compaction_before_the_next_visible_output_even_without_a_summary() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run")),
        );
        let input = enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(compact_boundary(1000));
        fixture.fake.push(compact_boundary(2000));
        fixture.fake.push(json!({
            "type":"control_request","request_id":"approval",
            "request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"tool",
                "input":{"command":"printf ok"}}
        }));
        fixture.fake.push(compact_boundary(3000));
        fixture
            .fake
            .push(json!({"type":"control_cancel_request","request_id":"approval"}));
        fixture.fake.push(compact_boundary(4000));
        enqueue_assistant_and_result(&fixture.fake, input["uuid"].as_str().unwrap(), "answer");
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();

        assert_eq!(
            published.types(),
            [
                "steerable",
                "rows",
                "rows",
                "permission",
                "rows",
                "permission",
                "rows",
                "rows",
                "run-ended"
            ]
        );
        assert_matches(
            &published.messages(),
            &[
                compaction_row(1000),
                compaction_row(2000),
                compaction_row(3000),
                compaction_row(4000),
                json!({"type":"assistant-message","content":"answer"}),
            ],
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn compaction_without_a_summary_precedes_result_text_and_excludes_failed_attempts() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run")),
        );
        fixture.fake.wait_for_written_user_message().await;
        fixture.fake.push(compact_boundary(1000));
        fixture.fake.start_latest_input();
        fixture.fake.push(compact_boundary(2000));
        fixture
            .fake
            .push(json!({"type":"system","subtype":"status","compact_result":"failed"}));
        fixture.fake.push(compact_boundary(3000));
        fixture.fake.push(compact_boundary(4000));
        fixture
            .fake
            .push(json!({"type":"result","result":"answer"}));
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();

        assert_matches(
            &published.messages(),
            &[
                json!({"type":"error","content":"Compaction failed"}),
                compaction_row(3000),
                compaction_row(4000),
                json!({"type":"assistant-message","content":"answer"}),
            ],
        );
        assert_eq!(published.types().last(), Some(&"run-ended"));
        assert_eq!(
            published.terminal(),
            [("run".to_owned(), Outcome::Finished(Some("answer".into())))]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn releases_an_s_process_without_retiring_another_chat_or_a_replacement() {
    for phase in ["idle", "active"] {
        let spawner = Spawner::shared();
        let first = FakeClaude::new();
        let sibling = FakeClaude::new();
        let replacement = FakeClaude::new();
        spawner
            .then(first.clone())
            .then(sibling.clone())
            .then(replacement.clone());
        let runtime = runtime(Rc::new(Recorder::default()));
        run(spawner, async {
            let turn = start(&runtime, start_request(SESSION, quiet()));
            first.wait_for_written_user_message().await;
            if phase == "idle" {
                enqueue_result(&first).await;
                until(|| turn.is_finished()).await;
            }
            let mut request = start_request("sibling-session", quiet());
            request.execution.chat_id = "chat-sibling".into();
            let sibling_turn = start(&runtime, request);
            sibling.wait_for_written_user_message().await;
            runtime
                .release_session("wrong-chat", Some(SESSION))
                .await
                .unwrap();
            runtime.release_session(CHAT_ID, None).await.unwrap();
            assert_eq!(first.end_count(), 0);

            runtime
                .release_session(CHAT_ID, Some(SESSION))
                .await
                .unwrap();
            turn.await.unwrap().unwrap();
            assert_eq!(first.end_count(), 1);
            assert_eq!(sibling.end_count(), 0);
            assert!(running(&runtime, "sibling-session"));

            let next = start(&runtime, start_request("replacement-session", quiet()));
            replacement.wait_for_written_user_message().await;
            runtime
                .release_session(CHAT_ID, Some(SESSION))
                .await
                .unwrap();
            assert_eq!(replacement.end_count(), 0);
            enqueue_result(&sibling).await;
            enqueue_result(&replacement).await;
            sibling_turn.await.unwrap().unwrap();
            next.await.unwrap().unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn captures_only_the_last_correlated_terminal_result_j() {
    let final_text = "Final part A.\n\nFinal part B.\r";
    for (progress_only, text, final_response) in [
        (false, Some(final_text), Some(final_text)),
        (false, Some(""), Some("")),
        (false, None, None),
        (true, Some(""), None),
        (true, Some("answer"), Some("answer")),
    ] {
        let fixture = fixture();
        let published = Events::default();
        run(fixture.spawner.clone(), async {
            let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-final")));
            let input = enqueue_input_started(&fixture.fake).await;
            let input_uuid = input["uuid"].as_str().unwrap();
            enqueue_assistant_and_result(&fixture.fake, input_uuid, "Intermediate commentary.");
            if progress_only {
                fixture.fake.push(progress_frame("Synthetic progress note"));
            } else {
                fixture.fake.push(json!({"type":"assistant","message":{"role":"assistant","content":[
                    {"type":"text","text":"Final part A."},{"type":"text","text":"Final part B.\r"},
                ]}}));
            }
            let mut result = json!({"type":"result","subtype":"success","is_error":false,"user_message_uuid":input_uuid});
            if let Some(text) = text {
                result["result"] = json!(text);
            }
            fixture.fake.push(result);
            enqueue_provider_state(&fixture.fake, "idle");
            turn.await.unwrap().unwrap();
            assert_eq!(
                published.terminal(),
                [(
                    "run-final".to_owned(),
                    Outcome::Finished(final_response.map(str::to_owned)),
                )]
            );
            assert!(published.contents().contains(&Some("Intermediate commentary.".to_owned())));
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn does_not_count_child_output_as_parent_output_with_result_j() {
    for result in ["Synthetic parent result", ""] {
        let fixture = fixture();
        let published = Events::default();
        run(fixture.spawner.clone(), async {
            let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-parent-only")));
            let input = enqueue_input_started(&fixture.fake).await;
            fixture.fake.push(json!({"type":"assistant","parent_tool_use_id":"toolu_child_agent",
                "message":{"content":[{"type":"text","text":"Synthetic child answer"}]}}));
            fixture.fake.push(json!({"type":"user","parent_tool_use_id":"toolu_child_agent",
                "message":{"content":[{"type":"tool_result","tool_use_id":"toolu_child","content":"Synthetic child output"}]}}));
            fixture.fake.push(json!({"type":"result","subtype":"success","is_error":false,"result":result,
                "user_message_uuid":input["uuid"]}));
            enqueue_provider_state(&fixture.fake, "idle");
            turn.await.unwrap().unwrap();
            let kept = (!result.is_empty()).then(|| result.to_owned());
            assert_eq!(
                published.contents(),
                kept.iter().cloned().map(Some).collect::<Vec<_>>()
            );
            assert_eq!(
                published.terminal(),
                [(
                    "run-parent-only".to_owned(),
                    if kept.is_some() {
                        Outcome::Finished(kept)
                    } else {
                        Outcome::Failed("Claude CLI completed the submitted message without producing a response.".into())
                    },
                )]
            );
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn tlv5_l07_03_claude_unit_01_publishes_two_turns_on_one_native_session_through_their_concrete_operations()
 {
    let fixture = fixture();
    let first = Events::default();
    let second = Events::default();
    run(fixture.spawner.clone(), async {
        let first_turn = start(
            &fixture.runtime,
            start_request(SESSION, first.operation("run-a")),
        );
        let input = enqueue_input_started(&fixture.fake).await;
        enqueue_assistant_and_result(
            &fixture.fake,
            input["uuid"].as_str().unwrap(),
            "first answer",
        );
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(first_turn.await.unwrap().unwrap(), SESSION);

        let mut request = resume_request(SESSION, second.operation("run-b"));
        request.execution.command = "again".into();
        let second_turn = resume(&fixture.runtime, request);
        let input = enqueue_input_started(&fixture.fake).await;
        enqueue_assistant_and_result(
            &fixture.fake,
            input["uuid"].as_str().unwrap(),
            "second answer",
        );
        enqueue_provider_state(&fixture.fake, "idle");
        second_turn.await.unwrap().unwrap();

        assert_eq!(first.types(), ["steerable", "rows", "run-ended"]);
        assert_eq!(second.types(), ["steerable", "rows", "run-ended"]);
        assert_eq!(
            first.terminal(),
            [(
                "run-a".to_owned(),
                Outcome::Finished(Some("first answer".into()))
            )]
        );
        assert_eq!(
            second.terminal(),
            [(
                "run-b".to_owned(),
                Outcome::Finished(Some("second answer".into()))
            )]
        );
        assert_eq!(fixture.spawner.count(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn reports_the_turn_steerable_once_the_cli_starts_its_input() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-a")),
        );
        fixture.fake.wait_for_written_user_message().await;
        assert!(published.types().is_empty());

        let input = enqueue_input_started(&fixture.fake).await;
        until(|| !published.types().is_empty()).await;
        assert_eq!(published.types(), ["steerable"]);
        assert!(fixture.runtime.steering.capture_target(SESSION).is_some());

        enqueue_assistant_and_result(&fixture.fake, input["uuid"].as_str().unwrap(), "answer");
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();
        assert_eq!(published.types(), ["steerable", "rows", "run-ended"]);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn steerable_listener_panic_does_not_strand_the_turn() {
    use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
    use garcon_base::panic_containment::test_fault;

    const FAULT: &str = "claude.test.steerable_listener";
    let fixture = fixture();
    let events = Events::default();
    let following = Events::default();
    run(fixture.spawner.clone(), async {
        let _fault = test_fault::arm_once(FAULT);
        let mut operation = events.operation("run-a");
        let publish = operation.publish;
        operation.publish = Rc::new(move |event| {
            if matches!(&event, AgentRuntimeEvent::Steerable) {
                test_fault::maybe_panic(FAULT);
            }
            publish(event);
        });
        let first = start(&fixture.runtime, start_request(SESSION, operation));
        let input = enqueue_input_started(&fixture.fake).await;
        enqueue_assistant_and_result(&fixture.fake, input["uuid"].as_str().unwrap(), "answer");
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(first.await.unwrap().unwrap(), SESSION);
        assert_eq!(events.types(), ["rows", "run-ended"]);
        assert!(!running(&fixture.runtime, SESSION));

        let next = resume(
            &fixture.runtime,
            resume_request(SESSION, following.operation("run-b")),
        );
        let input = enqueue_input_started(&fixture.fake).await;
        enqueue_assistant_and_result(&fixture.fake, input["uuid"].as_str().unwrap(), "next");
        enqueue_provider_state(&fixture.fake, "idle");
        next.await.unwrap().unwrap();
        assert_eq!(following.types(), ["steerable", "rows", "run-ended"]);
        assert_eq!(fixture.spawner.count(), 1);
        assert_eq!(
            fixture
                .logger
                .at("error")
                .iter()
                .filter(|(message, _)| message == "Claude publisher rejected an event")
                .count(),
            1
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_rejected_failed_start_event_is_logged_without_unwinding() {
    use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
    use garcon_base::panic_containment::test_fault;

    const FAULT: &str = "claude.test.failed_start_listener";
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let _fault = test_fault::arm_once(FAULT);
        let mut operation = events.operation("run-a");
        let publish = operation.publish;
        operation.publish = Rc::new(move |event| {
            if matches!(&event, AgentRuntimeEvent::RunEnded { .. }) {
                test_fault::maybe_panic(FAULT);
            }
            publish(event);
        });
        fixture.runtime.fail_claude_internal_session(
            "unknown-session",
            "Synthetic start failure".into(),
            operation,
        );
        assert!(events.types().is_empty());
        let rejected = fixture.logger.at("error");
        assert_eq!(rejected.len(), 1);
        assert_eq!(
            rejected[0].0,
            "Claude publisher rejected a failed start event"
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn logs_terminal_result_diagnostics_without_logging_result_content() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(json!({
            "type":"result","subtype":"success","is_error":false,"duration_ms":42,"num_turns":0,
            "result":"private result content","terminal_reason":"completed","stop_reason":"end_turn",
            "permission_denials":[],
        }));
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);

        let info = fixture.logger.at("info");
        let (_, fields) = info
            .iter()
            .find(|(message, _)| message == "Claude CLI input result received; awaiting provider idle")
            .unwrap();
        assert!(fields["inputId"].is_string());
        let mut fields = fields.clone();
        fields["inputId"] = json!("input");
        assert_eq!(fields, json!({
            "chatId":"chat-1","runId":"run-default","sessionId":"expected","processId":null,
            "inputId":"input","resultInputId":null,"outcome":"success","isError":false,
            "apiErrorStatus":null,"terminalReason":"completed","stopReason":"end_turn",
            "durationMs":42,"numTurns":0,"outputMessages":0,"hasResult":true,"permissionDenials":0,
        }));
        assert!(!serde_json::to_string(&info).unwrap().contains("private result content"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn completes_the_initialize_handshake_before_writing_user_input() {
    let fixture = fixture();
    let unattended = fixture.fake.clone().without_auto_controls();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        until(|| {
            unattended
                .writes()
                .iter()
                .any(|message| message["request"]["subtype"] == "initialize")
        })
        .await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let initialize = unattended
            .writes()
            .into_iter()
            .find(|message| message["request"]["subtype"] == "initialize")
            .expect("the initialize request");
        assert!(unattended.user_messages().is_empty());

        unattended.push(json!({"type":"control_response","response":{
            "subtype":"success","request_id":initialize["request_id"],"response":{"commands":[]},
        }}));
        enqueue_result(&unattended).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn forces_claude_session_state_events_after_inherited_endpoint_overrides() {
    let fixture = fixture();
    let mut request = start_request(SESSION, quiet());
    request.execution.env_overrides = Some(IndexMap::from([
        (
            "ANTHROPIC_BASE_URL".to_owned(),
            "https://example.test".to_owned(),
        ),
        (
            "CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS".to_owned(),
            "0".to_owned(),
        ),
    ]));
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        let environment = fixture.spawner.environment(0);
        assert_eq!(environment["ANTHROPIC_BASE_URL"], "https://example.test");
        assert_eq!(environment["CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS"], "1");
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn retires_a_process_when_resume_initialization_fails_and_spawns_a_fresh_retry() {
    let spawner = Spawner::shared();
    let failed = FakeClaude::new().without_auto_controls();
    let retry = FakeClaude::new();
    spawner.then(failed.clone()).then(retry.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = resume(&runtime, resume_request(SESSION, quiet()));
        until(|| {
            failed
                .writes()
                .iter()
                .any(|message| message["request"]["subtype"] == "initialize")
        })
        .await;
        let initialize = failed
            .writes()
            .into_iter()
            .find(|message| message["request"]["subtype"] == "initialize")
            .expect("the initialize request");
        failed.push(json!({"type":"control_response","response":{
            "subtype":"error","request_id":initialize["request_id"],"error":"initialize rejected",
        }}));
        assert_eq!(
            turn.await.unwrap().unwrap_err().to_string(),
            "initialize rejected"
        );
        assert_eq!(failed.end_count(), 1);

        let mut next = resume_request(SESSION, quiet());
        next.execution.command = "retry".into();
        let next_turn = resume(&runtime, next);
        enqueue_result(&retry).await;
        next_turn.await.unwrap().unwrap();
        assert_eq!(spawner.count(), 2);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn logs_an_unexpected_process_exit_at_error_severity() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-exit")),
        );
        fixture.fake.exit(137);
        assert_eq!(
            turn.await.unwrap().unwrap_err().to_string(),
            "Claude CLI process exited with code 137"
        );
        assert_eq!(
            published.failures(),
            ["Claude CLI process exited with code 137"]
        );
        assert_logged(
            &fixture.logger,
            "error",
            "Claude CLI process exited during an active turn",
            json!({
                "chatId":"chat-1","runId":"run-exit","sessionId":"expected","processId":null,
                "exitCode":137,"stderrBytes":0,"stderrLines":0,"stderrRetainedBytes":0,
                "stderrTailDigest":null,"stderrTruncated":false,"duringTurn":true,
            }),
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_an_active_turn_on_name() {
    for trigger in 0..3 {
        let fixture = fixture();
        let published = Events::default();
        run(fixture.spawner.clone(), async {
            let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-output-failure")));
            fixture.fake.wait_for_written_user_message().await;
            let expected = match trigger {
                0 => {
                    fixture.fake.push_raw("{\"type\":}\n");
                    "Claude CLI stdout failed: Claude CLI emitted malformed JSON"
                }
                1 => {
                    fixture.fake.fail_stdout("reader exploded");
                    "Claude CLI stdout failed: reader exploded"
                }
                _ => {
                    fixture.fake.close_stdout();
                    "Claude CLI stdout ended before the submitted message produced a terminal result."
                }
            };
            assert_eq!(turn.await.unwrap().unwrap(), SESSION);
            assert_eq!(published.failures(), [expected]);
            fixture.runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn surfaces_an_error_result_as_a_failed_turn() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-result-failure")));
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(json!({"type":"result","subtype":"error_during_execution","is_error":true,
            "result":"Provider request failed","num_turns":0}));
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(published.failures(), ["Provider request failed"]);
        let warnings = fixture.logger.at("warn");
        let (_, fields) = warnings
            .iter()
            .find(|(message, _)| message == "Claude CLI input result received; awaiting provider idle")
            .unwrap();
        assert!(matches(
            fields,
            &json!({"outcome":"error_during_execution","isError":true,"numTurns":0,"outputMessages":0})
        ));
        assert!(!serde_json::to_string(&warnings).unwrap().contains("Provider request failed"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_a_structured_result_failure_when_stdout_ends_before_idle() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-structured-failure")),
        );
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(
            json!({"type":"result","subtype":"error_during_execution","is_error":true,
            "result":"Provider request failed"}),
        );
        fixture.fake.close_stdout();
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(published.failures(), ["Provider request failed"]);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_and_retires_the_process_when_the_cli_discards_the_conversation() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-conversation-reset")));
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"partial answer"}]}}));
        fixture.fake.push(json!({"type":"conversation_reset","new_conversation_id":"conversation-2",
            "uuid":"reset-1","session_id":SESSION}));
        fixture.fake.push(json!({"type":"system","subtype":"init","session_id":"unexpected-session"}));
        fixture.fake.push(json!({"type":"assistant","session_id":"unexpected-session",
            "message":{"role":"assistant","content":[{"type":"text","text":"reset answer"}]}}));
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(published.failures(), [CONVERSATION_RESET_FAILURE]);
        assert!(published.contents().contains(&Some("partial answer".into())));
        assert!(!serde_json::to_string(&published.messages()).unwrap().contains("reset answer"));
        assert_eq!(fixture.fake.end_count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_turn_when_the_conversation_is_discarded_before_the_input_starts() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-reset-before-start")),
        );
        fixture.fake.wait_for_written_user_message().await;
        fixture
            .fake
            .push(json!({"type":"conversation_reset","new_conversation_id":"conversation-2"}));
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(published.failures().len(), 1);
        assert_eq!(fixture.fake.end_count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn resumes_the_unchanged_native_binding_on_the_turn_after_a_conversation_reset() {
    let spawner = Spawner::shared();
    let reset = FakeClaude::new();
    let retry = FakeClaude::new();
    spawner.then(reset.clone()).then(retry.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_input_started(&reset).await;
        reset.push(json!({"type":"conversation_reset","new_conversation_id":"conversation-2"}));
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);

        let mut next = resume_request(SESSION, quiet());
        next.execution.command = "continue after reset".into();
        let next = resume(&runtime, next);
        enqueue_result(&retry).await;
        next.await.unwrap().unwrap();
        assert_eq!(spawner.count(), 2);
        assert!(
            spawner
                .arguments(1)
                .contains(&"--resume=expected-session".to_owned())
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn handles_a_terminal_result_without_a_trailing_newline() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push_raw(&format!("{RESULT}\n{IDLE}"));
        fixture.fake.exit(0);
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_the_submitted_input_when_an_internal_turn_completes_first() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-submitted-input")));
        let input = fixture.fake.wait_for_written_user_message().await;
        assert!(input["uuid"].is_string());

        let internal_turn = [
            json!({"type":"system","subtype":"init","session_id":SESSION}),
            json!({"type":"result","subtype":"success","is_error":false,"duration_ms":108,"num_turns":0,
                "result":"","stop_reason":null}),
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        ]
        .map(|frame| frame.to_string())
        .join("\n")
        + "\n";
        fixture.fake.push_raw(&internal_turn);
        until(|| fixture.logger.fields("info", "Claude CLI emitted an uncorrelated result while user input was pending").is_some()).await;
        assert!(published.terminal().is_empty());
        assert!(published.messages().is_empty());
        assert!(running(&fixture.runtime, SESSION));

        fixture.fake.push_raw(&[
            json!({"type":"command_lifecycle","command_uuid":input["uuid"],"state":"started"}),
            json!({"type":"system","subtype":"init","session_id":SESSION}),
            json!({"type":"user","uuid":input["uuid"],"isReplay":true,"message":{"role":"user","content":"hello"}}),
            json!({"type":"assistant","content":[{"type":"text","text":"actual user response"}]}),
            json!({"type":"result","subtype":"success","is_error":false,"duration_ms":12,"num_turns":1,
                "result":"actual user response","stop_reason":"end_turn"}),
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        ].map(|frame| format!("{frame}\n")).concat());
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_matches(&published.messages(), &[
            json!({"type":"assistant-message","content":"actual user response"}),
        ]);
        assert_eq!(
            published.terminal(),
            [("run-submitted-input".to_owned(), Outcome::Finished(Some("actual user response".into())))]
        );
        let (_, fields) = fixture.logger.at("info").into_iter()
            .find(|(message, _)| message == "Claude CLI emitted an uncorrelated result while user input was pending")
            .unwrap();
        assert!(matches(&fields, &json!({"durationMs":108,"numTurns":0,"outputMessages":0})));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_closed_when_claude_becomes_idle_after_input_start_without_a_result() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-idle-without-result")),
        );
        enqueue_input_started(&fixture.fake).await;
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(
            published.failures(),
            ["Claude CLI became idle before the submitted message produced a terminal result."]
        );
        assert_eq!(fixture.fake.end_count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn emits_tool_results_carried_by_live_user_frames() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-live-tool-result")));
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push_raw(&[
            json!({"type":"user","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"tool-1","content":[{"type":"text","text":"command output"}],"is_error":false},
            ]}}),
            json!({"type":"assistant","content":[{"type":"text","text":"done"}]}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"done"}),
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        ].map(|frame| format!("{frame}\n")).concat());
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_matches(&published.messages(), &[
            json!({"type":"tool-result","toolId":"tool-1","isError":false}),
            json!({"type":"assistant-message","content":"done"}),
        ]);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn surfaces_a_setup_failure_that_cancels_the_submitted_input_before_it_starts() {
    let fixture = fixture();
    let first = Events::default();
    let retry = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, first.operation("run-setup-failure")));
        let input = fixture.fake.wait_for_written_user_message().await;
        fixture.fake.push_raw(&[
            json!({"type":"result","subtype":"error_during_execution","is_error":true,
                "terminal_reason":"turn_setup_failed",
                "errors":["queryParams builder failed: invalid runtime configuration"],"num_turns":0}),
            json!({"type":"command_lifecycle","command_uuid":input["uuid"],"state":"cancelled"}),
        ].map(|frame| format!("{frame}\n")).concat());
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(first.failures(), ["queryParams builder failed: invalid runtime configuration"]);
        assert!(!running(&fixture.runtime, SESSION));

        let mut request = resume_request(SESSION, retry.operation("run-setup-retry"));
        request.execution.command = "retry after setup failure".into();
        let retried = resume(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 2).await;
        fixture.fake.start_latest_input();
        fixture.fake.push_raw(&[
            json!({"type":"assistant","content":[{"type":"text","text":"retry succeeded"}]}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"retry succeeded"}),
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        ].map(|frame| format!("{frame}\n")).concat());
        retried.await.unwrap().unwrap();
        assert_eq!(first.failures().len(), 1);
        assert_eq!(
            retry.terminal(),
            [("run-setup-retry".to_owned(), Outcome::Finished(Some("retry succeeded".into())))]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_when_the_submitted_input_is_s_without_starting() {
    for state in ["completed", "discarded"] {
        let fixture = fixture();
        let published = Events::default();
        run(fixture.spawner.clone(), async {
            let turn = start(&fixture.runtime, start_request(SESSION, published.operation(&format!("run-input-{state}"))));
            let input = fixture.fake.wait_for_written_user_message().await;
            fixture.fake.push(json!({"type":"command_lifecycle","command_uuid":input["uuid"],"state":state}));
            assert_eq!(turn.await.unwrap().unwrap(), SESSION);
            assert_eq!(published.failures(), [if state == "completed" {
                "Claude CLI marked the submitted message complete without starting it or producing a response."
            } else {
                "Claude CLI discarded the submitted message before it started."
            }]);
            fixture.runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn fails_a_matched_user_turn_that_completes_without_a_response() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-empty-response")),
        );
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(
            json!({"type":"result","subtype":"success","is_error":false,"duration_ms":108,
            "num_turns":0,"result":"","stop_reason":null}),
        );
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(
            published.failures(),
            ["Claude CLI completed the submitted message without producing a response."]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

fn progress_frame(note: &str) -> serde_json::Value {
    json!({
        "type": "assistant",
        "uuid": "synthetic-progress",
        "thinking_display": "updates",
        "request_id": "req_synthetic",
        "message": {
            "id": "msg_synthetic",
            "role": "assistant",
            "model": "claude-opus-5-6",
            "content": [{"type": "thinking", "thinking": note, "signature": "synthetic-signature"}],
        },
    })
}

#[tokio::test(start_paused = true)]
async fn a_progress_only_turn_is_output_without_a_synthesized_answer() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-progress-only")),
        );
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(progress_frame("Synthetic progress note"));
        fixture.fake.push(
            json!({"type":"result","subtype":"success","is_error":false,"duration_ms":108,
            "num_turns":1,"result":"","stop_reason":null}),
        );
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_matches(
            &published.messages(),
            &[json!({"type":"assistant-progress","content":"Synthetic progress note"})],
        );
        assert!(published.failures().is_empty());
        assert_eq!(
            published.terminal(),
            [("run-progress-only".to_owned(), Outcome::Finished(None))]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_thinking_only_turn_with_an_empty_result_still_fails_as_before() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-thinking-only")),
        );
        enqueue_input_started(&fixture.fake).await;
        let mut reasoning = progress_frame("Synthetic reasoning");
        reasoning["request_id"] = json!("routed-request");
        fixture.fake.push(reasoning);
        fixture.fake.push(
            json!({"type":"result","subtype":"success","is_error":false,"duration_ms":108,
            "num_turns":1,"result":"","stop_reason":null}),
        );
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_matches(
            &published.messages(),
            &[json!({"type":"thinking","content":"Synthetic reasoning"})],
        );
        assert_eq!(
            published.failures(),
            ["Claude CLI completed the submitted message without producing a response."]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_result_only_answer_after_a_progress_update_is_still_published() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-progress-answer")),
        );
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(progress_frame("Synthetic progress note"));
        fixture.fake.push(
            json!({"type":"result","subtype":"success","is_error":false,"duration_ms":108,
            "num_turns":1,"result":"answer","stop_reason":null}),
        );
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_matches(
            &published.messages(),
            &[
                json!({"type":"assistant-progress","content":"Synthetic progress note"}),
                json!({"type":"assistant-message","content":"answer"}),
            ],
        );
        assert!(published.failures().is_empty());
        assert_eq!(
            published.terminal(),
            [(
                "run-progress-answer".to_owned(),
                Outcome::Finished(Some("answer".into())),
            )]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn surfaces_structured_claude_result_errors() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-structured-error")),
        );
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.push(
            json!({"type":"result","subtype":"error_during_execution","is_error":true,
            "terminal_reason":"api_error","api_error_status":529,"errors":[
                "[ede_diagnostic] result_type=assistant last_content_type=text stop_reason=null",
                "API Error: 529 overloaded",
            ],"num_turns":0}),
        );
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(published.failures(), ["API Error: 529 overloaded"]);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}
