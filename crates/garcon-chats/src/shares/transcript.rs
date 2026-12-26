use std::fmt::Write;

#[cfg(test)]
mod tests;

pub(super) use super::redaction::QuestionIndex;
use garcon_contract::{
    ask_user_question_response::{
        AskUserQuestionDecisionResponse, normalize_ask_user_question_decision_response,
    },
    chat_message_coercion::AskUserQuestionPrompt,
    chat_types::{
        AgentSwitchMessage, ChatMessage, CodexSubagentAction, CodexSubagentDetails,
        CodexSubagentStatus, FxMonitorAction, FxShellAction, FxSubagentAction, ToolUseChatMessage,
        parse_chat_message,
    },
    script_permissions::DenialCause,
    script_result::{ScriptResultContent, ScriptResultStatus, ScriptReturnKind, ScriptUpdateKind},
    share_types::SharedChatSnapshot,
    tool_schedule::{describe_tool_schedule, parse_tool_schedule_request},
};
use garcon_js::{json, trim};
use serde_json::Value;

pub fn render_shared_chat_text(
    snapshot: &SharedChatSnapshot,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut output = metadata(
        &snapshot.title,
        &snapshot.agent_id,
        &snapshot.model,
        &snapshot.shared_at,
    );
    let mut questions = QuestionIndex::default();
    for message in &snapshot.messages {
        append_entry(&mut output, message, &mut questions)?;
    }
    Ok(output)
}

pub(super) fn metadata(title: &str, agent: &str, model: &str, at: &str) -> String {
    format!(
        "Title: {}\nAgent: {}\nModel: {}\nShared At: {at}\n\nTranscript",
        fallback(title, "Untitled Chat"),
        fallback(agent, "Unknown"),
        fallback(model, "Unknown")
    )
}

pub(super) fn append_entry(
    output: &mut String,
    raw: &Value,
    questions: &mut QuestionIndex,
) -> Result<(), Box<dyn std::error::Error>> {
    let parsed = parse_chat_message(raw)?;
    let (role, timestamp, body) = if let Some(parsed) = parsed {
        let wire = garcon_js::json::to_value(&parsed)?;
        let (role, body) = format_message(&parsed, &wire, questions);
        (role, s(&wire, "timestamp").to_owned(), body)
    } else if let Some(entry) = raw_script_summary(raw) {
        entry
    } else {
        ("Unknown Message".into(), String::new(), pretty(raw))
    };
    let _ = write!(output, "\n\n[{role}]");
    if !timestamp.is_empty() {
        let _ = write!(output, " {timestamp}");
    }
    let _ = write!(output, "\n{}", fallback(&body, "(empty)"));
    Ok(())
}

fn s<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}
fn fallback<'a>(value: &'a str, other: &'a str) -> &'a str {
    if value.is_empty() { other } else { value }
}

fn pretty(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        value => json::stringify_pretty(value),
    }
}

fn title(style: &str) -> String {
    let mut name = style.to_owned();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    name
}

fn suffix(out: &mut String, prefix: &str, text: &str) {
    if !text.is_empty() {
        let _ = write!(out, "{prefix}{text}");
    }
}

