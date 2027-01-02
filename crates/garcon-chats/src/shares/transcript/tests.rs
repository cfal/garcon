mod tool_types;

use garcon_contract::{
    chat_types::{ChatMessage, ToolUseChatMessage, parse_chat_message},
    script_result::ScriptResultContentKind,
};
use garcon_js::json as js;
use serde_json::{Value, json};

use super::*;

const AT: &str = "2026-01-01T00:00:00.000Z";

fn rendered(message: &Value) -> (String, String) {
    let parsed = parse_chat_message(message).unwrap().unwrap();
    let wire = js::to_value(&parsed).unwrap();
    format_message(&parsed, &wire, &mut QuestionIndex::default())
}

fn transcript(messages: &[Value]) -> String {
    let mut output = String::new();
    let mut questions = QuestionIndex::default();
    for message in messages {
        append_entry(&mut output, message, &mut questions).unwrap();
    }
    output
}

fn row(kind: &str, fields: Value) -> Value {
    let mut message = json!({"type": kind, "timestamp": AT});
    message
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    message
}

#[test]
fn renders_agent_switches_without_naming_an_executor() {
    assert_eq!(
        rendered(&row(
            "agent-switch",
            json!({
                "fromAgentId": "claude", "toAgentId": "codex",
                "fromModel": "model-a", "toModel": "model-b",
                "fromExecutorId": "EXECUTOR_SENTINEL", "toExecutorId": "OTHER_SENTINEL",
            }),
        )),
        (
            "Agent Switch".into(),
            "Switched agent from claude (model-a) to codex (model-b)".into()
        )
    );
    assert_eq!(
        rendered(&row(
            "agent-switch",
            json!({"fromAgentId": "codex", "toAgentId": "claude"}),
        )),
        (
            "Agent Switch".into(),
            "Switched agent from codex to claude".into()
        )
    );
    assert_eq!(
        rendered(&row(
            "agent-switch",
            json!({"fromAgentId": "codex", "toAgentId": "codex", "fromModel": "m", "toModel": "m"}),
        )),
        (
            "Agent Switch".into(),
            "Switched to a new codex session".into()
        )
    );
    assert_eq!(
        rendered(&row(
            "agent-switch",
            json!({"fromAgentId": "codex", "toAgentId": "codex", "fromModel": "m", "toModel": "n"}),
        )),
        ("Agent Switch".into(), "Switched model from m to n".into())
    );
}

#[test]
fn renders_compaction_and_expired_permissions_as_their_own_rows() {
    assert_eq!(
        rendered(&row(
            "compaction",
            json!({"trigger": "auto", "summary": "Synthetic summary", "preTokens": 1200, "postTokens": 300}),
        )),
        (
            "Compaction".into(),
            "Context compacted (auto)\n1200 \u{2192} 300 tokens\nSynthetic summary".into()
        )
    );
    assert_eq!(
        rendered(&row(
            "compaction",
            json!({"trigger": "manual", "summary": ""})
        )),
        ("Compaction".into(), "Context compacted (manual)".into())
    );
    assert_eq!(
        rendered(&row(
            "permission-expired",
            json!({"permissionOccurrenceId": "occurrence"})
        )),
        (
            "Permission Response".into(),
            "Permission request expired before a decision was made.".into()
        )
    );
    assert_eq!(
        rendered(&row(
            "compaction",
            json!({"trigger":"auto","summary":"","preTokens":1200})
        )),
        (
            "Compaction".into(),
            "Context compacted (auto)\nBefore compaction: 1200 tokens".into()
        )
    );
    assert_eq!(
        rendered(&row(
            "compaction",
            json!({"trigger":"auto","summary":"","postTokens":300})
        )),
        (
            "Compaction".into(),
            "Context compacted (auto)\nAfter compaction: 300 tokens".into()
        )
    );
}

