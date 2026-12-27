use std::cell::RefCell;
use std::mem;
use std::rc::Rc;

use garcon_agents_acp::event_converter::{
    AcpBlockingRequestToolUse, AcpCustomRequest, AcpCustomRequestOutcome, AcpEventConverter,
    AcpProvisionalAnswerReason, AcpRuntimeBoundary, AcpSessionUpdateContext,
    MAX_TOOL_ENTRIES_PER_SESSION, acp_content_text, as_object, evict_oldest_tool_entry,
    is_acp_terminal_tool_status,
};
use garcon_agents_acp::in_band_failure::{AcpInBandFailure, AcpSplitChunk, acp_output_update_type};
use garcon_contract::chat_types::{
    AssistantMessage, ChatMessage, ErrorMessage, ThinkingMessage, ToolUseChatMessage,
};
use garcon_interface::native_message_source::{
    NativeMessageSourceInput, NativeSourced, attach_native_message_source,
};
use garcon_js::{trim, trim_end};
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value};

use crate::question_form::{ASK_QUESTION_TOOL, ELICITATION_METHOD, QuestionForm, cancelled_reply};
use crate::tool_call_snapshot::{TrackedCall, merge_call, needs_more_evidence, tool_call_result};
use crate::tool_use_converter::{
    ToolUseRole, antigravity_tool_call, convert_antigravity_tool_use, convert_tool_use,
};

const WARNING_MARKER: &str = "\n\u{26a0} ";
const EXECUTOR_MARKER: &str = "\n\u{26a0} agent executor error: ";

struct DeferredCall {
    call: TrackedCall,
    preceding: Vec<ChatMessage>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum SegmentBoundary {
    #[default]
    None,
    CompareIds,
    Provisional,
}

enum QuestionClaim {
    Waiting { named: bool, approvals: usize },
    Asked(String),
    Answered(Map<String, Value>),
}

struct SessionState {
    assistant_text: String,
    segment_boundary: SegmentBoundary,
    restore_predecessor_answer: bool,
    assistant_message_id: Option<String>,
    answer_started: bool,
    thinking_text: String,
    failure: AcpInBandFailure,
    emitted_tool_ids: IndexSet<String>,
    completed_tool_ids: IndexSet<String>,
    calls: IndexMap<String, TrackedCall>,
    permissions: IndexMap<String, TrackedCall>,
    deferred: IndexMap<String, DeferredCall>,
    turn_questions: IndexMap<String, QuestionClaim>,
    ended_questions: Vec<String>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            assistant_text: String::new(),
            segment_boundary: SegmentBoundary::None,
            restore_predecessor_answer: false,
            assistant_message_id: None,
            answer_started: false,
            thinking_text: String::new(),
            failure: AcpInBandFailure::new(Rc::new(split_executor_error)),
            emitted_tool_ids: IndexSet::new(),
            completed_tool_ids: IndexSet::new(),
            calls: IndexMap::new(),
            permissions: IndexMap::new(),
            deferred: IndexMap::new(),
            turn_questions: IndexMap::new(),
            ended_questions: Vec::new(),
        }
    }
}

impl SessionState {
    fn has_published_call(&self, id: &str) -> bool {
        self.emitted_tool_ids.contains(id)
            || self.calls.contains_key(id)
            || self.completed_tool_ids.contains(id)
    }

    fn tracked_call(&self, id: &str) -> Option<&TrackedCall> {
        self.deferred
            .get(id)
            .map(|pending| &pending.call)
            .or_else(|| self.calls.get(id))
            .or_else(|| self.permissions.get(id))
    }

    fn track_question(&mut self, call: &TrackedCall, first_seen: bool) {
        let id = &call.tool_call_id;
        let name = call.name.as_deref();
        if call.is_mcp || name.is_some_and(|name| name != ASK_QUESTION_TOOL) {
            self.end_question(id);
        } else if let Some(claim) = self.turn_questions.get_mut(id) {
            if let QuestionClaim::Waiting { named, .. } = claim {
                *named |= name.is_some();
            }
        } else if first_seen && !self.has_published_call(id) {
            let claim = QuestionClaim::Waiting {
                named: name.is_some(),
                approvals: 0,
            };
            self.turn_questions.insert(id.clone(), claim);
            if self.turn_questions.len() > MAX_TOOL_ENTRIES_PER_SESSION
                && let Some(oldest) = self.turn_questions.keys().next().cloned()
            {
                self.end_question(&oldest);
            }
        }
    }

    fn await_approval(&mut self, id: &str) {
        if let Some(QuestionClaim::Waiting { approvals, .. }) = self.turn_questions.get_mut(id) {
            *approvals += 1;
        }
    }

