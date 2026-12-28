use garcon_contract::chat_types::{
    ChatMessage, ToolUseChatMessage, is_tool_use_message, parse_chat_message,
};
use garcon_contract::transcript_seed::{
    create_carryover_transcript, project_tool_use_summary, render_transcript_seed,
};
use serde_json::{Value, json};

fn round_trip(message: Value) -> ChatMessage {
    let parsed = parse_chat_message(&message).unwrap().unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), message);
    parsed
}

fn tool(message: &ChatMessage) -> &ToolUseChatMessage {
    let ChatMessage::ToolUse(tool) = message else {
        panic!("expected a tool call: {message:?}");
    };
    tool
}

mod claude {
    use super::*;

    fn permission(monitor: Value) -> Value {
        json!({
            "type": "permission-request", "timestamp": "", "permissionOccurrenceId": "permission-synthetic",
            "requestedTool": monitor,
        })
    }

    #[test]
    fn round_trips_calls_rejected_calls_structured_results_and_nested_permissions() {
        let monitor = json!({
            "type": "claude-monitor-tool-use", "timestamp": "", "toolId": "monitor",
            "description": "Synthetic watch", "timeoutMs": 123.5, "command": "printf synthetic",
            "webSocketUrl": "ws://synthetic.invalid/events", "webSocketProtocols": ["synthetic-events"],
            "persistent": true, "allowedDomains": ["synthetic.invalid"],
        });
        for call in [
            json!({"type": "claude-tool-search-tool-use", "timestamp": "", "toolId": "search", "query": "select:Monitor", "maxResults": 1}),
            monitor.clone(),
            json!({"type": "claude-tool-search-tool-use", "timestamp": "", "toolId": "invalid-search", "query": ""}),
            json!({"type": "claude-monitor-tool-use", "timestamp": "", "toolId": "invalid-monitor", "description": ""}),
        ] {
            let expected_search = call["type"] == "claude-tool-search-tool-use";
            let parsed = round_trip(call);
            assert!(is_tool_use_message(&parsed));
            if expected_search {
                assert!(matches!(
                    tool(&parsed),
                    ToolUseChatMessage::ClaudeToolSearch { .. }
                ));
            } else {
                assert!(matches!(
                    tool(&parsed),
                    ToolUseChatMessage::ClaudeMonitor { .. }
                ));
            }
        }
        let result = round_trip(json!({
            "type": "tool-result", "timestamp": "", "toolId": "search", "isError": false,
            "content": {
                "items": [{"type": "tool_reference", "tool_name": "Monitor"}],
                "toolUseResult": {"matches": ["Monitor"], "query": "select:Monitor", "total_deferred_tools": 1},
            },
        }));
        assert!(matches!(result, ChatMessage::ToolResult(_)));
        let request = round_trip(permission(monitor));
        assert!(matches!(
            request,
            ChatMessage::PermissionRequest(request)
                if matches!(request.requested_tool, ToolUseChatMessage::ClaudeMonitor { .. })
        ));
    }

    #[test]
    fn preserves_protocol_strings_and_empty_arrays_through_nested_permissions() {
        for protocols in [vec![], vec![""], vec![" ", "synthetic-events"]] {
            round_trip(permission(json!({
                "type": "claude-monitor-tool-use", "timestamp": "", "toolId": "monitor",
                "description": "Synthetic watch", "webSocketUrl": "ws://synthetic.invalid/events",
                "webSocketProtocols": protocols, "persistent": false, "allowedDomains": [],
            })));
        }
    }

    #[test]
    fn coerces_malformed_display_fields_without_guessing_native_validation_rules() {
        for (raw, expected) in [
            (
                json!({"type": "claude-monitor-tool-use", "description": null, "timeoutMs": f64::INFINITY,
                    "command": 3, "webSocketUrl": [], "webSocketProtocols": ["synthetic", 7],
                    "persistent": "true", "allowedDomains": ["synthetic.invalid", 7]}),
                json!({"type": "claude-monitor-tool-use", "timestamp": "", "toolId": "", "description": "",
                    "webSocketProtocols": ["synthetic"], "allowedDomains": ["synthetic.invalid"]}),
            ),
            (
                json!({"type": "claude-monitor-tool-use", "persistent": false, "allowedDomains": [" ", 7]}),
                json!({"type": "claude-monitor-tool-use", "timestamp": "", "toolId": "", "description": "",
                    "persistent": false, "allowedDomains": [" "]}),
            ),
            (
                json!({"type": "claude-monitor-tool-use", "webSocketProtocols": "synthetic", "allowedDomains": {}}),
                json!({"type": "claude-monitor-tool-use", "timestamp": "", "toolId": "", "description": ""}),
            ),
            (
                json!({"type": "claude-tool-search-tool-use", "query": false, "maxResults": f64::NAN}),
                json!({"type": "claude-tool-search-tool-use", "timestamp": "", "toolId": "", "query": ""}),
            ),
            (
                json!({"type": "claude-monitor-tool-use", "timeoutMs": -0.5}),
                json!({"type": "claude-monitor-tool-use", "timestamp": "", "toolId": "", "description": "", "timeoutMs": -0.5}),
            ),
        ] {
            let parsed = parse_chat_message(&raw).unwrap().unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), expected, "{raw}");
        }
    }

    #[test]
    fn carries_discovery_queries_and_watch_descriptions_into_tool_summaries() {
        for (input, expected) in [
            (
                json!({"type": "claude-tool-search-tool-use", "timestamp": "", "toolId": "search", "query": "select:Monitor"}),
                "select:Monitor",
            ),
            (
                json!({"type": "claude-monitor-tool-use", "timestamp": "", "toolId": "monitor", "description": "Synthetic watch"}),
                "Synthetic watch",
            ),
        ] {
            assert_eq!(
                project_tool_use_summary(tool(&round_trip(input)), None).text,
                expected
            );
        }
    }
}

