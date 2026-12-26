use super::*;
use garcon_contract::script::{ScriptCall as Call, ScriptCallResult as Answer, WorkflowReceipt};
use garcon_contract::workflows::workflow_json_digest;
use garcon_stores::workflows::records::Receipt;

const MISSING: &str =
    "No child workflow with this ID. list_child_workflows() shows the ones of this chat.";
const UNAVAILABLE: &str = "Workflows are unavailable.";
const UNATTENDED: &str = "The plan needs an approval, and nobody can answer in this turn.";
const CHANGED: &str = "The workflow or its inputs changed after the approval. Start it again.";

impl Operations {
    pub(super) async fn workflow(
        &self,
        request: &ScriptHostRequest<'_>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let fail = |message: &str| error(request.index, function, "WORKFLOW_REFUSED", message);
        let service = self
            .workflows
            .get()
            .and_then(std::rc::Weak::upgrade)
            .ok_or_else(|| fail(UNAVAILABLE))?;
        let origin = &request.invocation.origin;
        let chat =
            &ChatId::parse_str(origin.ledger_key.chat_id()).map_err(|_| fail(UNAVAILABLE))?;
        let mut rules: Vec<_> = request.call.function().permission().into_iter().collect();
        let saving = matches!(
            request.call,
            Call::CreateWorkflow(_) | Call::UpdateWorkflow(_) | Call::DeleteWorkflow(_)
        );
        let unattended = if saving {
            "This change needs approval, and nobody can answer in this turn."
        } else {
            UNATTENDED
        };
        let caller = self.preflight(request, &rules).map_err(|e| {
            if origin.profile == ScriptTurnProfile::Unattended
                && request
                    .denial
                    .borrow()
                    .as_ref()
                    .is_some_and(|(_, cause)| *cause == DenialCause::TurnProfile)
            {
                fail(unattended)
            } else {
                e
            }
        })?;
        let linked = |id: &ChatId| {
            if service.linked(chat, id) {
                Ok(())
            } else {
                Err(fail(MISSING))
            }
        };
        let mut guard: Option<ScriptDisclosureGuard> = None;
        let answer = match &request.call {
            Call::GetWorkflow(r) => Answer::GetWorkflow(
                service
                    .read_saved(&r.workflow_id, request.signal)
                    .await
                    .map_err(|m| fail(&m))?
                    .0,
            ),
            Call::ListWorkflows { limit, offset } => Answer::ListWorkflows(
                service
                    .list_saved(*limit, *offset, request.signal)
                    .await
                    .map_err(|_| fail(UNAVAILABLE))?,
            ),
            Call::ListChildWorkflows { limit, offset } => Answer::ListChildWorkflows(
                service
                    .list_for_chat(chat, |r| self.scope.disclose(r), *limit, *offset)
                    .await
                    .map_err(|_| fail(UNAVAILABLE))?,
            ),
            Call::GetChildWorkflow {
                run_id,
                offset,
                limit_bytes,
            } => {
                linked(run_id)?;
                let detail = service
                    .journal
                    .run(run_id.to_string())
                    .await
                    .map_err(|_| fail(UNAVAILABLE))?
                    .ok_or_else(|| fail(MISSING))?;
                linked(run_id)?;
                let rights = detail
                    .snapshot
                    .chat_rights
                    .clone()
                    .filter(|r| &r.chat_id == chat)
                    .ok_or_else(|| fail(MISSING))?;
                let show = self.scope.disclose(&rights);
                let result = if show {
                    let page = service
                        .journal
                        .run_page(run_id.to_string(), None)
                        .await
                        .map_err(|_| fail(UNAVAILABLE))?
                        .ok_or_else(|| fail(MISSING))?;
                    linked(run_id)?;
                    let ids = self
                        .scope
                        .chats
                        .snapshot()
                        .workflow_parents
                        .iter()
                        .filter(|(_, parent)| *parent == run_id)
                        .map(|(id, _)| id.clone())
                        .collect();
                    crate::workflows::child_details(page, ids, *offset, *limit_bytes)
                } else {
                    crate::workflows::child_summary(&detail, false)
                }
                .map_err(|e| fail(&e.to_string()))?;
                let scope = self.scope.clone();
                let id = run_id.clone();
                guard = Some(Rc::new(move || {
                    service.linked(&rights.chat_id, &id) && (!show || scope.disclose(&rights))
                }));
                Answer::GetChildWorkflow(Box::new(result))
            }
            Call::CreateWorkflow(_)
            | Call::UpdateWorkflow(_)
            | Call::DeleteWorkflow(_)
            | Call::StartChildWorkflow(_)
            | Call::StopChildWorkflow { .. } => {
                let mut change = None;
                let mut plan = None;
                let mut mode = ScriptApprovalMode::Policy;
                let presentation = match &request.call {
                    Call::CreateWorkflow(_) | Call::UpdateWorkflow(_) | Call::DeleteWorkflow(_) => {
                        let prepared = service
                            .plan_saved_change(&request.call, request.signal)
                            .await
                            .map_err(|m| fail(&m))?;
                        let presentation = prepared.presentation.clone();
                        change = Some(prepared);
                        presentation
                    }
                    Call::StartChildWorkflow(input) => {
                        let prepared = service
                            .plan_script(chat, input, request.signal)
                            .await
                            .map_err(|m| fail(&m))?;
                        rules = prepared.rules.clone();
                        if prepared.exact {
                            mode = ScriptApprovalMode::ExactTarget;
                        }
                        let presentation = prepared.presentation.clone();
                        plan = Some(prepared);
                        presentation
                    }
                    Call::StopChildWorkflow { run_id } => {
                        linked(run_id)?;
                        let run = service
                            .journal
                            .run_summary(run_id.to_string())
                            .await
                            .map_err(|_| fail(MISSING))?;
                        ScriptApprovalPresentation {
                            workflow: None,
                            summary: format!("Stop workflow {}", run.name),
                            details: vec![run_id.to_string()],
                        }
                    }
                    _ => return Err(fail(UNAVAILABLE)),
                };
                let intent = workflow_json_digest(serde_json::json!([
                    request.call,
                    plan.as_ref().map(|p| &p.identity),
                    change.as_ref().map(|p| (
                        p.head,
                        p.paused,
                        p.bundle.as_ref().map(|b| &b.digest)
                    ))
                ]));
                let operation = ScriptOperation {
                    request_ordinal: request.invocation.ordinal,
                    call_index: request.index,
                    rules,
                    exact_digest: digest(&intent).map_err(|_| fail(UNAVAILABLE))?,
                    session_scope_digest: None,
                    presentation,
                };
                let permit = self
                    .ask_with_mode(request, &caller, &operation, mode)
                    .await
                    .map_err(|mut e| {
                        match e.code.as_str() {
                            "USER_DENIED" if saving => {
                                e.message = "The change was not approved.".into()
                            }
                            "USER_DENIED" => e.message = "The plan was not approved.".into(),
                            "PERMISSION_DENIED"
                                if caller.profile != ScriptTurnProfile::Interactive
                                    && request.denial.borrow().as_ref().is_some_and(
                                        |(_, cause)| *cause == DenialCause::TurnProfile,
                                    ) =>
                            {
                                e.message = unattended.into()
                            }
                            _ => {}
                        }
                        e
                    })?;
                let receipt = Receipt {
                    actor: format!("chat:{chat}"),
                    operation_id: format!("{}-{}", request.invocation.invocation_id, request.index),
                    intent_digest: intent,
                };
                if let Some(change) = change {
                    use garcon_stores::workflows::{
                        errors::WorkflowStoreErrorKind, records::PublishRequest,
                    };
                    let id = change.summary.workflow_id.clone();
                    let retirement = if let Some(paused) = change.paused {
                        Some(
                            service
                                .prepare_saved_deletion(&id, paused, request.signal)
                                .await
                                .map_err(|m| fail(&m))?,
                        )
                    } else {
                        None
                    };
                    guard = Some(self.recheck_approval(request, permit, &operation)?);
                    self.check_request(request)?;
                    let result = match (change.bundle, retirement, change.head) {
                        (Some(bundle), None, expected_head) => service
                            .journal
                            .publish(PublishRequest {
                                receipt,
                                definition_id: id,
                                name: change.summary.name.clone(),
                                expected_head,
                                bundle,
                            })
                            .await
                            .map(|_| {
                                if expected_head.is_none() {
                                    Answer::CreateWorkflow(change.summary)
                                } else {
                                    Answer::UpdateWorkflow(change.summary)
                                }
                            }),
                        (None, Some(retirement), Some(head)) => retirement
                            .commit(receipt, head)
                            .await
                            .map(|_| Answer::DeleteWorkflow(change.summary)),
                        _ => return Err(fail(UNAVAILABLE)),
                    };
                    let (status, answer) = match result {
                        Ok(answer) => (
                            ScriptEffectStatus::Accepted,
                            self.check_request(request).map(|_| answer),
                        ),
                        Err(e)
                            if matches!(
                                e.kind,
                                WorkflowStoreErrorKind::Conflict
                                    | WorkflowStoreErrorKind::Invalid
                                    | WorkflowStoreErrorKind::NotFound
                                    | WorkflowStoreErrorKind::StaleVersion
                            ) =>
                        {
                            (ScriptEffectStatus::Rejected, Err(fail(&e.message)))
                        }
                        Err(_) => (
                            ScriptEffectStatus::Unknown,
                            Err(fail(
                                "The saved workflow outcome is unknown. Check list_workflows() before acting again.",
                            )),
                        ),
                    };
                    return Ok(ScriptHostOutcome {
                        answer,
                        effect: Some(ScriptEffect::Workspace {
                            call_index: request.index,
                            operation: request.call.function(),
                            run_id: None,
                            status,
                        }),
                        disclosure: guard,
                        after_result: None,
                    });
                }
                let (run_id, result) = match &request.call {
                    Call::StartChildWorkflow(input) => {
                        let prepared = plan.ok_or_else(|| fail(CHANGED))?;
                        let current = service
                            .plan_script(chat, input, request.signal)
                            .await
                            .map_err(|_| fail(CHANGED))?;
                        if current.identity != prepared.identity {
                            return Err(fail(CHANGED));
                        }
                        guard = Some(self.recheck_approval(request, permit, &operation)?);
                        let (start, _reservation) = service
                            .prepare_script_start(current, receipt)
                            .map_err(|_| fail("The workflow could not be prepared."))?;
                        let run_id =
                            ChatId::parse_str(&start.run_id).map_err(|_| fail(UNAVAILABLE))?;
                        self.check_request(request)?;
                        let result = service
                            .start_registered(start, Some(chat.clone()))
                            .await
                            .map(|_| {
                                Answer::StartChildWorkflow(WorkflowReceipt {
                                    run_id: run_id.clone(),
                                })
                            });
                        (run_id, result)
                    }
                    Call::StopChildWorkflow { run_id } => {
                        guard = Some(self.recheck_approval(request, permit, &operation)?);
                        linked(run_id)?;
                        self.check_request(request)?;
                        let result =
                            service
                                .stop_run(run_id.to_string(), receipt)
                                .await
                                .map(|_| {
                                    Answer::StopChildWorkflow(WorkflowReceipt {
                                        run_id: run_id.clone(),
                                    })
                                });
                        (run_id.clone(), result)
                    }
                    _ => return Err(fail(UNAVAILABLE)),
                };
                let (status, answer) = match result {
                    Ok(answer) => (
                        ScriptEffectStatus::Accepted,
                        self.check_request(request).map(|_| answer),
                    ),
                    Err(e) => {
                        if matches!(request.call, Call::StopChildWorkflow { .. })
                            && let Some(reason) =
                                e.downcast_ref::<garcon_interface::domain_error::DomainError>()
                            && reason.code
                                == garcon_contract::error_codes::ErrorCode::WORKFLOW_CONFLICT
                        {
                            (ScriptEffectStatus::Rejected, Err(fail(&reason.message)))
                        } else {
                            (
                                ScriptEffectStatus::Unknown,
                                Err(fail(
                                    "The workflow outcome is unknown. Check list_child_workflows() before acting again.",
                                )),
                            )
                        }
                    }
                };
                return Ok(ScriptHostOutcome {
                    answer,
                    effect: Some(ScriptEffect::Workspace {
                        call_index: request.index,
                        operation: request.call.function(),
                        run_id: Some(run_id),
                        status,
                    }),
                    disclosure: guard,
                    after_result: None,
                });
            }
            _ => return Err(fail(UNAVAILABLE)),
        };
        self.check_request(request)?;
        Ok(ScriptHostOutcome {
            answer: Ok(answer),
            effect: None,
            disclosure: guard,
            after_result: None,
        })
    }
}