fn format_message(
    message: &ChatMessage,
    wire: &Value,
    questions: &mut QuestionIndex,
) -> (String, String) {
    questions.remember(wire);
    let text = || s(wire, "content").to_owned();
    let role = |name: &str| (name.to_owned(), text());
    match message {
        ChatMessage::User(_) => {
            let p = &wire["presentation"];
            let mut role = "User".to_owned();
            if p.is_object() {
                role.push_str(" (CLI");
                suffix(&mut role, " ", &title(s(p, "style")));
                role.push(')');
                suffix(&mut role, " \u{2014} ", s(p, "title"));
            }
            let mut body = text();
            if wire["metadata"]["contentMode"] != "literal" {
                if let Some(images) = wire["images"]
                    .as_array()
                    .filter(|images| !images.is_empty())
                {
                    body.push_str("\n\nAttached images:");
                    for (index, image) in images.iter().enumerate() {
                        let default = format!("image-{}", index + 1);
                        let _ = write!(body, "\n- {}", fallback(s(image, "name"), &default));
                    }
                }
                body = trim(&body).to_owned();
            }
            (role, body)
        }
        ChatMessage::Assistant(_) => role("Assistant"),
        ChatMessage::AssistantProgress(_) => role("Assistant Progress"),
        ChatMessage::CommandOutput(_) => role(s(wire, "channel")),
        ChatMessage::CommandResult(_) => role("Command result"),
        ChatMessage::Thinking(_) => role("Assistant Thinking"),
        ChatMessage::ToolResult(result) => (
            (if wire["isError"] == true {
                "Tool Result Error"
            } else {
                "Tool Result"
            })
            .into(),
            result.script_result_content().map_or_else(
                || {
                    normalize_ask_user_question_decision_response(result.content.as_value())
                        .map_or_else(
                            || pretty(&wire["content"]),
                            |response| answers_text(&response, questions.for_tool(&result.tool_id)),
                        )
                },
                script_result_text,
            ),
        ),
        ChatMessage::CliRow(_) => {
            let mut label = format!("CLI {}", title(s(&wire["presentation"], "style")));
            suffix(&mut label, " \u{2014} ", s(wire, "title"));
            (label, text())
        }
        ChatMessage::Error(_) => role("Error"),
        ChatMessage::Notice(_) => {
            let mut label = "Notice".to_owned();
            suffix(&mut label, " \u{2014} ", s(wire, "title"));
            let detail = &wire["detail"];
            let mut body = text();
            if let Some(preambles) = detail["preambles"].as_array() {
                let titles = preambles
                    .iter()
                    .map(|p| s(p, "title"))
                    .collect::<Vec<_>>()
                    .join("; ");
                match s(detail, "type") {
                    "preamble-application" => body = format!("Preambles applied: {titles}"),
                    "preamble-selection-changed" => {
                        body = format!(
                            "Preambles updated: {}",
                            if preambles.is_empty() {
                                "None applicable"
                            } else {
                                &titles
                            }
                        )
                    }
                    _ => (),
                }
            }
            (label, body)
        }
        ChatMessage::PermissionRequest(request) => {
            let (kind, requested) = tool(&request.requested_tool, &wire["requestedTool"]);
            let mut body = trim(&format!(
                "Requested access for {}.\n{requested}",
                kind.to_ascii_lowercase()
            ))
            .to_owned();
            suffix(&mut body, "\nAgent's reason: ", s(wire, "reason"));
            ("Permission Request".into(), body)
        }
        ChatMessage::PermissionResolved(resolved) => {
            let mut body = if wire["allowed"] == true {
                "Permission granted.".to_owned()
            } else {
                "Permission denied.".to_owned()
            };
            if let Some(response) = &resolved.question_response {
                suffix(
                    &mut body,
                    "\n",
                    &answers_text(
                        response,
                        questions.for_occurrence(&resolved.permission_occurrence_id),
                    ),
                );
            }
            ("Permission Response".into(), body)
        }
        ChatMessage::PermissionCancelled(_) => {
            let reason = &wire["reason"];
            let suffix = if reason.is_null()
                || reason == ""
                || reason == false
                || json::as_number(reason) == Some(0.0)
            {
                ".".into()
            } else {
                format!(
                    ": {}",
                    garcon_base::errors::js_string(garcon_base::errors::ErrorInput::Json(reason))
                )
            };
            (
                "Permission Response".into(),
                format!("Permission request cancelled{suffix}"),
            )
        }
        ChatMessage::GarconScriptUpdate(update) => {
            let mut body = match update.kind {
                ScriptUpdateKind::Child => "Child update".to_owned(),
                ScriptUpdateKind::Watch => "Watch update".to_owned(),
            };
            let _ = write!(body, "\n{}", script_status_label(update.status, None));
            if let Some(code) = &update.code {
                let _ = write!(body, "\nCode {code}");
            }
            let _ = write!(body, "\nCount {}", update.count);
            ("Script Update".into(), body)
        }
        ChatMessage::ToolUse(message) => {
            let (role, text) = tool(message, wire);
            (role.into(), text)
        }
        ChatMessage::PermissionExpired(_) => (
            "Permission Response".into(),
            "Permission request expired before a decision was made.".into(),
        ),
        ChatMessage::Compaction(_) => ("Compaction".into(), compaction_text(wire)),
        ChatMessage::AgentSwitch(switch) => ("Agent Switch".into(), agent_switch_text(switch)),
    }
}

