use std::cell::{Ref, RefCell, RefMut};
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use garcon_agents_common::execution::runtime_events::{AgentRuntimeEvent, AgentRuntimeOperation};
use garcon_base::log::AgentLogger;
use garcon_contract::chat_modes::PermissionMode;
use garcon_js::{json::is_truthy, utf16};
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;

use super::prompt_response::TurnFinalResponse;
use super::sse_events::{
    OpenCodeAssistantTerminal, SseEvent, is_compaction_assistant, is_final_finish,
};
use crate::logging::log_fields;

pub struct TurnContextData {
    pub operation: AgentRuntimeOperation,
    pub final_response: Option<TurnFinalResponse>,
    pub compaction: bool,
    pub manual_compaction_boundary_published: bool,
    pub provider_message_id: Option<String>,
    pub provider_prompt_part_id: String,
    pub prompt_returned: bool,
    latest_step: Option<AssistantStep>,
    pub provider_prompt_request_completed: bool,
    pub provider_steering_delivery_unconfirmed: bool,
    pub last_retry_notice_key: Option<String>,
    pub provider_continuation_message_ids: IndexSet<String>,
    pub automatic_compaction_message_ids: IndexSet<String>,
    pub recent_event_ids: IndexSet<String>,
    pub provider_steering_part_ids: IndexSet<String>,
    pub pending_steering_message_ids: IndexSet<String>,
    pub observed_user_message_ids: IndexSet<String>,
    pub assistant_message_ids: IndexSet<String>,
    pub assistant_terminals: IndexMap<String, OpenCodeAssistantTerminal>,
    pub published_part_ids: IndexSet<String>,
    pub message_roles: IndexMap<String, String>,
    pub assistant_part_types: IndexMap<String, String>,
}

struct AssistantStep {
    id: String,
    created: Option<u64>,
    finished: bool,
    tools: IndexSet<String>,
}

impl TurnContextData {
    pub(crate) fn assistant_stopped(&self) -> bool {
        let Some(step) = &self.latest_step else {
            return false;
        };
        match self.assistant_terminals.get(&step.id) {
            Some(
                OpenCodeAssistantTerminal::Failed { .. }
                | OpenCodeAssistantTerminal::Aborted { .. },
            ) => true,
            _ => {
                step.finished
                    && step.tools.is_empty()
                    && self.pending_steering_message_ids.is_empty()
            }
        }
    }

    fn observe_step(&mut self, id: &str, info: &Value) {
        let created = info["time"]["created"].as_u64();
        let finished = is_final_finish(info["finish"].as_str());
        if let Some(step) = &mut self.latest_step {
            if id == step.id {
                step.finished |= finished;
                step.created = step.created.or(created);
                return;
            }
            if self.assistant_message_ids.contains(id)
                || matches!((created, step.created), (Some(next), Some(current)) if (next, id) < (current, step.id.as_str()))
            {
                return;
            }
        }
        self.latest_step = Some(AssistantStep {
            id: id.to_owned(),
            created,
            finished,
            tools: IndexSet::new(),
        });
    }

    fn observe_tool(&mut self, message_id: &str, part: &Value) {
        let Some(step) = self
            .latest_step
            .as_mut()
            .filter(|step| step.id == message_id)
        else {
            return;
        };
        let Some(id) = part["id"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        let state = &part["state"];
        if is_truthy(&part["metadata"]["providerExecuted"])
            || (state["status"] == "error" && state["metadata"]["interrupted"] == true)
        {
            step.tools.shift_remove(id);
        } else {
            step.tools.insert(id.to_owned());
        }
    }
}

impl fmt::Debug for TurnContextData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenCodeTurnContext")
            .field("run_id", &self.operation.run_id)
            .field("provider_prompt_part_id", &self.provider_prompt_part_id)
            .field("provider_message_id", &self.provider_message_id)
            .finish_non_exhaustive()
    }
}

pub type OpenCodeTurnContext = Shared<TurnContextData>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    Running,
    Completed,
    Aborted,
}

#[derive(Debug, PartialEq)]
pub struct SessionData {
    pub status: SessionStatus,
    pub aborting: Option<bool>,
    pub chat_id: String,
    pub model: Option<String>,
    pub thinking_variant: Option<String>,
    pub permission_mode: PermissionMode,
    pub directory: Option<String>,
    pub started_at: String,
    pub last_activity_at: f64,
    pub provider_work_requires_quiescence: bool,
    pub active_steering_deliveries: usize,
    pub deferred_terminal: Option<OpenCodeAssistantTerminal>,
    pub pending_steering_revert_message_id: Option<String>,
    pub turn: OpenCodeTurnContext,
}

pub type OpenCodeSession = Shared<SessionData>;

