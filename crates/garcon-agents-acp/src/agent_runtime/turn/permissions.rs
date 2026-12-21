use super::*;

impl AcpAgentRuntime {
    pub(super) fn on_permission_request(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        request_id: AcpJsonRpcId,
        raw: &Value,
    ) -> ExecutorResult<()> {
        let params = as_object(raw);
        let (id, client) = session_client(session);
        if params
            .get("sessionId")
            .and_then(as_string)
            .filter(|id| !id.is_empty())
            != Some(id.as_str())
        {
            self.warn(
                "Dropped an ACP permission request without its owning native session.",
                &id,
                None,
            );
            return Ok(());
        }
        let options: Vec<_> = params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(as_object)
            .collect();
        let tool_call = as_object(params.get("toolCall").unwrap_or(&Value::Null));
        let context = self.session_update_context(session);
        let converted = self.0.converter.permission_tool_use(tool_call, &context);
        let (aborted, mode) = {
            let turn = turn.borrow();
            (turn.aborted, turn.permission_mode)
        };
        if aborted {
            return client.respond(request_id, permission_cancelled_outcome());
        }
        let automatic = automatic_permission_choice(
            mode,
            tool_call.get("kind"),
            self.0.policy.accepts_edits_on_client,
        );
        let approval = permission_choice_outcome(
            &options,
            automatic.unwrap_or(AcpPermissionChoice::AllowOnce),
        );
        if automatic.is_some() || approval["outcome"]["outcome"] == "cancelled" {
            return client.respond(request_id, approval);
        }
        let occurrence = (self.0.new_permission_id)();
        let tool = converted.unwrap_or_else(|| {
            fallback_permission_tool_use(tool_call, &occurrence, &context.timestamp)
        });
        let options: Vec<_> = options.into_iter().cloned().collect();
        self.request_permission(
            session,
            turn,
            request_id,
            occurrence,
            AcpBlockingRequestToolUse {
                tool,
                response_for_decision: Rc::new(move |decision| {
                    let options: Vec<_> = options.iter().collect();
                    let choice = if !decision.allow {
                        AcpPermissionChoice::Reject
                    } else if decision.always_allow == Some(true) {
                        AcpPermissionChoice::AllowAlways
                    } else {
                        AcpPermissionChoice::AllowOnce
                    };
                    permission_choice_outcome(&options, choice)
                }),
                response_for_cancellation: Rc::new(|_| permission_cancelled_outcome()),
            },
        );
        Ok(())
    }

    pub(super) fn on_custom_blocking_request(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        request_id: AcpJsonRpcId,
        method: &str,
        params: &Value,
    ) -> ExecutorResult<bool> {
        let occurrence = (self.0.new_permission_id)();
        let context = self.session_update_context(session);
        let Some(request) = self.0.converter.custom_request_tool_use(
            &AcpCustomRequest {
                method,
                params,
                permission_occurrence_id: &occurrence,
            },
            &context,
        ) else {
            return Ok(false);
        };
        if turn.borrow().aborted {
            let client = Rc::clone(&session.borrow().client);
            client.respond(
                request_id,
                (request.response_for_cancellation)(AcpRetireReason::Aborted),
            )?;
        } else {
            self.request_permission(session, turn, request_id, occurrence, request);
        }
        Ok(true)
    }

    fn request_permission(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        request_id: AcpJsonRpcId,
        occurrence: String,
        request: AcpBlockingRequestToolUse,
    ) {
        let pending = Rc::new(PendingPermissionRequest {
            permission_occurrence_id: occurrence.clone(),
            tool_call_id: request.tool.tool_id().to_owned(),
            turn: Rc::downgrade(turn),
            request_id,
            response_for_decision: request.response_for_decision,
            response_for_cancellation: request.response_for_cancellation,
        });
        turn.borrow_mut()
            .pending_permissions
            .push(Rc::clone(&pending));
        self.0
            .state
            .borrow_mut()
            .pending_permissions
            .push(Rc::clone(&pending));
        self.flush_before_runtime_row(
            session,
            turn,
            AcpRuntimeBoundary::PermissionRequest {
                tool_call_id: pending.tool_call_id.clone(),
            },
        );
        let run_id = turn.borrow().operation.run_id.clone();
        self.publish_turn_event(
            turn,
            AgentRuntimeEvent::Permission {
                run_id,
                lifecycle: AgentProviderPermissionLifecycle::Requested(
                    AgentRequestedPermission::Requested {
                        permission_occurrence_id: occurrence,
                        requested_tool: Box::new(request.tool),
                        options: Vec::new(),
                        reason: None,
                    },
                ),
                decision: Some(Rc::new(PermissionResponse {
                    runtime: Rc::downgrade(&self.0),
                    pending,
                })),
            },
        );
    }

