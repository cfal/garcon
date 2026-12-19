use std::cell::RefCell;

use garcon_agents_acp::event_converter::{
    AcpEventConverter, AcpRuntimeBoundary, AcpSessionUpdateContext, MAX_TOOL_ENTRIES_PER_SESSION,
    acp_content_text, as_object, is_acp_terminal_tool_status,
};
use garcon_agents_common::shared::normalize_util::normalize_tool_result_content;
use garcon_contract::chat_message_coercion::ChatImage;
use garcon_contract::chat_types::{
    AssistantMessage, ChatMessage, ErrorMessage, ThinkingMessage, ToolUseChatMessage,
    TranscriptNoticeMessage, UserMessage,
};
use garcon_contract::file_mention_context::strip_resolved_file_mention_context;
use garcon_contract::tool_result_content::plain_tool_result_text_part;
use garcon_contract::tool_result_message::{ToolResultMessage, tool_result_text_part};
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::Opaque;
use garcon_js::trim;
use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::tools::{ToolSurface, fx_tool_use};

mod history;
pub(crate) use history::FxHistoryReplay;

#[cfg(test)]
mod tests;

struct UserChunks {
    id: String,
    text: String,
    images: Vec<ChatImage>,
}

impl UserChunks {
    fn append_text(&mut self, chunk: &str) {
        let missing_image = chunk
            .strip_prefix("Image #")
            .and_then(|part| part.strip_suffix(" unavailable"))
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
        if missing_image && !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        self.text.push_str(chunk);
    }
}

struct AssistantChunks {
    id: Option<String>,
    text: String,
}

enum PendingMessage {
    User(UserChunks),
    Assistant(AssistantChunks),
    Thinking(String),
}

impl PendingMessage {
    fn flush(self, timestamp: &str) -> Option<ChatMessage> {
        match self {
            Self::User(user) => {
                let content = strip_resolved_file_mention_context(&user.text).to_owned();
                if trim(&content).is_empty() && user.images.is_empty() {
                    return None;
                }
                Some(ChatMessage::User(UserMessage {
                    timestamp: timestamp.to_owned(),
                    content,
                    images: (!user.images.is_empty()).then_some(user.images),
                    metadata: None,
                    presentation: None,
                }))
            }
            Self::Assistant(assistant) if !trim(&assistant.text).is_empty() => {
                Some(ChatMessage::Assistant(AssistantMessage {
                    timestamp: timestamp.to_owned(),
                    content: assistant.text,
                    questions: None,
                }))
            }
            Self::Thinking(content) if !trim(&content).is_empty() => {
                Some(ChatMessage::Thinking(ThinkingMessage {
                    timestamp: timestamp.to_owned(),
                    content,
                }))
            }
            Self::Assistant(_) | Self::Thinking(_) => None,
        }
    }
}