mod fx {
    use super::*;

    fn calls() -> Vec<Value> {
        vec![
            json!({"type":"fx-shell-tool-use","timestamp":"","toolId":"shell","action":"interact","sessionId":"shell-1","chars":"next\n","yieldTimeMs":250,"force":false}),
            json!({"type":"fx-monitor-tool-use","timestamp":"","toolId":"monitor","action":"start","command":"printf watch","label":"Synthetic watch","id":"monitor-1"}),
            json!({"type":"fx-subagent-tool-use","timestamp":"","toolId":"subagent","action":"message","agent":"reviewer","agents":["reviewer"],"message":"Inspect","instructions":"Stay focused","report":"every_turn","model":"synthetic-model","effort":"low","profile":"review"}),
            json!({"type":"fx-vision-tool-use","timestamp":"","toolId":"vision","imageIds":[1,2],"paths":["images/a.png"],"focus":"Compare images"}),
            json!({"type":"fx-install-skill-tool-use","timestamp":"","toolId":"install","source":"example/synthetic@skill","skill":"skill"}),
        ]
    }

    #[test]
    fn round_trips_every_explicit_variant_and_nested_permission_requests() {
        for call in calls() {
            let kind = call["type"].as_str().unwrap().to_owned();
            let parsed = round_trip(call);
            assert!(is_tool_use_message(&parsed));
            assert_eq!(tool(&parsed).message_type(), kind);
        }
        let request = round_trip(json!({
            "type":"permission-request","timestamp":"","permissionOccurrenceId":"permission-fx",
            "requestedTool":calls()[2],
        }));
        assert!(matches!(
            request,
            ChatMessage::PermissionRequest(request)
                if matches!(request.requested_tool, ToolUseChatMessage::FxSubagent { .. })
        ));
    }

    #[test]
    fn rejects_missing_required_fields_and_unknown_actions() {
        for call in [
            json!({"type":"fx-shell-tool-use","action":"interact"}),
            json!({"type":"fx-shell-tool-use","action":"run","sessionId":"shell-1"}),
            json!({"type":"fx-monitor-tool-use","action":"watch"}),
            json!({"type":"fx-subagent-tool-use","action":"spawn"}),
            json!({"type":"fx-vision-tool-use","imageIds":[1]}),
            json!({"type":"fx-install-skill-tool-use","skill":"skill"}),
        ] {
            assert_eq!(parse_chat_message(&call), Ok(None), "{call}");
        }
    }

    #[test]
    fn carries_meaningful_native_arguments_into_seed_summaries() {
        let expected = [
            "interact shell-1",
            "Synthetic watch",
            "reviewer",
            "Compare images",
            "example/synthetic@skill",
        ];
        for (call, expected) in calls().into_iter().zip(expected) {
            let message = round_trip(call);
            assert_eq!(
                project_tool_use_summary(tool(&message), None).text,
                expected
            );
            let rendered = render_transcript_seed(&[message], None, None);
            assert!(rendered.contains(expected), "{rendered}");
        }
        for (call, expected) in [
            (
                json!({"type":"fx-monitor-tool-use","timestamp":"","toolId":"monitor","action":"list"}),
                "list",
            ),
            (
                json!({"type":"fx-subagent-tool-use","timestamp":"","toolId":"subagent","action":"wait"}),
                "wait",
            ),
        ] {
            assert_eq!(
                project_tool_use_summary(tool(&round_trip(call)), None).text,
                expected
            );
        }
    }
}

mod opencode {
    use super::*;

    const JOB_ID: &str = "job_019c45f7853bXyZa1B2c3D4eF";
    const SESSION_ID: &str = "ses_019c45f7853aK3mZ9pQwErTyUi";

    fn cancel(ids: Value) -> Value {
        json!({"type": "opencode-cancel-tool-use", "timestamp": "", "toolId": "cancel", "ids": ids})
    }

