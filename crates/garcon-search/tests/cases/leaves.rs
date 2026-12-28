use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    chat_search::ChatSearchSnippetRole,
    chat_types::{
        ChatMessage, CodexSubagentAction, CodexSubagentDetails, CodexSubagentState,
        CodexSubagentStatus, ToolUseChatMessage, parse_chat_message,
    },
};
use garcon_search::{
    message_projector::project_search_message,
    query_latency_stats::{QueryLatencySample, QueryLatencyStats},
    rows::{HistoricalSearchMessageRow, SEARCH_TIMESTAMP_MAX_BYTES, SearchMessageRowInput},
};
use serde::Serialize;
use serde_json::{Value, json};

fn wire(value: impl Serialize) -> Value {
    garcon_js::json::from_str(&serde_json::to_string(&value).unwrap()).unwrap()
}

fn dispatch(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    let value = unknown(function, args.first())?;
    match function {
        "projectSearchMessage" => {
            let message = parse_chat_message(&value)
                .ok()
                .flatten()
                .ok_or_else(|| CaseError::unhandled(function))?;
            Ok(wire(project_search_message(&message)))
        }
        "queryLatencySnapshot" => {
            let mut stats = QueryLatencyStats::default();
            for operation in value
                .as_array()
                .ok_or_else(|| CaseError::unhandled(function))?
            {
                match operation[0].as_str() {
                    Some("served") => {
                        let number = |index: usize| {
                            operation[index]
                                .as_f64()
                                .ok_or_else(|| CaseError::unhandled(function))
                        };
                        stats.record_served(QueryLatencySample {
                            admission_ms: number(1)?,
                            execution_ms: number(2)?,
                            total_ms: number(3)?,
                        });
                    }
                    Some("timed-out") => stats.record_timed_out(),
                    Some("busy") => stats.record_rejected_busy(),
                    _ => return Err(CaseError::unhandled(function)),
                }
            }
            Ok(wire(stats.snapshot()))
        }
        _ => Err(CaseError::unhandled(function)),
    }
}

#[test]
fn search_leaves_match_bun() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/server-common/search-leaves"
        ),
        dispatch,
    );
    assert_eq!(stats.total, 184);
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn projects_recorded_antigravity_schedule_result_diagnostics() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/server-common/agy-plan-projection"
        ),
        dispatch,
    );
    assert_eq!(stats.total, 21);
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn projects_native_subagent_states_in_javascript_key_order() {
    let state = |status| CodexSubagentState {
        status,
        message: None,
    };
    let message = ChatMessage::ToolUse(ToolUseChatMessage::CodexSubagent {
        timestamp: "synthetic".into(),
        tool_id: "fixture".into(),
        action: CodexSubagentAction::SpawnAgent,
        details: Box::new(CodexSubagentDetails {
            agent_states: Some(
                [
                    ("normal".into(), state(CodexSubagentStatus::Running)),
                    ("10".into(), state(CodexSubagentStatus::Completed)),
                    ("2".into(), state(CodexSubagentStatus::PendingInit)),
                ]
                .into_iter()
                .collect(),
            ),
            ..Default::default()
        }),
    });
    assert_eq!(
        project_search_message(&message).unwrap().body,
        "spawn_agent agentStates 2 status pendingInit 10 status completed normal status running",
    );
}