    fn settle_approval(&mut self, id: &str, allowed: bool) {
        let last = match self.turn_questions.get(id) {
            Some(QuestionClaim::Waiting { approvals, .. }) if *approvals > 0 => *approvals == 1,
            _ => return,
        };
        if !allowed {
            self.end_question(id);
            return;
        }
        let known = last
            && self
                .tracked_call(id)
                .is_some_and(|call| call.name.is_some());
        if let Some(QuestionClaim::Waiting { named, approvals }) = self.turn_questions.get_mut(id) {
            *named = known;
            *approvals -= 1;
        }
    }

    fn end_question(&mut self, id: &str) -> Option<Map<String, Value>> {
        match self.turn_questions.shift_remove(id)? {
            QuestionClaim::Waiting { .. } => None,
            QuestionClaim::Asked(occurrence) => {
                self.ended_questions.push(occurrence);
                None
            }
            QuestionClaim::Answered(answers) => Some(answers),
        }
    }
}

fn remember_call(calls: &mut IndexMap<String, TrackedCall>, call: TrackedCall) {
    calls.insert(call.tool_call_id.clone(), call);
    evict_oldest_tool_entry(calls);
}

pub fn split_executor_error(text: &str) -> AcpSplitChunk {
    let index = if text.starts_with(EXECUTOR_MARKER) {
        Some(0)
    } else {
        text.rfind(EXECUTOR_MARKER)
    };
    if let Some(index) = index
        && (index == 0 || !trim_end(&text[index + 1..]).contains('\n'))
    {
        return AcpSplitChunk {
            text: text[..index].to_owned(),
            failure: Some(format!(
                "Antigravity {}",
                trim(&text[index + WARNING_MARKER.len()..])
            )),
        };
    }
    AcpSplitChunk {
        text: text.to_owned(),
        failure: None,
    }
}

#[derive(Default)]
pub struct AntigravityAcpEventConverter {
    sessions: Rc<RefCell<IndexMap<String, SessionState>>>,
}

impl AcpEventConverter for AntigravityAcpEventConverter {
    fn begin_turn(&self, id: &str) {
        let mut sessions = self.sessions.borrow_mut();
        let session = sessions.entry(id.to_owned()).or_default();
        session.assistant_text.clear();
        session.segment_boundary = SegmentBoundary::None;
        session.restore_predecessor_answer = false;
        session.assistant_message_id = None;
        session.answer_started = false;
        session.thinking_text.clear();
        session.failure.reset();
        session.turn_questions.clear();
        session.ended_questions.clear();
    }

    fn permission_tool_use(
        &self,
        raw: &Map<String, Value>,
        context: &AcpSessionUpdateContext,
    ) -> Option<ToolUseChatMessage> {
        let call = antigravity_tool_call(raw)?;
        let mut sessions = self.sessions.borrow_mut();
        let session = sessions.entry(context.session_id.clone()).or_default();
        let previous = session.tracked_call(&call.tool_call_id);
        let first_seen = previous.is_none();
        let resolved = merge_call(previous, call, None);
        session.track_question(&resolved, first_seen);
        session.await_approval(&resolved.tool_call_id);
        let tool = convert_tool_use(&context.timestamp, &resolved, ToolUseRole::Approval);
        if let Some(deferred) = session.deferred.get_mut(&resolved.tool_call_id) {
            deferred.call = resolved;
        } else if session.calls.contains_key(&resolved.tool_call_id) {
            remember_call(&mut session.calls, resolved);
        } else {
            remember_call(&mut session.permissions, resolved);
        }
        Some(tool)
    }

    fn custom_request_tool_use(
        &self,
        request: &AcpCustomRequest<'_>,
        context: &AcpSessionUpdateContext,
    ) -> AcpCustomRequestOutcome {
        if request.method != ELICITATION_METHOD {
            return Ok(None);
        }
        let params = as_object(request.params);
        if params.get("sessionId").and_then(Value::as_str) != Some(context.session_id.as_str()) {
            return Err("The elicitation does not belong to this session");
        }
        let tool_id = params
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut sessions = self.sessions.borrow_mut();
        let claim = sessions
            .get_mut(&context.session_id)
            .and_then(|session| session.turn_questions.get_mut(tool_id))
            .filter(|claim| {
                matches!(
                    claim,
                    QuestionClaim::Waiting {
                        named: true,
                        approvals: 0
                    }
                )
            })
            .ok_or("The elicitation does not belong to an open ask_question call")?;
        let form = QuestionForm::parse(params)?;
        *claim = QuestionClaim::Asked(request.permission_occurrence_id.to_owned());
        let tool = form.tool_use(&context.timestamp, tool_id);
        let tool_id = tool_id.to_owned();
        let sessions = Rc::clone(&self.sessions);
        let session_id = context.session_id.clone();
        Ok(Some(AcpBlockingRequestToolUse {
            tool,
            response_for_decision: Rc::new(move |decision| {
                let settled = form.settle(decision);
                if let Some(transcript) = settled.transcript
                    && let Some(session) = sessions.borrow_mut().get_mut(&session_id)
                    && let Some(claim) = session.turn_questions.get_mut(&tool_id)
                {
                    *claim = QuestionClaim::Answered(transcript);
                }
                settled.reply
            }),
            response_for_cancellation: Rc::new(|_| cancelled_reply()),
        }))
    }

