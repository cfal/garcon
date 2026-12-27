mod permissions;
mod publication;
mod retirement;

use std::mem;

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_base::panic_containment::{
    PanicReport, contain_future, contain_sync, defer, test_fault,
};
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_contract::chat_types::{ChatMessage, ErrorMessage};
use garcon_interface::native_message_source::NativeSourced;
use garcon_interface::producer::{
    AgentFinalResponse, AgentProviderPermissionLifecycle, AgentRequestedPermission,
    AgentRunFailureDetail, AgentTerminalPermission,
};
use garcon_js::clock::to_iso_string;

use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, ProviderRunOutcome, RuntimePermissionResponse, runtime_event_type,
    runtime_rows,
};

use super::*;
use crate::client::AcpPromptSessionParams;
use crate::event_converter::{
    AcpBlockingRequestToolUse, AcpCustomRequest, AcpProvisionalAnswerReason, AcpRuntimeBoundary,
    AcpSessionUpdateContext, as_object, as_string,
};
use crate::policy::{AcpPrompt, configure_session_for};
use crate::protocol::{AcpJsonRpcId, AcpJsonRpcMessage};
use crate::runtime_helpers::{
    AcpPermissionChoice, automatic_permission_choice, fallback_permission_tool_use,
    permission_cancelled_outcome, permission_selection_outcome, select_permission_option,
};
use crate::runtime_session::AcpTurnContext;
use crate::runtime_types::mark_acp_execution_started;
use crate::transport::SentCallback;
use crate::turn_prompts::{AcpPromptBoundary, AcpTurnPromptEvents, AcpTurnPrompts};

const TURN_FAILED: &str = "ACP turn failed";