#[test]
fn empty_renderer_values_do_not_leave_blank_decoration() {
    assert_eq!(
        tool_search_text(&json!({"query":""}), "limit"),
        "Search tools"
    );
    assert_eq!(
        tool_search_text(&json!({"query":"","limit":5}), "limit"),
        "Search tools\nUp to 5 results"
    );
    assert_eq!(
        joined(&json!({"values":["","one","","two"]}), "values"),
        "one, two"
    );
    assert_eq!(
        ask_user_question_text(&json!({"title":"","questions":[
            {"header":"","prompt":"","options":[{"label":"","description":""}]}
        ]})),
        "No questions recorded."
    );
    assert_eq!(
        ask_user_question_text(&json!({"questions":[
            {"header":"","prompt":"","options":[{"label":"Yes","description":""}]}
        ]})),
        "- Yes"
    );
    assert_eq!(
        rendered(&row(
            "agent-switch",
            json!({"fromAgentId":"","toAgentId":"codex","fromModel":"","toModel":""})
        ))
        .1,
        "Switched agent from unknown agent to codex"
    );
    assert_eq!(
        rendered(&row(
            "agent-switch",
            json!({"fromAgentId":"","toAgentId":"","fromModel":"","toModel":""})
        ))
        .1,
        "Switched to a new unknown agent session"
    );
    assert_eq!(
        rendered(&row(
            "external-tool-use",
            json!({"toolId":"tool","namespace":"fx","name":"","input":{}})
        ))
        .1,
        "External tool fx"
    );
    assert_eq!(
        rendered(&row(
            "external-tool-use",
            json!({"toolId":"tool","namespace":"","name":"","input":{}})
        ))
        .1,
        "External tool"
    );
    assert_eq!(
        rendered(&row(
            "mcp-tool-use",
            json!({"toolId":"tool","server":"","tool":"","input":{}})
        ))
        .1,
        "MCP tool"
    );
    assert_eq!(
        rendered(&row(
            "codex-subagent-tool-use",
            json!({"toolId":"tool","action":"wait_agent","details":{
                "target":"","targets":["","reviewer"],"message":"",
                "agentStates":{"":{"status":"running"}}
            }})
        ))
        .1,
        "Wait for agent\nTargets: reviewer\n- Agent: running"
    );
}

#[test]
fn permission_requests_render_the_requested_tool_through_the_same_tool_renderers() {
    for (requested, expected) in [
        (
            json!({"type": "mcp-tool-use", "timestamp": AT, "toolId": "tool", "server": "github", "tool": "create_issue", "input": {"title": "x"}}),
            "Requested access for mcp tool.\nMCP tool github.create_issue",
        ),
        (
            json!({"type": "request-permissions-tool-use", "timestamp": AT, "toolId": "tool", "permissions": {"network": true}, "reason": "Fetch the status page"}),
            "Requested access for request permissions.\nRequest permissions\nReason: Fetch the status page",
        ),
        (
            json!({"type": "ask-user-question-tool-use", "timestamp": AT, "toolId": "tool", "questions": [{"id": "q", "prompt": "Ship?", "options": []}]}),
            "Requested access for question.\nShip?",
        ),
    ] {
        let (role, body) = rendered(&row(
            "permission-request",
            json!({"permissionOccurrenceId": "occurrence", "requestedTool": requested, "reason": "Synthetic reason"}),
        ));
        assert_eq!(role, "Permission Request");
        assert_eq!(
            body,
            format!("{expected}\nAgent's reason: Synthetic reason")
        );
    }
}

#[test]
fn every_tool_use_type_of_the_contract_renders_as_text() {
    let mut kinds = std::collections::BTreeSet::new();
    for message in tool_types::samples() {
        let ChatMessage::ToolUse(tool) = parse_chat_message(&message).unwrap().unwrap() else {
            panic!("not a tool use: {message}");
        };
        let wire = js::to_value(&ChatMessage::ToolUse(tool.clone())).unwrap();
        let (_, body) = format_message(
            &ChatMessage::ToolUse(tool.clone()),
            &wire,
            &mut QuestionIndex::default(),
        );
        assert_ne!(
            body,
            pretty(&wire),
            "{} prints its raw JSON",
            tool.message_type()
        );
        assert_ne!(
            body,
            String::new(),
            "{} renders nothing",
            tool.message_type()
        );
        assert!(
            !body.contains(tool_types::INTERNAL_ID),
            "{}",
            tool.message_type()
        );
        kinds.insert(tool.message_type().to_owned());
    }
    for kind in ToolUseChatMessage::TYPES {
        assert!(kinds.contains(*kind), "no sample for {kind}");
    }
    assert!(kinds.contains("ask-user-question-tool-use"));
}