pub struct Shared<T>(Rc<RefCell<T>>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Self(Rc::new(RefCell::new(value)))
    }

    pub fn ptr_eq(left: &Self, right: &Self) -> bool {
        Rc::ptr_eq(&left.0, &right.0)
    }

    pub fn borrow(&self) -> Ref<'_, T> {
        self.0.borrow()
    }

    pub fn borrow_mut(&self) -> RefMut<'_, T> {
        self.0.borrow_mut()
    }
}

impl<T> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        Self::ptr_eq(self, other)
    }
}

impl<T> Eq for Shared<T> {}

impl<T> Hash for Shared<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Rc::as_ptr(&self.0) as usize).hash(state);
    }
}

impl<T: fmt::Debug> fmt::Debug for Shared<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Shared").field(&self.0).finish()
    }
}

pub struct ActivateTurnInput {
    pub chat_id: String,
    pub model: Option<String>,
    pub thinking_variant: Option<String>,
    pub permission_mode: PermissionMode,
    pub directory: Option<String>,
    pub turn: OpenCodeTurnContext,
}

pub fn relocate_open_code_session(session: &OpenCodeSession, directory: &str, now_ms: f64) {
    let mut session = session.borrow_mut();
    session.directory = Some(directory.to_owned());
    session.last_activity_at = now_ms;
}

pub fn activate_open_code_session_turn(
    session: &OpenCodeSession,
    input: ActivateTurnInput,
    now_ms: f64,
) {
    let mut session = session.borrow_mut();
    session.status = SessionStatus::Running;
    session.aborting = Some(false);
    session.provider_work_requires_quiescence = false;
    session.active_steering_deliveries = 0;
    session.deferred_terminal = None;
    session.chat_id = input.chat_id;
    session.model = input.model;
    session.thinking_variant = input.thinking_variant;
    session.permission_mode = input.permission_mode;
    session.directory = input.directory;
    session.last_activity_at = now_ms;
    session.turn = input.turn;
}

const RECENT_EVENT_ID_LIMIT: usize = 512;

pub fn create_open_code_turn_context(
    operation: AgentRuntimeOperation,
    compaction: bool,
    new_id: &dyn Fn() -> String,
) -> OpenCodeTurnContext {
    OpenCodeTurnContext::new(TurnContextData {
        operation,
        compaction,
        final_response: None,
        manual_compaction_boundary_published: false,
        provider_message_id: None,
        provider_prompt_part_id: create_open_code_prompt_part_id(new_id),
        prompt_returned: false,
        latest_step: None,
        provider_prompt_request_completed: false,
        provider_steering_delivery_unconfirmed: false,
        last_retry_notice_key: None,
        provider_continuation_message_ids: IndexSet::new(),
        automatic_compaction_message_ids: IndexSet::new(),
        recent_event_ids: IndexSet::new(),
        provider_steering_part_ids: IndexSet::new(),
        pending_steering_message_ids: IndexSet::new(),
        observed_user_message_ids: IndexSet::new(),
        assistant_message_ids: IndexSet::new(),
        assistant_terminals: IndexMap::new(),
        published_part_ids: IndexSet::new(),
        message_roles: IndexMap::new(),
        assistant_part_types: IndexMap::new(),
    })
}

pub fn open_code_turn_requires_provider_quiescence(turn: &OpenCodeTurnContext) -> bool {
    let turn = turn.borrow();
    !turn.provider_prompt_request_completed
        || turn.provider_steering_delivery_unconfirmed
        || !turn.pending_steering_message_ids.is_empty()
}

pub(crate) fn create_open_code_prompt_part_id(new_id: &dyn Fn() -> String) -> String {
    format!("prt_{}", new_id().replace('-', ""))
}

pub fn observe_open_code_steering_part(
    session: &OpenCodeSession,
    event: &SseEvent,
) -> Option<String> {
    if event.kind != "message.part.updated" {
        return None;
    }
    let part = event.property("part");
    let part_id = part["id"].as_str().unwrap_or_default();
    let message_id = part["messageID"].as_str().unwrap_or_default();
    if part_id.is_empty() || message_id.is_empty() {
        return None;
    }
    let session = session.borrow();
    let mut turn = session.turn.borrow_mut();
    if !turn.provider_steering_part_ids.shift_remove(part_id) {
        return None;
    }
    turn.provider_continuation_message_ids
        .insert(message_id.to_owned());
    turn.pending_steering_message_ids
        .insert(message_id.to_owned());
    Some(part_id.to_owned())
}

