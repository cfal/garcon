use std::fmt::Write;

use garcon_contract::{
    chat_types::{ChatMessage, parse_chat_message},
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
    for message in &snapshot.messages {
        append_entry(&mut output, message)?;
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
) -> Result<(), Box<dyn std::error::Error>> {
    let parsed = parse_chat_message(raw)?;
    let (role, timestamp, body) = if let Some(parsed) = parsed {
        let wire = garcon_js::json::to_value(&parsed)?;
        let (role, body) = format_message(&parsed, &wire);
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

fn format_message(message: &ChatMessage, wire: &Value) -> (String, String) {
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
            if wire["metadata"]["interAgentMessage"].is_object() {
                role.push_str(" \u{2014} Inter-agent message from ");
                role.push_str(
                    wire["metadata"]["interAgentMessage"]["fromRunId"]
                        .as_str()
                        .or_else(|| wire["metadata"]["interAgentMessage"]["fromChatId"].as_str())
                        .unwrap_or("another chat"),
                );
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
            result
                .script_result_content()
                .map_or_else(|| pretty(&wire["content"]), script_result_text),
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
        ChatMessage::PermissionRequest(_) => {
            let (kind, requested) = tool(&wire["requestedTool"]);
            let mut body = trim(&format!(
                "Requested access for {}.\n{requested}",
                kind.to_ascii_lowercase()
            ))
            .to_owned();
            suffix(&mut body, "\nAgent's reason: ", s(wire, "reason"));
            ("Permission Request".into(), body)
        }
        ChatMessage::PermissionResolved(_) => (
            "Permission Response".into(),
            if wire["allowed"] == true {
                "Permission granted."
            } else {
                "Permission denied."
            }
            .into(),
        ),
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
        _ => {
            let (role, text) = tool(wire);
            (role.into(), text)
        }
    }
}

fn tool(wire: &Value) -> (&'static str, String) {
    let get = |key| s(wire, key);
    let mut role = "Tool Call";
    let body = match get("type") {
        "bash-tool-use" => {
            let lines = [get("description"), get("command")]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            fallback(&lines, "Bash command executed.").into()
        }
        "exec-tool-use" => format!("Execute {}\n{}", get("language"), get("code")),
        "garcon-script-tool-use" => {
            role = "Garcon Script";
            "Garcon Script request.\nSource withheld.".into()
        }
        "wait-tool-use" => {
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
        "read-tool-use" => {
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
        "list-tool-use" => format!("List directory\n{}", fallback(get("path"), ".")),
        "edit-tool-use" => {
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
        "write-tool-use" => format!("Write file\n{}", get("filePath")),
        "apply-patch-tool-use" => format!(
            "Apply patch\n{}",
            fallback(get("filePath"), "Patch target unspecified.")
        ),
        "grep-tool-use" | "glob-tool-use" => {
            let verb = if get("type") == "grep-tool-use" {
                "Search text"
            } else {
                "Match files"
            };
            let mut lines = format!("{verb}\nPattern: {}", fallback(get("pattern"), "(missing)"));
            suffix(&mut lines, "\nPath: ", get("path"));
            lines
        }
        "web-search-tool-use" => format!("Search the web\n{}", get("query")),
        "web-fetch-tool-use" => {
            let mut lines = format!("Fetch URL\n{}", get("url"));
            suffix(&mut lines, "\nInstruction: ", get("prompt"));
            lines
        }
        "todo-write-tool-use" | "update-plan-tool-use" => {
            role = "Plan Update";
            let lines = wire["todos"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|todo| format!("- [{}] {}", s(todo, "status"), s(todo, "content")))
                .collect::<Vec<_>>()
                .join("\n");
            fallback(&lines, "No tasks recorded.").into()
        }
        "todo-read-tool-use" => {
            role = "Plan Read";
            "Read the current task list.".into()
        }
        "background-task-tool-use" => {
            let mut lines = format!("Background task: {}", get("action"));
            suffix(&mut lines, "\n", get("taskId"));
            if let Some(input) = wire.get("input") {
                let _ = write!(lines, "\nInput: {}", json::stringify(input));
            }
            lines
        }
        "agent-message-tool-use" => format!("Message to {}\n{}", get("recipient"), get("message")),
        "schedule-tool-use" => parse_tool_schedule_request(&wire["request"])
            .map_or_else(|| pretty(wire), |request| describe_tool_schedule(&request)),
        "task-tool-use" => labeled(
            "Run subtask",
            wire,
            &[
                ("Agent", "subagentType"),
                ("Description", "description"),
                ("Prompt", "prompt"),
            ],
        ),
        "write-stdin-tool-use" => format!("Write to running process\n{}", pretty(&wire["input"])),
        "enter-plan-mode-tool-use" => {
            role = "Plan Mode";
            "Entered plan mode.".into()
        }
        "antigravity-enter-plan-mode-tool-use" => {
            role = "Plan Mode";
            format!("Enter plan mode\n{}", get("reason"))
        }
        "antigravity-exit-plan-mode-tool-use" => {
            role = "Plan Mode";
            format!("Implementation plan\n{}", get("plan"))
        }
        "exit-plan-mode-tool-use" => {
            role = "Plan Mode";
            format!("Exited plan mode\n{}", get("plan"))
        }
        "amp-finder-tool-use" => trim(&format!("Amp finder\n{}", get("query"))).into(),
        "amp-oracle-tool-use" => {
            let mut lines = labeled(
                "Amp oracle",
                wire,
                &[("Task", "task"), ("Context", "context")],
            );
            let files = wire["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            suffix(&mut lines, "\nFiles: ", &files);
            lines
        }
        "amp-librarian-tool-use" => labeled(
            "Amp librarian",
            wire,
            &[("Query", "query"), ("Context", "context")],
        ),
        "amp-skill-tool-use" => trim(&format!("Amp skill\n{}", get("name"))).into(),
        "amp-mermaid-tool-use" => "Amp mermaid diagram tool.".into(),
        "amp-handoff-tool-use" => trim(&format!("Amp handoff\n{}", get("goal"))).into(),
        "amp-look-at-tool-use" => labeled(
            "Amp look-at",
            wire,
            &[("Path", "path"), ("Objective", "objective")],
        ),
        "amp-find-thread-tool-use" => trim(&format!("Amp find thread\n{}", get("query"))).into(),
        "amp-read-thread-tool-use" => labeled(
            "Amp read thread",
            wire,
            &[("Thread", "threadId"), ("Goal", "goal")],
        ),
        "amp-task-list-tool-use" => labeled(
            "Amp task list",
            wire,
            &[
                ("Action", "action"),
                ("Task ID", "taskId"),
                ("Title", "title"),
                ("Status", "status"),
            ],
        ),
        "unknown-tool-use" => format!(
            "Unknown tool: {}\n{}",
            get("rawName"),
            pretty(&wire["input"])
        ),
        _ => pretty(wire),
    };
    (role, body)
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

#[test]
fn shares_inter_agent_senders_with_public_fallbacks() {
    for (from_chat_id, expected) in [
        ("1787974832309199", "1787974832309199"),
        ("", "another chat"),
    ] {
        let raw = serde_json::json!({
            "type": "user-message", "timestamp": "2026-01-01T00:00:00.000Z",
            "content": "Synthetic follow-up",
            "metadata": {"interAgentMessage": {
                "fromChatId": if from_chat_id.is_empty() { serde_json::Value::Null } else { from_chat_id.into() },
                "format": "envelope",
            }},
        });
        let parsed = parse_chat_message(&raw).unwrap().unwrap();
        let wire = json::to_value(&parsed).unwrap();
        let (role, body) = format_message(&parsed, &wire);
        assert_eq!(role, format!("User — Inter-agent message from {expected}"));
        assert_eq!(body, "Synthetic follow-up");
        assert!(!body.contains("<garcon-message"));
    }
}

#[test]
fn shares_an_assistant_progress_update_as_marked_assistant_words() {
    let raw = serde_json::json!({
        "type": "assistant-progress", "timestamp": "2026-01-01T00:00:00.000Z",
        "content": "Synthetic progress note",
    });
    let parsed = parse_chat_message(&raw).unwrap().unwrap();
    let wire = json::to_value(&parsed).unwrap();
    assert_eq!(
        format_message(&parsed, &wire),
        (
            "Assistant Progress".into(),
            "Synthetic progress note".into()
        )
    );
    let mut output = String::new();
    append_entry(&mut output, &raw).unwrap();
    assert_eq!(
        output,
        "\n\n[Assistant Progress] 2026-01-01T00:00:00.000Z\nSynthetic progress note"
    );
}

#[test]
fn renders_script_denial_scope_turn_and_rule_separately() {
    use garcon_contract::script_result::ScriptResultContentKind;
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
            code: Some("DENIED".into()),
            line: None,
            denial_cause: Some(cause),
            executor_id: None,
        });
        assert!(body.contains(reason));
    }
}
