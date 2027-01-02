mod extraction;
mod values;

use std::borrow::Cow;

use garcon_contract::{
    chat_search::ChatSearchSnippetRole as Role,
    chat_types::{
        ChatMessage, CommandOutputChannel, ToolUseChatMessage, is_reserved_script_evidence,
    },
    command_output::is_clean_command_success,
};
use garcon_js::Number;
use serde::Serialize;

use crate::rows::{SEARCH_TIMESTAMP_MAX_BYTES, SearchMessageRowInput};

use self::{
    extraction::{ExtractionBudget, MAX_RECURSIVE_NODES, collapse_whitespace},
    values::{ask_question, cursor_phase, cursor_todo, schedule_request, subagent_details},
};

const MAX_BODY_CHARS: usize = 64_000;
const MAX_TOOL_INPUT_CHARS: usize = 16_000;
const MAX_TOOL_RESULT_CHARS: usize = 2_512;

pub fn project_search_message(message: &ChatMessage) -> Option<SearchMessageRowInput> {
    if is_reserved_script_evidence(message) {
        return None;
    }
    let (role, timestamp, cap): (_, &str, _) = match message {
        ChatMessage::User(value) => (Role::User, &value.timestamp, MAX_BODY_CHARS),
        ChatMessage::Assistant(value) => (Role::Assistant, &value.timestamp, MAX_BODY_CHARS),
        ChatMessage::AssistantProgress(value) => {
            (Role::Assistant, &value.timestamp, MAX_BODY_CHARS)
        }
        ChatMessage::Thinking(value) => (Role::Assistant, &value.timestamp, MAX_BODY_CHARS),
        ChatMessage::CommandOutput(value) => {
            let role = match value.channel {
                CommandOutputChannel::Stdout => Role::Assistant,
                CommandOutputChannel::Stderr => Role::System,
            };
            (role, &value.timestamp, MAX_BODY_CHARS)
        }
        ChatMessage::CommandResult(value) => (Role::System, &value.timestamp, MAX_BODY_CHARS),
        ChatMessage::Compaction(value) => (Role::System, &value.timestamp, MAX_BODY_CHARS),
        ChatMessage::AgentSwitch(value) => (Role::System, &value.timestamp, MAX_BODY_CHARS),
        ChatMessage::ToolUse(value) => (Role::Tool, value.timestamp(), MAX_TOOL_INPUT_CHARS),
        ChatMessage::ToolResult(value) => (Role::Tool, &value.timestamp, MAX_TOOL_RESULT_CHARS),
        ChatMessage::PermissionRequest(value) => {
            (Role::Tool, &value.timestamp, MAX_TOOL_INPUT_CHARS)
        }
        ChatMessage::Error(_)
        | ChatMessage::CliRow(_)
        | ChatMessage::Notice(_)
        | ChatMessage::PermissionResolved(_)
        | ChatMessage::PermissionCancelled(_)
        | ChatMessage::PermissionExpired(_)
        | ChatMessage::GarconScriptUpdate(_) => return None,
    };
    let mut budget = ExtractionBudget::new(cap, MAX_RECURSIVE_NODES);
    let raw = match message {
        ChatMessage::User(value) => budget.join([value.display_content()]),
        ChatMessage::Assistant(value) => budget.join([value.content.as_str()]),
        ChatMessage::AssistantProgress(value) => budget.join([value.content.as_str()]),
        ChatMessage::CommandOutput(value) => budget.join([value.content.as_str()]),
        ChatMessage::Thinking(value) => budget.join([value.content.as_str()]),
        ChatMessage::CommandResult(value) if !is_clean_command_success(&value.result) => {
            budget.join([value.content.as_str()])
        }
        ChatMessage::Compaction(value) => budget.join([value.summary.as_str()]),
        ChatMessage::AgentSwitch(value) => budget.join([
            value.from_agent_id.as_str(),
            &value.to_agent_id,
            maybe(&value.from_model),
            maybe(&value.to_model),
        ]),
        ChatMessage::ToolResult(value) => budget.tool_result(value),
        ChatMessage::ToolUse(value) => tool_text(value, &mut budget),
        ChatMessage::PermissionRequest(value) => tool_text(&value.requested_tool, &mut budget),
        _ => return None,
    };
    let body = collapse_whitespace(&raw);
    if body.is_empty() {
        return None;
    }
    Some(SearchMessageRowInput {
        role,
        timestamp: (timestamp.len() <= SEARCH_TIMESTAMP_MAX_BYTES).then(|| timestamp.to_owned()),
        body,
    })
}

fn maybe(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or_default()
}

