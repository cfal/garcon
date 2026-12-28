use serde_json::{Value, json};

use super::{rendered, row};

pub(super) const INTERNAL_ID: &str = "internal-sentinel-id";
const OPAQUE: &str = "opaque-sentinel-value";

fn tool(kind: &str, fields: Value) -> Value {
    let mut message = row(kind, fields);
    message["toolId"] = json!(if kind == "garcon-script-tool-use" {
        "garcon-script:11111111-1111-4111-8111-111111111111"
    } else {
        INTERNAL_ID
    });
    message
}

fn new_renderings() -> Vec<(Value, &'static str, &'static str)> {
    vec![
        (
            tool("opencode-wait-tool-use", json!({})),
            "Tool Call",
            "Wait for background work",
        ),
        (
            tool("opencode-cancel-tool-use", json!({"ids":[INTERNAL_ID]})),
            "Tool Call",
            "Cancel background work",
        ),
        (
            tool(
                "ask-user-question-tool-use",
                json!({"title":"Release scope","questions":[
                    {"id":"q1","header":"Scope","prompt":"Which release?","options":[
                        {"id":"a","label":"Minor","description":"Patch fixes only"},
                        {"id":"b","label":"Major"}
                    ]},
                    {"id":"q2","prompt":"Ship today?","options":[]}
                ]}),
            ),
            "Question",
            "Release scope\n\nScope: Which release?\n- Minor: Patch fixes only\n- Major\n\nShip today?",
        ),
        (
            tool(
                "codex-subagent-tool-use",
                json!({"action":"spawn_agent","details":{
                    "taskName":"review-docs","target":"reviewer","targets":["reviewer","writer"],
                    "message":"Review the docs","agentType":"reviewer","model":"synthetic-model",
                    "reasoningEffort":"low","serviceTier":"default","forkTurns":"all",
                    "timeoutMs":1500,"pathPrefix":"docs/","items":[{"type":"inputText","text":"Check the examples"}],
                    "agentStates":{"reviewer":{"status":"running"},"writer":{"status":"completed","message":"Done"}},
                    "threadId":INTERNAL_ID,"sourceFingerprint":INTERNAL_ID
                }}),
            ),
            "Subagent",
            "Spawn agent\nTask: review-docs\nTarget: reviewer\nTargets: reviewer, writer\nMessage: Review the docs\nAgent type: reviewer\nModel: synthetic-model\nReasoning: low\nService tier: default\nFork turns: all\nTimeout: 1500 ms\nPath prefix: docs/\n- Check the examples\n- reviewer: running\n- writer: completed \u{2014} Done",
        ),
        (
            tool(
                "codex-subagent-tool-use",
                json!({"action":"list_agents","details":{"agentStates":{"reviewer":{"status":"running"}}}}),
            ),
            "Subagent",
            "List agents\n- reviewer: running",
        ),
        (
            tool(
                "cursor-create-plan-tool-use",
                json!({"plan":"Migrate the parser","name":"Parser migration","overview":"Move off the regex",
                    "todos":[{"id":"t1","content":"Write the parser","status":"in_progress"}],
                    "phases":[{"name":"Cleanup","todos":[{"content":"Delete the regex","status":"pending"}]}],
                    "isProject":true}),
            ),
            "Plan",
            "Create plan\nName: Parser migration\nOverview: Move off the regex\nMigrate the parser\n- [in_progress] Write the parser\nCleanup\n- [pending] Delete the regex",
        ),
        (
            tool(
                "pi-tool-search-tool-use",
                json!({"query":"find tests","limit":5}),
            ),
            "Tool Call",
            "Search tools\nfind tests\nUp to 5 results",
        ),
        (
            tool(
                "claude-tool-search-tool-use",
                json!({"query":"find tests","maxResults":3}),
            ),
            "Tool Call",
            "Search tools\nfind tests\nUp to 3 results",
        ),
        (
            tool(
                "claude-monitor-tool-use",
                json!({"description":"Watch the deploy","timeoutMs":150000,"command":"printf status",
                    "allowedDomains":["example.invalid"],"persistent":true,"webSocketProtocols":["internal"]}),
            ),
            "Tool Call",
            "Monitor\nDescription: Watch the deploy\nCommand: printf status\nTimeout: 150000 ms\nAllowed domains: example.invalid\nPersistent: true",
        ),
        (
            tool(
                "fx-shell-tool-use",
                json!({"action":"interact","sessionId":INTERNAL_ID,"chars":"next","yieldTimeMs":250}),
            ),
            "Tool Call",
            "Write to shell session\nnext\nYield after: 250 ms",
        ),
        (
            tool(
                "fx-shell-tool-use",
                json!({"action":"stop","sessionId":INTERNAL_ID,"force":true}),
            ),
            "Tool Call",
            "Stop shell session\nForce: true",
        ),
        (
            tool(
                "fx-monitor-tool-use",
                json!({"action":"start","command":"printf status","label":"Deploy watch","id":INTERNAL_ID}),
            ),
            "Tool Call",
            "Start monitor\nCommand: printf status\nLabel: Deploy watch",
        ),
        (
            tool("fx-monitor-tool-use", json!({"action":"list"})),
            "Tool Call",
            "List monitors",
        ),
        (
            tool(
                "fx-monitor-tool-use",
                json!({"action":"stop","id":INTERNAL_ID,"label":"Deploy watch"}),
            ),
            "Tool Call",
            "Stop monitor\nLabel: Deploy watch",
        ),
        (
            tool(
                "fx-subagent-tool-use",
                json!({"action":"message","agent":"reviewer","agents":["reviewer","writer"],"message":"Inspect",
                    "instructions":"Stay focused","report":"every_turn","model":"synthetic-model","effort":"low","profile":"review"}),
            ),
            "Subagent",
            "Message subagent\nAgent: reviewer\nAgents: reviewer, writer\nMessage: Inspect\nInstructions: Stay focused\nReport: every_turn\nModel: synthetic-model\nEffort: low\nProfile: review",
        ),
        (
            tool(
                "fx-vision-tool-use",
                json!({"imageIds":[1,2],"paths":["a.png","b.png"],"focus":"Compare layouts"}),
            ),
            "Tool Call",
            "Inspect images\nPaths: a.png, b.png\nFocus: Compare layouts",
        ),
        (
            tool(
                "fx-install-skill-tool-use",
                json!({"source":"example/synthetic@skill","skill":"review"}),
            ),
            "Tool Call",
            "Install skill\nSource: example/synthetic@skill\nSkill: review",
        ),
        (
            tool(
                "external-tool-use",
                json!({"name":"lint","input":{"argument":OPAQUE},"namespace":"fx"}),
            ),
            "External Tool",
            "External tool fx.lint",
        ),
        (
            tool(
                "external-tool-use",
                json!({"name":"lint","input":{"argument":OPAQUE}}),
            ),
            "External Tool",
            "External tool lint",
        ),
        (
            tool(
                "mcp-tool-use",
                json!({"server":"github","tool":"create_issue","input":{"title":OPAQUE}}),
            ),
            "MCP Tool",
            "MCP tool github.create_issue",
        ),
        (
            tool(
                "mcp-tool-use",
                json!({"server":"","tool":"create_issue","input":{"title":OPAQUE}}),
            ),
            "MCP Tool",
            "MCP tool create_issue",
        ),
        (
            tool(
                "request-permissions-tool-use",
                json!({"permissions":{"network":OPAQUE},"reason":"Fetch the status page"}),
            ),
            "Request Permissions",
            "Request permissions\nReason: Fetch the status page",
        ),
    ]
}