#[test]
fn projects_every_explicit_fx_tool_with_its_typed_searchable_fields() {
    for (input, expected) in [
        (
            json!({"type":"fx-shell-tool-use","timestamp":"synthetic","toolId":"shell","action":"interact","sessionId":"shell-1","chars":"next\n","yieldTimeMs":250,"force":true}),
            "interact shell-1 next 250 true",
        ),
        (
            json!({"type":"fx-monitor-tool-use","timestamp":"synthetic","toolId":"monitor","action":"start","command":"printf watch","label":"Synthetic watch","id":"monitor-1"}),
            "start printf watch Synthetic watch monitor-1",
        ),
        (
            json!({"type":"fx-subagent-tool-use","timestamp":"synthetic","toolId":"subagent","action":"message","agent":"reviewer","agents":["reviewer","tester"],"message":"Inspect","instructions":"Stay focused","report":"every_turn","model":"synthetic-model","effort":"low","profile":"review"}),
            "message reviewer reviewer tester Inspect Stay focused every_turn synthetic-model low review",
        ),
        (
            json!({"type":"fx-vision-tool-use","timestamp":"synthetic","toolId":"vision","imageIds":[1,2],"paths":["images/a.png","images/b.png"],"focus":"Compare images"}),
            "1 2 images/a.png images/b.png Compare images",
        ),
        (
            json!({"type":"fx-install-skill-tool-use","timestamp":"synthetic","toolId":"install","source":"example/synthetic@skill","skill":"skill"}),
            "example/synthetic@skill skill",
        ),
    ] {
        let message = parse_chat_message(&input).unwrap().unwrap();
        let row = project_search_message(&message).unwrap();
        assert_eq!(row.role, ChatSearchSnippetRole::Tool);
        assert_eq!(row.body, expected, "{input}");
    }
}

#[test]
fn indexes_referenced_output_before_long_progress_without_duplicating_it() {
    let message = parse_chat_message(&json!({
        "type":"tool-result", "timestamp":"synthetic", "toolId":"fixture", "isError":true,
        "content":{"items":[
            {"type":"text", "text":"Working ".repeat(800)},
            {"type":"content", "content":{"type":"text", "text":"Operation refused"}},
        ]},
        "primaryTextItems":[1],
    }))
    .unwrap()
    .unwrap();
    let row = project_search_message(&message).unwrap();
    assert_eq!(row.role, ChatSearchSnippetRole::Tool);
    assert!(row.body.starts_with("Operation refused"));
    assert_eq!(row.body.matches("Operation refused").count(), 1);
    assert!(garcon_js::utf16::len(&row.body) <= 2512);
}

#[test]
fn bounds_provider_timestamps_without_dropping_content() {
    let row = |timestamp: String| {
        let message = parse_chat_message(&json!({
            "type":"user-message", "timestamp": timestamp, "content":"Synthetic content",
        }))
        .unwrap()
        .unwrap();
        project_search_message(&message).unwrap()
    };
    assert_eq!(
        row("\u{e9}".repeat(SEARCH_TIMESTAMP_MAX_BYTES / 2)),
        SearchMessageRowInput {
            role: ChatSearchSnippetRole::User,
            timestamp: Some("\u{e9}".repeat(SEARCH_TIMESTAMP_MAX_BYTES / 2)),
            body: "Synthetic content".into(),
        }
    );
    let row = row(format!(
        "{}x",
        "\u{e9}".repeat(SEARCH_TIMESTAMP_MAX_BYTES / 2)
    ));
    assert_eq!(
        serde_json::to_string(&HistoricalSearchMessageRow { ordinal: 37, row }).unwrap(),
        r#"{"ordinal":37,"role":"user","timestamp":null,"body":"Synthetic content"}"#,
    );
}

#[test]
fn rounds_durations_and_bounds_each_total_by_its_rounded_components() {
    let mut stats = QueryLatencyStats::default();
    stats.record_served(QueryLatencySample {
        admission_ms: 1.6,
        execution_ms: 2.6,
        total_ms: 4.2,
    });
    assert_eq!(
        fields(
            &snapshot(&stats),
            &["admissionP50Ms", "p50Ms", "totalP50Ms"]
        ),
        json!({ "admissionP50Ms": 2, "p50Ms": 3, "totalP50Ms": 5 })
    );
    stats.record_served(QueryLatencySample {
        admission_ms: 1.0,
        execution_ms: 2.0,
        total_ms: 8.6,
    });
    assert_eq!(snapshot(&stats)["totalMaxMs"], 9);
}

