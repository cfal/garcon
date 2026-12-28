use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use futures::FutureExt;
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload, chat_modes::PermissionMode,
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    resources::ExecutorResult,
};
use garcon_js::json::is_truthy;
use garcon_js::json::to_js_string;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::{
    operation_routes::{OpenCodeOperationEventSource, Route},
    permission_tool_converter::convert_opencode_permission_tool,
    questions::{
        ApprovalFailure, OpenCodeAutomaticDecision, OpenCodeQuestionController,
        OpenCodeQuestionControllerOptions, PendingOpenCodeDecision,
    },
    sdk_client::{OpenCodeClient, OpenCodeRequest},
    sdk_result::{OpenCodeRequestScope, throw_open_code_result_error},
    sse_events::SseEvent,
    turn_events::SessionStatus,
};
use crate::logging::log_fields;

pub const OPENCODE_PERMISSION_KEYS: &[&str] = &[
    "read",
    "edit",
    "glob",
    "grep",
    "shell",
    "subagent",
    "skill",
    "todowrite",
    "request_secret",
    "webfetch",
    "websearch",
    "external_directory",
    "question",
    "execute",
    "generate_image",
    "generate_video",
    "machine_forward",
    "artifact_publish",
    "opencode_watch_mcp_event",
    "opencode_list_mcp_events",
    "opencode_list_mcp_resources",
    "opencode_read_mcp_resource",
];

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PermissionRule {
    pub permission: &'static str,
    pub pattern: &'static str,
    pub action: &'static str,
}

pub fn map_permission_mode(mode: &str) -> Vec<PermissionRule> {
    let rule = |permission: &'static str, action: &'static str| PermissionRule {
        permission,
        pattern: "*",
        action,
    };
    if mode == "bypassPermissions" {
        return OPENCODE_PERMISSION_KEYS
            .iter()
            .map(|permission| rule(permission, "allow"))
            .chain([rule("opencode_session_move", "deny")])
            .collect();
    }
    let edit_and_fetch = if mode == "acceptEdits" {
        "allow"
    } else {
        "ask"
    };
    let mut rules = vec![
        rule("edit", edit_and_fetch),
        rule("shell", "ask"),
        rule("external_directory", "ask"),
        rule("webfetch", edit_and_fetch),
        rule("opencode_session_create", "deny"),
        rule("opencode_session_prompt", "deny"),
        rule("opencode_session_interrupt", "deny"),
        rule("opencode_session_rename", "deny"),
        rule("opencode_session_read", "deny"),
        rule("opencode_session_search", "deny"),
        rule("opencode_session_move", "deny"),
        rule("opencode_worktree_create", "deny"),
        rule("automation_create", "deny"),
        rule("automation_update", "deny"),
        rule("automation_list", "deny"),
        rule("automation_pause", "deny"),
        rule("automation_resume", "deny"),
        rule("automation_delete", "deny"),
        rule("opencode_artifact_delete", "deny"),
        rule("machine_unforward", "deny"),
    ];
    if mode == "acceptEdits" {
        rules.extend(["/*", "?:/*"].map(|pattern| PermissionRule {
            pattern,
            ..rule("edit", "ask")
        }));
    }
    rules
}

pub fn map_permission_decision(decision: Option<&Value>) -> &'static str {
    let allow = decision.is_some_and(|decision| is_truthy(&decision["allow"]));
    let always_allow = decision.is_some_and(|decision| is_truthy(&decision["alwaysAllow"]));
    permission_reply(allow, always_allow)
}

fn permission_reply(allow: bool, always_allow: bool) -> &'static str {
    match (allow, always_allow) {
        (true, true) => "always",
        (true, false) => "once",
        (false, _) => "reject",
    }
}

fn reply_reason(reply: &str) -> &'static str {
    match reply {
        "reject" => "provider-replied-reject",
        "always" => "provider-replied-always",
        "once" => "provider-replied-once",
        _ => "cancelled",
    }
}

pub type OpenCodeDecisionControllerOptions = OpenCodeQuestionControllerOptions;