    fn approval_settled(&self, session_id: &str, tool_call_id: &str, allowed: bool) {
        if let Some(session) = self.sessions.borrow_mut().get_mut(session_id) {
            session.settle_approval(tool_call_id, allowed);
        }
    }

    fn take_ended_custom_requests(&self, session_id: &str) -> Vec<String> {
        self.sessions
            .borrow_mut()
            .get_mut(session_id)
            .map(|session| mem::take(&mut session.ended_questions))
            .unwrap_or_default()
    }

    fn compare_prompt_boundary(&self, context: &AcpSessionUpdateContext) {
        let mut sessions = self.sessions.borrow_mut();
        let Some(session) = sessions.get_mut(&context.session_id) else {
            return;
        };
        session.restore_predecessor_answer = false;
        if session.segment_boundary == SegmentBoundary::None && !session.assistant_text.is_empty() {
            session.segment_boundary = SegmentBoundary::CompareIds;
        }
    }

    fn defer_prompt_boundary(&self, context: &AcpSessionUpdateContext) -> bool {
        let mut sessions = self.sessions.borrow_mut();
        let Some(session) = sessions.get_mut(&context.session_id) else {
            return false;
        };
        if session.segment_boundary == SegmentBoundary::Provisional {
            session.restore_predecessor_answer = false;
            return true;
        }
        if session.assistant_text.is_empty() || session.assistant_message_id.is_none() {
            return false;
        }
        session.segment_boundary = SegmentBoundary::Provisional;
        session.restore_predecessor_answer = true;
        true
    }

    fn take_provisional_answer(
        &self,
        context: &AcpSessionUpdateContext,
        reason: AcpProvisionalAnswerReason,
    ) -> Vec<ChatMessage> {
        let mut sessions = self.sessions.borrow_mut();
        let Some(session) = sessions.get_mut(&context.session_id) else {
            return Vec::new();
        };
        let take = match reason {
            AcpProvisionalAnswerReason::Terminal => {
                session.segment_boundary == SegmentBoundary::Provisional
            }
            AcpProvisionalAnswerReason::RefusedAfterPredecessor => {
                session.restore_predecessor_answer
            }
        };
        if !take {
            return Vec::new();
        }
        flush_segment(session, &context.timestamp)
    }