#[test]
fn retains_only_the_latest_512_samples_without_resetting_the_served_counter() {
    let mut stats = QueryLatencyStats::default();
    stats.record_served(QueryLatencySample {
        admission_ms: 100_000.0,
        execution_ms: 100_000.0,
        total_ms: 200_000.0,
    });
    for value in 1..=512 {
        let elapsed = f64::from(value);
        stats.record_served(QueryLatencySample {
            admission_ms: elapsed,
            execution_ms: elapsed,
            total_ms: elapsed * 2.0,
        });
    }
    assert_eq!(
        snapshot(&stats),
        json!({
            "served": 513, "timedOut": 0, "rejectedBusy": 0,
            "p50Ms": 257, "p95Ms": 487, "maxMs": 512,
            "admissionP50Ms": 257, "admissionP95Ms": 487, "admissionMaxMs": 512,
            "totalP50Ms": 514, "totalP95Ms": 974, "totalMaxMs": 1024,
        })
    );
}

#[test]
fn starts_with_zero_samples_and_tracks_failures_without_adding_latency_samples() {
    let mut stats = QueryLatencyStats::default();
    assert!(
        snapshot(&stats)
            .as_object()
            .unwrap()
            .values()
            .all(|value| value == &json!(0))
    );
    stats.record_timed_out();
    stats.record_rejected_busy();
    assert_eq!(
        snapshot(&stats),
        json!({
            "served": 0, "timedOut": 1, "rejectedBusy": 1,
            "p50Ms": 0, "p95Ms": 0, "maxMs": 0,
            "admissionP50Ms": 0, "admissionP95Ms": 0, "admissionMaxMs": 0,
            "totalP50Ms": 0, "totalP95Ms": 0, "totalMaxMs": 0,
        })
    );
}

#[test]
fn computes_independent_quantiles_rather_than_adding_admission_and_execution_medians() {
    let mut stats = QueryLatencyStats::default();
    for (admission_ms, execution_ms) in [
        (25.0, 0.0),
        (25.0, 0.0),
        (0.0, 8.0),
        (0.0, 8.0),
        (10.0, 0.0),
        (0.0, 10.0),
    ] {
        stats.record_served(QueryLatencySample {
            admission_ms,
            execution_ms,
            total_ms: admission_ms + execution_ms,
        });
    }
    assert_eq!(
        snapshot(&stats),
        json!({
            "served": 6, "timedOut": 0, "rejectedBusy": 0,
            "p50Ms": 8, "p95Ms": 10, "maxMs": 10,
            "admissionP50Ms": 10, "admissionP95Ms": 25, "admissionMaxMs": 25,
            "totalP50Ms": 10, "totalP95Ms": 25, "totalMaxMs": 25,
        })
    );
}

fn snapshot(stats: &QueryLatencyStats) -> Value {
    wire(stats.snapshot())
}

fn fields(value: &Value, keys: &[&str]) -> Value {
    json!(
        keys.iter()
            .map(|key| ((*key).to_owned(), value[*key].clone()))
            .collect::<serde_json::Map<String, Value>>()
    )
}

fn projected(message: ChatMessage) -> Value {
    wire(project_search_message(&message).expect("a projected row"))
}

fn parsed(value: Value) -> ChatMessage {
    parse_chat_message(&value).unwrap().unwrap()
}

fn command_output(channel: &str, content: &str) -> ChatMessage {
    parsed(json!({
        "type": "command-output", "timestamp": "", "commandId": "command", "channel": channel,
        "format": "plain", "content": content, "offset": 0,
        "context": { "executorId": "local", "projectPath": "/synthetic/project" },
    }))
}

fn command_result(result: Value) -> ChatMessage {
    parsed(json!({
        "type": "command-result", "timestamp": "", "commandId": "command", "result": result,
    }))
}