fn late_report_text(update: &Map<String, Value>) -> String {
    update
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(tool_result_text_part)
        .map(|part| part.text)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolPhase {
    Active,
    PendingResult,
    Emitted,
    Ambiguous,
}

struct ToolState {
    questions: Option<Vec<(String, String)>>,
    snapshot: Map<String, Value>,
    content: Vec<Value>,
    phase: ToolPhase,
    last_terminal: Option<Map<String, Value>>,
}

fn question_answers(questions: &[(String, String)], text: &str) -> Option<Map<String, Value>> {
    let Value::Array(entries) = garcon_js::json::parse(text).ok()? else {
        return None;
    };
    if questions.is_empty() || entries.len() != questions.len() {
        return None;
    }
    let mut answers = Map::new();
    for ((id, prompt), entry) in questions.iter().zip(entries) {
        if entry.get("question")?.as_str()? != prompt {
            return None;
        }
        let answer = entry.get("answer")?.as_str()?;
        answers.insert(id.clone(), Value::String(answer.to_owned()));
    }
    Some(answers)
}

impl ToolState {
    fn new(snapshot: Map<String, Value>, phase: ToolPhase) -> Self {
        Self {
            questions: None,
            snapshot,
            content: Vec::new(),
            phase,
            last_terminal: None,
        }
    }

    fn is_terminal(&self) -> bool {
        self.phase != ToolPhase::Active
    }

    fn is_subagent(&self) -> bool {
        self.snapshot.get("name").and_then(Value::as_str) == Some("subagent")
    }

    fn awaits_subagent_result(&self) -> bool {
        self.phase == ToolPhase::PendingResult && self.is_subagent()
    }

    fn can_evict(&self) -> bool {
        matches!(self.phase, ToolPhase::Ambiguous | ToolPhase::Emitted)
    }

    fn result(&self, timestamp: &str, id: &str) -> ChatMessage {
        let status = self
            .snapshot
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("completed");
        let command_result = self
            .snapshot
            .get("command_result")
            .filter(|value| !value.is_null());
        let raw_output = self
            .snapshot
            .get("rawOutput")
            .filter(|value| !value.is_null());
        let mut special = Map::new();
        if let Some(value) = raw_output {
            special.insert("rawOutput".to_owned(), value.clone());
        }
        if let Some(value) = command_result {
            special.insert("commandResult".to_owned(), value.clone());
        }
        if !self.content.is_empty() {
            if special.is_empty()
                && let Some(parts) = self
                    .content
                    .iter()
                    .map(|item| plain_tool_result_text_part(item).map(|part| part.text))
                    .collect::<Option<Vec<_>>>()
            {
                special.insert("raw".to_owned(), Value::String(parts.join("\n")));
            } else {
                special.insert("items".to_owned(), Value::Array(self.content.clone()));
            }
        }
        let mut is_error = status != "completed";
        if let Some(questions) = &self.questions {
            let answers = special
                .get("raw")
                .and_then(Value::as_str)
                .filter(|_| !is_error)
                .and_then(|text| question_answers(questions, text))
                .unwrap_or_default();
            is_error = answers.is_empty();
            special.insert(
                "toolUseResult".to_owned(),
                serde_json::json!({"answers": answers}),
            );
        }
        let primary_text_items = special
            .contains_key("items")
            .then(|| {
                self.content
                    .iter()
                    .enumerate()
                    .filter_map(|(index, block)| tool_result_text_part(block).map(|_| index))
                    .collect::<Vec<_>>()
            })
            .filter(|indices| !indices.is_empty());
        if special.is_empty() && status != "completed" {
            special.insert("status".to_owned(), Value::String(status.to_owned()));
        }
        let value = Value::Object(special);
        ChatMessage::ToolResult(ToolResultMessage::new(
            timestamp.to_owned(),
            id.to_owned(),
            normalize_tool_result_content(Some(&Opaque::from_ref(&value))),
            is_error,
            primary_text_items,
        ))
    }
}

pub(super) struct EventNormalizer {
    include_users: bool,
    pending: Option<PendingMessage>,
    preceding: Vec<PendingMessage>,
    tools: IndexMap<String, ToolState>,
    continuation: bool,
}

impl EventNormalizer {
    fn new(include_users: bool) -> Self {
        Self {
            include_users,
            pending: None,
            preceding: Vec::new(),
            tools: IndexMap::new(),
            continuation: false,
        }
    }

    fn take_pending(&mut self, timestamp: &str, rows: &mut Vec<ChatMessage>) {
        for pending in self.preceding.drain(..) {
            if let Some(message) = pending.flush(timestamp) {
                rows.push(message);
            }
        }
        if let Some(pending) = self.pending.take()
            && let Some(message) = pending.flush(timestamp)
        {
            rows.push(message);
        }
    }

    fn has_deferred_result(&self) -> bool {
        self.tools.values().any(ToolState::awaits_subagent_result)
    }

    fn flush_deferred_results(&mut self, timestamp: &str, rows: &mut Vec<ChatMessage>) {
        for (id, tool) in &mut self.tools {
            if tool.awaits_subagent_result() {
                rows.push(tool.result(timestamp, id));
                tool.phase = ToolPhase::Emitted;
            }
        }
    }

    fn flush_into(&mut self, timestamp: &str, rows: &mut Vec<ChatMessage>) {
        self.flush_deferred_results(timestamp, rows);
        self.take_pending(timestamp, rows);
    }

    fn flush(&mut self, timestamp: &str) -> Vec<ChatMessage> {
        let mut rows = Vec::new();
        self.flush_into(timestamp, &mut rows);
        rows
    }

    fn replace_pending(
        &mut self,
        pending: PendingMessage,
        timestamp: &str,
        rows: &mut Vec<ChatMessage>,
    ) {
        if self.has_deferred_result() {
            if let Some(pending) = self.pending.take() {
                self.preceding.push(pending);
            }
        } else {
            self.take_pending(timestamp, rows);
        }
        self.pending = Some(pending);
    }

    fn append_text(
        &mut self,
        kind: &str,
        id: Option<&str>,
        text: &str,
        timestamp: &str,
        rows: &mut Vec<ChatMessage>,
    ) {
        match kind {
            "agent_message" | "agent_message_chunk" => {
                let joins = matches!(&self.pending, Some(PendingMessage::Assistant(assistant)) if assistant.id.as_deref() == id || assistant.id.is_none() || id.is_none());
                if !joins {
                    self.replace_pending(
                        PendingMessage::Assistant(AssistantChunks {
                            id: id.map(str::to_owned),
                            text: String::new(),
                        }),
                        timestamp,
                        rows,
                    );
                }
                let Some(PendingMessage::Assistant(assistant)) = &mut self.pending else {
                    return;
                };
                if assistant.id.is_none() {
                    assistant.id = id.map(str::to_owned);
                }
                assistant.text.push_str(text);
            }
            "agent_thought" | "agent_thought_chunk" => {
                if !matches!(self.pending, Some(PendingMessage::Thinking(_))) {
                    self.replace_pending(PendingMessage::Thinking(String::new()), timestamp, rows);
                }
                let Some(PendingMessage::Thinking(content)) = &mut self.pending else {
                    return;
                };
                content.push_str(text);
            }
            _ => {}
        }
    }

    fn append_user(
        &mut self,
        update: &Map<String, Value>,
        timestamp: &str,
        rows: &mut Vec<ChatMessage>,
    ) -> ExecutorResult<()> {
        let id = update
            .get("messageId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or("fx user message chunk has no messageId")?;
        let joins = matches!(&self.pending, Some(PendingMessage::User(user)) if user.id == id);
        if !joins && !self.continuation {
            self.flush_into(timestamp, rows);
            self.pending = Some(PendingMessage::User(UserChunks {
                id: id.to_owned(),
                text: String::new(),
                images: Vec::new(),
            }));
        }
        self.continuation = false;
        let Some(PendingMessage::User(user)) = &mut self.pending else {
            return Err("fx history continuation did not resume a user message".into());
        };
        id.clone_into(&mut user.id);
        match update.get("content") {
            Some(Value::Object(content))
                if content.get("type").and_then(Value::as_str) == Some("image") =>
            {
                let Some(data) = content
                    .get("data")
                    .and_then(Value::as_str)
                    .filter(|data| !data.is_empty())
                else {
                    return Ok(());
                };
                let Some(mime) = content
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .filter(|mime| !mime.is_empty())
                else {
                    return Ok(());
                };
                let data = if data.starts_with("data:") {
                    data.to_owned()
                } else {
                    format!("data:{mime};base64,{data}")
                };
                user.images.push(ChatImage {
                    data,
                    name: format!("image-{}", user.images.len() + 1),
                    mime_type: None,
                });
            }
            content => user.append_text(&acp_content_text(content.unwrap_or(&Value::Null))),
        }
        Ok(())
    }

    fn merge_snapshot(snapshot: &mut Map<String, Value>, update: &Map<String, Value>) {
        for (key, value) in update {
            if key == "content" || value.is_null() || (key == "name" && value.as_str() == Some(""))
            {
                continue;
            }
            snapshot.insert(key.clone(), value.clone());
        }
    }

    fn make_room_for_tool(&mut self) -> ExecutorResult<()> {
        if self.tools.len() < MAX_TOOL_ENTRIES_PER_SESSION {
            return Ok(());
        }
        let index = self
            .tools
            .iter()
            .position(|(_, tool)| tool.can_evict())
            .ok_or_else(|| {
                format!(
                    "fx session has more than {MAX_TOOL_ENTRIES_PER_SESSION} unresolved tool calls"
                )
            })?;
        let _ = self.tools.shift_remove_index(index);
        Ok(())
    }

    fn merge_content(
        tool: &mut ToolState,
        update: &Map<String, Value>,
        terminal: bool,
        subagent_report: bool,
    ) {
        let Some(content) = update.get("content").and_then(Value::as_array) else {
            return;
        };
        if terminal && !subagent_report || !terminal && update.get("status").is_some() {
            tool.content.clear();
        }
        tool.content.extend(content.iter().cloned());
    }

    fn start_tool(
        &mut self,
        id: &str,
        update: &Map<String, Value>,
        timestamp: &str,
        rows: &mut Vec<ChatMessage>,
    ) -> ExecutorResult<()> {
        let ambiguous_reuse = match self.tools.get_mut(id) {
            Some(previous) if !previous.is_terminal() => {
                Self::merge_snapshot(&mut previous.snapshot, update);
                return Ok(());
            }
            Some(previous) => previous.phase == ToolPhase::Ambiguous || previous.is_subagent(),
            None => false,
        };
        let mut snapshot = Map::new();
        Self::merge_snapshot(&mut snapshot, update);
        let message = fx_tool_use(ToolSurface::Transcript, id, &snapshot, timestamp)?;
        if message.is_none() && !ambiguous_reuse {
            self.tools.shift_remove(id);
            return Ok(());
        }
        if !self.tools.contains_key(id) {
            self.make_room_for_tool()?;
        }
        self.flush_into(timestamp, rows);
        self.tools.shift_remove(id);
        let phase = if ambiguous_reuse {
            ToolPhase::Ambiguous
        } else {
            ToolPhase::Active
        };
        let mut tool = ToolState::new(snapshot, phase);
        if let Some(ToolUseChatMessage::AskUserQuestion { questions, .. }) = &message {
            tool.questions = Some(
                questions
                    .iter()
                    .map(|q| (q.id.clone(), q.prompt.clone()))
                    .collect(),
            );
        }
        self.tools.insert(id.to_owned(), tool);
        if let Some(message) = message {
            rows.push(ChatMessage::ToolUse(message));
        }
        if ambiguous_reuse {
            rows.push(ChatMessage::Error(ErrorMessage {
                timestamp: timestamp.to_owned(),
                content: format!(
                    "Vercel fx reused subagent tool call ID `{id}` after it completed; later updates for this ID cannot be attributed safely."
                ),
            }));
        }
        Ok(())
    }

    fn tool_update(
        &mut self,
        update: &Map<String, Value>,
        timestamp: &str,
        start: bool,
        rows: &mut Vec<ChatMessage>,
    ) -> ExecutorResult<()> {
        let Some(id) = update
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return Ok(());
        };
        if start {
            self.start_tool(id, update, timestamp, rows)?;
        }
        let Some(tool) = self.tools.get_mut(id) else {
            return Ok(());
        };
        if tool.phase == ToolPhase::Ambiguous {
            return Ok(());
        }
        if !start {
            Self::merge_snapshot(&mut tool.snapshot, update);
        }
        let status = update.get("status").and_then(Value::as_str);
        let terminal = status.is_some_and(is_acp_terminal_tool_status);
        let subagent = tool.is_subagent();
        let subagent_report = subagent && tool.is_terminal();
        if subagent_report && tool.last_terminal.as_ref() == Some(update) {
            return Ok(());
        }
        if tool.phase == ToolPhase::Emitted {
            if subagent && matches!(status, None | Some("completed")) {
                let content = late_report_text(update);
                if !trim(&content).is_empty() {
                    tool.last_terminal = Some(update.clone());
                    self.flush_into(timestamp, rows);
                    rows.push(ChatMessage::Notice(TranscriptNoticeMessage {
                        timestamp: timestamp.to_owned(),
                        content,
                        detail: None,
                        title: Some(format!("Late fx subagent report for call {id}")),
                    }));
                }
            }
            return Ok(());
        }
        if terminal && !subagent_report {
            self.flush_into(timestamp, rows);
        }
        let Some(tool) = self.tools.get_mut(id) else {
            return Ok(());
        };
        Self::merge_content(tool, update, terminal, subagent_report);
        if terminal {
            tool.last_terminal = Some(update.clone());
            if subagent {
                tool.phase = ToolPhase::PendingResult;
            } else {
                rows.push(tool.result(timestamp, id));
                tool.phase = ToolPhase::Emitted;
            }
        }
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        params: &Map<String, Value>,
        timestamp: &str,
    ) -> ExecutorResult<Vec<ChatMessage>> {
        let update = as_object(params.get("update").unwrap_or(&Value::Null));
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if self.continuation
            && !(kind == "user_message_chunk"
                && matches!(self.pending, Some(PendingMessage::User(_))))
        {
            self.continuation = false;
            return Err("fx history continuation did not resume its user message".into());
        }
        let mut rows = Vec::new();
        match kind {
            "user_message_chunk" if self.include_users => {
                self.append_user(update, timestamp, &mut rows)?
            }
            "user_message_chunk" => self.flush_into(timestamp, &mut rows),
            "agent_message" | "agent_message_chunk" | "agent_thought" | "agent_thought_chunk" => {
                self.append_text(
                    kind,
                    update.get("messageId").and_then(Value::as_str),
                    &acp_content_text(update.get("content").unwrap_or(&Value::Null)),
                    timestamp,
                    &mut rows,
                );
            }
            "tool_call" => self.tool_update(update, timestamp, true, &mut rows)?,
            "tool_call_update" => self.tool_update(update, timestamp, false, &mut rows)?,
            _ => {}
        }
        Ok(rows)
    }

    fn permission_tool(
        &self,
        raw: &Map<String, Value>,
        timestamp: &str,
    ) -> Option<ToolUseChatMessage> {
        let id = raw.get("toolCallId")?.as_str()?;
        let mut snapshot = self
            .tools
            .get(id)
            .map(|tool| tool.snapshot.clone())
            .unwrap_or_default();
        Self::merge_snapshot(&mut snapshot, raw);
        fx_tool_use(ToolSurface::Permission, id, &snapshot, timestamp)
            .ok()
            .flatten()
    }
}

#[derive(Default)]
pub(crate) struct FxAcpEventConverter {
    sessions: RefCell<IndexMap<String, EventNormalizer>>,
}

impl FxAcpEventConverter {
    fn failure(
        converter: &mut EventNormalizer,
        timestamp: &str,
        error: Box<dyn std::error::Error>,
    ) -> Vec<ChatMessage> {
        let mut rows = converter.flush(timestamp);
        rows.push(ChatMessage::Error(ErrorMessage {
            timestamp: timestamp.to_owned(),
            content: format!("Vercel fx sent an update Garcon could not convert: {error}"),
        }));
        rows
    }
}

impl AcpEventConverter for FxAcpEventConverter {
    fn begin_turn(&self, session_id: &str) {
        let mut sessions = self.sessions.borrow_mut();
        let session = sessions
            .entry(session_id.to_owned())
            .or_insert_with(|| EventNormalizer::new(false));
        session.pending = None;
        session.preceding.clear();
        session.continuation = false;
    }

    fn from_session_update(
        &self,
        notification: &Map<String, Value>,
        context: &AcpSessionUpdateContext,
    ) -> Vec<ChatMessage> {
        let mut sessions = self.sessions.borrow_mut();
        let session = sessions
            .entry(context.session_id.clone())
            .or_insert_with(|| EventNormalizer::new(false));
        match session.push(notification, &context.timestamp) {
            Ok(rows) => rows,
            Err(error) => Self::failure(session, &context.timestamp, error),
        }
    }

    fn permission_tool_use(
        &self,
        tool_call: &Map<String, Value>,
        context: &AcpSessionUpdateContext,
    ) -> Option<ToolUseChatMessage> {
        self.sessions
            .borrow_mut()
            .entry(context.session_id.clone())
            .or_insert_with(|| EventNormalizer::new(false))
            .permission_tool(tool_call, &context.timestamp)
    }

    fn flush_pending(
        &self,
        context: &AcpSessionUpdateContext,
        _boundary: &AcpRuntimeBoundary,
    ) -> Vec<ChatMessage> {
        self.sessions
            .borrow_mut()
            .get_mut(&context.session_id)
            .map_or_else(Vec::new, |session| session.flush(&context.timestamp))
    }

    fn end_turn(&self, session_id: &str, context: &AcpSessionUpdateContext) -> Vec<ChatMessage> {
        self.sessions
            .borrow_mut()
            .get_mut(session_id)
            .map_or_else(Vec::new, |session| session.flush(&context.timestamp))
    }

    fn release_session(&self, session_id: &str) {
        self.sessions.borrow_mut().shift_remove(session_id);
    }
}