    fn from_session_update(
        &self,
        notification: &Map<String, Value>,
        context: &AcpSessionUpdateContext,
    ) -> Vec<ChatMessage> {
        let update = as_object(notification.get("update").unwrap_or(&Value::Null));
        let mut sessions = self.sessions.borrow_mut();
        let session = sessions.entry(context.session_id.clone()).or_default();
        let output_type = acp_output_update_type(update, |id| {
            session.has_published_call(id)
                || session.deferred.contains_key(id)
                || session.permissions.contains_key(id)
        });
        let restored = session.failure.continue_on(output_type.as_deref());
        let timestamp = &context.timestamp;
        let mut messages = if restored.is_empty() {
            Vec::new()
        } else {
            append_answer(session, &restored, timestamp)
        };
        let content = || acp_content_text(update.get("content").unwrap_or(&Value::Null));
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message" | "agent_message_chunk") => {
                let raw = content();
                if !raw.is_empty() {
                    messages.extend(compare_segment_update(session, update, timestamp));
                    session.assistant_message_id = update
                        .get("messageId")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                }
                let text = session.failure.offer(&raw);
                messages.extend(append_answer(session, &text, timestamp));
            }
            Some("agent_thought_chunk") => {
                let raw = content();
                if !raw.is_empty() {
                    messages.extend(compare_segment_update(session, update, timestamp));
                }
                session.thinking_text.push_str(&raw);
            }
            Some("tool_call" | "tool_call_update") => {
                messages.extend(tool_call_update(session, update, timestamp))
            }
            _ => {}
        }
        messages
    }

    fn end_turn(&self, id: &str, context: &AcpSessionUpdateContext) -> Vec<ChatMessage> {
        let mut sessions = self.sessions.borrow_mut();
        let Some(session) = sessions.get_mut(id) else {
            return Vec::new();
        };
        let timestamp = &context.timestamp;
        let mut rows = emit_deferred(session, timestamp, None);
        rows.extend(flush(session, timestamp));
        if let Some(content) = session.failure.take().filter(|text| !text.is_empty()) {
            rows.push(ChatMessage::Error(ErrorMessage {
                timestamp: timestamp.clone(),
                content,
            }));
        }
        rows
    }

    fn finish_prompt(&self, context: &AcpSessionUpdateContext) -> Vec<NativeSourced<ChatMessage>> {
        let entry_id = self
            .sessions
            .borrow_mut()
            .get_mut(&context.session_id)
            .and_then(|session| session.assistant_message_id.take());
        let mut messages: Vec<NativeSourced<ChatMessage>> = self
            .end_turn(&context.session_id, context)
            .into_iter()
            .map(NativeSourced::new)
            .collect();
        if let Some(entry_id) = entry_id
            && let Some(last) = messages.last_mut()
            && matches!(last.value, ChatMessage::Assistant(_))
        {
            attach_native_message_source(
                last,
                Some(NativeMessageSourceInput {
                    entry_id: Some(entry_id.as_str()),
                    ..Default::default()
                }),
            );
        }
        messages
    }

    fn release_session(&self, id: &str) {
        self.sessions.borrow_mut().shift_remove(id);
    }

    fn flush_pending(
        &self,
        context: &AcpSessionUpdateContext,
        boundary: &AcpRuntimeBoundary,
    ) -> Vec<ChatMessage> {
        let mut sessions = self.sessions.borrow_mut();
        let Some(session) = sessions
            .get_mut(&context.session_id)
            .filter(|session| !session.deferred.is_empty())
        else {
            return Vec::new();
        };
        let id = match boundary {
            AcpRuntimeBoundary::Stderr | AcpRuntimeBoundary::SteeringDelivery => {
                return emit_deferred(session, &context.timestamp, None);
            }
            AcpRuntimeBoundary::PermissionRequest { tool_call_id }
            | AcpRuntimeBoundary::PermissionSettlement { tool_call_id } => tool_call_id,
        };
        if session.has_published_call(id) {
            return Vec::new();
        }
        let mut rows = emit_deferred(session, &context.timestamp, Some(id));
        if let Some(target) = session.deferred.get_mut(id) {
            rows.append(&mut target.preceding);
        } else if matches!(boundary, AcpRuntimeBoundary::PermissionRequest { .. }) {
            rows.extend(flush(session, &context.timestamp));
        }
        rows
    }

    fn take_turn_failure(&self, id: &str) -> Option<String> {
        self.sessions.borrow_mut().get_mut(id)?.failure.take()
    }
}