#[test]
fn indexes_reported_plans_timer_prompts_and_cancellation_conditions() {
    let enter = parsed(json!({
        "type": "antigravity-enter-plan-mode-tool-use", "timestamp": "", "toolId": "enter", "reason": "",
    }));
    assert_eq!(projected(enter)["body"], "enter_plan_mode");
    let exit = parsed(json!({
        "type": "antigravity-exit-plan-mode-tool-use", "timestamp": "", "toolId": "exit", "plan": "# Review",
    }));
    assert_eq!(
        fields(&projected(exit), &["role", "body"]),
        json!({ "role": "tool", "body": "exit_plan_mode # Review" })
    );
    let list = parsed(json!({
        "type": "schedule-tool-use", "timestamp": "", "toolId": "schedule",
        "request": { "action": "list" }, "nativeName": "CronList",
    }));
    assert_eq!(projected(list)["body"], "schedule CronList action list");
    let wakeup = parsed(json!({
        "type": "schedule-tool-use", "timestamp": "", "toolId": "schedule",
        "request": { "action": "wakeup", "delaySeconds": 60, "prompt": "Check build", "timerCondition": "builder" },
    }));
    let body = projected(wakeup)["body"].as_str().unwrap().to_owned();
    for value in ["schedule", "wakeup", "60", "Check build", "builder"] {
        assert!(body.contains(value), "{body:?} lacks {value:?}");
    }
}

#[test]
fn reserves_result_search_space_for_the_visible_diagnostic_regardless_of_field_order() {
    let progress = "working ".repeat(500);
    for extra in [
        json!({ "rawOutput": { "output": progress } }),
        json!({ "items": [{ "type": "text", "text": progress }] }),
    ] {
        let mut content = extra;
        content["raw"] = json!("Operation refused");
        let row = projected(parsed(json!({
            "type": "tool-result", "timestamp": "", "toolId": "task", "content": content, "isError": true,
        })));
        let body = row["body"].as_str().expect("a body");
        assert!(body.contains("Operation refused"), "{body:?}");
        assert!(body.contains("working"), "{body:?}");
    }
}

#[test]
fn indexes_task_input_and_agent_messages_as_tool_calls() {
    let send_input = parsed(json!({
        "type": "background-task-tool-use", "timestamp": "", "toolId": "call",
        "action": "send_input", "taskId": "task", "input": "go",
    }));
    assert_eq!(
        fields(&projected(send_input), &["role", "body"]),
        json!({ "role": "tool", "body": "send_input task go" })
    );
    let agent_message = parsed(json!({
        "type": "agent-message-tool-use", "timestamp": "", "toolId": "send",
        "recipient": "reviewer", "message": "Check",
    }));
    assert_eq!(
        fields(&projected(agent_message), &["role", "body"]),
        json!({ "role": "tool", "body": "reviewer Check" })
    );
}

#[test]
fn omits_only_clean_command_completion_without_filtering_authored_content() {
    let complete = json!({
        "outcome": "finished", "exitCode": 0, "signal": null, "capture": "complete",
        "cwd": { "kind": "reported", "path": "/synthetic/project" },
    });
    assert_eq!(
        wire(project_search_message(&command_result(complete.clone()))),
        Value::Null
    );
    let user = parsed(json!({ "type": "user-message", "timestamp": "", "content": "Completed" }));
    assert_eq!(projected(user)["body"], "Completed");
    assert_eq!(
        projected(command_output("stdout", "Completed"))["body"],
        "Completed"
    );
    for diagnostic in [
        json!({ "outcome": "failed", "exitCode": 7 }),
        json!({ "outcome": "interrupted" }),
        json!({ "outcome": "unknown" }),
        json!({ "signal": "SIGTERM" }),
        json!({ "exitCode": null }),
        json!({ "exitCode": 1 }),
        json!({ "capture": "incomplete" }),
        json!({ "capture": "truncated" }),
        json!({ "cwd": { "kind": "unavailable", "reason": "Synthetic cwd failure" } }),
    ] {
        let mut result = complete.clone();
        for (key, value) in diagnostic.as_object().unwrap() {
            result[key] = value.clone();
        }
        let message = command_result(result);
        let content = match &message {
            ChatMessage::CommandResult(result) => result.content.clone(),
            _ => panic!("a command result"),
        };
        assert_eq!(
            fields(&projected(message), &["role", "body"]),
            json!({ "role": "system", "body": content.replace('\n', " ") })
        );
    }
}