#[test]
fn shares_an_assistant_progress_update_as_marked_assistant_words() {
    let raw = serde_json::json!({
        "type": "assistant-progress", "timestamp": AT,
        "content": "Synthetic progress note",
    });
    let parsed = parse_chat_message(&raw).unwrap().unwrap();
    let wire = js::to_value(&parsed).unwrap();
    assert_eq!(
        format_message(&parsed, &wire, &mut QuestionIndex::default()),
        (
            "Assistant Progress".into(),
            "Synthetic progress note".into()
        )
    );
    let mut output = String::new();
    append_entry(&mut output, &raw, &mut QuestionIndex::default()).unwrap();
    assert_eq!(
        output,
        "\n\n[Assistant Progress] 2026-01-01T00:00:00.000Z\nSynthetic progress note"
    );
}

#[test]
fn question_answers_render_with_their_prompts_and_option_labels() {
    let request = json!({"type":"permission-request","timestamp":AT,"permissionOccurrenceId":"occurrence-1",
        "requestedTool":{"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"item-1","questions":[
            {"id":"mode","prompt":" Which mode? ","options":[
                {"id":"option-0","label":"Fast"},{"id":"option-1","label":"Careful"}],"isSecret":false},
            {"id":"token","prompt":"Access token?","options":[],"isSecret":true}]}});
    let response = json!({"type":"ask-user-question-response","outcome":"answered","answers":[
        {"questionId":"mode","selectedOptionIds":["option-1","option-0","unknown"],"text":"Only\ntests"},
        {"questionId":"token","selectedOptionIds":[],"text":"Answer withheld"},
        {"questionId":"later","selectedOptionIds":[]}]});
    let text = transcript(&[
        request,
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"occurrence-1",
            "allowed":true,"questionResponse":response}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"item-1","isError":false,"content":response}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"occurrence-2",
            "allowed":false,"questionResponse":{"type":"ask-user-question-response","outcome":"skipped"}}),
    ]);
    let answers = "Answers:\n- Which mode?: Careful, Fast, unknown; Only tests\n\
        - Access token?: Answer withheld\n\
        - later: (no answer recorded)";
    assert_eq!(text.matches(answers).count(), 2, "{text}");
    assert!(text.contains(&format!(
        "[Permission Response] {AT}\nPermission granted.\n{answers}"
    )));
    assert!(text.contains(&format!("[Tool Result] {AT}\n{answers}")));
    assert!(text.contains(&format!(
        "[Permission Response] {AT}\nPermission denied.\nQuestions skipped."
    )));
    let (role, body) = rendered(&json!({"type":"permission-resolved","timestamp":AT,
        "permissionOccurrenceId":"untracked","allowed":true,"questionResponse":response}));
    assert_eq!(role, "Permission Response");
    assert!(
        body.contains("- mode: option-1, option-0, unknown; Only tests"),
        "{body}"
    );
}

#[test]
fn renders_script_denial_scope_turn_and_rule_separately() {
    for (cause, reason) in [
        (
            DenialCause::ExecutorLimit,
            "originating executor's allowed scope",
        ),
        (DenialCause::TurnProfile, "turn's Script restrictions"),
        (DenialCause::Rule, "executor Script rule"),
    ] {
        let body = script_result_text(ScriptResultContent {
            kind: ScriptResultContentKind::GarconScriptResult,
            request_view_id: "00000000-0000-4000-8000-000000000001".into(),
            request_ordinal: 1,
            status: ScriptResultStatus::Error,
            return_kind: ScriptReturnKind::Silent,
            effect_count: 0,
            effects: vec![],
            message: None,
            code: Some("DENIED".into()),
            line: None,
            denial_cause: Some(cause),
            executor_id: None,
        });
        assert!(body.contains(reason));
    }
}
