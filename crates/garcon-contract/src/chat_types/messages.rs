use garcon_js::{
    Number,
    json::{Opaque, as_number},
};
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::ask_user_question_response::{
    AskUserQuestionDecisionResponse, normalize_ask_user_question_decision_response,
};
use crate::async_user_questions::{
    AsyncQuestionSet, InvalidAsyncQuestionReply, parse_async_question_set,
};
use crate::chat_message_coercion::{
    ChatImage, ChatMessageMetadata, as_chat_images, as_optional_number, as_optional_string,
    parse_chat_message_metadata, str,
};
use crate::cli_presentation::{
    CliBodyDisclosure, CliPresentation, CliRowFormat, coerce_durable_cli_body_disclosure,
    coerce_durable_cli_presentation, is_cli_presentation, is_cli_row_format,
};
use crate::command_output::{
    CommandOutcome, CommandOutputContext, command_outcome_text, is_command_output_data,
    parse_command_outcome, parse_command_output_context,
};
use crate::script_result::{
    ScriptResultStatus, ScriptUpdateKind, parse_count, parse_ordinal, parse_script_tool_id,
    parse_status, parse_token,
};
use crate::tool_result_message::ToolResultMessage;
use crate::transcript_notice_details::{TranscriptNoticeDetail, parse_transcript_notice_detail};
use crate::user_message_presentation::{
    UserMessagePresentation, parse_stored_user_message_presentation,
};

use super::{ToolUseChatMessage, parse_tool_use_message};