pub struct OpenCodeDecisionController {
    options: Rc<OpenCodeDecisionControllerOptions>,
    pending: RefCell<IndexMap<String, Rc<PendingPermission>>>,
    automatic: RefCell<std::collections::HashSet<(String, String)>>,
    questions: Rc<OpenCodeQuestionController>,
}

struct PendingPermission {
    decision: PendingOpenCodeDecision,
    native_session_id: Option<String>,
    answer: Cell<AnswerState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnswerState {
    Pending,
    Answering(&'static str),
    Replied {
        expected: &'static str,
        reason: &'static str,
    },
}

impl AnswerState {
    pub(crate) fn record_reply(answer: &Cell<Self>, reason: &'static str) -> bool {
        match answer.get() {
            Self::Pending => return false,
            Self::Answering(expected) => answer.set(Self::Replied { expected, reason }),
            Self::Replied { .. } => {}
        }
        true
    }

    pub(crate) fn cancellation(self, unanswered: Option<&str>) -> Option<&str> {
        match self {
            Self::Pending => unanswered,
            Self::Replied { expected, reason } if expected != reason => Some(reason),
            _ => None,
        }
    }
}

fn not_pending() -> AgentCallError {
    AgentCallError::new(
        AgentDeliveryOutcome::Rejected,
        "OpenCode permission occurrence is no longer pending",
    )
}

impl OpenCodeDecisionController {
    pub fn new(options: OpenCodeDecisionControllerOptions) -> Rc<Self> {
        let options = Rc::new(options);
        Rc::new(Self {
            questions: OpenCodeQuestionController::new(options.clone()),
            options,
            pending: RefCell::default(),
            automatic: RefCell::default(),
        })
    }

    pub fn idle(&self) -> bool {
        self.pending.borrow().is_empty() && self.questions.idle()
    }

    pub fn handle(
        self: &Rc<Self>,
        client: Rc<dyn OpenCodeClient>,
        event: &SseEvent,
        source: &OpenCodeOperationEventSource,
        route: &Route,
    ) -> bool {
        if event.kind == "question.asked" {
            self.questions.handle(client, event, source, route);
            return true;
        }
        if event.kind != "permission.asked" {
            return false;
        }
        let message_id = event.property("tool")["messageID"].as_str();
        if !source.is_task_child()
            && let Some(message_id) =
                message_id.filter(|id| !route.turn.borrow().assistant_message_ids.contains(*id))
        {
            self.options.logger.warn(
                "Ignoring an OpenCode permission for a message outside its turn",
                Some(&log_fields([
                    ("agentSessionId", json!(route.session_id)),
                    ("eventId", json!(event.id)),
                    ("toolMessageId", json!(message_id)),
                ])),
            );
            return true;
        }
        let Some(permission) = extract_permission_request(event) else {
            return true;
        };
        if route.approval_mode.get() == PermissionMode::ManualBypass {
            let key = (
                source.session_id().to_owned(),
                permission.request_id.clone(),
            );
            if !self.automatic.borrow_mut().insert(key.clone()) {
                return true;
            }
            let cleanup = garcon_base::panic_containment::defer({
                let controller = self.clone();
                let key = key.clone();
                move || {
                    controller.automatic.borrow_mut().remove(&key);
                }
            });
            let reconcile = {
                let controller = self.clone();
                let client = client.clone();
                let route = route.clone();
                let key = key.clone();
                move |outcome| {
                    async move {
                        let _cleanup = cleanup;
                        if !controller.automatic.borrow().contains(&key) {
                            return;
                        }
                        match outcome {
                            ApprovalFailure::NotSent => {
                                controller.ask(&route, Some(key.0), permission)
                            }
                            ApprovalFailure::Unconfirmed => {
                                controller.reconcile_approval(client, &route, &key).await
                            }
                        }
                    }
                    .boxed_local()
                }
            };
            self.options.run_automatic_decision(
                client,
                route,
                &key.0,
                key.1,
                OpenCodeAutomaticDecision::ManualBypass(Box::new(reconcile)),
            );
            return true;
        }
        self.ask(
            route,
            event.property("sessionID").as_str().map(str::to_owned),
            permission,
        );
        true
    }

    async fn reconcile_approval(
        self: &Rc<Self>,
        client: Rc<dyn OpenCodeClient>,
        route: &Route,
        key: &(String, String),
    ) {
        let result = self
            .options
            .run_request(
                client,
                "OpenCode pending permissions",
                OpenCodeRequest::PermissionList,
                Map::from_iter([("sessionID".to_owned(), json!(key.0))]),
                &OpenCodeRequestScope {
                    directory: route.directory.clone(),
                },
                Some(route.request_abort_controller.clone()),
            )
            .await;
        if !self.automatic.borrow().contains(key)
            || route.request_abort_controller.aborted()
            || !(self.options.get_session)(&route.session_id).is_some_and(|session| {
                let data = session.borrow();
                data.turn == route.turn
                    && data.status == SessionStatus::Running
                    && data.aborting != Some(true)
            })
        {
            return;
        }
        let pending = result
            .as_ref()
            .ok()
            .filter(|result| result["response"]["status"] == 200)
            .and_then(|result| result["data"].as_array())
            .filter(|requests| {
                requests.iter().all(|request| {
                    request["sessionID"] == key.0
                        && request["id"].as_str().is_some_and(|id| !id.is_empty())
                })
            })
            .map(|requests| requests.iter().any(|request| request["id"] == key.1));
        if pending != Some(false) {
            (self.options.stop_unconfirmed_approval)(&route.session_id);
        }
    }

    fn ask(
        self: &Rc<Self>,
        route: &Route,
        native_session_id: Option<String>,
        permission: OpenCodePermissionRequest,
    ) {
        let id = (self.options.new_id)();
        let pending = Rc::new(PendingPermission {
            decision: PendingOpenCodeDecision::new(route, id.clone(), permission.request_id),
            native_session_id,
            answer: Cell::new(AnswerState::Pending),
        });
        self.pending
            .borrow_mut()
            .insert(id.clone(), pending.clone());
        let tool = convert_opencode_permission_tool(
            &self.options.timestamp(),
            &id,
            &Value::Object(permission.tool_input),
        );
        let controller = Rc::downgrade(self);
        self.options.publish_request(
            &pending.decision,
            tool,
            Rc::new({
                let pending = pending.clone();
                move |decision| {
                    let controller = controller.upgrade();
                    let pending = pending.clone();
                    async move {
                        let controller = controller.ok_or_else(not_pending)?;
                        controller.resolve(pending, decision).await
                    }
                    .boxed_local()
                }
            }),
        );
    }

    pub fn handle_reply(&self, event: &SseEvent) {
        if event.kind != "permission.replied" {
            self.questions.handle_settlement(event);
            return;
        }
        let (Some(native_session_id), Some(request_id)) = (
            event.property("sessionID").as_str(),
            event.property("requestID").as_str(),
        ) else {
            return;
        };
        self.automatic
            .borrow_mut()
            .remove(&(native_session_id.to_owned(), request_id.to_owned()));
        let pending = self
            .pending
            .borrow()
            .values()
            .find(|pending| {
                pending.native_session_id.as_deref() == Some(native_session_id)
                    && pending.decision.original_request_id == request_id
            })
            .cloned();
        let Some(pending) = pending else { return };
        let reason = reply_reason(event.property("reply").as_str().unwrap_or_default());
        if !AnswerState::record_reply(&pending.answer, reason) {
            self.cancel(&pending, reason);
        }
    }

    fn remove(&self, pending: &PendingPermission) -> bool {
        let mut entries = self.pending.borrow_mut();
        let id = &pending.decision.occurrence_id;
        if !entries
            .get(id)
            .is_some_and(|current| std::ptr::eq(current.as_ref(), pending))
        {
            return false;
        }
        entries.shift_remove(id);
        true
    }

    fn retire(&self, pending: &PendingPermission, unanswered: Option<&str>) {
        if let Some(reason) = pending.answer.get().cancellation(unanswered) {
            self.cancel(pending, reason);
        } else {
            self.remove(pending);
        }
    }

    fn cancel(&self, pending: &PendingPermission, reason: &str) {
        if self.remove(pending) {
            self.options.publish_cancellation(&pending.decision, reason);
        }
    }

    pub fn cancel_for_session(&self, agent_session_id: &str, reason: &str) {
        let matching: Vec<_> = self
            .pending
            .borrow()
            .values()
            .filter(|pending| pending.decision.session_id == agent_session_id)
            .cloned()
            .collect();
        for pending in matching {
            self.retire(&pending, Some(reason));
        }
        self.questions.cancel_for_session(agent_session_id, reason);
    }

    pub fn clear(&self) {
        self.pending.borrow_mut().clear();
        self.questions.clear();
    }

    async fn resolve(
        &self,
        pending: Rc<PendingPermission>,
        decision: PermissionDecisionPayload,
    ) -> ExecutorResult<()> {
        if !self
            .pending
            .borrow()
            .get(&pending.decision.occurrence_id)
            .is_some_and(|current| Rc::ptr_eq(&pending, current))
            || pending.answer.get() != AnswerState::Pending
        {
            return Err(not_pending().into());
        }
        let reply = permission_reply(decision.allow, decision.always_allow == Some(true));
        let client = (self.options.get_client)().await?;
        if pending.answer.get() != AnswerState::Pending
            || !self
                .pending
                .borrow()
                .get(&pending.decision.occurrence_id)
                .is_some_and(|current| Rc::ptr_eq(&pending, current))
        {
            return Err(not_pending().into());
        }
        let mut body = Map::from_iter([
            (
                "sessionID".into(),
                json!(
                    pending
                        .native_session_id
                        .as_ref()
                        .unwrap_or(&pending.decision.session_id)
                ),
            ),
            (
                "requestID".to_owned(),
                Value::from(pending.decision.original_request_id.clone()),
            ),
            ("reply".to_owned(), Value::from(reply)),
        ]);
        if !decision.allow {
            body.insert("message".to_owned(), Value::from("User denied tool use"));
        }
        let expected = reply_reason(reply);
        pending.answer.set(AnswerState::Answering(expected));
        let _finish = garcon_base::panic_containment::defer(|| self.retire(&pending, None));
        let result = self
            .options
            .run_request(
                client,
                "OpenCode permission reply",
                OpenCodeRequest::PermissionReply,
                body,
                &pending.decision.scope,
                None,
            )
            .await?;
        if result["response"]["status"].as_u64() == Some(404) {
            let reason = match pending.answer.get() {
                AnswerState::Replied { reason, .. } => reason,
                _ => "cancelled",
            };
            self.cancel(&pending, reason);
            return Err(not_pending().into());
        }
        throw_open_code_result_error(&result, "OpenCode permission reply failed")?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenCodePermissionRequest {
    pub request_id: String,
    pub tool_input: Map<String, Value>,
}

#[cfg(test)]
mod tests;

pub fn extract_permission_request(event: &SseEvent) -> Option<OpenCodePermissionRequest> {
    if event.kind != "permission.asked" {
        return None;
    }
    let request_id = [event.property("requestID"), event.property("id")]
        .into_iter()
        .find(|value| is_truthy(value))?;
    let or_value = |key: &str| {
        let value = event.property(key);
        is_truthy(value).then(|| value.clone())
    };
    let or_null = |key: &str| or_value(key).unwrap_or(Value::Null);
    let or_empty_object = |key: &str| or_value(key).unwrap_or_else(|| Value::Object(Map::new()));
    let array_or_empty = |key: &str| event.property(key).as_array().cloned().unwrap_or_default();
    Some(OpenCodePermissionRequest {
        request_id: to_js_string(request_id).into_owned(),
        tool_input: Map::from_iter([
            ("permission".to_owned(), or_null("permission")),
            (
                "patterns".to_owned(),
                Value::Array(array_or_empty("patterns")),
            ),
            ("metadata".to_owned(), or_empty_object("metadata")),
            ("always".to_owned(), Value::Array(array_or_empty("always"))),
            ("tool".to_owned(), or_null("tool")),
        ]),
    })
}