    fn resolve_permission(
        &self,
        pending: &Rc<PendingPermissionRequest>,
        decision: &PermissionDecisionPayload,
    ) -> ExecutorResult<()> {
        let no_longer_pending = || plain_error("ACP permission occurrence is no longer pending");
        let turn = pending.turn.upgrade().ok_or_else(no_longer_pending)?;
        let session = turn
            .borrow()
            .session
            .upgrade()
            .ok_or_else(no_longer_pending)?;
        if turn.borrow().source_retired
            || !self
                .0
                .state
                .borrow()
                .pending_permissions
                .iter()
                .any(|item| Rc::ptr_eq(item, pending))
        {
            return Err(no_longer_pending());
        }
        let client = Rc::clone(&session.borrow().client);
        client.respond(
            pending.request_id.clone(),
            (pending.response_for_decision)(decision),
        )?;
        self.flush_before_runtime_row(
            &session,
            &turn,
            AcpRuntimeBoundary::PermissionSettlement {
                tool_call_id: pending.tool_call_id.clone(),
            },
        );
        self.remove_permission(pending);
        turn.borrow_mut()
            .pending_permissions
            .retain(|item| !Rc::ptr_eq(item, pending));
        self.announce_steerable(&session, &turn);
        Ok(())
    }

    pub(in crate::agent_runtime) fn cancel_permissions_for_turn(
        &self,
        session: &SessionRef,
        turn: &TurnRef,
        reason: AcpRetireReason,
    ) {
        let pending = turn.borrow().pending_permissions.clone();
        let client = Rc::clone(&session.borrow().client);
        let run_id = turn.borrow().operation.run_id.clone();
        for permission in pending {
            if !self.remove_permission(&permission) {
                continue;
            }
            let _ = client.respond(
                permission.request_id.clone(),
                (permission.response_for_cancellation)(reason),
            );
            self.flush_before_runtime_row(
                session,
                turn,
                AcpRuntimeBoundary::PermissionSettlement {
                    tool_call_id: permission.tool_call_id.clone(),
                },
            );
            self.publish_turn_event(
                turn,
                AgentRuntimeEvent::Permission {
                    run_id: run_id.clone(),
                    lifecycle: AgentProviderPermissionLifecycle::Terminal(
                        AgentTerminalPermission::Cancelled {
                            permission_occurrence_id: permission.permission_occurrence_id.clone(),
                            reason: Some(reason.as_str().to_owned()),
                        },
                    ),
                    decision: None,
                },
            );
        }
        turn.borrow_mut().pending_permissions.clear();
    }

    fn remove_permission(&self, permission: &Rc<PendingPermissionRequest>) -> bool {
        let mut state = self.0.state.borrow_mut();
        let position = state
            .pending_permissions
            .iter()
            .position(|item| Rc::ptr_eq(item, permission));
        if let Some(position) = position {
            state.pending_permissions.remove(position);
        }
        position.is_some()
    }
}

struct PermissionResponse {
    runtime: Weak<RuntimeInner>,
    pending: Rc<PendingPermissionRequest>,
}

#[async_trait(?Send)]
impl RuntimePermissionResponse for PermissionResponse {
    fn permission_occurrence_id(&self) -> &str {
        &self.pending.permission_occurrence_id
    }

    async fn respond(&self, decision: PermissionDecisionPayload) -> ExecutorResult<()> {
        let runtime = self
            .runtime
            .upgrade()
            .ok_or_else(|| plain_error("ACP permission occurrence is no longer pending"))?;
        AcpAgentRuntime(runtime).resolve_permission(&self.pending, &decision)
    }
}