impl AcpAgentRuntime {
    pub(super) fn run_prompt(
        &self,
        session: SessionRef,
        request: AcpExecutionRequest,
        prompt: AcpPrompt,
        on_execution_started: Option<SentCallback>,
    ) -> ExecutorResult<LocalBoxFuture<'static, ExecutorResult<()>>> {
        assert_acp_execution_open(&request)?;
        self.0.shutdown.assert_open()?;
        let turn = self.create_turn(&session, &request);
        {
            let mut session = session.borrow_mut();
            session.pending_turn = Some(Rc::clone(&turn));
            session.state = RuntimeSessionState::Running;
        }
        self.bind_turn_source(&session, &turn);
        let unwind = TurnUnwind(Some(AbandonedTurn {
            runtime: self.clone(),
            session: Rc::clone(&session),
            turn: Rc::clone(&turn),
            admission: request
                .execution_admission
                .as_ref()
                .map(|admission| admission.signal().clone()),
        }));
        let runtime = self.clone();
        let work = async move {
            let execution_started = Rc::new(Cell::new(false));
            let dispatched = runtime
                .dispatch_prompt(
                    &session,
                    &turn,
                    &request,
                    &prompt,
                    on_execution_started,
                    Rc::clone(&execution_started),
                )
                .await;
            test_fault::maybe_panic("acp.turn");
            let aborted = turn.borrow().aborted;
            let admission_closed = request
                .execution_admission
                .as_ref()
                .is_some_and(|admission| admission.signal().is_cancelled());
            let failure_message = dispatched
                .as_ref()
                .err()
                .filter(|_| !aborted)
                .map(|error| humanize_error(error.as_ref()));
            let success = dispatched.is_ok() && !aborted;

            release_pending(&session, &turn);
            if execution_started.get() {
                if !success && can_route_source(&session, &turn) {
                    runtime.0.converter.take_turn_failure(&session.borrow().id);
                }
                runtime.emit_flushed_messages(&session, &turn);
            }
            {
                let mut session = session.borrow_mut();
                session.state = if aborted {
                    RuntimeSessionState::Aborted
                } else if !admission_closed
                    && failure_message
                        .as_ref()
                        .is_some_and(|message| !message.is_empty())
                {
                    RuntimeSessionState::Failed
                } else {
                    RuntimeSessionState::Idle
                };
                session.last_activity_at = runtime.0.clock.now_ms();
            }
            runtime.complete_turn(&session, &turn);
            let (run_id, retired, response, reported) = {
                let turn = turn.borrow();
                (
                    turn.operation.run_id.clone(),
                    turn.source_retired,
                    turn.final_response_text.clone(),
                    turn.reported_failure,
                )
            };
            if success && !retired {
                runtime.publish_turn_event(
                    &turn,
                    AgentRuntimeEvent::RunEnded {
                        run_id,
                        outcome: ProviderRunOutcome::Finished {
                            final_response: response.map(|text| AgentFinalResponse::Text { text }),
                        },
                        working_directory: None,
                    },
                );
            } else if !aborted
                && !admission_closed
                && !retired
                && let Some(message) = failure_message
                    .as_ref()
                    .filter(|message| !message.is_empty())
            {
                if !reported {
                    runtime.publish_error(&turn, message);
                }
                runtime.publish_turn_event(
                    &turn,
                    AgentRuntimeEvent::RunEnded {
                        run_id,
                        outcome: ProviderRunOutcome::Failed {
                            error: Some(AgentRunFailureDetail {
                                code: "PROVIDER_FAILURE".to_owned(),
                                message: Some(message.clone()),
                            }),
                        },
                        working_directory: None,
                    },
                );
            }
            runtime.cancel_permissions_for_turn(
                &session,
                &turn,
                if aborted {
                    AcpRetireReason::Aborted
                } else {
                    AcpRetireReason::SessionComplete
                },
            );
            if !execution_started.get() {
                runtime.retire_turn_source(&session, &turn, AcpRetireReason::Cancelled);
            }
            let connected = session.borrow().client.is_connected();
            if !connected {
                runtime.retire_session(&session, AcpRetireReason::Cancelled, true);
            }
            failure_message.map_or(Ok(()), |message| Err(plain_error(message)))
        };
        Ok(Box::pin(async move {
            let settled = contain_future("acp.turn", work).await;
            test_fault::maybe_panic("acp.turn.settled");
            match settled {
                Ok(result) => {
                    unwind.disarm();
                    result
                }
                Err(report) => {
                    unwind.fail(&report);
                    Err(plain_error(TURN_FAILED))
                }
            }
        }))
    }

    fn fail_abandoned_turn(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        admission: Option<&CancellationToken>,
    ) {
        let client = Rc::clone(&session.borrow().client);
        let _close = defer(move || {
            if client.is_connected() {
                client.close();
            }
        });
        release_pending(session, turn);
        {
            let mut session = session.borrow_mut();
            if same_turn(&session.source_turn, turn) {
                session.source_turn = None;
            }
        }
        let (run_id, open, reported) = {
            let turn = turn.borrow();
            (
                turn.operation.run_id.clone(),
                !turn.completed && !turn.aborted && !turn.source_retired,
                turn.reported_failure,
            )
        };
        self.cancel_open_interaction(session, turn);
        self.complete_turn(session, turn);
        if open
            && !admission.is_some_and(CancellationToken::is_cancelled)
            && self.0.shutdown.assert_open().is_ok()
        {
            if !reported {
                self.publish_error(turn, TURN_FAILED);
            }
            self.publish_turn_event(
                turn,
                AgentRuntimeEvent::RunEnded {
                    run_id,
                    outcome: ProviderRunOutcome::Failed {
                        error: Some(AgentRunFailureDetail {
                            code: "PROVIDER_FAILURE".to_owned(),
                            message: Some(TURN_FAILED.to_owned()),
                        }),
                    },
                    working_directory: None,
                },
            );
        }
        self.retire_turn_source(session, turn, AcpRetireReason::SessionComplete);
        self.retire_session(session, AcpRetireReason::Cancelled, false);
    }

    async fn dispatch_prompt(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        request: &AcpExecutionRequest,
        prompt: &[Value],
        on_execution_started: Option<SentCallback>,
        execution_started: Rc<Cell<bool>>,
    ) -> ExecutorResult<()> {
        self.0.shutdown.assert_open()?;
        let scope = {
            let current = session.borrow();
            sessions::ModelScope::new(&current.project_path, current.config_options.as_ref())
        };
        let default_model = self
            .0
            .state
            .borrow()
            .agent_default_models
            .get(&scope)
            .cloned();
        configure_session_for(&self.0.policy, session, request, default_model).await?;
        if turn.borrow().aborted {
            return Ok(());
        }
        if request.execution_admission.is_some() {
            mark_acp_execution_started(request).await?;
        }
        if turn.borrow().aborted {
            return Ok(());
        }
        assert_acp_execution_open(request)?;
        if session.borrow().retired {
            return Err(plain_error(format!(
                "{} ACP process exited before the prompt was sent",
                self.0.policy.agent_id
            )));
        }
        let on_sent: SentCallback = Rc::new({
            let session = Rc::clone(session);
            let turn = Rc::clone(turn);
            let runtime = self.clone();
            let project_path = request.project_path.clone();
            move || {
                release_pending(&session, &turn);
                if !runtime.activate_turn_source(&session, &turn, &project_path) {
                    return Ok(());
                }
                execution_started.set(true);
                if turn.borrow().aborted {
                    let id = session.borrow().id.clone();
                    runtime.abort(&id);
                }
                if let Some(started) = &on_execution_started {
                    started()?;
                }
                runtime.announce_steerable(&session, &turn);
                Ok(())
            }
        });
        let (id, client) = session_client(session);
        let prompts = turn.borrow().prompts.clone();
        prompts
            .run(|on_reply| {
                client.prompt_session(
                    AcpPromptSessionParams {
                        session_id: &id,
                        prompt,
                        config: None,
                    },
                    AcpRequestOptions {
                        on_sent: Some(on_sent),
                        on_reply: Some(on_reply),
                        ..Default::default()
                    },
                )
            })
            .await
    }

    fn create_turn(&self, session: &SessionRef, request: &AcpExecutionRequest) -> TurnRef {
        let admission = request
            .execution_admission
            .as_ref()
            .map(|admission| admission.signal().clone());
        let (settle, settled) = settlement();
        Rc::new_cyclic(|turn: &Weak<RefCell<AcpTurnContext>>| {
            let context = TurnContext {
                runtime: Rc::downgrade(&self.0),
                session: Rc::downgrade(session),
                turn: turn.clone(),
            };
            let prompts = AcpTurnPrompts::new(AcpTurnPromptEvents {
                steering: self.0.policy.steering.clone(),
                delivery: self.0.policy.steering_delivery.clone(),
                terminal_status: self.0.policy.terminal_status.clone(),
                take_failure: Rc::new({
                    let context = context.clone();
                    move || {
                        Ok(context.resolve().and_then(|(runtime, session, turn)| {
                            can_route_source(&session, &turn)
                                .then(|| {
                                    runtime.0.converter.take_turn_failure(&session.borrow().id)
                                })
                                .flatten()
                        }))
                    }
                }),
                on_boundary: Rc::new({
                    let context = context.clone();
                    move |boundary| {
                        if let Some((runtime, session, turn)) = context.resolve() {
                            runtime.record_prompt_boundary(
                                &session,
                                &turn,
                                boundary,
                                admission.as_ref(),
                            );
                        }
                        Ok(())
                    }
                }),
                on_steerable: Rc::new(move || {
                    if let Some((runtime, session, turn)) = context.resolve() {
                        runtime.announce_steerable(&session, &turn);
                    }
                }),
            });
            RefCell::new(AcpTurnContext {
                session: Rc::downgrade(session),
                operation: request.operation.clone(),
                pending_permissions: Vec::new(),
                source_subscriptions: Vec::new(),
                permission_mode: request.permission_mode,
                completed: false,
                aborted: false,
                source_retired: false,
                final_response_text: None,
                reported_failure: false,
                settle: Some(settle),
                settled,
                cancel_timer: None,
                prompts,
            })
        })
    }

    fn record_prompt_boundary(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        boundary: AcpPromptBoundary<'_>,
        admission: Option<&CancellationToken>,
    ) {
        if !can_route_source(session, turn) {
            return;
        }
        let context = self.session_update_context(session);
        match boundary {
            AcpPromptBoundary::Superseded => self.0.converter.compare_prompt_boundary(&context),
            AcpPromptBoundary::RefusedAfterPredecessor => {
                let cancelled = admission.is_some_and(CancellationToken::is_cancelled);
                if !turn.borrow().aborted && !cancelled {
                    let rows = self.0.converter.take_provisional_answer(
                        &context,
                        AcpProvisionalAnswerReason::RefusedAfterPredecessor,
                    );
                    if !rows.is_empty() {
                        let response = final_response_text(rows.iter());
                        self.publish_messages(turn, rows);
                        turn.borrow_mut().final_response_text = response;
                    }
                }
            }
            AcpPromptBoundary::Provisional if self.0.converter.defer_prompt_boundary(&context) => {
                turn.borrow_mut().final_response_text = None;
            }
            AcpPromptBoundary::Provisional => {
                self.record_terminal_boundary(turn, &context, None, false, admission);
            }
            AcpPromptBoundary::Terminal { failure, succeeded } => {
                self.record_terminal_boundary(turn, &context, failure, succeeded, admission);
            }
        }
    }

    fn record_terminal_boundary(
        &self,
        turn: &TurnRef,
        context: &AcpSessionUpdateContext,
        failure: Option<&str>,
        succeeded: bool,
        admission: Option<&CancellationToken>,
    ) {
        let cancelled = admission.is_some_and(CancellationToken::is_cancelled);
        let can_finish = !turn.borrow().aborted && !cancelled;
        let held = self
            .0
            .converter
            .take_provisional_answer(context, AcpProvisionalAnswerReason::Terminal);
        self.publish_messages(turn, held);
        let rows = if succeeded && can_finish {
            self.0.converter.finish_prompt(context)
        } else {
            self.0
                .converter
                .end_turn(&context.session_id, context)
                .into_iter()
                .map(NativeSourced::new)
                .collect()
        };
        let final_response_text = if can_finish {
            final_response_text(rows.iter().map(|row| &row.value))
        } else {
            None
        };
        self.publish_sourced_messages(turn, rows);
        let aborted = {
            let mut turn = turn.borrow_mut();
            turn.final_response_text = final_response_text;
            turn.aborted
        };
        if let Some(failure) = failure.filter(|failure| !failure.is_empty())
            && !aborted
            && !cancelled
        {
            self.publish_error(turn, failure);
            turn.borrow_mut().reported_failure = true;
        }
    }

    fn activate_turn_source(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        project_path: &str,
    ) -> bool {
        let previous = {
            let session = session.borrow();
            if session.retired {
                return false;
            }
            session.source_turn.clone()
        };
        if let Some(previous) = previous.filter(|previous| !Rc::ptr_eq(previous, turn)) {
            self.retire_turn_source(session, &previous, AcpRetireReason::SessionComplete);
        }
        self.0.converter.begin_turn(&session.borrow().id);
        let mut session = session.borrow_mut();
        session.source_turn = Some(Rc::clone(turn));
        session.active_turn = Some(Rc::clone(turn));
        session.project_path = project_path.to_owned();
        session.state = RuntimeSessionState::Running;
        session.last_activity_at = self.0.clock.now_ms();
        true
    }

    fn bind_turn_source(&self, session: &SessionRef, turn: &TurnRef) {
        let client = Rc::clone(&session.borrow().client);
        let context = TurnContext {
            runtime: Rc::downgrade(&self.0),
            session: Rc::downgrade(session),
            turn: Rc::downgrade(turn),
        };
        let rpc = client.on_rpc_message({
            let context = context.clone();
            move |message| match context.resolve() {
                Some((runtime, session, turn)) if can_route_source(&session, &turn) => {
                    runtime.on_turn_rpc(&session, &turn, message)
                }
                _ => Ok(()),
            }
        });
        let stderr = client.on_stderr(move |line| {
            if !garcon_js::trim(line).is_empty()
                && let Some((runtime, session, turn)) = context.resolve()
                && can_route_source(&session, &turn)
            {
                runtime.flush_before_runtime_row(&session, &turn, AcpRuntimeBoundary::Stderr);
                runtime.publish_error(&turn, line);
            }
        });
        turn.borrow_mut().source_subscriptions.extend([rpc, stderr]);
    }

    fn on_turn_rpc(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        message: &AcpJsonRpcMessage,
    ) -> ExecutorResult<()> {
        match (message.method(), message.id()) {
            (Some("session/update"), _) => self.on_session_update(session, turn, message.params()),
            (Some("session/request_permission"), Some(id)) => {
                self.on_permission_request(session, turn, id, message.params())?
            }
            (Some(method), Some(id))
                if !self.on_custom_blocking_request(
                    session,
                    turn,
                    id.clone(),
                    method,
                    message.params(),
                )? =>
            {
                let client = Rc::clone(&session.borrow().client);
                client.respond_error(
                    id,
                    -32601.0,
                    &format!("Unsupported ACP request method: {method}"),
                    None,
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn on_session_update(&self, session: &SessionRef, turn: &TurnRef, raw: &Value) {
        let params = as_object(raw);
        let id = session.borrow().id.clone();
        if params
            .get("sessionId")
            .and_then(as_string)
            .filter(|id| !id.is_empty())
            != Some(id.as_str())
        {
            self.warn(
                "Dropped an ACP session update without its owning native session.",
                &id,
                None,
            );
            return;
        }
        session.borrow_mut().last_activity_at = self.0.clock.now_ms();
        let prompts = turn.borrow().prompts.clone();
        if prompts.observe_delivery(params) {
            self.flush_before_runtime_row(session, turn, AcpRuntimeBoundary::SteeringDelivery);
            return;
        }
        let context = self.session_update_context(session);
        let mut rows = self.0.converter.from_session_update(params, &context);
        let flags = {
            let turn = turn.borrow();
            (turn.completed, turn.aborted)
        };
        if flags.0 {
            if flags.1 {
                self.0.converter.take_turn_failure(&id);
            }
            rows.extend(self.0.converter.end_turn(&id, &context));
        }
        self.publish_messages(turn, rows);
        self.retire_ended_custom_requests(session, turn);
    }

    fn log_panic(&self, report: &PanicReport, message: &str, context: &[(&str, Value)]) {
        match &self.0.logger {
            Some(logger) => report.log_agent(logger.as_ref(), message, context),
            None => report.log_with(&create_logger("acp:runtime"), message, context),
        }
    }

    fn log_context(&self, session: Option<&SessionRef>) -> [(&'static str, Value); 2] {
        let id = session.and_then(|session| Some(session.try_borrow().ok()?.id.clone()));
        [
            ("agentId", Value::String(self.0.policy.agent_id.clone())),
            ("sessionId", id.map_or(Value::Null, Value::String)),
        ]
    }

    fn session_update_context(&self, session: &SessionRef) -> AcpSessionUpdateContext {
        let session = session.borrow();
        AcpSessionUpdateContext {
            chat_id: session.chat_id.clone(),
            session_id: session.id.clone(),
            timestamp: self.timestamp(),
        }
    }

    fn timestamp(&self) -> String {
        to_iso_string(self.0.clock.now_ms()).expect("the timestamp is in the Date range")
    }
}

fn final_response_text<'a>(rows: impl IntoIterator<Item = &'a ChatMessage>) -> Option<String> {
    let mut answers = Vec::new();
    for row in rows {
        match row {
            ChatMessage::ToolUse(_) | ChatMessage::ToolResult(_) => answers.clear(),
            ChatMessage::Assistant(answer) => answers.push(answer.content.as_str()),
            _ => {}
        }
    }
    (!answers.is_empty()).then(|| answers.join("\n\n"))
}

fn session_client(session: &SessionRef) -> (String, Rc<AcpClient>) {
    let session = session.borrow();
    (session.id.clone(), Rc::clone(&session.client))
}

fn release_pending(session: &SessionRef, turn: &TurnRef) {
    let mut session = session.borrow_mut();
    if same_turn(&session.pending_turn, turn) {
        session.pending_turn = None;
    }
}

fn can_route_source(session: &SessionRef, turn: &TurnRef) -> bool {
    same_turn(&session.borrow().source_turn, turn) && !turn.borrow().source_retired
}

struct AbandonedTurn {
    runtime: AcpAgentRuntime,
    session: SessionRef,
    turn: TurnRef,
    admission: Option<CancellationToken>,
}

impl AbandonedTurn {
    fn end_contained(&self, site: &'static str) {
        if let Err(report) = contain_sync(site, || {
            self.runtime
                .fail_abandoned_turn(&self.session, &self.turn, self.admission.as_ref());
        }) {
            self.runtime
                .log_panic(&report, "ACP turn cleanup failed", &[]);
        }
    }
}

struct TurnUnwind(Option<AbandonedTurn>);

impl TurnUnwind {
    fn disarm(mut self) {
        self.0 = None;
    }

    fn fail(mut self, report: &PanicReport) {
        if let Some(turn) = self.0.take() {
            turn.end_contained("acp.turn.failed");
            let context = turn.runtime.log_context(Some(&turn.session));
            turn.runtime.log_panic(report, TURN_FAILED, &context);
        }
    }
}

impl Drop for TurnUnwind {
    fn drop(&mut self) {
        if let Some(turn) = self.0.take() {
            turn.end_contained("acp.turn.dropped");
        }
    }
}

#[derive(Clone)]
struct TurnContext {
    runtime: Weak<RuntimeInner>,
    session: Weak<RefCell<AcpAgentRuntimeSession>>,
    turn: Weak<RefCell<AcpTurnContext>>,
}

impl TurnContext {
    fn resolve(&self) -> Option<(AcpAgentRuntime, SessionRef, TurnRef)> {
        Some((
            AcpAgentRuntime(self.runtime.upgrade()?),
            self.session.upgrade()?,
            self.turn.upgrade()?,
        ))
    }
}