fn enum_text(value: impl Serialize) -> String {
    let encoded = serde_json::to_string(&value).expect("a tool enum serializes as text");
    encoded.trim_matches('"').to_owned()
}

fn fx_vision_text(
    image_ids: impl IntoIterator<Item = Number>,
    paths: Option<&[String]>,
    focus: &str,
    budget: &mut ExtractionBudget,
) -> String {
    let paths = budget.nested(|nested| nested.optional_strings(paths, 0));
    budget.join(
        image_ids
            .into_iter()
            .map(|value| Cow::Owned(value.to_js_string()))
            .chain([Cow::Borrowed(paths.as_str()), Cow::Borrowed(focus)]),
    )
}

fn tool_text(message: &ToolUseChatMessage, budget: &mut ExtractionBudget) -> String {
    use ToolUseChatMessage::*;
    match message {
        Bash {
            description,
            command,
            ..
        } => budget.join([maybe(description), command]),
        ClaudeMonitor {
            description,
            command,
            web_socket_url,
            web_socket_protocols,
            allowed_domains,
            ..
        } => {
            let protocols =
                budget.nested(|nested| nested.optional_strings(web_socket_protocols.as_deref(), 0));
            let domains =
                budget.nested(|nested| nested.optional_strings(allowed_domains.as_deref(), 0));
            budget.join([
                description,
                maybe(command),
                maybe(web_socket_url),
                &protocols,
                &domains,
            ])
        }
        FxShell {
            action,
            session_id,
            chars,
            yield_time_ms,
            force,
            ..
        } => budget.join([
            enum_text(*action).as_str(),
            session_id,
            maybe(chars),
            yield_time_ms
                .map(|value| value.to_js_string())
                .as_deref()
                .unwrap_or_default(),
            force
                .map(|value| if value { "true" } else { "false" })
                .unwrap_or_default(),
        ]),
        FxMonitor {
            action,
            command,
            label,
            id,
            ..
        } => budget.join([
            enum_text(*action).as_str(),
            maybe(command),
            maybe(label),
            maybe(id),
        ]),
        FxSubagent {
            action,
            agent,
            agents,
            message,
            instructions,
            report,
            model,
            effort,
            profile,
            ..
        } => {
            let agents = budget.nested(|nested| nested.optional_strings(agents.as_deref(), 0));
            budget.join([
                enum_text(*action).as_str(),
                maybe(agent),
                &agents,
                maybe(message),
                maybe(instructions),
                maybe(report),
                maybe(model),
                maybe(effort),
                maybe(profile),
            ])
        }
        FxVision {
            image_ids,
            paths,
            focus,
            ..
        } => fx_vision_text(
            image_ids.iter().flatten().copied(),
            paths.as_deref(),
            focus,
            budget,
        ),
        FxInstallSkill { source, skill, .. } => budget.join([source, maybe(skill)]),
        Exec { language, code, .. } => budget.join([language, code]),
        Wait {
            execution_id,
            yield_time_ms,
            max_tokens,
            terminate,
            ..
        } => budget.join([
            execution_id.as_str(),
            yield_time_ms
                .map(|value| value.to_js_string())
                .as_deref()
                .unwrap_or_default(),
            max_tokens
                .map(|value| value.to_js_string())
                .as_deref()
                .unwrap_or_default(),
            terminate
                .map(|value| if value { "true" } else { "false" })
                .unwrap_or_default(),
        ]),
        Read { file_path, .. } => budget.join([file_path]),
        Write {
            file_path, content, ..
        } => budget.join([file_path, maybe(content)]),
        List { path, .. } => budget.join([maybe(path)]),
        Edit {
            file_path,
            old_string,
            new_string,
            ..
        } => budget.join([maybe(file_path), maybe(old_string), maybe(new_string)]),
        ApplyPatch {
            file_path,
            old_string,
            new_string,
            patch,
            ..
        } => budget.join([
            maybe(file_path),
            maybe(old_string),
            maybe(new_string),
            maybe(patch),
        ]),
        Grep { pattern, path, .. } | Glob { pattern, path, .. } => {
            budget.join([maybe(pattern), maybe(path)])
        }
        WebSearch { query, .. } | PiToolSearch { query, .. } | ClaudeToolSearch { query, .. } => {
            budget.join([query])
        }
        AmpFinder { query, .. } | AmpFindThread { query, .. } => budget.join([maybe(query)]),
        AmpLibrarian { query, context, .. } => budget.join([maybe(query), maybe(context)]),
        WebFetch { url, prompt, .. } => budget.join([url, maybe(prompt)]),
        TodoWrite { todos, .. } => budget.join(
            todos
                .iter()
                .flatten()
                .map(|todo| format!("{} {}", enum_text(todo.status), todo.content)),
        ),
        UpdatePlan { todos, .. } => budget.join(
            todos
                .iter()
                .flatten()
                .map(|todo| format!("{} {}", enum_text(todo.status), todo.content)),
        ),
        Task {
            subagent_type,
            description,
            prompt,
            model,
            ..
        } => budget.join([
            maybe(subagent_type),
            maybe(description),
            maybe(prompt),
            maybe(model),
        ]),
        BackgroundTask {
            action,
            task_id,
            input,
            ..
        } => budget.join([enum_text(*action).as_str(), maybe(task_id), maybe(input)]),
        AgentMessage {
            recipient, message, ..
        } => budget.join([recipient, message]),
        Schedule {
            request,
            native_name,
            ..
        } => budget.compound(0, |array| {
            array.child(None, |budget, depth| budget.text("schedule", depth));
            array.child(None, |budget, depth| {
                budget.optional_text(native_name.as_deref(), depth)
            });
            array.child(None, |budget, depth| {
                schedule_request(budget, depth, request)
            });
        }),
        AntigravityEnterPlanMode { reason, .. } => budget.join(["enter_plan_mode", reason]),
        AntigravityExitPlanMode { plan, .. } => budget.join(["exit_plan_mode", plan]),
        CodexSubagent {
            action, details, ..
        } => {
            let details = budget.nested(|nested| subagent_details(nested, 0, details));
            budget.join([enum_text(*action).as_str(), &details])
        }
        WriteStdin { input, .. } => budget.value(input, 0),
        ExitPlanMode {
            plan,
            allowed_prompts,
            ..
        } => budget.join(
            std::iter::once(Cow::Borrowed(plan.as_str())).chain(
                allowed_prompts
                    .iter()
                    .flatten()
                    .map(|value| Cow::Owned(format!("{} {}", value.tool, value.prompt))),
            ),
        ),
        AskUserQuestion {
            title, questions, ..
        } => {
            let questions = budget.nested(|nested| nested.list(questions, 0, ask_question));
            budget.join([maybe(title), questions.as_str()])
        }
        CursorCreatePlan {
            name,
            overview,
            plan,
            todos,
            phases,
            ..
        } => {
            let todos = budget.nested(|nested| match todos {
                Some(todos) => nested.list(todos, 0, cursor_todo),
                None => nested.optional_text(None, 0),
            });
            let phases = budget.nested(|nested| match phases {
                Some(phases) => nested.list(phases, 0, cursor_phase),
                None => nested.optional_text(None, 0),
            });
            budget.join([maybe(name), maybe(overview), plan, &todos, &phases])
        }
        AmpOracle {
            task,
            context,
            files,
            ..
        } => budget.join(
            [maybe(task), maybe(context)]
                .into_iter()
                .chain(files.iter().flatten().map(String::as_str)),
        ),
        AmpSkill { name, .. } => budget.join([maybe(name)]),
        AmpHandoff { goal, .. } => budget.join([maybe(goal)]),
        AmpLookAt {
            path, objective, ..
        } => budget.join([maybe(path), maybe(objective)]),
        AmpReadThread {
            thread_id, goal, ..
        } => budget.join([maybe(thread_id), maybe(goal)]),
        AmpTaskList {
            action,
            task_id,
            title,
            status,
            ..
        } => budget.join([maybe(action), maybe(task_id), maybe(title), maybe(status)]),
        External {
            namespace,
            name,
            input,
            ..
        } => {
            let input = budget.nested(|nested| nested.value(input, 0));
            budget.join([namespace.as_deref().unwrap_or_default(), name, &input])
        }
        Mcp {
            server,
            tool,
            input,
            ..
        } => {
            let input = budget.nested(|nested| nested.value(input, 0));
            budget.join([server, tool, &input])
        }
        RequestPermissions {
            permissions,
            reason,
            ..
        } => {
            let permissions = budget.nested(|nested| nested.value(permissions, 0));
            budget.join([maybe(reason), &permissions])
        }
        Unknown {
            raw_name, input, ..
        } => {
            let input = budget.nested(|nested| nested.value(input, 0));
            budget.join([raw_name, &input])
        }
        TodoRead { .. } | EnterPlanMode { .. } | AmpMermaid { .. } => String::new(),
        GarconScript { .. } => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        chat_types::{AssistantProgressMessage, GarconScriptUpdateMessage, ToolResultMessage},
        script_frame::{ScriptKind, ScriptSource},
    };

    #[test]
    fn omits_reserved_garcon_script_evidence_from_search() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let tool_id = format!("garcon-script:{view}");
        let use_message = ChatMessage::ToolUse(ToolUseChatMessage::GarconScript {
            timestamp: "2026-11-28T09:00:00.000Z".into(),
            tool_id: tool_id.clone(),
            source: ScriptSource::Code("return synthetic_secret".into()),
            kind: ScriptKind::Ordinary,
        });
        assert!(project_search_message(&use_message).is_none());
        let update = ChatMessage::GarconScriptUpdate(GarconScriptUpdateMessage {
            timestamp: "2026-11-28T09:00:00.000Z".into(),
            tool_id: tool_id.clone(),
            update_id: "child:0".into(),
            kind: garcon_contract::script_result::ScriptUpdateKind::Child,
            status: garcon_contract::script_result::ScriptResultStatus::Error,
            count: 1,
            code: Some("SYNTHETIC".into()),
            request_view_id: view.into(),
            request_ordinal: 2,
        });
        assert!(project_search_message(&update).is_none());
        let result = ChatMessage::ToolResult(
            ToolResultMessage::script_result(
                "2026-11-28T09:00:00.000Z".into(),
                tool_id,
                &garcon_contract::script_result::ScriptResultContent {
                    kind:
                        garcon_contract::script_result::ScriptResultContentKind::GarconScriptResult,
                    request_view_id: view.into(),
                    request_ordinal: 2,
                    status: garcon_contract::script_result::ScriptResultStatus::Error,
                    return_kind: garcon_contract::script_result::ScriptReturnKind::Silent,
                    effect_count: 1,
                    effects: vec![garcon_contract::script_result::ScriptEffect::Workspace {
                        run_id: None,
                        target_id: None,
                        call_index: 0,
                        operation: garcon_contract::script::ScriptFunction::AddRow,
                        status: garcon_contract::script_result::ScriptEffectStatus::Accepted,
                    }],
                    message: Some("private error".into()),
                    code: Some("SYNTAX".into()),
                    line: Some(2),
                    denial_cause: Some(
                        garcon_contract::script_permissions::DenialCause::ExecutorLimit,
                    ),
                    executor_id: Some("remote-1".into()),
                },
            )
            .unwrap(),
        );
        assert!(project_search_message(&result).is_none());
        let malformed = ChatMessage::ToolResult(ToolResultMessage::new(
            "t".into(),
            "garcon-script:x".into(),
            garcon_js::json::Opaque::from_value(serde_json::json!({
                "type": "garcon-script-result",
                "executorId": "remote-1"
            })),
            false,
            None,
        ));
        assert!(project_search_message(&malformed).is_none());
    }

    #[test]
    fn private_sender_is_not_indexed() {
        let message = garcon_contract::chat_types::parse_chat_message(&serde_json::json!({
            "type":"user-message", "content":"<garcon-message name=\"Private\">\nPublic\n</garcon-message>",
            "presentation":{"origin":"cli","replyFrom":"1787974832309199"}
        })).unwrap().unwrap();
        assert_eq!(project_search_message(&message).unwrap().body, "Public");
    }

    #[test]
    fn indexes_assistant_progress_like_assistant_text() {
        let timestamp = "2026-11-28T09:00:00.000Z";
        let progress =
            project_search_message(&ChatMessage::AssistantProgress(AssistantProgressMessage {
                timestamp: timestamp.into(),
                content: "  Synthetic   progress\nnote  ".into(),
            }))
            .unwrap();
        assert_eq!(
            (
                progress.role,
                progress.timestamp.as_deref(),
                progress.body.as_str()
            ),
            (Role::Assistant, Some(timestamp), "Synthetic progress note")
        );
        let blank =
            project_search_message(&ChatMessage::AssistantProgress(AssistantProgressMessage {
                timestamp: timestamp.into(),
                content: " \n ".into(),
            }));
        assert!(blank.is_none());
    }

    #[test]
    fn fx_vision_stringifies_only_the_ids_that_fit_the_search_budget() {
        let mut stringified = 0;
        let ids = std::iter::repeat_n(Number(1.0), 100_000).inspect(|_| stringified += 1);
        let mut budget = ExtractionBudget::new(MAX_TOOL_INPUT_CHARS, MAX_RECURSIVE_NODES);
        let text = fx_vision_text(ids, None, "focus", &mut budget);
        let expected = "1 ".repeat(8_000);
        assert_eq!(stringified, 8_001);
        assert_eq!(text, expected);
        assert_eq!(garcon_js::utf16::len(&text), MAX_TOOL_INPUT_CHARS);
    }
}