fn answers_text(
    response: &AskUserQuestionDecisionResponse,
    questions: &[AskUserQuestionPrompt],
) -> String {
    match response {
        AskUserQuestionDecisionResponse::Skipped { reason } => reason.as_deref().map_or_else(
            || "Questions skipped.".into(),
            |reason| format!("Questions skipped: {reason}"),
        ),
        AskUserQuestionDecisionResponse::Answered { answers } => {
            let lines: Vec<_> = answers
                .iter()
                .map(|answer| {
                    let question = questions
                        .iter()
                        .find(|question| question.id == answer.question_id);
                    let name = question.map_or(answer.question_id.as_str(), |question| {
                        fallback(trim(&question.prompt), &answer.question_id)
                    });
                    let labels: Vec<_> = answer
                        .selected_option_ids
                        .iter()
                        .map(|id| {
                            question
                                .and_then(|question| {
                                    question.options.iter().find(|option| &option.id == id)
                                })
                                .map_or_else(|| id.clone(), |option| option.label.clone())
                        })
                        .collect();
                    let mut value = labels.join(", ");
                    if let Some(text) = answer.text.as_deref().filter(|text| !text.is_empty()) {
                        if !value.is_empty() {
                            value.push_str("; ");
                        }
                        value.push_str(&single_line(text));
                    }
                    format!("- {name}: {}", fallback(&value, "(no answer recorded)"))
                })
                .collect();
            format!("Answers:\n{}", lines.join("\n"))
        }
    }
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn compaction_text(wire: &Value) -> String {
    let mut body = format!("Context compacted ({})", s(wire, "trigger"));
    match (wire.get("preTokens"), wire.get("postTokens")) {
        (Some(before), Some(after)) => {
            let _ = write!(
                body,
                "\n{} \u{2192} {} tokens",
                json::stringify(before),
                json::stringify(after)
            );
        }
        (Some(before), None) => {
            let _ = write!(
                body,
                "\nBefore compaction: {} tokens",
                json::stringify(before)
            );
        }
        (None, Some(after)) => {
            let _ = write!(
                body,
                "\nAfter compaction: {} tokens",
                json::stringify(after)
            );
        }
        (None, None) => (),
    }
    suffix(&mut body, "\n", s(wire, "summary"));
    body
}

fn agent_switch_text(switch: &AgentSwitchMessage) -> String {
    let from_agent = fallback(&switch.from_agent_id, "unknown agent");
    let to_agent = fallback(&switch.to_agent_id, "unknown agent");
    if from_agent == to_agent {
        if let (Some(from), Some(to)) = (&switch.from_model, &switch.to_model)
            && !from.is_empty()
            && !to.is_empty()
            && from != to
        {
            return format!("Switched model from {from} to {to}");
        }
        return format!("Switched to a new {from_agent} session");
    }
    let from = agent_model_label(from_agent, switch.from_model.as_deref());
    let to = agent_model_label(to_agent, switch.to_model.as_deref());
    format!("Switched agent from {from} to {to}")
}

fn agent_model_label(agent: &str, model: Option<&str>) -> String {
    model
        .filter(|model| !model.is_empty())
        .map_or_else(|| agent.to_owned(), |model| format!("{agent} ({model})"))
}

fn tool(message: &ToolUseChatMessage, wire: &Value) -> (&'static str, String) {
    let get = |key| s(wire, key);
    let mut role = "Tool Call";
    let body = match message {
        ToolUseChatMessage::GarconScript { .. } => {
            role = "Garcon Script";
            "Garcon Script request.\nSource withheld.".into()
        }
        ToolUseChatMessage::Bash { .. } => {
            let lines = [get("description"), get("command")]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            fallback(&lines, "Bash command executed.").into()
        }
        ToolUseChatMessage::Exec { .. } => {
            format!("Execute {}\n{}", get("language"), get("code"))
        }
        ToolUseChatMessage::OpenCodeWait { .. } => "Wait for background work".into(),
        ToolUseChatMessage::OpenCodeCancel { .. } => "Cancel background work".into(),
        ToolUseChatMessage::Wait { .. } => {
            let mut lines = format!("Wait for execution {}", get("executionId"));
            if let Some(n) = wire.get("yieldTimeMs") {
                let _ = write!(lines, "\nYield after: {} ms", json::stringify(n));
            }
            if let Some(n) = wire.get("maxTokens") {
                let _ = write!(lines, "\nOutput budget: {} tokens", json::stringify(n));
            }
            if wire["terminate"] == true {
                lines.push_str("\nTerminate: true");
            }
            lines
        }
        ToolUseChatMessage::Read { .. } => {
            let mut lines = format!("Read {}", get("filePath"));
            let offset = json::as_number(&wire["offset"]).map(|x| x.trunc().max(1.0));
            let limit = json::as_number(&wire["limit"])
                .filter(|&x| x > 0.0)
                .map(|x| x.trunc().max(1.0));
            let end = json::as_number(&wire["endLine"]);
            let number = garcon_js::number_to_string;
            match (offset, limit, end) {
                (Some(start), Some(limit), _) => {
                    let _ = write!(
                        lines,
                        "\nLines {}-{}",
                        number(start),
                        number(start + limit - 1.0)
                    );
                }
                (Some(start), None, Some(end)) => {
                    let _ = write!(
                        lines,
                        "\nLines {}-{}",
                        number(start),
                        number(start.max(end.trunc()))
                    );
                }
                (Some(start), None, None) => {
                    let _ = write!(lines, "\nFrom line {}", number(start));
                }
                (None, Some(limit), _) => {
                    let _ = write!(lines, "\nUp to {} lines", number(limit));
                }
                _ => (),
            }
            lines
        }
        ToolUseChatMessage::List { .. } => {
            format!("List directory\n{}", fallback(get("path"), "."))
        }
        ToolUseChatMessage::Edit { .. } => {
            let mut lines = format!("Edit {}", fallback(get("filePath"), "file"));
            if !get("oldString").is_empty() || !get("newString").is_empty() {
                lines.push_str("\nRequested inline change.");
            }
            for change in wire["changes"].as_array().into_iter().flatten() {
                let line = format!(
                    "- {} {}",
                    fallback(s(change, "kind"), "change"),
                    s(change, "path")
                );
                let _ = write!(lines, "\n{}", trim(&line));
            }
            lines
        }
        ToolUseChatMessage::Write { .. } => format!("Write file\n{}", get("filePath")),
        ToolUseChatMessage::ApplyPatch { .. } => format!(
            "Apply patch\n{}",
            fallback(get("filePath"), "Patch target unspecified.")
        ),
        ToolUseChatMessage::Grep { .. } => file_match_text(wire, "Search text"),
        ToolUseChatMessage::Glob { .. } => file_match_text(wire, "Match files"),
        ToolUseChatMessage::WebSearch { .. } => format!("Search the web\n{}", get("query")),
        ToolUseChatMessage::WebFetch { .. } => {
            let mut lines = format!("Fetch URL\n{}", get("url"));
            suffix(&mut lines, "\nInstruction: ", get("prompt"));
            lines
        }
        ToolUseChatMessage::TodoWrite { .. } | ToolUseChatMessage::UpdatePlan { .. } => {
            role = "Plan Update";
            plan_update_text(wire)
        }
        ToolUseChatMessage::TodoRead { .. } => {
            role = "Plan Read";
            "Read the current task list.".into()
        }
        ToolUseChatMessage::BackgroundTask { .. } => {
            let mut lines = format!("Background task: {}", get("action"));
            suffix(&mut lines, "\n", get("taskId"));
            if let Some(input) = wire.get("input") {
                let _ = write!(lines, "\nInput: {}", json::stringify(input));
            }
            lines
        }
        ToolUseChatMessage::AgentMessage { .. } => {
            format!("Message to {}\n{}", get("recipient"), get("message"))
        }
        ToolUseChatMessage::Task { .. } => labeled(
            "Run subtask",
            wire,
            &[
                ("Agent", "subagentType"),
                ("Description", "description"),
                ("Prompt", "prompt"),
            ],
        ),
        ToolUseChatMessage::CodexSubagent {
            action, details, ..
        } => {
            role = "Subagent";
            codex_subagent_text(*action, details)
        }
        ToolUseChatMessage::WriteStdin { .. } => {
            format!("Write to running process\n{}", pretty(&wire["input"]))
        }
        ToolUseChatMessage::Schedule { .. } => parse_tool_schedule_request(&wire["request"])
            .map_or_else(|| pretty(wire), |request| describe_tool_schedule(&request)),
        ToolUseChatMessage::EnterPlanMode { .. } => {
            role = "Plan Mode";
            "Entered plan mode.".into()
        }
        ToolUseChatMessage::AntigravityEnterPlanMode { .. } => {
            role = "Plan Mode";
            format!("Enter plan mode\n{}", get("reason"))
        }
        ToolUseChatMessage::AntigravityExitPlanMode { .. } => {
            role = "Plan Mode";
            format!("Implementation plan\n{}", get("plan"))
        }
        ToolUseChatMessage::ExitPlanMode { .. } => {
            role = "Plan Mode";
            format!("Exited plan mode\n{}", get("plan"))
        }
        ToolUseChatMessage::AskUserQuestion { .. } => {
            role = "Question";
            ask_user_question_text(wire)
        }
        ToolUseChatMessage::CursorCreatePlan { .. } => {
            role = "Plan";
            cursor_create_plan_text(wire)
        }
        ToolUseChatMessage::AmpFinder { .. } => {
            trim(&format!("Amp finder\n{}", get("query"))).into()
        }
        ToolUseChatMessage::AmpOracle { .. } => {
            let mut lines = labeled(
                "Amp oracle",
                wire,
                &[("Task", "task"), ("Context", "context")],
            );
            let files = joined(wire, "files");
            suffix(&mut lines, "\nFiles: ", &files);
            lines
        }
        ToolUseChatMessage::AmpLibrarian { .. } => labeled(
            "Amp librarian",
            wire,
            &[("Query", "query"), ("Context", "context")],
        ),
        ToolUseChatMessage::AmpSkill { .. } => trim(&format!("Amp skill\n{}", get("name"))).into(),
        ToolUseChatMessage::AmpMermaid { .. } => "Amp mermaid diagram tool.".into(),
        ToolUseChatMessage::AmpHandoff { .. } => {
            trim(&format!("Amp handoff\n{}", get("goal"))).into()
        }
        ToolUseChatMessage::AmpLookAt { .. } => labeled(
            "Amp look-at",
            wire,
            &[("Path", "path"), ("Objective", "objective")],
        ),
        ToolUseChatMessage::AmpFindThread { .. } => {
            trim(&format!("Amp find thread\n{}", get("query"))).into()
        }
        ToolUseChatMessage::AmpReadThread { .. } => labeled(
            "Amp read thread",
            wire,
            &[("Thread", "threadId"), ("Goal", "goal")],
        ),
        ToolUseChatMessage::AmpTaskList { .. } => labeled(
            "Amp task list",
            wire,
            &[
                ("Action", "action"),
                ("Task ID", "taskId"),
                ("Title", "title"),
                ("Status", "status"),
            ],
        ),
        ToolUseChatMessage::PiToolSearch { .. } => tool_search_text(wire, "limit"),
        ToolUseChatMessage::ClaudeToolSearch { .. } => tool_search_text(wire, "maxResults"),
        ToolUseChatMessage::ClaudeMonitor { .. } => claude_monitor_text(wire),
        ToolUseChatMessage::FxShell { action, .. } => fx_shell_text(*action, wire),
        ToolUseChatMessage::FxMonitor { action, .. } => fx_monitor_text(*action, wire),
        ToolUseChatMessage::FxSubagent { action, .. } => {
            role = "Subagent";
            fx_subagent_text(*action, wire)
        }
        ToolUseChatMessage::FxVision { .. } => {
            let mut lines = "Inspect images".to_owned();
            suffix(&mut lines, "\nPaths: ", &joined(wire, "paths"));
            suffix(&mut lines, "\nFocus: ", get("focus"));
            lines
        }
        ToolUseChatMessage::FxInstallSkill { .. } => labeled(
            "Install skill",
            wire,
            &[("Source", "source"), ("Skill", "skill")],
        ),
        ToolUseChatMessage::External { .. } => {
            role = "External Tool";
            trim(&format!(
                "External tool {}",
                qualified_tool_name(get("namespace"), get("name"))
            ))
            .into()
        }
        ToolUseChatMessage::Mcp { .. } => {
            role = "MCP Tool";
            mcp_tool_text(get("server"), get("tool"))
        }
        ToolUseChatMessage::RequestPermissions { .. } => {
            role = "Request Permissions";
            labeled("Request permissions", wire, &[("Reason", "reason")])
        }
        ToolUseChatMessage::Unknown { .. } => {
            if let Some(name) = get("rawName").strip_prefix("mcp__") {
                role = "MCP Tool";
                let (server, tool) = name.split_once("__").unwrap_or(("", name));
                mcp_tool_text(server, tool)
            } else {
                format!(
                    "Unknown tool: {}\n{}",
                    get("rawName"),
                    pretty(&wire["input"])
                )
            }
        }
    };
    (role, body)
}

fn qualified_tool_name(namespace: &str, name: &str) -> String {
    [namespace, name]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

fn mcp_tool_text(server: &str, tool: &str) -> String {
    trim(&format!("MCP tool {}", qualified_tool_name(server, tool))).into()
}

fn plan_update_text(wire: &Value) -> String {
    let lines = wire["todos"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|todo| format!("- [{}] {}", s(todo, "status"), s(todo, "content")))
        .collect::<Vec<_>>()
        .join("\n");
    fallback(&lines, "No tasks recorded.").into()
}

fn file_match_text(wire: &Value, verb: &str) -> String {
    let get = |key| s(wire, key);
    let mut lines = format!("{verb}\nPattern: {}", fallback(get("pattern"), "(missing)"));
    suffix(&mut lines, "\nPath: ", get("path"));
    lines
}

fn joined(wire: &Value, key: &str) -> String {
    wire[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn optional_field(output: &mut String, label: &str, value: Option<&str>) {
    if let Some(value) = value.filter(|value| !value.is_empty()) {
        let _ = write!(output, "\n{label}: {value}");
    }
}

fn ask_user_question_text(wire: &Value) -> String {
    let mut blocks = Vec::new();
    let title = s(wire, "title");
    if !title.is_empty() {
        blocks.push(title.to_owned());
    }
    for question in wire["questions"].as_array().into_iter().flatten() {
        let header = s(question, "header");
        let prompt = s(question, "prompt");
        let heading = if header.is_empty() {
            prompt.to_owned()
        } else if prompt.is_empty() {
            header.to_owned()
        } else {
            format!("{header}: {prompt}")
        };
        let mut lines = Vec::new();
        if !heading.is_empty() {
            lines.push(heading);
        }
        for option in question["options"].as_array().into_iter().flatten() {
            let label = s(option, "label");
            if label.is_empty() {
                continue;
            }
            let description = s(option, "description");
            if description.is_empty() {
                lines.push(format!("- {label}"));
            } else {
                lines.push(format!("- {label}: {description}"));
            }
        }
        if !lines.is_empty() {
            blocks.push(lines.join("\n"));
        }
    }
    fallback(&blocks.join("\n\n"), "No questions recorded.").into()
}

fn cursor_create_plan_text(wire: &Value) -> String {
    let mut lines = labeled(
        "Create plan",
        wire,
        &[("Name", "name"), ("Overview", "overview")],
    );
    suffix(&mut lines, "\n", s(wire, "plan"));
    for todo in wire["todos"].as_array().into_iter().flatten() {
        let _ = write!(lines, "\n- [{}] {}", s(todo, "status"), s(todo, "content"));
    }
    for phase in wire["phases"].as_array().into_iter().flatten() {
        suffix(&mut lines, "\n", s(phase, "name"));
        for todo in phase["todos"].as_array().into_iter().flatten() {
            let _ = write!(lines, "\n- [{}] {}", s(todo, "status"), s(todo, "content"));
        }
    }
    lines
}

fn codex_subagent_text(action: CodexSubagentAction, details: &CodexSubagentDetails) -> String {
    let mut lines = codex_subagent_action_label(action).to_owned();
    optional_field(&mut lines, "Task", details.task_name.as_deref());
    optional_field(&mut lines, "Target", details.target.as_deref());
    if let Some(targets) = &details.targets {
        let targets = targets
            .iter()
            .filter(|target| !target.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        suffix(&mut lines, "\nTargets: ", &targets);
    }
    optional_field(&mut lines, "Message", details.message.as_deref());
    optional_field(&mut lines, "Agent type", details.agent_type.as_deref());
    optional_field(&mut lines, "Model", details.model.as_deref());
    optional_field(&mut lines, "Reasoning", details.reasoning_effort.as_deref());
    optional_field(&mut lines, "Service tier", details.service_tier.as_deref());
    optional_field(&mut lines, "Fork turns", details.fork_turns.as_deref());
    if let Some(timeout) = details.timeout_ms {
        let _ = write!(lines, "\nTimeout: {} ms", timeout.to_js_string());
    }
    optional_field(&mut lines, "Path prefix", details.path_prefix.as_deref());
    for item in details.items.iter().flatten() {
        let text = item
            .text
            .as_deref()
            .or(item.path.as_deref())
            .or(item.name.as_deref())
            .or(item.input_type.as_deref())
            .filter(|text| !text.is_empty());
        if let Some(text) = text {
            let _ = write!(lines, "\n- {text}");
        }
    }
    for (target, state) in details.agent_states.iter().flatten() {
        let _ = write!(
            lines,
            "\n- {}: {}",
            fallback(target, "Agent"),
            codex_subagent_status_text(state.status)
        );
        if let Some(message) = state
            .message
            .as_deref()
            .filter(|message| !message.is_empty())
        {
            let _ = write!(lines, " \u{2014} {message}");
        }
    }
    lines
}

fn codex_subagent_action_label(action: CodexSubagentAction) -> &'static str {
    match action {
        CodexSubagentAction::SpawnAgent => "Spawn agent",
        CodexSubagentAction::SendInput | CodexSubagentAction::SendMessage => "Send message",
        CodexSubagentAction::FollowupTask => "Follow-up task",
        CodexSubagentAction::WaitAgent => "Wait for agent",
        CodexSubagentAction::InterruptAgent => "Interrupt agent",
        CodexSubagentAction::ListAgents => "List agents",
        CodexSubagentAction::CloseAgent => "Close agent",
        CodexSubagentAction::ResumeAgent => "Resume agent",
        CodexSubagentAction::AgentStatus => "Agent status",
    }
}

fn codex_subagent_status_text(status: CodexSubagentStatus) -> &'static str {
    match status {
        CodexSubagentStatus::PendingInit => "pendingInit",
        CodexSubagentStatus::Running => "running",
        CodexSubagentStatus::Interrupted => "interrupted",
        CodexSubagentStatus::Completed => "completed",
        CodexSubagentStatus::Errored => "errored",
        CodexSubagentStatus::Shutdown => "shutdown",
        CodexSubagentStatus::NotFound => "notFound",
    }
}

fn tool_search_text(wire: &Value, limit_key: &str) -> String {
    let mut lines = "Search tools".to_owned();
    suffix(&mut lines, "\n", s(wire, "query"));
    if let Some(limit) = wire.get(limit_key) {
        let _ = write!(lines, "\nUp to {} results", json::stringify(limit));
    }
    lines
}

fn claude_monitor_text(wire: &Value) -> String {
    let mut lines = labeled(
        "Monitor",
        wire,
        &[
            ("Description", "description"),
            ("Command", "command"),
            ("URL", "webSocketUrl"),
        ],
    );
    if let Some(timeout) = wire.get("timeoutMs") {
        let _ = write!(lines, "\nTimeout: {} ms", json::stringify(timeout));
    }
    suffix(
        &mut lines,
        "\nAllowed domains: ",
        &joined(wire, "allowedDomains"),
    );
    if wire["persistent"] == true {
        lines.push_str("\nPersistent: true");
    }
    lines
}

fn fx_shell_text(action: FxShellAction, wire: &Value) -> String {
    match action {
        FxShellAction::Interact => {
            let mut lines = "Write to shell session".to_owned();
            suffix(&mut lines, "\n", s(wire, "chars"));
            if let Some(yield_time) = wire.get("yieldTimeMs") {
                let _ = write!(lines, "\nYield after: {} ms", json::stringify(yield_time));
            }
            lines
        }
        FxShellAction::Stop => {
            let mut lines = "Stop shell session".to_owned();
            if wire["force"] == true {
                lines.push_str("\nForce: true");
            }
            lines
        }
    }
}

fn fx_monitor_text(action: FxMonitorAction, wire: &Value) -> String {
    match action {
        FxMonitorAction::Start => labeled(
            "Start monitor",
            wire,
            &[("Command", "command"), ("Label", "label")],
        ),
        FxMonitorAction::List => "List monitors".into(),
        FxMonitorAction::Stop => labeled("Stop monitor", wire, &[("Label", "label")]),
    }
}

fn fx_subagent_text(action: FxSubagentAction, wire: &Value) -> String {
    let action = match action {
        FxSubagentAction::Message => "Message subagent",
        FxSubagentAction::Wait => "Wait for subagent",
        FxSubagentAction::Status => "Check subagent status",
        FxSubagentAction::Stop => "Stop subagent",
        FxSubagentAction::Close => "Close subagent",
        FxSubagentAction::Approve => "Approve subagent",
        FxSubagentAction::Deny => "Deny subagent",
    };
    let mut lines = action.to_owned();
    optional_field(&mut lines, "Agent", Some(s(wire, "agent")));
    suffix(&mut lines, "\nAgents: ", &joined(wire, "agents"));
    optional_field(&mut lines, "Message", Some(s(wire, "message")));
    optional_field(&mut lines, "Instructions", Some(s(wire, "instructions")));
    optional_field(&mut lines, "Report", Some(s(wire, "report")));
    optional_field(&mut lines, "Model", Some(s(wire, "model")));
    optional_field(&mut lines, "Effort", Some(s(wire, "effort")));
    optional_field(&mut lines, "Profile", Some(s(wire, "profile")));
    lines
}

fn script_result_text(result: ScriptResultContent) -> String {
    let mut body = "Garcon Script result".to_owned();
    let _ = write!(
        body,
        "\n{}",
        script_status_label(result.status, Some(result.return_kind))
    );
    if let Some(code) = &result.code {
        let _ = write!(body, "\nCode {code}");
    }
    if let Some(line) = result.line {
        let _ = write!(body, "\nLine {line}");
    }
    if let Some(cause) = result.denial_cause {
        let _ = write!(body, "\n{}", denial_cause_text(cause));
    }
    let _ = write!(body, "\nRecorded effects {}", result.effect_count);
    body
}

fn script_status_label(
    status: ScriptResultStatus,
    return_kind: Option<ScriptReturnKind>,
) -> &'static str {
    match status {
        ScriptResultStatus::Error => "Script failed",
        ScriptResultStatus::Unknown => "Script outcome unknown",
        ScriptResultStatus::Ok => match return_kind {
            Some(ScriptReturnKind::Value) => "Value returned",
            Some(ScriptReturnKind::Silent) => "Ran silently",
            Some(ScriptReturnKind::NoValue) => "Returned none",
            Some(ScriptReturnKind::Historical) | None => "Completed",
        },
    }
}

fn denial_cause_text(cause: DenialCause) -> &'static str {
    match cause {
        DenialCause::ExecutorLimit => {
            "This operation is outside the originating executor's allowed scope."
        }
        DenialCause::TurnProfile => "This turn's Script restrictions do not permit this operation.",
        DenialCause::Rule => "An executor Script rule denied this operation.",
    }
}

fn raw_script_summary(raw: &Value) -> Option<(String, String, String)> {
    let timestamp = s(raw, "timestamp").to_owned();
    match s(raw, "type") {
        "garcon-script-tool-use" => Some((
            "Garcon Script".into(),
            timestamp,
            "Garcon Script request.\nSource withheld.".into(),
        )),
        "garcon-script-update" => Some((
            "Script Update".into(),
            timestamp,
            "Script update recorded.".into(),
        )),
        "tool-result" if raw["content"]["type"].as_str() == Some("garcon-script-result") => Some((
            if raw["isError"] == true {
                "Tool Result Error".into()
            } else {
                "Tool Result".into()
            },
            timestamp,
            "Garcon Script result".into(),
        )),
        "permission-request"
            if raw["requestedTool"]["type"].as_str() == Some("garcon-script-tool-use") =>
        {
            Some((
                "Permission Request".into(),
                timestamp,
                "Requested access for garcon script.\nSource withheld.".into(),
            ))
        }
        _ => None,
    }
}

fn labeled(title: &str, message: &Value, labels: &[(&str, &str)]) -> String {
    let mut lines = title.to_owned();
    for (label, key) in labels {
        let value = s(message, key);
        if !value.is_empty() {
            let _ = write!(lines, "\n{label}: {value}");
        }
    }
    lines
}