fn compare_segment_update(
    session: &mut SessionState,
    update: &Map<String, Value>,
    timestamp: &str,
) -> Vec<ChatMessage> {
    if session.segment_boundary == SegmentBoundary::None {
        return Vec::new();
    }
    let next_id = update
        .get("messageId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let previous_id = session.assistant_message_id.as_deref();
    let changed =
        matches!((previous_id, next_id), (Some(previous), Some(next)) if previous != next);
    let missing = session.segment_boundary == SegmentBoundary::Provisional && next_id.is_none();
    if changed || missing {
        return flush_segment(session, timestamp);
    }
    if session.segment_boundary == SegmentBoundary::Provisional
        && previous_id.is_some()
        && previous_id == next_id
    {
        session.segment_boundary = SegmentBoundary::CompareIds;
    }
    Vec::new()
}

fn flush_segment(session: &mut SessionState, timestamp: &str) -> Vec<ChatMessage> {
    if session.segment_boundary == SegmentBoundary::None {
        return Vec::new();
    }
    let mut rows = emit_deferred(session, timestamp, None);
    rows.extend(flush(session, timestamp));
    rows
}

fn tool_call_update(
    session: &mut SessionState,
    update: &Map<String, Value>,
    timestamp: &str,
) -> Vec<ChatMessage> {
    let Some(parsed) = antigravity_tool_call(update)
        .filter(|parsed| !session.completed_tool_ids.contains(&parsed.tool_call_id))
    else {
        return Vec::new();
    };
    let id = parsed.tool_call_id.clone();
    let status = update
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let terminal = is_acp_terminal_tool_status(status);
    let previous = session.tracked_call(&id).cloned();
    let call = merge_call(previous.as_ref(), parsed, Some(update));
    session.track_question(&call, previous.is_none());
    session.permissions.shift_remove(&id);
    let mut messages = Vec::new();
    if !session.has_published_call(&id) {
        let row = convert_antigravity_tool_use(timestamp, &call);
        if !terminal && needs_more_evidence(&call, &row) {
            if let Some(pending) = session.deferred.get_mut(&id) {
                pending.call = call;
                return Vec::new();
            }
            return defer_call(session, call, timestamp);
        }
        messages.extend(emit_deferred(session, timestamp, Some(&id)));
        match session.deferred.shift_remove(&id) {
            Some(pending) => messages.extend(pending.preceding),
            None => messages.extend(flush(session, timestamp)),
        }
        messages.push(ChatMessage::ToolUse(row));
        remember(&mut session.emitted_tool_ids, id.clone());
    }
    if !terminal {
        remember_call(&mut session.calls, call);
        return messages;
    }
    messages.extend(emit_deferred(session, timestamp, None));
    messages.extend(flush(session, timestamp));
    remember(&mut session.completed_tool_ids, id.clone());
    session.calls.shift_remove(&id);
    let mut result = tool_call_result(timestamp, &call, update, status, previous.as_ref());
    if let Some(answers) = session.end_question(&id) {
        let mut content = match result.content.into_value() {
            Value::Object(content) => content,
            _ => Map::new(),
        };
        content.insert("toolUseResult".to_owned(), Value::Object(answers));
        result.content = Value::Object(content).into();
    }
    messages.push(ChatMessage::ToolResult(result));
    messages
}

fn defer_call(session: &mut SessionState, call: TrackedCall, timestamp: &str) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    if session.deferred.len() >= MAX_TOOL_ENTRIES_PER_SESSION
        && let Some((_, pending)) = session.deferred.shift_remove_index(0)
    {
        messages.extend(publish_deferred(session, timestamp, pending));
    }
    let mut preceding = flush(session, timestamp);
    if session.deferred.is_empty() {
        messages.append(&mut preceding);
    }
    session
        .deferred
        .insert(call.tool_call_id.clone(), DeferredCall { call, preceding });
    messages
}

fn emit_deferred(
    session: &mut SessionState,
    timestamp: &str,
    before_id: Option<&str>,
) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    while let Some((id, _)) = session.deferred.first() {
        if Some(id.as_str()) == before_id {
            break;
        }
        if let Some((_, pending)) = session.deferred.shift_remove_index(0) {
            messages.extend(publish_deferred(session, timestamp, pending));
        }
    }
    messages
}

fn publish_deferred(
    session: &mut SessionState,
    timestamp: &str,
    pending: DeferredCall,
) -> Vec<ChatMessage> {
    let DeferredCall {
        call,
        mut preceding,
    } = pending;
    remember(&mut session.emitted_tool_ids, call.tool_call_id.clone());
    preceding.push(ChatMessage::ToolUse(convert_antigravity_tool_use(
        timestamp, &call,
    )));
    remember_call(&mut session.calls, call);
    preceding
}

fn remember(ids: &mut IndexSet<String>, id: String) {
    ids.insert(id);
    evict_oldest_tool_entry(ids);
}

fn append_answer(session: &mut SessionState, text: &str, timestamp: &str) -> Vec<ChatMessage> {
    session.assistant_text.push_str(text);
    if session.answer_started || trim(text).is_empty() {
        return Vec::new();
    }
    session.answer_started = true;
    if session.deferred.is_empty() {
        flush_thinking(session, timestamp)
    } else {
        Vec::new()
    }
}

fn flush_thinking(session: &mut SessionState, timestamp: &str) -> Vec<ChatMessage> {
    let content = mem::take(&mut session.thinking_text);
    if trim(&content).is_empty() {
        return Vec::new();
    }
    vec![ChatMessage::Thinking(ThinkingMessage {
        timestamp: timestamp.to_owned(),
        content,
    })]
}

fn flush(session: &mut SessionState, timestamp: &str) -> Vec<ChatMessage> {
    session.segment_boundary = SegmentBoundary::None;
    session.restore_predecessor_answer = false;
    let mut messages = flush_thinking(session, timestamp);
    let content = mem::take(&mut session.assistant_text);
    session.assistant_message_id = None;
    if mem::take(&mut session.answer_started) {
        messages.push(ChatMessage::Assistant(AssistantMessage {
            timestamp: timestamp.to_owned(),
            content,
            questions: None,
        }));
    }
    messages
}