pub(super) fn samples() -> Vec<Value> {
    let mut samples = new_renderings()
        .into_iter()
        .map(|(message, _, _)| message)
        .collect::<Vec<_>>();
    samples.extend([
        tool(
            "garcon-script-tool-use",
            json!({"source":{"code":"return 1"},"kind":"ordinary"}),
        ),
        tool("bash-tool-use", json!({"command":"printf synthetic"})),
        tool(
            "exec-tool-use",
            json!({"code":"print(1)","language":"python"}),
        ),
        tool("wait-tool-use", json!({"executionId":"execution"})),
        tool("read-tool-use", json!({"filePath":"/fixture/a.rs"})),
        tool("list-tool-use", json!({"path":"/fixture"})),
        tool(
            "edit-tool-use",
            json!({"filePath":"/fixture/a.rs","oldString":"a","newString":"b"}),
        ),
        tool(
            "write-tool-use",
            json!({"filePath":"/fixture/a.rs","content":"synthetic"}),
        ),
        tool(
            "apply-patch-tool-use",
            json!({"filePath":"/fixture/a.rs","patch":"synthetic"}),
        ),
        tool(
            "grep-tool-use",
            json!({"pattern":"needle","path":"/fixture"}),
        ),
        tool("glob-tool-use", json!({"pattern":"*.rs","path":"/fixture"})),
        tool("web-search-tool-use", json!({"query":"synthetic"})),
        tool(
            "web-fetch-tool-use",
            json!({"url":"https://example.invalid","prompt":"Summarize"}),
        ),
        tool(
            "todo-write-tool-use",
            json!({"todos":[{"content":"Ship","status":"pending"}]}),
        ),
        tool("todo-read-tool-use", json!({})),
        tool(
            "background-task-tool-use",
            json!({"action":"status","taskId":"task"}),
        ),
        tool(
            "agent-message-tool-use",
            json!({"recipient":"reviewer","message":"Inspect"}),
        ),
        tool(
            "task-tool-use",
            json!({"subagentType":"reviewer","description":"Review","prompt":"Inspect"}),
        ),
        tool("write-stdin-tool-use", json!({"input":{"text":"next"}})),
        tool("schedule-tool-use", json!({"request":{"action":"list"}})),
        tool(
            "update-plan-tool-use",
            json!({"todos":[{"step":"Ship","status":"pending"}]}),
        ),
        tool("enter-plan-mode-tool-use", json!({})),
        tool(
            "antigravity-enter-plan-mode-tool-use",
            json!({"reason":"Design"}),
        ),
        tool(
            "antigravity-exit-plan-mode-tool-use",
            json!({"plan":"Implement"}),
        ),
        tool("exit-plan-mode-tool-use", json!({"plan":"Implement"})),
        tool("amp-finder-tool-use", json!({"query":"parser"})),
        tool("amp-oracle-tool-use", json!({"task":"Review"})),
        tool("amp-librarian-tool-use", json!({"query":"parser"})),
        tool("amp-skill-tool-use", json!({"name":"review"})),
        tool("amp-mermaid-tool-use", json!({})),
        tool("amp-handoff-tool-use", json!({"goal":"Review"})),
        tool(
            "amp-look-at-tool-use",
            json!({"path":"/fixture","objective":"Review"}),
        ),
        tool("amp-find-thread-tool-use", json!({"query":"parser"})),
        tool("amp-read-thread-tool-use", json!({"goal":"Review"})),
        tool("amp-task-list-tool-use", json!({"action":"list"})),
        tool(
            "unknown-tool-use",
            json!({"rawName":"synthetic","input":{"argument":OPAQUE}}),
        ),
        row(
            "cursor-ask-question-tool-use",
            json!({"toolId":INTERNAL_ID,"questions":[]}),
        ),
    ]);
    samples
}

#[test]
fn renders_every_previously_raw_tool_type_as_text() {
    for (message, role, body) in new_renderings() {
        assert_eq!(
            rendered(&message),
            (role.to_owned(), body.to_owned()),
            "{}",
            message["type"]
        );
        assert!(!body.contains(OPAQUE), "{}", message["type"]);
        assert!(!body.contains(INTERNAL_ID), "{}", message["type"]);
    }
}

#[test]
fn renders_fx_subagent_actions() {
    for (action, expected) in [
        ("wait", "Wait for subagent"),
        ("status", "Check subagent status"),
        ("stop", "Stop subagent"),
        ("close", "Close subagent"),
        ("approve", "Approve subagent"),
        ("deny", "Deny subagent"),
    ] {
        assert_eq!(
            rendered(&tool("fx-subagent-tool-use", json!({"action":action}))),
            ("Subagent".into(), expected.into())
        );
    }
}