    #[test]
    fn round_trips_background_work_controls_and_keeps_every_id() {
        for call in [
            json!({"type": "opencode-wait-tool-use", "timestamp": "", "toolId": "wait"}),
            cancel(json!([JOB_ID])),
            cancel(json!([SESSION_ID, JOB_ID, SESSION_ID])),
        ] {
            let kind = call["type"].as_str().unwrap().to_owned();
            let parsed = round_trip(call);
            assert!(is_tool_use_message(&parsed));
            assert_eq!(tool(&parsed).message_type(), kind);
        }
    }

    #[test]
    fn refuses_cancel_calls_with_missing_blank_or_non_text_ids() {
        for ids in [
            None,
            Some(json!([])),
            Some(json!(JOB_ID)),
            Some(json!({})),
            Some(json!([""])),
            Some(json!([" "])),
            Some(json!([JOB_ID, ""])),
            Some(json!([JOB_ID, 7])),
            Some(json!([JOB_ID, null])),
        ] {
            let mut call =
                json!({"type": "opencode-cancel-tool-use", "timestamp": "", "toolId": "cancel"});
            if let Some(ids) = ids {
                call["ids"] = ids;
            }
            assert_eq!(parse_chat_message(&call), Ok(None), "{call}");
        }
    }

    #[test]
    fn carries_background_work_and_cancelled_ids_into_seed_summaries() {
        for (call, content) in [
            (
                json!({"type": "opencode-wait-tool-use", "timestamp": "", "toolId": "wait"}),
                "opencode-wait: Background work",
            ),
            (
                cancel(json!([JOB_ID, SESSION_ID])),
                "opencode-cancel: job_019c45f7853bXyZa1B2c3D4eF, ses_019c45f7853aK3mZ9pQwErTyUi",
            ),
        ] {
            let message = round_trip(call);
            let summary = project_tool_use_summary(tool(&message), None);
            assert_eq!(summary.text, content.split_once(": ").unwrap().1);
            assert!(!summary.abridged);
            let expected = format!("<assistant><tool-use>{content}</tool-use></assistant>");
            let carried = create_carryover_transcript(std::slice::from_ref(&message), 0.0, None)
                .unwrap()
                .unwrap();
            assert!(carried.prefix.contains(&expected), "{}", carried.prefix);
        }
    }
}

mod pi {
    use super::*;

    #[test]
    fn round_trips_the_canonical_tool_messages_used_by_pi() {
        for message in [
            json!({"type": "exec-tool-use", "timestamp": "", "toolId": "code", "code": "return 1;", "language": "javascript"}),
            json!({"type": "mcp-tool-use", "timestamp": "", "toolId": "mcp", "server": "docs", "tool": "read_mcp_resource", "input": {"uri": "resource://intro"}}),
            json!({"type": "pi-tool-search-tool-use", "timestamp": "", "toolId": "search", "query": "issue tools", "limit": 3}),
            json!({"type": "bash-tool-use", "timestamp": "", "toolId": "invalid-bash", "command": ""}),
            json!({"type": "read-tool-use", "timestamp": "", "toolId": "invalid-read", "filePath": ""}),
            json!({"type": "write-tool-use", "timestamp": "", "toolId": "invalid-write", "filePath": ""}),
            json!({"type": "edit-tool-use", "timestamp": "", "toolId": "invalid-edit", "filePath": ""}),
        ] {
            assert!(is_tool_use_message(&round_trip(message)));
        }
    }

    #[test]
    fn round_trips_paired_validation_errors_without_relaxing_required_wire_fields() {
        round_trip(json!({
            "type": "tool-result", "timestamp": "", "toolId": "invalid-write",
            "content": {"raw": "Invalid arguments"}, "isError": true,
        }));
        for kind in ["bash-tool-use", "read-tool-use", "write-tool-use"] {
            let invalid = json!({"type": kind, "timestamp": "", "toolId": "invalid"});
            assert_eq!(parse_chat_message(&invalid), Ok(None), "{kind}");
        }
    }

    #[test]
    fn includes_the_discovery_query_in_carried_tool_summaries() {
        let search = round_trip(json!({
            "type": "pi-tool-search-tool-use", "timestamp": "", "toolId": "search", "query": "issue tools",
        }));
        assert_eq!(
            project_tool_use_summary(tool(&search), None).text,
            "issue tools"
        );
    }

    #[test]
    fn does_not_invent_a_server_prefix_for_unnamed_mcp_resources_or_truncated_names() {
        let message = round_trip(json!({
            "type": "mcp-tool-use", "timestamp": "", "toolId": "resources", "server": "",
            "tool": "list_mcp_resources", "input": {},
        }));
        assert_eq!(
            project_tool_use_summary(tool(&message), None).text,
            "list_mcp_resources"
        );
        assert!(
            render_transcript_seed(&[message], None, None)
                .contains("Assistant used mcp: /list_mcp_resources")
        );
    }
}