#[test]
fn indexes_retained_command_streams_and_outcomes_with_their_semantic_roles() {
    for channel in ["stdout", "stderr"] {
        assert_eq!(
            fields(
                &projected(command_output(channel, "<garcon-get-chat-id />")),
                &["role", "body"]
            ),
            json!({
                "role": if channel == "stdout" { "assistant" } else { "system" },
                "body": "<garcon-get-chat-id />",
            })
        );
    }
    let failed = command_result(json!({
        "outcome": "failed", "exitCode": 7, "signal": null, "capture": "incomplete",
        "cwd": { "kind": "reported", "path": "/synthetic/project" },
    }));
    assert_eq!(
        fields(&projected(failed), &["role", "body"]),
        json!({ "role": "system", "body": "Exit 7 Output capture incomplete" })
    );
}

#[test]
fn indexes_pi_tool_discovery_queries() {
    let search = parsed(json!({
        "type": "pi-tool-search-tool-use", "timestamp": "", "toolId": "search",
        "query": "issue tools", "limit": 3,
    }));
    assert_eq!(
        fields(&projected(search), &["role", "body"]),
        json!({ "role": "tool", "body": "issue tools" })
    );
}

#[test]
fn indexes_opencode_background_work_controls() {
    let wait = parsed(json!({
        "type": "opencode-wait-tool-use", "timestamp": "", "toolId": "wait",
    }));
    assert_eq!(
        fields(&projected(wait), &["role", "body"]),
        json!({ "role": "tool", "body": "Background work" })
    );
    let cancel = parsed(json!({
        "type": "opencode-cancel-tool-use", "timestamp": "", "toolId": "cancel",
        "ids": ["job_019c45f7853bXyZa1B2c3D4eF", "ses_019c45f7853aK3mZ9pQwErTyUi"],
    }));
    assert_eq!(
        fields(&projected(cancel), &["role", "body"]),
        json!({
            "role": "tool",
            "body": "job_019c45f7853bXyZa1B2c3D4eF ses_019c45f7853aK3mZ9pQwErTyUi",
        })
    );
}

#[test]
fn indexes_typed_claude_discovery_and_monitor_parameters() {
    let search = parsed(json!({
        "type": "claude-tool-search-tool-use", "timestamp": "", "toolId": "search",
        "query": "select:Monitor", "maxResults": 1,
    }));
    assert_eq!(
        fields(&projected(search), &["role", "body"]),
        json!({ "role": "tool", "body": "select:Monitor" })
    );
    let monitor = parsed(json!({
        "type": "claude-monitor-tool-use", "timestamp": "", "toolId": "monitor",
        "description": "Synthetic watch", "timeoutMs": 300_000, "command": "printf synthetic",
        "webSocketUrl": "ws://synthetic.invalid/events", "webSocketProtocols": ["synthetic-events"],
        "persistent": true, "allowedDomains": ["synthetic-allowed.invalid"],
    }));
    let body = projected(monitor)["body"].as_str().unwrap().to_owned();
    for value in [
        "Synthetic watch",
        "printf synthetic",
        "ws://synthetic.invalid/events",
        "synthetic-events",
        "synthetic-allowed.invalid",
    ] {
        assert!(body.contains(value), "{body:?} lacks {value:?}");
    }
}