macro_rules! message_structs {
    ($($message:ident ($tag:literal) { $($(#[$wire_attr:meta])* $field:ident : $type:ty,)* })*) => {
        $(
            #[derive(Debug, Clone, PartialEq)]
            pub struct $message { $(pub $field: $type),* }

            impl $message {
                pub const TYPE: &'static str = $tag;
            }

            impl Serialize for $message {
                fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                    #[derive(Serialize)]
                    #[serde(rename_all = "camelCase")]
                    struct Wire<'a> {
                        $($(#[$wire_attr])* $field: &'a $type,)*
                        #[serde(rename = "type")]
                        tag: &'static str,
                    }
                    Wire { $($field: &self.$field,)* tag: $tag }.serialize(serializer)
                }
            }
        )*
    };
}

message_structs! {
    UserMessage("user-message") {
        timestamp: String,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ChatImage>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        metadata: Option<ChatMessageMetadata>,
        #[serde(skip_serializing_if = "Option::is_none")]
        presentation: Option<UserMessagePresentation>,
    }
    AssistantMessage("assistant-message") {
        timestamp: String,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        questions: Option<AsyncQuestionSet>,
    }
    AssistantProgressMessage("assistant-progress") {
        timestamp: String,
        content: String,
    }
    CommandOutputMessage("command-output") {
        timestamp: String,
        command_id: String,
        channel: CommandOutputChannel,
        format: CommandOutputFormat,
        content: String,
        context: Option<CommandOutputContext>,
        offset: u64,
    }
    ThinkingMessage("thinking") {
        timestamp: String,
        content: String,
    }
    ErrorMessage("error") {
        timestamp: String,
        content: String,
    }
    TranscriptNoticeMessage("transcript-notice") {
        timestamp: String,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<TranscriptNoticeDetail>,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    }
    CliRowMessage("cli-row") {
        timestamp: String,
        content: String,
        presentation: Opaque,
        format: CliRowFormat,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        disclosure: CliBodyDisclosure,
    }
    PermissionRequestMessage("permission-request") {
        timestamp: String,
        permission_occurrence_id: String,
        requested_tool: ToolUseChatMessage,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    }
    PermissionResolvedMessage("permission-resolved") {
        timestamp: String,
        permission_occurrence_id: String,
        allowed: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        question_response: Option<AskUserQuestionDecisionResponse>,
    }
    PermissionCancelledMessage("permission-cancelled") {
        timestamp: String,
        permission_occurrence_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<Opaque>,
    }
    PermissionExpiredMessage("permission-expired") {
        timestamp: String,
        permission_occurrence_id: String,
    }
    CompactionMessage("compaction") {
        timestamp: String,
        trigger: CompactionTrigger,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pre_tokens: Option<Number>,
        #[serde(skip_serializing_if = "Option::is_none")]
        post_tokens: Option<Number>,
    }
    AgentSwitchMessage("agent-switch") {
        timestamp: String,
        from_agent_id: String,
        to_agent_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        from_model: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        to_model: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        from_executor_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        to_executor_id: Option<String>,
    }
    GarconScriptUpdateMessage("garcon-script-update") {
        timestamp: String,
        tool_id: String,
        update_id: String,
        kind: ScriptUpdateKind,
        status: ScriptResultStatus,
        count: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        request_view_id: String,
        request_ordinal: u64,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandResultMessage {
    pub timestamp: String,
    pub command_id: String,
    pub result: CommandOutcome,
    #[serde(rename = "type")]
    kind: CommandResultKind,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum CommandResultKind {
    CommandResult,
}

impl CommandResultMessage {
    pub const TYPE: &'static str = "command-result";

    pub fn new(timestamp: String, command_id: String, result: CommandOutcome) -> Self {
        let content = command_outcome_text(&result);
        Self {
            timestamp,
            command_id,
            result,
            kind: CommandResultKind::CommandResult,
            content,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandOutputChannel {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandOutputFormat {
    Plain,
    Markdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactionTrigger {
    Manual,
    Auto,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ChatMessage {
    User(UserMessage),
    Assistant(AssistantMessage),
    AssistantProgress(AssistantProgressMessage),
    CommandOutput(CommandOutputMessage),
    CommandResult(CommandResultMessage),
    Thinking(ThinkingMessage),
    ToolUse(ToolUseChatMessage),
    ToolResult(ToolResultMessage),
    Error(ErrorMessage),
    Notice(TranscriptNoticeMessage),
    CliRow(CliRowMessage),
    PermissionRequest(PermissionRequestMessage),
    PermissionResolved(PermissionResolvedMessage),
    PermissionCancelled(PermissionCancelledMessage),
    PermissionExpired(PermissionExpiredMessage),
    Compaction(CompactionMessage),
    AgentSwitch(AgentSwitchMessage),
    GarconScriptUpdate(GarconScriptUpdateMessage),
}

pub fn is_tool_use_message(message: &ChatMessage) -> bool {
    matches!(message, ChatMessage::ToolUse(_))
}

pub fn is_reserved_script_tool_use(tool: &ToolUseChatMessage) -> bool {
    matches!(tool, ToolUseChatMessage::GarconScript { .. })
        || tool.tool_id().starts_with("garcon-script:")
}

pub fn is_reserved_script_evidence(message: &ChatMessage) -> bool {
    match message {
        ChatMessage::ToolUse(tool) => is_reserved_script_tool_use(tool),
        ChatMessage::GarconScriptUpdate(_) => true,
        ChatMessage::ToolResult(result) => {
            result.tool_id.starts_with("garcon-script:")
                || crate::tool_result_message::is_reserved_script_result_content(
                    result.content.as_value(),
                )
        }
        ChatMessage::PermissionRequest(request) => {
            is_reserved_script_tool_use(&request.requested_tool)
        }
        _ => false,
    }
}

fn durable_cli_presentation_wire(value: &Value) -> Opaque {
    if is_cli_presentation(value).is_some() {
        return Opaque::from_ref(value);
    }
    match coerce_durable_cli_presentation(value) {
        CliPresentation::Custom { .. } => serde_json::json!({
            "style": "custom",
            "customStyle": value["customStyle"],
        })
        .into(),
        preset => serde_json::json!(preset).into(),
    }
}

pub fn parse_chat_message(data: &Value) -> Result<Option<ChatMessage>, InvalidAsyncQuestionReply> {
    use ChatMessage as Message;
    let Some(raw) = data.as_object() else {
        return Ok(None);
    };
    if let Some(tool) = parse_tool_use_message(data) {
        return Ok(Some(Message::ToolUse(tool)));
    }
    let timestamp = || str(&data["timestamp"]).to_owned();
    let content = || str(&data["content"]).to_owned();
    let permission_occurrence_id = || nonempty_string(&data["permissionOccurrenceId"]);
    Ok(Some(match data["type"].as_str() {
        Some(UserMessage::TYPE) => {
            let presentation = parse_stored_user_message_presentation(raw.get("presentation"))
                .ok()
                .flatten();
            Message::User(UserMessage {
                timestamp: timestamp(),
                content: content(),
                images: as_chat_images(&data["images"]),
                metadata: parse_chat_message_metadata(&data["metadata"])?,
                presentation,
            })
        }
        Some(AssistantMessage::TYPE) => Message::Assistant(AssistantMessage {
            timestamp: timestamp(),
            content: content(),
            questions: parse_async_question_set(&data["questions"]),
        }),
        Some(CommandOutputMessage::TYPE) => {
            let context = parse_command_output_context(&data["context"]);
            if (raw.get("context") != Some(&Value::Null) && context.is_none())
                || !is_command_output_data(data)
            {
                return Ok(None);
            }
            Message::CommandOutput(CommandOutputMessage {
                timestamp: timestamp(),
                command_id: str(&data["commandId"]).to_owned(),
                channel: if data["channel"] == "stdout" {
                    CommandOutputChannel::Stdout
                } else {
                    CommandOutputChannel::Stderr
                },
                format: if data["format"] == "markdown" {
                    CommandOutputFormat::Markdown
                } else {
                    CommandOutputFormat::Plain
                },
                content: content(),
                context,
                offset: as_number(&data["offset"]).unwrap_or_default() as u64,
            })
        }
        Some(CommandResultMessage::TYPE) => {
            let Some(result) = parse_command_outcome(&data["result"]) else {
                return Ok(None);
            };
            let Some(command_id) = nonempty_string(&data["commandId"]) else {
                return Ok(None);
            };
            Message::CommandResult(CommandResultMessage::new(timestamp(), command_id, result))
        }
        Some(AssistantProgressMessage::TYPE) => {
            Message::AssistantProgress(AssistantProgressMessage {
                timestamp: timestamp(),
                content: content(),
            })
        }
        Some(ThinkingMessage::TYPE) => Message::Thinking(ThinkingMessage {
            timestamp: timestamp(),
            content: content(),
        }),
        Some("tool-result") => {
            let Some(result) = ToolResultMessage::parse_from_data(raw) else {
                return Ok(None);
            };
            Message::ToolResult(result)
        }
        Some(ErrorMessage::TYPE) => Message::Error(ErrorMessage {
            timestamp: timestamp(),
            content: content(),
        }),
        Some(TranscriptNoticeMessage::TYPE) => {
            let detail = parse_transcript_notice_detail(&data["detail"]);
            Message::Notice(TranscriptNoticeMessage {
                timestamp: timestamp(),
                content: content(),
                detail,
                title: nonempty_string(&data["title"]),
            })
        }
        Some(CliRowMessage::TYPE) => Message::CliRow(CliRowMessage {
            timestamp: timestamp(),
            content: content(),
            presentation: durable_cli_presentation_wire(&data["presentation"]),
            format: is_cli_row_format(&data["format"]).unwrap_or(CliRowFormat::Plain),
            title: nonempty_string(&data["title"]),
            disclosure: coerce_durable_cli_body_disclosure(&data["disclosure"]),
        }),
        Some(PermissionRequestMessage::TYPE) => {
            let requested_tool = parse_chat_message(&data["requestedTool"])?;
            let (Some(id), Some(Message::ToolUse(requested_tool))) =
                (permission_occurrence_id(), requested_tool)
            else {
                return Ok(None);
            };
            Message::PermissionRequest(PermissionRequestMessage {
                timestamp: timestamp(),
                permission_occurrence_id: id,
                requested_tool,
                reason: nonempty_string(&data["reason"]),
            })
        }
        Some(PermissionResolvedMessage::TYPE) => {
            let Some(id) = permission_occurrence_id() else {
                return Ok(None);
            };
            Message::PermissionResolved(PermissionResolvedMessage {
                timestamp: timestamp(),
                permission_occurrence_id: id,
                allowed: json_truthy(&data["allowed"]),
                question_response: normalize_ask_user_question_decision_response(
                    &data["questionResponse"],
                ),
            })
        }
        Some(PermissionCancelledMessage::TYPE) => {
            let Some(id) = permission_occurrence_id() else {
                return Ok(None);
            };
            Message::PermissionCancelled(PermissionCancelledMessage {
                timestamp: timestamp(),
                permission_occurrence_id: id,
                reason: raw.get("reason").map(Opaque::from_ref),
            })
        }
        Some(PermissionExpiredMessage::TYPE) => {
            let Some(id) = permission_occurrence_id() else {
                return Ok(None);
            };
            Message::PermissionExpired(PermissionExpiredMessage {
                timestamp: timestamp(),
                permission_occurrence_id: id,
            })
        }
        Some(CompactionMessage::TYPE) => Message::Compaction(CompactionMessage {
            timestamp: timestamp(),
            trigger: if data["trigger"] == "auto" {
                CompactionTrigger::Auto
            } else {
                CompactionTrigger::Manual
            },
            summary: str(&data["summary"]).to_owned(),
            pre_tokens: as_optional_number(&data["preTokens"]),
            post_tokens: as_optional_number(&data["postTokens"]),
        }),
        Some(AgentSwitchMessage::TYPE) => Message::AgentSwitch(AgentSwitchMessage {
            timestamp: timestamp(),
            from_agent_id: str(&data["fromAgentId"]).to_owned(),
            to_agent_id: str(&data["toAgentId"]).to_owned(),
            from_model: as_optional_string(&data["fromModel"]).map(str::to_owned),
            to_model: as_optional_string(&data["toModel"]).map(str::to_owned),
            from_executor_id: as_optional_string(&data["fromExecutorId"]).map(str::to_owned),
            to_executor_id: as_optional_string(&data["toExecutorId"]).map(str::to_owned),
        }),
        Some(GarconScriptUpdateMessage::TYPE) => {
            let parsed = (|| -> Option<GarconScriptUpdateMessage> {
                let timestamp = raw.get("timestamp")?.as_str()?.to_owned();
                let tool_id = raw.get("toolId")?.as_str()?.to_owned();
                parse_script_tool_id(&tool_id)?;
                let update_id = parse_token(raw.get("updateId")?)?;
                let kind = ScriptUpdateKind::parse(raw.get("kind")?.as_str()?)?;
                let status = parse_status(raw.get("status")?)?;
                let count = parse_count(raw.get("count")?)?;
                let code = match raw.get("code") {
                    None => None,
                    Some(value) => Some(parse_token(value)?),
                };
                let request_view_id = raw
                    .get("requestViewId")?
                    .as_str()
                    .filter(|value| crate::garcon_command_results::is_command_uuid(value))?
                    .to_owned();
                let request_ordinal = parse_ordinal(raw.get("requestOrdinal")?)?;
                if raw.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "type"
                            | "timestamp"
                            | "toolId"
                            | "updateId"
                            | "kind"
                            | "status"
                            | "count"
                            | "code"
                            | "requestViewId"
                            | "requestOrdinal"
                    )
                }) || status == ScriptResultStatus::Ok && code.is_some()
                {
                    return None;
                }
                Some(GarconScriptUpdateMessage {
                    timestamp,
                    tool_id,
                    update_id,
                    kind,
                    status,
                    count,
                    code,
                    request_view_id,
                    request_ordinal,
                })
            })();
            let Some(update) = parsed else {
                return Ok(None);
            };
            Message::GarconScriptUpdate(update)
        }
        _ => return Ok(None),
    }))
}

fn nonempty_string(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

pub fn parse_chat_messages(data: &Value) -> Result<Vec<ChatMessage>, InvalidAsyncQuestionReply> {
    let Some(items) = data.as_array() else {
        return Ok(Vec::new());
    };
    let mut messages = Vec::with_capacity(items.len());
    for item in items {
        if let Some(message) = parse_chat_message(item)? {
            messages.push(message);
        }
    }
    Ok(messages)
}

fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(value) => !value.is_empty(),
        Value::Number(_) => as_number(value).is_some_and(|value| value != 0.0 && !value.is_nan()),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parsed(value: Value) -> ChatMessage {
        parse_chat_message(&value).unwrap().unwrap()
    }

    #[test]
    fn assistant_progress_round_trips_as_a_distinct_conversation_message() {
        let message = parsed(json!({
            "content": "Synthetic note <garcon-get-chat-id />",
            "type": "assistant-progress",
            "timestamp": "2026-01-01T00:00:00.000Z",
        }));
        assert!(matches!(message, ChatMessage::AssistantProgress(_)));
        assert_eq!(
            serde_json::to_string(&message).unwrap(),
            r#"{"timestamp":"2026-01-01T00:00:00.000Z","content":"Synthetic note <garcon-get-chat-id />","type":"assistant-progress"}"#
        );
        assert_eq!(parsed(serde_json::to_value(&message).unwrap()), message);
    }

    #[test]
    fn reserved_script_evidence_covers_tool_ids_and_nested_permission_tools() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let reserved_tool_id = format!("garcon-script:{view}");
        let mut reserved: Vec<ChatMessage> = [
            json!({
                "type": "garcon-script-tool-use",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "source": {"code": "return 1"},
                "kind": "ordinary",
            }),
            json!({
                "type": "bash-tool-use",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "command": "true",
            }),
            json!({
                "type": "tool-result",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "content": "result",
                "isError": false,
            }),
            json!({
                "type": "permission-request",
                "timestamp": "t",
                "permissionOccurrenceId": "occurrence",
                "requestedTool": {
                    "type": "garcon-script-tool-use",
                    "timestamp": "t",
                    "toolId": reserved_tool_id,
                    "source": {"code": "return 1"},
                    "kind": "ordinary",
                },
            }),
            json!({
                "type": "permission-request",
                "timestamp": "t",
                "permissionOccurrenceId": "occurrence",
                "requestedTool": {
                    "type": "bash-tool-use",
                    "timestamp": "t",
                    "toolId": reserved_tool_id,
                    "command": "true",
                },
            }),
            json!({
                "type": "garcon-script-update",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "updateId": "child:0",
                "kind": "child",
                "status": "ok",
                "count": 1,
                "requestViewId": view,
                "requestOrdinal": 2,
            }),
        ]
        .into_iter()
        .map(parsed)
        .collect();
        reserved.push(ChatMessage::ToolResult(ToolResultMessage::new(
            "t".into(),
            "ordinary-tool".into(),
            Opaque::from_value(json!({
                "type": "garcon-script-result",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "ok",
                "returnKind": "silent",
                "effectCount": 0,
            })),
            false,
            None,
        )));
        for message in reserved {
            assert!(is_reserved_script_evidence(&message), "{message:?}");
        }
        for ordinary in [
            json!({
                "type": "bash-tool-use",
                "timestamp": "t",
                "toolId": "ordinary-tool",
                "command": "true",
            }),
            json!({
                "type": "tool-result",
                "timestamp": "t",
                "toolId": "ordinary-tool",
                "content": "result",
                "isError": false,
            }),
            json!({
                "type": "permission-request",
                "timestamp": "t",
                "permissionOccurrenceId": "occurrence",
                "requestedTool": {
                    "type": "bash-tool-use",
                    "timestamp": "t",
                    "toolId": "ordinary-tool",
                    "command": "true",
                },
            }),
        ] {
            assert!(
                !is_reserved_script_evidence(&parsed(ordinary.clone())),
                "{ordinary}"
            );
        }
    }
}