pub fn accept_unique_open_code_turn_event(
    turn: &OpenCodeTurnContext,
    event: &SseEvent,
    logger: &dyn AgentLogger,
) -> bool {
    if !matches!(
        event.kind.as_str(),
        "message.updated"
            | "message.part.updated"
            | "message.part.delta"
            | "permission.asked"
            | "question.asked"
            | "session.status"
            | "session.error"
            | "session.compacted"
    ) {
        return true;
    }
    let Some(event_id) = event.id.as_deref().filter(|id| !id.is_empty()) else {
        logger.warn(
            "Ignoring OpenCode event without an event ID",
            Some(&log_fields([(
                "eventType",
                Value::String(event.kind.clone()),
            )])),
        );
        return false;
    };
    let replayed = {
        let mut turn = turn.borrow_mut();
        if turn.recent_event_ids.insert(event_id.to_owned()) {
            if turn.recent_event_ids.len() > RECENT_EVENT_ID_LIMIT {
                turn.recent_event_ids.shift_remove_index(0);
            }
            false
        } else {
            true
        }
    };
    if replayed {
        logger.debug(
            "Ignoring replayed OpenCode event",
            Some(&log_fields([
                ("eventType", Value::String(event.kind.clone())),
                ("eventId", Value::String(event_id.to_owned())),
            ])),
        );
    }
    !replayed
}

pub fn open_code_event_belongs_to_turn(
    turn: &OpenCodeTurnContext,
    event: &SseEvent,
    publish: &dyn Fn(&AgentRuntimeOperation, AgentRuntimeEvent),
) -> bool {
    match event.kind.as_str() {
        "message.updated" => {
            let info = event.property("info");
            let message_id = info["id"].as_str().unwrap_or_default();
            if info["role"].as_str() == Some("user") {
                if !message_id.is_empty() {
                    turn.borrow_mut()
                        .observed_user_message_ids
                        .insert(message_id.to_owned());
                }
                return false;
            }
            let (has_source, parent_is_source, parent_continues) = {
                let turn = turn.borrow();
                let parent = &info["parentID"];
                (
                    turn.provider_message_id.is_some(),
                    turn.provider_message_id.as_deref() == parent.as_str(),
                    parent.as_str().is_some_and(|parent| {
                        turn.provider_continuation_message_ids.contains(parent)
                    }),
                )
            };
            if info["role"].as_str() != Some("assistant")
                || !has_source
                || !parent_is_source && !parent_continues
                || message_id.is_empty()
            {
                return false;
            }
            let parent_id = info["parentID"].as_str().unwrap_or_default();
            let mut turn = turn.borrow_mut();
            if info.as_object().is_some_and(is_compaction_assistant) {
                if !turn.compaction {
                    if !turn.automatic_compaction_message_ids.contains(parent_id) {
                        return false;
                    }
                    if turn.assistant_terminals.contains_key(message_id) {
                        return false;
                    }
                    turn.automatic_compaction_message_ids
                        .insert(message_id.to_owned());
                }
                turn.assistant_message_ids.insert(message_id.to_owned());
                return true;
            }
            if !turn.automatic_compaction_message_ids.contains(message_id) {
                turn.observe_step(message_id, info);
            }
            turn.assistant_message_ids.insert(message_id.to_owned());
            turn.pending_steering_message_ids
                .retain(|pending| utf16::cmp(pending, parent_id) == Ordering::Greater);
            true
        }
        "message.part.updated" => {
            let part = event.property("part");
            let message_id = part["messageID"].as_str().unwrap_or_default();
            let prompt_part_id = turn.borrow().provider_prompt_part_id.clone();
            if turn.borrow().provider_message_id.is_none() {
                if message_id.is_empty() || part["id"].as_str() != Some(prompt_part_id.as_str()) {
                    return false;
                }
                turn.borrow_mut().provider_message_id = Some(message_id.to_owned());
                let (compaction, operation) = {
                    let turn = turn.borrow();
                    (turn.compaction, turn.operation.clone())
                };
                if !compaction {
                    publish(&operation, AgentRuntimeEvent::Steerable);
                }
                return false;
            }
            let mut turn = turn.borrow_mut();
            if message_id.is_empty()
                || turn.observed_user_message_ids.contains(message_id)
                || !turn.assistant_message_ids.contains(message_id)
            {
                return false;
            }
            if part["type"] == "tool" {
                turn.observe_tool(message_id, part);
            }
            true
        }
        "message.part.delta" => event
            .property("messageID")
            .as_str()
            .is_some_and(|message_id| turn.borrow().assistant_message_ids.contains(message_id)),
        _ => true,
    }
}

pub fn should_warn_for_unrouted_open_code_event(event_type: &str, managed_session: bool) -> bool {
    if !managed_session && matches!(event_type, "message.updated" | "message.part.updated") {
        return false;
    }
    matches!(
        event_type,
        "message.updated"
            | "message.part.updated"
            | "message.part.delta"
            | "permission.asked"
            | "question.asked"
            | "session.error"
    )
}
